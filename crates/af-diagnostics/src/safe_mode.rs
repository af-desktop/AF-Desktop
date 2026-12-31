//! 安全模式启动计数状态机与崩溃恢复辅助。

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};

pub const SCHEMA: u32 = 1;
pub const DEFAULT_FAILURE_THRESHOLD: u32 = 2;
pub const STEADY_UPTIME: Duration = Duration::from_secs(15);
pub const STATE_FILE: &str = "safe-mode.json";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SafeModeState {
    pub schema: u32,
    pub starting: bool,
    pub consecutive_failures: u32,
    pub plugins_disabled: bool,
    pub last_failure_unix_ms: Option<i64>,
}

impl Default for SafeModeState {
    fn default() -> Self {
        Self {
            schema: SCHEMA,
            starting: false,
            consecutive_failures: 0,
            plugins_disabled: false,
            last_failure_unix_ms: None,
        }
    }
}

pub fn state_path(root: &Path) -> PathBuf {
    root.join(STATE_FILE)
}

pub fn load(root: &Path) -> SafeModeState {
    let Ok(bytes) = fs::read(state_path(root)) else {
        return SafeModeState::default();
    };
    match serde_json::from_slice::<SafeModeState>(&bytes) {
        Ok(state) if state.schema == SCHEMA => state,
        _ => SafeModeState::default(),
    }
}

fn save_atomic(root: &Path, state: &SafeModeState) -> io::Result<()> {
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);
    fs::create_dir_all(root)?;
    let payload = serde_json::to_vec_pretty(state).map_err(io::Error::other)?;
    let tmp_path = root.join(format!(
        ".safe-mode-{}-{}.tmp",
        std::process::id(),
        SEQUENCE.fetch_add(1, Ordering::Relaxed),
    ));
    let write_result = (|| -> io::Result<()> {
        let mut file = File::create_new(&tmp_path)?;
        file.write_all(&payload)?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(err) = write_result {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    let target = state_path(root);
    if let Err(err) = fs::rename(&tmp_path, &target) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    Ok(())
}

#[derive(Debug)]
pub enum StartupDisposition {
    Normal(StartupGuard),
    EnterSafeMode(SafeModeState),
}

/// 启动窗口期守卫。
///
/// 注意：守卫处于未结算（`!settled`）的启动期时，全局 Panic Hook 会将任何线程 panic
/// 计入启动崩溃计数；因此启动路径禁止用 `catch_unwind` 吞掉常规控制流。
#[derive(Clone, Debug)]
pub struct StartupGuard {
    inner: Arc<Inner>,
}

#[derive(Debug)]
struct Inner {
    root: PathBuf,
    settled: AtomicBool,
    panicked: AtomicBool,
    file_lock: Mutex<()>,
}

impl StartupGuard {
    pub fn begin(root: &Path, threshold: u32) -> io::Result<StartupDisposition> {
        let mut state = load(root);
        let limit = threshold.max(1);
        if state.starting {
            state.consecutive_failures = state.consecutive_failures.saturating_add(1);
            state.starting = false;
            state.last_failure_unix_ms = Some(crate::clock::now_unix_ms());
        }
        if state.consecutive_failures >= limit {
            save_atomic(root, &state)?;
            return Ok(StartupDisposition::EnterSafeMode(state));
        }
        state.starting = true;
        save_atomic(root, &state)?;
        Ok(StartupDisposition::Normal(Self {
            inner: Arc::new(Inner {
                root: root.to_path_buf(),
                settled: AtomicBool::new(false),
                panicked: AtomicBool::new(false),
                file_lock: Mutex::new(()),
            }),
        }))
    }

    pub fn state(&self) -> SafeModeState {
        let _lock = self
            .inner
            .file_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        load(&self.inner.root)
    }

    pub fn mark_steady(&self) -> io::Result<()> {
        let _lock = self
            .inner
            .file_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if self.inner.panicked.load(Ordering::SeqCst) {
            return Ok(());
        }
        let mut state = load(&self.inner.root);
        state.starting = false;
        state.consecutive_failures = 0;
        save_atomic(&self.inner.root, &state)?;
        self.inner.settled.store(true, Ordering::SeqCst);
        Ok(())
    }

    pub fn mark_clean_shutdown(&self) -> io::Result<()> {
        let _lock = self
            .inner
            .file_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if self.inner.panicked.load(Ordering::SeqCst) || self.inner.settled.load(Ordering::SeqCst) {
            return Ok(());
        }
        let mut state = load(&self.inner.root);
        state.starting = false;
        save_atomic(&self.inner.root, &state)?;
        self.inner.settled.store(true, Ordering::SeqCst);
        Ok(())
    }

    pub fn record_panic(&self) {
        let _lock = self
            .inner
            .file_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if self.inner.settled.load(Ordering::SeqCst)
            || self.inner.panicked.swap(true, Ordering::SeqCst)
        {
            return;
        }
        let mut state = load(&self.inner.root);
        state.starting = false;
        state.consecutive_failures = state.consecutive_failures.saturating_add(1);
        state.last_failure_unix_ms = Some(crate::clock::now_unix_ms());
        let _ = save_atomic(&self.inner.root, &state);
    }
}

pub fn clear_failures(root: &Path) -> io::Result<SafeModeState> {
    let mut state = load(root);
    state.starting = false;
    state.consecutive_failures = 0;
    save_atomic(root, &state)?;
    Ok(state)
}

pub fn set_plugins_disabled(root: &Path, disabled: bool) -> io::Result<SafeModeState> {
    let mut state = load(root);
    state.plugins_disabled = disabled;
    save_atomic(root, &state)?;
    Ok(state)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_unsettled_startups_enter_safe_mode_on_third_begin() {
        let root = tempfile::tempdir().unwrap();

        let StartupDisposition::Normal(first) =
            StartupGuard::begin(root.path(), DEFAULT_FAILURE_THRESHOLD).unwrap()
        else {
            panic!("first startup should be normal");
        };
        assert!(first.state().starting);
        assert_eq!(first.state().consecutive_failures, 0);
        drop(first);

        let StartupDisposition::Normal(second) =
            StartupGuard::begin(root.path(), DEFAULT_FAILURE_THRESHOLD).unwrap()
        else {
            panic!("second startup should still be normal");
        };
        let second_state = second.state();
        assert!(second_state.starting);
        assert_eq!(second_state.consecutive_failures, 1);
        assert!(second_state.last_failure_unix_ms.is_some());
        drop(second);

        let StartupDisposition::EnterSafeMode(third) =
            StartupGuard::begin(root.path(), DEFAULT_FAILURE_THRESHOLD).unwrap()
        else {
            panic!("third startup should enter safe mode");
        };
        assert!(!third.starting);
        assert_eq!(third.consecutive_failures, 2);
        assert!(third.last_failure_unix_ms.is_some());
    }

    #[test]
    fn repeated_clean_shutdowns_never_trigger_safe_mode() {
        let root = tempfile::tempdir().unwrap();

        for _ in 0..5 {
            let StartupDisposition::Normal(guard) =
                StartupGuard::begin(root.path(), DEFAULT_FAILURE_THRESHOLD).unwrap()
            else {
                panic!("clean startup/shutdown cycle must not enter safe mode");
            };
            guard.mark_clean_shutdown().unwrap();
            let state = load(root.path());
            assert!(!state.starting);
            assert_eq!(state.consecutive_failures, 0);
        }
    }

    #[test]
    fn clean_shutdown_preserves_prior_failure_count_until_steady() {
        let root = tempfile::tempdir().unwrap();

        // 1st startup crashes without settling.
        let StartupDisposition::Normal(_first) =
            StartupGuard::begin(root.path(), DEFAULT_FAILURE_THRESHOLD).unwrap()
        else {
            panic!("first startup should be normal");
        };

        // 2nd startup sees failure #1 and exits cleanly before steady uptime.
        let StartupDisposition::Normal(second) =
            StartupGuard::begin(root.path(), DEFAULT_FAILURE_THRESHOLD).unwrap()
        else {
            panic!("second startup should be normal");
        };
        assert_eq!(second.state().consecutive_failures, 1);
        second.mark_clean_shutdown().unwrap();
        let after_clean = load(root.path());
        assert!(!after_clean.starting);
        assert_eq!(after_clean.consecutive_failures, 1);

        // 3rd startup crashes again.
        let StartupDisposition::Normal(_third) =
            StartupGuard::begin(root.path(), DEFAULT_FAILURE_THRESHOLD).unwrap()
        else {
            panic!("third startup should be normal");
        };
        assert_eq!(load(root.path()).consecutive_failures, 1);

        // 4th startup reaches threshold and enters safe mode.
        let StartupDisposition::EnterSafeMode(fourth) =
            StartupGuard::begin(root.path(), DEFAULT_FAILURE_THRESHOLD).unwrap()
        else {
            panic!("fourth startup should enter safe mode");
        };
        assert!(!fourth.starting);
        assert_eq!(fourth.consecutive_failures, 2);
    }

    #[test]
    fn mark_steady_resets_failures_and_preserves_plugins_disabled() {
        let root = tempfile::tempdir().unwrap();

        let StartupDisposition::Normal(_crashed) =
            StartupGuard::begin(root.path(), DEFAULT_FAILURE_THRESHOLD).unwrap()
        else {
            panic!("first startup should be normal");
        };

        let StartupDisposition::Normal(second) =
            StartupGuard::begin(root.path(), DEFAULT_FAILURE_THRESHOLD).unwrap()
        else {
            panic!("second startup should be normal");
        };
        assert_eq!(second.state().consecutive_failures, 1);

        let updated = set_plugins_disabled(root.path(), true).unwrap();
        assert!(updated.plugins_disabled);
        assert!(updated.starting);

        second.mark_steady().unwrap();
        let steady = load(root.path());
        assert!(!steady.starting);
        assert_eq!(steady.consecutive_failures, 0);
        assert!(steady.plugins_disabled);

        // Clean shutdown after steady is a no-op.
        second.mark_clean_shutdown().unwrap();
        assert_eq!(load(root.path()), steady);
    }

    #[test]
    fn record_panic_is_idempotent_and_blocks_subsequent_settle() {
        let root = tempfile::tempdir().unwrap();

        let StartupDisposition::Normal(guard) =
            StartupGuard::begin(root.path(), DEFAULT_FAILURE_THRESHOLD).unwrap()
        else {
            panic!("first startup should be normal");
        };

        guard.record_panic();
        guard.record_panic();
        let after_panic = load(root.path());
        assert!(!after_panic.starting);
        assert_eq!(after_panic.consecutive_failures, 1);
        assert!(after_panic.last_failure_unix_ms.is_some());

        guard.mark_steady().unwrap();
        guard.mark_clean_shutdown().unwrap();
        assert_eq!(load(root.path()), after_panic);
    }

    #[test]
    fn corrupted_or_mismatched_schema_recovers_to_default_and_helpers_work() {
        let root = tempfile::tempdir().unwrap();

        fs::write(state_path(root.path()), "{invalid json").unwrap();
        assert_eq!(load(root.path()), SafeModeState::default());

        let wrong_schema = SafeModeState {
            schema: SCHEMA + 1,
            starting: true,
            consecutive_failures: 9,
            plugins_disabled: true,
            last_failure_unix_ms: Some(12345),
        };
        save_atomic(root.path(), &wrong_schema).unwrap();
        assert_eq!(load(root.path()), SafeModeState::default());

        // Trigger safe mode, then recover with helpers.
        let _ = StartupGuard::begin(root.path(), 1).unwrap();
        let StartupDisposition::EnterSafeMode(state) = StartupGuard::begin(root.path(), 1).unwrap()
        else {
            panic!("expected safe mode");
        };
        assert_eq!(state.consecutive_failures, 1);

        let disabled = set_plugins_disabled(root.path(), true).unwrap();
        assert!(disabled.plugins_disabled);
        assert_eq!(disabled.consecutive_failures, 1);

        let cleared = clear_failures(root.path()).unwrap();
        assert!(!cleared.starting);
        assert_eq!(cleared.consecutive_failures, 0);
        assert!(cleared.plugins_disabled);
    }
}
