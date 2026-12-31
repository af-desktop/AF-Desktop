//! 当前用户的启动登记由 Windows 注册表持有。

use std::io;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use af_contract::StartupState;
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, WIN32_ERROR};
use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_BINARY, REG_ROUTINE_FLAGS, REG_SZ, REG_VALUE_TYPE, RRF_RT_REG_BINARY,
    RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW,
};
use windows::core::{HSTRING, PCWSTR, w};

const MAX_COMMAND_UNITS: usize = 260;

fn value_name() -> HSTRING {
    HSTRING::from(af_contract::identity::STARTUP_VALUE_NAME)
}

#[derive(Clone, Copy)]
struct Registry {
    run: PCWSTR,
    approved: PCWSTR,
}

const USER: Registry = Registry {
    run: w!(r"Software\Microsoft\Windows\CurrentVersion\Run"),
    approved: w!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run"),
};

pub(crate) fn status() -> io::Result<StartupState> {
    USER.status(&command()?)
}

pub(crate) fn set(enabled: bool) -> io::Result<StartupState> {
    USER.set(&command()?, enabled)
}

fn command() -> io::Result<Vec<u8>> {
    let path = std::env::current_exe()?;
    command_for_exe(&path)
}

fn command_for_exe(path: &Path) -> io::Result<Vec<u8>> {
    let suffix = if af_contract::identity::is_unified_executable(path) {
        "\""
    } else {
        "\" serve"
    };
    let command: Vec<u8> = "\""
        .encode_utf16()
        .chain(path.as_os_str().encode_wide())
        .chain(suffix.encode_utf16())
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect();
    if command.len() > (MAX_COMMAND_UNITS + 1) * 2 {
        return Err(io::Error::other(
            "Startup command exceeds Windows Run length limit",
        ));
    }
    Ok(command)
}

impl Registry {
    fn status(self, command: &[u8]) -> io::Result<StartupState> {
        let mut buffer = [0; (MAX_COMMAND_UNITS + 1) * 2];
        Ok(match read(self.run, RRF_RT_REG_SZ, &mut buffer)? {
            None => StartupState::Disabled,
            Some(current) if current != command => StartupState::DifferentCommand,
            Some(_) if self.blocked()?.is_some() => StartupState::Blocked,
            Some(_) => StartupState::Enabled,
        })
    }

    fn set(self, command: &[u8], enabled: bool) -> io::Result<StartupState> {
        if enabled {
            let blocked = self.blocked()?;
            write(self.run, REG_SZ, command)?;
            if let Some(restored) = blocked {
                write(self.approved, REG_BINARY, &restored)?;
            }
        } else {
            let value = value_name();
            // SAFETY: 使用当前用户预定义键及有效的 NUL 结尾键名和值名。
            let code =
                unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, self.run, PCWSTR(value.as_ptr())) };
            if !missing(code) {
                check(code)?;
            }
        }
        self.status(command)
    }

    fn blocked(self) -> io::Result<Option<[u8; 12]>> {
        let mut bytes = [0; 12];
        let Some(approval) = read(self.approved, RRF_RT_REG_BINARY, &mut bytes)? else {
            return Ok(None);
        };
        classify_approval(approval)
            .map_err(|()| io::Error::other("Unknown Windows startup approval format"))
    }
}

fn classify_approval(bytes: &[u8]) -> Result<Option<[u8; 12]>, ()> {
    match bytes {
        [0 | 2 | 6, 0, 0, 0, _, _, _, _, _, _, _, _] => Ok(None),
        [code @ (1 | 3 | 7), 0, 0, 0, _, _, _, _, _, _, _, _] => {
            let mut restored = [0; 12];
            restored[0] = code - 1;
            Ok(Some(restored))
        }
        _ => Err(()),
    }
}

fn missing(code: WIN32_ERROR) -> bool {
    matches!(code, ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND)
}

fn check(code: WIN32_ERROR) -> io::Result<()> {
    if code.0 == 0 {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(code.0 as i32))
    }
}

fn read(key: PCWSTR, flags: REG_ROUTINE_FLAGS, buffer: &mut [u8]) -> io::Result<Option<&[u8]>> {
    let mut bytes = buffer.len() as u32;
    let value = value_name();
    // SAFETY: 键名和值名在调用期间有效，缓冲区与传入大小一致。
    let code = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key,
            PCWSTR(value.as_ptr()),
            flags,
            None,
            Some(buffer.as_mut_ptr().cast()),
            Some(&mut bytes),
        )
    };
    if missing(code) {
        return Ok(None);
    }
    check(code)?;
    Ok(Some(&buffer[..bytes as usize]))
}

fn write(key: PCWSTR, kind: REG_VALUE_TYPE, bytes: &[u8]) -> io::Result<()> {
    let value = value_name();
    // SAFETY: 键名和值名在调用期间有效，数据切片长度与声明的字节数一致。
    check(unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            key,
            PCWSTR(value.as_ptr()),
            kind.0,
            Some(bytes.as_ptr().cast()),
            bytes.len() as u32,
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Com::CoCreateGuid;
    use windows::Win32::System::Registry::RegDeleteTreeW;
    use windows::core::HSTRING;

    #[test]
    fn command_for_exe_omits_serve_for_unified_executable_and_keeps_it_for_standalone_runtime() {
        fn decode_utf16_nul(bytes: &[u8]) -> String {
            assert_eq!(bytes.len() % 2, 0);
            let units: Vec<u16> = bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|pair| u16::from_le_bytes(*pair))
                .collect();
            assert_eq!(units.last(), Some(&0));
            String::from_utf16(&units[..units.len() - 1]).unwrap()
        }

        let unified =
            command_for_exe(Path::new(r"C:\Program Files\AF-Desktop\AF-Desktop.exe")).unwrap();
        assert_eq!(
            decode_utf16_nul(&unified),
            r#""C:\Program Files\AF-Desktop\AF-Desktop.exe""#
        );

        let unified_lower = command_for_exe(Path::new(r"D:\Tools\af-desktop.exe")).unwrap();
        assert_eq!(
            decode_utf16_nul(&unified_lower),
            r#""D:\Tools\af-desktop.exe""#
        );

        let standalone = command_for_exe(Path::new(r"C:\Dev\target\debug\af-runtime.exe")).unwrap();
        assert_eq!(
            decode_utf16_nul(&standalone),
            r#""C:\Dev\target\debug\af-runtime.exe" serve"#
        );
    }

    #[test]
    fn classifies_startup_approval_bytes() {
        for code in [0x00, 0x02, 0x06] {
            let bytes = [code, 0, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8];
            assert_eq!(classify_approval(&bytes), Ok(None));
        }
        for code in [0x01, 0x03, 0x07] {
            let bytes = [code, 0, 0, 0, 9, 8, 7, 6, 5, 4, 3, 2];
            let mut expected = [0; 12];
            expected[0] = code - 1;
            assert_eq!(classify_approval(&bytes), Ok(Some(expected)));
        }
        for invalid_code in [0x04, 0x05, 0x08, 0xFF] {
            let bytes = [invalid_code, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
            assert_eq!(classify_approval(&bytes), Err(()));
        }
        assert_eq!(classify_approval(&[]), Err(()));
        assert_eq!(classify_approval(&[2, 0, 0, 0]), Err(()));
        assert_eq!(classify_approval(&[2; 11]), Err(()));
        assert_eq!(
            classify_approval(&[2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]),
            Err(())
        );
        for index in 1..4 {
            let mut bytes = [2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
            bytes[index] = 1;
            assert_eq!(classify_approval(&bytes), Err(()));
        }
    }

    #[test]
    #[ignore = "uses an isolated key in the current Windows user registry"]
    fn startup_registry_roundtrip() {
        // SAFETY: GUID 由 API 按值返回。
        let root = HSTRING::from(format!(
            "Software\\{}-Test-{:?}",
            af_contract::identity::PRODUCT_NAME,
            unsafe { CoCreateGuid().unwrap() }
        ));
        struct Cleanup(HSTRING);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                // SAFETY: 只删除本用例刚创建的 GUID 键。
                let _ = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, &self.0) };
            }
        }
        let _cleanup = Cleanup(root.clone());
        let approved = HSTRING::from(format!("{root}\\Approved"));
        let registry = Registry {
            run: PCWSTR(root.as_ptr()),
            approved: PCWSTR(approved.as_ptr()),
        };
        let command = command().unwrap();
        assert_eq!(registry.status(&command).unwrap(), StartupState::Disabled);
        assert_eq!(registry.set(&command, true).unwrap(), StartupState::Enabled);
        assert_eq!(
            registry.status(b"another command").unwrap(),
            StartupState::DifferentCommand
        );
        let mut disabled = [1; 12];
        disabled[..4].copy_from_slice(&[7, 0, 0, 0]);
        write(registry.approved, REG_BINARY, &disabled).unwrap();
        assert_eq!(registry.status(&command).unwrap(), StartupState::Blocked);
        assert_eq!(
            registry.set(&command, false).unwrap(),
            StartupState::Disabled
        );
        assert_eq!(registry.blocked().unwrap().unwrap()[0], 6);
        assert_eq!(registry.set(&command, true).unwrap(), StartupState::Enabled);
        write(registry.approved, REG_BINARY, &[255; 12]).unwrap();
        assert!(registry.status(&command).is_err());
        assert!(registry.set(&command, true).is_err());
        assert_eq!(
            registry.set(&command, false).unwrap(),
            StartupState::Disabled
        );
    }
}
