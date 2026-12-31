//! 设置目录中的独占写入锁、原子替换和备份恢复。

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use af_contract::{
    ErrorCode, Schema,
    settings::{ApplyResult, ApplyStatus, Document, Mutation, Origin, SCHEMA, Snapshot},
};
use serde_json::Value;
use windows::Win32::Storage::FileSystem::{
    MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
};
use windows::core::HSTRING;

const PRIMARY: &str = "settings.json";
const BACKUP: &str = "settings.json.bak";
const MAX_BYTES: u64 = 512 * 1024;
const ERROR_ACCESS_DENIED: i32 = 5;
const ERROR_SHARING_VIOLATION: i32 = 32;
const RETRY_SHARING_BACKOFF_MS: [u64; 4] = [10, 20, 40, 80];

pub struct Store {
    root: PathBuf,
    document: Document,
    origin: Origin,
    protection: Option<(Option<u32>, ErrorCode)>,
    protect_backup: bool,
    _writer: File,
}

impl Store {
    /// 独占打开同一物理目录的设置锁。其他登录会话的进程也不能成为第二写入者。
    pub fn open(root: PathBuf) -> io::Result<Self> {
        fs::create_dir_all(&root)?;
        let writer = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .share_mode(0)
            .open(root.join("settings.lock"))?;
        let mut store = Self {
            root,
            document: Document::default(),
            origin: Origin::BuiltIn,
            protection: None,
            protect_backup: false,
            _writer: writer,
        };
        store.restore();
        Ok(store)
    }

    fn restore(&mut self) {
        let primary = self.root.join(PRIMARY);
        let backup = self.root.join(BACKUP);
        let backup_load = load(&backup);
        self.protect_backup = matches!(backup_load, Ok(ReadState::Protected(_)));
        match load(&primary) {
            Ok(ReadState::Valid(document)) => {
                self.document = *document;
                self.origin = Origin::Primary;
            }
            Ok(ReadState::Protected(schema)) => {
                self.protection = Some((schema, ErrorCode::SettingsReadOnly));
            }
            Ok(ReadState::Legacy) => {
                // 已识别的原型配置直接用新版默认值初始化，不能恢复旧备份。
                if staged(&self.root, &self.document)
                    .and_then(|file| replace(&file, &primary, true))
                    .is_err()
                {
                    self.protection = Some((Some(1), ErrorCode::SettingsInitialize));
                } else {
                    self.origin = Origin::Primary;
                    if matches!(backup_load, Ok(ReadState::Legacy)) {
                        let _ = fs::remove_file(backup);
                    }
                }
            }
            Ok(state @ (ReadState::Missing | ReadState::Invalid)) => {
                if matches!(state, ReadState::Invalid) && quarantine(&self.root, &primary).is_err()
                {
                    self.protection = Some((Some(SCHEMA), ErrorCode::SettingsInitialize));
                    return;
                }
                match backup_load {
                    Ok(ReadState::Valid(document)) => {
                        self.document = *document;
                        self.origin = Origin::Backup;
                    }
                    Ok(ReadState::Protected(schema)) => {
                        self.protection = Some((schema, ErrorCode::SettingsReadOnly));
                    }
                    Err(_) => {
                        self.protection = Some((None, ErrorCode::SettingsInitialize));
                    }
                    Ok(ReadState::Missing | ReadState::Invalid | ReadState::Legacy) => {
                        if staged(&self.root, &self.document)
                            .and_then(|file| replace(&file, &primary, false))
                            .is_err()
                        {
                            self.protection = Some((None, ErrorCode::SettingsInitialize));
                        }
                    }
                }
            }
            Err(_) => self.protection = Some((None, ErrorCode::SettingsInitialize)),
        }
    }

    pub(crate) fn read_only_reason(&self) -> Option<ErrorCode> {
        self.protection.map(|(_, reason)| reason)
    }

    pub fn snapshot(&self) -> Snapshot {
        Snapshot {
            schema: SCHEMA,
            format: Schema::Schema1,
            revision: self.document.revision,
            origin: self.origin,
            current: self.document.current.clone(),
            has_personal_defaults: self.document.personal_defaults.is_some(),
            read_only: self.protection.is_some(),
            source_schema: self.protection.and_then(|(schema, _)| schema),
            read_only_reason: self.read_only_reason(),
        }
    }

    /// 只有原子替换主文件成功后才发布新修订。冲突返回可重新编辑的当前快照。
    pub fn apply(&mut self, expected: u64, mutation: Mutation) -> io::Result<ApplyResult> {
        if self.protection.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Settings are read only",
            ));
        }
        if self.document.revision != expected {
            return Ok(self.result(ApplyStatus::Conflict));
        }
        let mut next = self.document.clone();
        match mutation {
            Mutation::SaveDefaults => next.personal_defaults = Some(next.current.clone()),
            Mutation::ClearDefaults => next.personal_defaults = None,
            Mutation::Reset { scope } => next
                .current
                .reset(scope, next.personal_defaults.clone().unwrap_or_default()),
            scoped => scoped
                .preview(&mut next.current)
                .map_err(invalid_settings)?,
        }
        next.current.normalize().map_err(invalid_settings)?;
        if next.current == self.document.current
            && next.personal_defaults == self.document.personal_defaults
        {
            return Ok(self.result(ApplyStatus::Unchanged));
        }
        next.revision = expected
            .checked_add(1)
            .ok_or_else(|| io::Error::other("Settings revision exhausted"))?;
        let primary = staged(&self.root, &next)?;
        // 先持久化上一份有效快照。即使主文件替换失败，读者仍可恢复原值。
        if !self.protect_backup {
            let backup = staged(&self.root, &self.document)?;
            replace(&backup, &self.root.join(BACKUP), true)?;
        }
        replace(&primary, &self.root.join(PRIMARY), true)?;
        self.document = next;
        self.origin = Origin::Primary;
        Ok(self.result(ApplyStatus::Applied))
    }

    fn result(&self, status: ApplyStatus) -> ApplyResult {
        ApplyResult {
            status,
            snapshot: self.snapshot(),
        }
    }

    /// 安全模式强制重置：先原样备份现有主文件，再写入全新默认文档并解除只读保护。
    pub fn force_reset_with_backup(&mut self) -> io::Result<Option<PathBuf>> {
        let backup = force_reset_locked(&self.root)?;
        self.document = Document::default();
        self.origin = Origin::Primary;
        self.protection = None;
        self.protect_backup = false;
        Ok(backup)
    }

    /// 持独占 `settings.lock` 执行强制备份重置，不先运行 `restore()` 以保留损坏主文件原貌。
    pub fn force_reset_with_backup_in(root: &Path) -> io::Result<Option<PathBuf>> {
        fs::create_dir_all(root)?;
        let _writer = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .share_mode(0)
            .open(root.join("settings.lock"))?;
        force_reset_locked(root)
    }

    /// 持独占 `settings.lock` 仅在主文件有效且启用插件时关闭插件开关，不隔离或修改损坏/缺失/只读文件。
    pub fn disable_plugins_in(root: &Path) -> io::Result<()> {
        fs::create_dir_all(root)?;
        let _writer = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .share_mode(0)
            .open(root.join("settings.lock"))?;
        let primary = root.join(PRIMARY);
        let ReadState::Valid(current) = load(&primary)? else {
            return Ok(());
        };
        if !current.current.application.plugins_enabled {
            return Ok(());
        }
        let mut next = (*current).clone();
        next.current.application.plugins_enabled = false;
        next.current.normalize().map_err(invalid_settings)?;
        next.revision = current
            .revision
            .checked_add(1)
            .ok_or_else(|| io::Error::other("Settings revision exhausted"))?;
        let staged_primary = staged(root, &next)?;
        let backup = root.join(BACKUP);
        if !matches!(load(&backup), Ok(ReadState::Protected(_))) {
            let staged_backup = staged(root, &current)?;
            replace(&staged_backup, &backup, true)?;
        }
        replace(&staged_primary, &primary, true)?;
        Ok(())
    }
}

fn force_reset_locked(root: &Path) -> io::Result<Option<PathBuf>> {
    let primary = root.join(PRIMARY);
    let mut backup = archive_safe_backup(root, &primary)?;
    if backup.is_none() {
        backup = archive_safe_backup(root, &root.join(BACKUP))?;
    }
    let default_document = Document::default();
    let staged_primary = staged(root, &default_document)?;
    replace(&staged_primary, &primary, true)?;
    let _ = fs::remove_file(root.join(BACKUP));
    Ok(backup)
}

fn archive_safe_backup(root: &Path, source: &Path) -> io::Result<Option<PathBuf>> {
    if !source.exists() {
        return Ok(None);
    }
    let at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    for index in 0..100 {
        let target = root.join(format!("settings.safe-backup.{at}.{index}.json"));
        match replace(source, &target, false) {
            Ok(()) => return Ok(Some(target)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "Could not reserve safe mode settings backup",
    ))
}

enum ReadState {
    Missing,
    Invalid,
    Legacy,
    Protected(Option<u32>),
    Valid(Box<Document>),
}

fn load(path: &Path) -> io::Result<ReadState> {
    let file = match retry_sharing(|| File::open(path)) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(ReadState::Missing),
        Err(error) => return Err(error),
    };
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Ok(ReadState::Protected(None));
    }
    let Ok(header) = serde_json::from_slice::<Value>(&bytes) else {
        return Ok(ReadState::Invalid);
    };
    let schema = header.get("schema").and_then(Value::as_u64);
    if schema == Some(1) && header.get("format").is_none() && legacy_document(&header) {
        return Ok(ReadState::Legacy);
    }
    if schema != Some(u64::from(SCHEMA))
        || header.get("format").and_then(Value::as_str) != Some("schema1")
    {
        if header.get("schema").is_none() && header.get("format").is_none() {
            return Ok(ReadState::Invalid);
        }
        return Ok(ReadState::Protected(
            schema.and_then(|schema| u32::try_from(schema).ok()),
        ));
    }
    let Ok(mut document) = serde_json::from_slice::<Document>(&bytes) else {
        return Ok(ReadState::Invalid);
    };
    if document.current.normalize().is_err()
        || document
            .personal_defaults
            .as_mut()
            .is_some_and(|settings| settings.normalize().is_err())
    {
        return Ok(ReadState::Invalid);
    }
    Ok(ReadState::Valid(Box::new(document)))
}

fn legacy_document(header: &Value) -> bool {
    let Some(root) = header.as_object() else {
        return false;
    };
    root.keys().all(|key| {
        matches!(
            key.as_str(),
            "schema" | "revision" | "current" | "personal_defaults"
        )
    }) && header["revision"].is_u64()
        && legacy_settings(&header["current"])
        && (header["personal_defaults"].is_null() || legacy_settings(&header["personal_defaults"]))
}

fn legacy_settings(value: &Value) -> bool {
    let Some(root) = value.as_object() else {
        return false;
    };
    root.keys().all(|key| {
        matches!(
            key.as_str(),
            "display"
                | "content"
                | "appearance"
                | "lyrics"
                | "interaction"
                | "media_and_notifications"
                | "application"
        )
    }) && value["display"].as_object().is_some_and(|display| {
        display
            .keys()
            .all(|key| matches!(key.as_str(), "mode" | "placements"))
    }) && value["content"].as_object().is_some_and(|content| {
        content
            .keys()
            .all(|key| matches!(key.as_str(), "islands" | "taskbar" | "quick_launch"))
    }) && matches!(
        value["display"]["mode"].as_str(),
        Some("taskbar" | "floating")
    ) && value["display"]["placements"].is_array()
        && value["content"]["islands"].is_array()
}

fn invalid_settings(reason: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, reason)
}

fn staged(root: &Path, document: &Document) -> io::Result<tempfile::TempPath> {
    let bytes = serde_json::to_vec_pretty(document)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Settings file exceeds 512 KiB",
        ));
    }
    let mut file = tempfile::Builder::new()
        .prefix(".settings-")
        .tempfile_in(root)?;
    file.write_all(&bytes)?;
    file.as_file().sync_all()?;
    Ok(file.into_temp_path())
}

fn quarantine(root: &Path, source: &Path) -> io::Result<()> {
    let at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    for index in 0..100 {
        let target = root.join(format!("settings.corrupt.{at}.{index}.json"));
        match replace(source, &target, false) {
            Ok(()) => return Ok(()),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "Could not reserve corrupt settings archive",
    ))
}

fn win32_io_error(error: windows::core::Error) -> io::Error {
    let raw = error.code().0 as u32;
    if (raw & 0xFFFF_0000) == 0x8007_0000 {
        io::Error::from_raw_os_error((raw & 0xFFFF) as i32)
    } else {
        io::Error::from(error)
    }
}

fn is_transient_sharing_error(error: &io::Error) -> bool {
    matches!(
        error.raw_os_error(),
        Some(ERROR_SHARING_VIOLATION | ERROR_ACCESS_DENIED)
    )
}

fn retry_sharing<T>(op: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    retry_sharing_with(op, std::thread::sleep)
}

fn retry_sharing_with<T>(
    mut op: impl FnMut() -> io::Result<T>,
    mut sleep: impl FnMut(Duration),
) -> io::Result<T> {
    for delay_ms in RETRY_SHARING_BACKOFF_MS {
        match op() {
            Ok(value) => return Ok(value),
            Err(error) if is_transient_sharing_error(&error) => {
                sleep(Duration::from_millis(delay_ms));
            }
            Err(error) => return Err(error),
        }
    }
    op()
}

fn replace(source: &Path, target: &Path, overwrite: bool) -> io::Result<()> {
    let mut flags = MOVEFILE_WRITE_THROUGH;
    if overwrite {
        flags |= MOVEFILE_REPLACE_EXISTING;
    }
    let source = HSTRING::from(source.as_os_str());
    let target = HSTRING::from(target.as_os_str());
    retry_sharing(|| {
        // SAFETY: 两条绝对或目录内路径均指向同一设置目录。HSTRING 在调用期间有效。
        unsafe { MoveFileExW(&source, &target, flags) }.map_err(win32_io_error)
    })
}

#[cfg(test)]
#[test]
fn settings_store_preserves_revision_and_recovers_backup_after_write_failure() {
    use af_contract::settings::{AppearanceSettings, Language, PreferenceChanges, Scope};

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_owned();
    let mut store = Store::open(root.clone()).unwrap();
    assert!(Store::open(root.clone()).is_err());
    assert_eq!(store.snapshot().format, Schema::Schema1);
    assert!(root.join(PRIMARY).is_file());
    let change = |theme: &str, language| Mutation::SetPreferences {
        changes: Box::new(PreferenceChanges {
            appearance: Some(AppearanceSettings {
                theme: theme.into(),
                ..Default::default()
            }),
            language: Some(language),
            ..Default::default()
        }),
    };
    assert_eq!(
        store
            .apply(0, change("  evening  ", Language::Vi),)
            .unwrap()
            .status,
        ApplyStatus::Applied
    );
    assert_eq!(store.snapshot().current.appearance.theme, "evening");
    store.apply(1, Mutation::SaveDefaults).unwrap();
    store.apply(2, change("light", Language::En)).unwrap();
    let reset = store
        .apply(
            3,
            Mutation::Reset {
                scope: Scope::Appearance,
            },
        )
        .unwrap()
        .snapshot;
    assert_eq!(reset.current.appearance.theme, "evening");
    assert_eq!(reset.current.application.language, Language::En);
    assert_eq!(
        store.apply(2, Mutation::ClearDefaults).unwrap().status,
        ApplyStatus::Conflict
    );
    let saved_backup = root.join("previous-backup");
    fs::rename(root.join(BACKUP), &saved_backup).unwrap();
    fs::create_dir(root.join(BACKUP)).unwrap();
    assert!(store.apply(4, Mutation::ClearDefaults).is_err());
    assert_eq!(store.snapshot().revision, 4);
    assert!(store.snapshot().has_personal_defaults);
    fs::remove_dir(root.join(BACKUP)).unwrap();
    fs::rename(saved_backup, root.join(BACKUP)).unwrap();
    drop(store);
    let reopened = Store::open(root.clone()).unwrap();
    assert_eq!(reopened.snapshot().revision, 4);
    drop(reopened);
    fs::write(root.join(PRIMARY), b"corrupt").unwrap();
    let recovered = Store::open(root.clone()).unwrap().snapshot();
    assert_eq!((recovered.revision, recovered.origin), (3, Origin::Backup));
    assert!(fs::read_dir(root).unwrap().any(|entry| {
        entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with("settings.corrupt.")
    }));
}

#[cfg(test)]
const LEGACY: &[u8] = br#"{
    "schema":1,"revision":7,
    "current":{"display":{"mode":"floating","placements":[]},"content":{"islands":[]}},
    "personal_defaults":{"display":{"mode":"floating","placements":[]},"content":{"islands":[]}}
}"#;

#[cfg(test)]
#[test]
fn known_prototype_is_reset_even_with_the_same_numeric_schema() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_owned();
    fs::write(root.join(PRIMARY), LEGACY).unwrap();
    fs::write(root.join(BACKUP), LEGACY).unwrap();
    let mut store = Store::open(root.clone()).unwrap();
    let snapshot = store.snapshot();
    assert!(!snapshot.read_only);
    assert_eq!(
        (snapshot.schema, snapshot.format, snapshot.revision),
        (1, Schema::Schema1, 0)
    );
    assert!(!snapshot.has_personal_defaults && !root.join(BACKUP).exists());
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(root.join(PRIMARY)).unwrap()).unwrap()["format"],
        "schema1"
    );

    use af_contract::settings::Mode;
    let enabled = store
        .apply(
            0,
            Mutation::SetMode {
                mode: Mode::Floating,
                enabled: true,
            },
        )
        .unwrap();
    assert_eq!(enabled.snapshot.current.display.enabled_modes.len(), 3);
    assert_eq!(
        store
            .apply(
                1,
                Mutation::SetMode {
                    mode: Mode::Floating,
                    enabled: true
                }
            )
            .unwrap()
            .status,
        ApplyStatus::Unchanged
    );
}

#[cfg(test)]
#[test]
fn future_unrecognized_and_locked_documents_keep_their_original_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_owned();
    let path = root.join(PRIMARY);
    for (input, source, lock, code) in [
        (
            br#"{"schema":3,"format":"schema3","unknown":[1,2]}"#.as_slice(),
            Some(3),
            false,
            ErrorCode::SettingsReadOnly,
        ),
        (
            br#"{"schema":"schema7","current":{}}"#.as_slice(),
            None,
            false,
            ErrorCode::SettingsReadOnly,
        ),
        (
            br#"{"schema":1,"revision":1,"current":{"display":{"mode":"taskbar","placements":[],"future":true},"content":{"islands":[]}}}"#.as_slice(),
            Some(1),
            false,
            ErrorCode::SettingsReadOnly,
        ),
        (
            br#"{"schema":1,"format":"other","current":{}}"#.as_slice(),
            Some(1),
            false,
            ErrorCode::SettingsReadOnly,
        ),
        (LEGACY, Some(1), true, ErrorCode::SettingsInitialize),
    ] {
        fs::write(&path, input).unwrap();
        let guard = lock.then(|| {
            OpenOptions::new()
                .read(true)
                .share_mode(1)
                .open(&path)
                .unwrap()
        });
        let mut store = Store::open(root.clone()).unwrap();
        let snapshot = store.snapshot();
        assert!(snapshot.read_only);
        assert_eq!(store.read_only_reason(), Some(code));
        assert_eq!(
            (snapshot.source_schema, snapshot.read_only_reason),
            (source, Some(code))
        );
        assert_eq!(
            store.apply(0, Mutation::SaveDefaults).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        drop(guard);
        assert_eq!(fs::read(&path).unwrap(), input);
    }
}

#[cfg(test)]
#[test]
fn replace_maps_win32_hresult_codes_to_standard_error_kinds() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.json");
    let existing = dir.path().join("existing.json");
    fs::write(&source, b"{}").unwrap();
    fs::write(&existing, b"{}").unwrap();

    let exists_err = replace(&source, &existing, false).unwrap_err();
    assert_eq!(exists_err.kind(), io::ErrorKind::AlreadyExists);

    let missing = dir.path().join("missing.json");
    let not_found_err = replace(&missing, &dir.path().join("dest.json"), false).unwrap_err();
    assert_eq!(not_found_err.kind(), io::ErrorKind::NotFound);
}

#[cfg(test)]
#[test]
fn force_reset_archives_backup_when_primary_is_missing() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let bak_bytes = br#"{"schema":1,"format":"schema1","revision":9,"custom":"keep"}"#;
    fs::write(root.join(BACKUP), bak_bytes).unwrap();

    let archived = Store::force_reset_with_backup_in(root)
        .unwrap()
        .expect("backup should be archived when primary is missing");
    assert!(
        archived
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("settings.safe-backup.")
    );
    assert_eq!(fs::read(&archived).unwrap(), bak_bytes);
    assert!(!root.join(BACKUP).exists());
    assert!(root.join(PRIMARY).is_file());
}

#[cfg(test)]
#[test]
fn retry_sharing_recovers_after_transient_errors_and_stops_at_limit() {
    let mut attempts = 0;
    let mut delays = Vec::new();
    let recovered = retry_sharing_with(
        || {
            attempts += 1;
            match attempts {
                1 | 2 => Err(io::Error::from_raw_os_error(ERROR_SHARING_VIOLATION)),
                3 => Err(io::Error::from_raw_os_error(ERROR_ACCESS_DENIED)),
                _ => Ok("ok"),
            }
        },
        |delay| delays.push(delay),
    )
    .unwrap();
    assert_eq!(recovered, "ok");
    assert_eq!(attempts, 4);
    assert_eq!(
        delays,
        vec![
            Duration::from_millis(10),
            Duration::from_millis(20),
            Duration::from_millis(40),
        ]
    );

    let mut failed_attempts = 0;
    let mut failed_delays = Vec::new();
    let err = retry_sharing_with::<()>(
        || {
            failed_attempts += 1;
            Err(io::Error::from_raw_os_error(ERROR_SHARING_VIOLATION))
        },
        |delay| failed_delays.push(delay),
    )
    .unwrap_err();
    assert_eq!(failed_attempts, 5);
    assert_eq!(err.raw_os_error(), Some(ERROR_SHARING_VIOLATION));
    assert_eq!(
        failed_delays,
        vec![
            Duration::from_millis(10),
            Duration::from_millis(20),
            Duration::from_millis(40),
            Duration::from_millis(80),
        ]
    );

    let mut non_transient_attempts = 0;
    let mut non_transient_delays = Vec::new();
    let err = retry_sharing_with::<()>(
        || {
            non_transient_attempts += 1;
            Err(io::Error::new(io::ErrorKind::NotFound, "missing"))
        },
        |delay| non_transient_delays.push(delay),
    )
    .unwrap_err();
    assert_eq!(non_transient_attempts, 1);
    assert!(non_transient_delays.is_empty());
    assert_eq!(err.kind(), io::ErrorKind::NotFound);
}

#[cfg(test)]
#[test]
fn backup_io_error_sets_initialize_protection_instead_of_read_only() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_owned();
    let _lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .share_mode(0)
        .open(root.join(BACKUP))
        .unwrap();

    let store = Store::open(root).unwrap();
    let snapshot = store.snapshot();
    assert!(snapshot.read_only);
    assert_eq!(snapshot.source_schema, None);
    assert_eq!(
        snapshot.read_only_reason,
        Some(ErrorCode::SettingsInitialize)
    );
}
