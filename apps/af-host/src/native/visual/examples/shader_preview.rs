use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, mpsc},
    time::Duration,
};

use af_render::ShaderEffect;

pub(super) const SOURCE: &str = include_str!("refraction.wgsl");

pub(super) struct Update {
    pub device_generation: u64,
    pub edit_generation: u64,
    pub result: Result<ShaderEffect, String>,
}

pub(super) struct Reload {
    stop: mpsc::SyncSender<()>,
    latest: Arc<Mutex<Option<Update>>>,
}

impl Reload {
    pub fn start(device: wgpu::Device, device_generation: u64, file: Option<PathBuf>) -> Self {
        let (stop, stopped) = mpsc::sync_channel(1);
        let latest = Arc::new(Mutex::new(None));
        let updates = Arc::clone(&latest);
        std::thread::spawn(move || {
            let mut previous = None;
            let mut edit_generation = 0;
            let seeded = file.as_deref().map_or(Ok(()), seed);
            loop {
                if !matches!(stopped.try_recv(), Err(mpsc::TryRecvError::Empty)) {
                    break;
                }
                let source = seeded
                    .clone()
                    .and_then(|_| file.as_deref().map_or_else(|| Ok(SOURCE.to_owned()), read));
                if previous.as_ref() != Some(&source) {
                    edit_generation += 1;
                    let result = match &source {
                        Ok(source) => af_render::block_on(ShaderEffect::compile(&device, source)),
                        Err(error) => Err(error.clone()),
                    };
                    let superseded =
                        seeded.is_ok() && file.as_deref().is_some_and(|file| read(file) != source);
                    previous = Some(source);
                    if superseded {
                        continue;
                    }
                    if !matches!(stopped.try_recv(), Err(mpsc::TryRecvError::Empty)) {
                        break;
                    }
                    *updates.lock().unwrap_or_else(|poisoned| {
                        af_diagnostics::warning("AF-HOST-001", "mutex_poisoned_recovered");
                        poisoned.into_inner()
                    }) = Some(Update {
                        device_generation,
                        edit_generation,
                        result,
                    });
                }
                if file.is_none()
                    || !matches!(
                        stopped.recv_timeout(Duration::from_millis(160)),
                        Err(mpsc::RecvTimeoutError::Timeout)
                    )
                {
                    break;
                }
            }
        });
        Self { stop, latest }
    }

    pub fn take(&self) -> Option<Update> {
        let mut guard = match self.latest.try_lock() {
            Ok(guard) => guard,
            Err(std::sync::TryLockError::Poisoned(poisoned)) => {
                af_diagnostics::warning("AF-HOST-001", "mutex_poisoned_recovered");
                poisoned.into_inner()
            }
            Err(std::sync::TryLockError::WouldBlock) => return None,
        };
        guard.take()
    }
}

impl Drop for Reload {
    fn drop(&mut self) {
        let _ = self.stop.try_send(());
    }
}

fn seed(file: &Path) -> Result<(), String> {
    if let Some(dir) = file.parent().filter(|path| !path.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(file)
    {
        Ok(mut file) => file.write_all(SOURCE.as_bytes()).map_err(|e| e.to_string()),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(error.to_string()),
    }
}

pub(super) fn read(path: &Path) -> Result<String, String> {
    const LIMIT: u64 = 256 * 1024;
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|file| file.take(LIMIT + 1).read_to_end(&mut bytes))
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > LIMIT {
        return Err("WGSL exceeds 256 KiB".into());
    }
    String::from_utf8(bytes).map_err(|e| e.to_string())
}
