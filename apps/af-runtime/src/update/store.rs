//! 更新目录独占待安装记录，文件名由规范版本和摘要生成。

use std::ffi::OsStr;
use std::fmt::Write as _;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use af_contract::update::{ReadyPackage, Version};
use tempfile::{NamedTempFile, TempPath};
use windows::Win32::Security::Cryptography::{
    BCRYPT_HASH_HANDLE, BCRYPT_SHA256_ALG_HANDLE, BCryptCreateHash, BCryptDestroyHash,
    BCryptFinishHash, BCryptHashData,
};
use windows::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
};

use super::valid_sha256;

pub(super) const MAX_PACKAGE_BYTES: u64 = 512 * 1024 * 1024;
const MAX_RECORD_BYTES: u64 = 4_096;
const PENDING: &str = "pending.json";
const INSTALLER_PREFIX: &str = af_contract::identity::INSTALLER_PREFIX;

#[derive(Clone)]
pub(super) struct Store(PathBuf);

pub(super) struct Lease {
    pub path: PathBuf,
    _file: File,
}

impl Store {
    pub fn new(root: &Path) -> Self {
        Self(root.join("updates"))
    }

    pub fn stage(&self) -> io::Result<NamedTempFile> {
        fs::create_dir_all(&self.0)?;
        tempfile::Builder::new()
            .prefix("package-")
            .suffix(".part")
            .tempfile_in(&self.0)
    }

    pub fn publish(
        &self,
        staged: TempPath,
        package: &ReadyPackage,
        current: Version,
        cancelled: &AtomicBool,
    ) -> io::Result<()> {
        let name = checked_filename(package, current)?;
        drop(verify_file(&staged, &package.sha256, cancelled)?);
        let mut pending = NamedTempFile::new_in(&self.0)?;
        serde_json::to_writer(&mut pending, package).map_err(io::Error::other)?;
        pending.flush()?;
        pending.as_file().sync_all()?;
        check_cancel(cancelled)?;
        staged
            .persist(self.0.join(&name))
            .map_err(|error| error.error)?;
        pending
            .persist(self.0.join(PENDING))
            .map_err(|error| error.error)?;
        // 就绪记录已经提交。旧包占用或取消清理时，留到下次恢复重试。
        let _ = self.prune_installers(Some(OsStr::new(&name)), cancelled);
        Ok(())
    }

    pub fn recover(
        &self,
        current: Version,
        cancelled: &AtomicBool,
    ) -> io::Result<Option<ReadyPackage>> {
        if let Ok(entries) = fs::read_dir(&self.0) {
            for entry in entries.flatten() {
                check_cancel(cancelled)?;
                let name = entry.file_name();
                if name
                    .to_str()
                    .is_some_and(|name| name.starts_with("package-") && name.ends_with(".part"))
                    && entry.file_type().is_ok_and(|kind| kind.is_file())
                {
                    let _ = fs::remove_file(entry.path());
                }
            }
        }
        let Some(package) = self.read_record()? else {
            self.prune_installers(None, cancelled)?;
            return Ok(None);
        };
        let version = package.version.parse::<Version>().map_err(invalid)?;
        if version <= current {
            let _ = self.clear(&package);
            self.prune_installers(None, cancelled)?;
            return Ok(None);
        }
        let lease = self.verify(&package, current, cancelled)?;
        self.prune_installers(lease.path.file_name(), cancelled)?;
        Ok(Some(package))
    }

    fn prune_installers(&self, keep: Option<&OsStr>, cancelled: &AtomicBool) -> io::Result<()> {
        if let Ok(entries) = fs::read_dir(&self.0) {
            for entry in entries.flatten() {
                check_cancel(cancelled)?;
                let name = entry.file_name();
                if !keep.is_some_and(|keep| name.eq_ignore_ascii_case(keep))
                    && name.to_str().is_some_and(is_installer_name)
                    && entry.file_type().is_ok_and(|kind| kind.is_file())
                {
                    let _ = fs::remove_file(entry.path());
                }
            }
        }
        Ok(())
    }

    pub fn verify(
        &self,
        expected: &ReadyPackage,
        current: Version,
        cancelled: &AtomicBool,
    ) -> io::Result<Lease> {
        let name = checked_filename(expected, current)?;
        self.ensure_ready(expected)?;
        let directory = self.0.canonicalize()?;
        let path = std::path::absolute(self.0.join(&name))?;
        let file = verify_file(&path, &expected.sha256, cancelled)?;
        if path.canonicalize()? != directory.join(name) {
            return Err(invalid("Update package path changed"));
        }
        Ok(Lease { path, _file: file })
    }

    pub fn ensure_ready(&self, expected: &ReadyPackage) -> io::Result<()> {
        if self.read_record()?.as_ref() != Some(expected) {
            return Err(invalid("Update pending record changed"));
        }
        Ok(())
    }

    pub fn clear(&self, expected: &ReadyPackage) -> io::Result<()> {
        if self.read_record()?.as_ref() == Some(expected) {
            fs::remove_file(self.0.join(PENDING))?;
        }
        Ok(())
    }

    fn read_record(&self) -> io::Result<Option<ReadyPackage>> {
        let file = match File::open(self.0.join(PENDING)) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        let mut bytes = Vec::new();
        file.take(MAX_RECORD_BYTES + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_RECORD_BYTES {
            return Err(invalid("Update record exceeds size limit"));
        }
        serde_json::from_slice(&bytes).map(Some).map_err(invalid)
    }
}

fn checked_filename(package: &ReadyPackage, current: Version) -> io::Result<String> {
    let version = package.version.parse::<Version>().map_err(invalid)?;
    if version <= current || !canonical_package(version, &package.version, &package.sha256) {
        return Err(invalid("Invalid update package identity"));
    }
    Ok(format!(
        "{INSTALLER_PREFIX}{version}-{}.exe",
        package.sha256
    ))
}

fn is_installer_name(name: &str) -> bool {
    let Some((version, digest)) = name
        .strip_prefix(INSTALLER_PREFIX)
        .and_then(|name| name.strip_suffix(".exe"))
        .and_then(|name| name.rsplit_once('-'))
    else {
        return false;
    };
    version
        .parse::<Version>()
        .is_ok_and(|parsed| canonical_package(parsed, version, digest))
}

fn canonical_package(version: Version, version_text: &str, digest: &str) -> bool {
    version.to_string() == version_text
        && valid_sha256(digest)
        && !digest.bytes().any(|byte| byte.is_ascii_uppercase())
}

fn verify_file(path: &Path, expected: &str, cancelled: &AtomicBool) -> io::Result<File> {
    check_cancel(cancelled)?;
    let mut file = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ.0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file()
        || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0
        || !(1..=MAX_PACKAGE_BYTES).contains(&metadata.len())
    {
        return Err(invalid("Invalid update package file"));
    }
    let sha256 = sha256(&mut file, cancelled)?;
    if sha256 != expected {
        return Err(invalid("Update package SHA-256 mismatch"));
    }
    Ok(file)
}

fn sha256(reader: &mut File, cancelled: &AtomicBool) -> io::Result<String> {
    struct Hash(BCRYPT_HASH_HANDLE);
    impl Drop for Hash {
        fn drop(&mut self) {
            // SAFETY: 仅释放成功创建且由本守卫持有的哈希对象。
            let _ = unsafe { BCryptDestroyHash(self.0) };
        }
    }
    let mut raw = BCRYPT_HASH_HANDLE::default();
    // SAFETY: CNG 为固定 SHA-256 算法分配哈希对象，输出句柄指向有效局部变量。
    unsafe { BCryptCreateHash(BCRYPT_SHA256_ALG_HANDLE, &mut raw, None, None, 0).ok()? };
    let hash = Hash(raw);
    let mut buffer = vec![0; 64 * 1024];
    loop {
        check_cancel(cancelled)?;
        let count = reader.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        // SAFETY: 哈希句柄仍有效，输入切片只包含本次读取的字节。
        unsafe { BCryptHashData(hash.0, &buffer[..count], 0).ok()? };
    }
    let mut output = [0; 32];
    // SAFETY: SHA-256 输出区恰好为 32 字节，哈希句柄在调用期间有效。
    unsafe { BCryptFinishHash(hash.0, &mut output, 0).ok()? };
    let mut hex = String::with_capacity(64);
    for byte in output {
        write!(hex, "{byte:02x}").expect("writing to String is infallible");
    }
    Ok(hex)
}

pub(super) fn check_cancel(cancelled: &AtomicBool) -> io::Result<()> {
    if cancelled.load(Ordering::Acquire) {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "Update cancelled",
        ));
    }
    Ok(())
}

fn invalid(error: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error)
}

#[cfg(test)]
#[test]
fn ready_package_recovers_and_rejects_replacement_and_cancellation() {
    let root = tempfile::tempdir().unwrap();
    let store = Store::new(root.path());
    let current = "0.1.0".parse().unwrap();
    let cancelled = AtomicBool::new(false);
    let package = ReadyPackage {
        version: "0.2.0".into(),
        sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad".into(),
    };
    let mut stage = store.stage().unwrap();
    stage.write_all(b"abc").unwrap();
    stage.as_file().sync_all().unwrap();
    store
        .publish(stage.into_temp_path(), &package, current, &cancelled)
        .unwrap();
    let leftover = store.0.join("package-leftover.part");
    fs::write(&leftover, b"incomplete").unwrap();
    assert_eq!(
        store.recover(current, &cancelled).unwrap(),
        Some(package.clone())
    );
    assert!(!leftover.exists());
    let lease = store.verify(&package, current, &cancelled).unwrap();
    assert!(fs::write(&lease.path, b"changed").is_err());
    let path = lease.path.clone();
    drop(lease);
    cancelled.store(true, Ordering::Release);
    assert_eq!(
        store
            .verify(&package, current, &cancelled)
            .err()
            .unwrap()
            .kind(),
        io::ErrorKind::Interrupted
    );
    cancelled.store(false, Ordering::Release);
    fs::write(path, b"changed").unwrap();
    assert_eq!(
        store.recover(current, &cancelled).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
    store.clear(&package).unwrap();
    assert_eq!(store.recover(current, &cancelled).unwrap(), None);
}

#[cfg(test)]
#[test]
fn prunes_only_obsolete_installers_after_a_ready_record_commits() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::new(directory.path());
    let current = "0.1.0".parse().unwrap();
    let cancelled = AtomicBool::new(false);
    let first = ReadyPackage {
        version: "0.2.0".into(),
        sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad".into(),
    };
    let second = ReadyPackage {
        version: "0.3.0".into(),
        ..first.clone()
    };
    let publish = |package| {
        let mut stage = store.stage().unwrap();
        stage.write_all(b"abc").unwrap();
        store.publish(stage.into_temp_path(), package, current, &cancelled)
    };
    publish(&first).unwrap();
    let first_path = store.0.join(checked_filename(&first, current).unwrap());
    let second_path = store.0.join(checked_filename(&second, current).unwrap());
    let unrelated = store.0.join(format!("{INSTALLER_PREFIX}backup.exe"));
    fs::write(&unrelated, b"keep").unwrap();
    let record = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ.0)
        .open(store.0.join(PENDING))
        .unwrap();
    assert!(publish(&second).is_err());
    assert!(first_path.is_file() && second_path.is_file());
    drop(record);

    assert_eq!(
        store.recover(current, &cancelled).unwrap().as_ref(),
        Some(&first)
    );
    assert!(first_path.is_file() && !second_path.exists());
    publish(&second).unwrap();
    assert!(!first_path.exists() && second_path.is_file());
    assert_eq!(fs::read(unrelated).unwrap(), b"keep");
}
