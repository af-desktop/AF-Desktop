//! 已识别播放器的 Win32 只读句柄和模块快照。

use std::ffi::OsString;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::os::windows::ffi::OsStringExt;
use std::os::windows::io::{AsHandle, AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};

use windows::Win32::Foundation::{ERROR_INVALID_PARAMETER, HANDLE};
use windows::Win32::System::Diagnostics::Debug::ReadProcessMemory;
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, MODULEENTRY32W, Module32FirstW, Module32NextW, TH32CS_SNAPMODULE,
};
use windows::Win32::System::Memory::{MEMORY_BASIC_INFORMATION, VirtualQueryEx};
use windows::Win32::System::Threading::{PROCESS_QUERY_INFORMATION, PROCESS_VM_READ};

use crate::media::independent::ProcessIdentity;
use crate::process_info::{self, session};

const MAX_READ_BYTES: usize = 64 * 1024 * 1024;
const PEB_OFFSET: usize = 0x3C;
const PE_SIGNATURE: u32 = 0x0000_4550;
const COFF_HEADER_SIZE: usize = 20;
const OPTIONAL_HEADER_OFFSET: usize = 4 + COFF_HEADER_SIZE;
const TIME_DATE_STAMP_OFFSET: usize = 8;
const SIZE_OF_IMAGE_OFFSET: usize = 56;
const PE_HEADER_BYTES: usize = OPTIONAL_HEADER_OFFSET + SIZE_OF_IMAGE_OFFSET + 4;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct PeBuildFingerprint {
    pub time_date_stamp: u32,
    pub size_of_image: u32,
}

impl PeBuildFingerprint {
    /// 从外部进程模块基址读取 PE 构建指纹（时间戳与映像大小）。
    pub(crate) fn from_process(reader: &ProcessReader, module_base: usize) -> Option<Self> {
        let dos = reader.array::<64>(module_base)?;
        let pe_offset = parse_pe_offset(&dos)?;
        let pe = reader.array::<PE_HEADER_BYTES>(module_base.checked_add(pe_offset)?)?;
        parse_pe_header(&pe)
    }

    /// 从磁盘 PE 文件读取构建指纹，用于校验已加载模块与安装文件是否为同一次构建。
    pub(crate) fn from_file(path: &Path) -> Option<Self> {
        let mut file = File::open(path).ok()?;
        let mut dos = [0_u8; 64];
        file.read_exact(&mut dos).ok()?;
        let pe_offset = parse_pe_offset(&dos)?;
        file.seek(SeekFrom::Start(pe_offset as u64)).ok()?;
        let mut pe = [0_u8; PE_HEADER_BYTES];
        file.read_exact(&mut pe).ok()?;
        parse_pe_header(&pe)
    }
}

fn parse_pe_offset(dos: &[u8; 64]) -> Option<usize> {
    if !dos.starts_with(b"MZ") {
        return None;
    }
    let offset = i32::from_le_bytes(dos[PEB_OFFSET..PEB_OFFSET + 4].try_into().ok()?);
    (offset > 0 && offset <= 0x10_000).then_some(offset as usize)
}

fn parse_pe_header(pe: &[u8; PE_HEADER_BYTES]) -> Option<PeBuildFingerprint> {
    let signature = u32::from_le_bytes(pe[0..4].try_into().ok()?);
    if signature != PE_SIGNATURE {
        return None;
    }
    let time_date_stamp = u32::from_le_bytes(
        pe[TIME_DATE_STAMP_OFFSET..TIME_DATE_STAMP_OFFSET + 4]
            .try_into()
            .ok()?,
    );
    let size_of_image_at = OPTIONAL_HEADER_OFFSET + SIZE_OF_IMAGE_OFFSET;
    let size_of_image =
        u32::from_le_bytes(pe[size_of_image_at..size_of_image_at + 4].try_into().ok()?);
    Some(PeBuildFingerprint {
        time_date_stamp,
        size_of_image,
    })
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct MemoryRegion {
    pub base: usize,
    pub size: usize,
    pub state: u32,
    pub protect: u32,
    pub region_type: u32,
}

pub(crate) struct ProcessReader {
    handle: OwnedHandle,
    pub identity: ProcessIdentity,
}

pub(crate) struct Module {
    pub name: String,
    pub path: PathBuf,
    pub base: usize,
    pub len: usize,
}

impl Module {
    pub fn address(&self, offset: usize, len: usize) -> Option<usize> {
        if offset.checked_add(len)? > self.len {
            return None;
        }
        self.base.checked_add(offset)
    }

    pub fn contains(&self, address: usize) -> bool {
        address
            .checked_sub(self.base)
            .is_some_and(|offset| offset < self.len)
    }
}

impl ProcessReader {
    pub fn open(pid: u32, names: &[&str]) -> io::Result<Self> {
        // VirtualQueryEx 需要 PROCESS_QUERY_INFORMATION，仅申请 LIMITED 会导致范围扫描静默返回空。
        let handle = process_info::open(pid, PROCESS_VM_READ | PROCESS_QUERY_INFORMATION)?;
        let path = process_info::image(handle.as_handle())?;
        if !matches_image_name(&path, names) {
            return Err(io::Error::other("Unexpected player process image"));
        }
        let created_at_100ns = process_info::created_at_100ns(handle.as_handle())?;
        Ok(Self {
            handle,
            identity: ProcessIdentity {
                pid,
                created_at_100ns,
            },
        })
    }

    pub fn is_active(&self) -> bool {
        process_info::is_active(self.handle.as_handle())
    }

    /// 复核当前句柄是否仍对应预期映像且进程尚未退出，防止复用失效句柄。
    #[cfg(test)]
    pub fn is_expected_image(&self, names: &[&str]) -> bool {
        self.is_active()
            && process_info::image(self.handle.as_handle())
                .is_ok_and(|path| matches_image_name(&path, names))
    }

    pub fn virtual_query(&self, address: usize) -> Option<MemoryRegion> {
        let mut info = MEMORY_BASIC_INFORMATION::default();
        // SAFETY: 句柄持有 PROCESS_QUERY_INFORMATION，输出结构体尺寸与缓冲区均有效。
        let written = unsafe {
            VirtualQueryEx(
                HANDLE(self.handle.as_raw_handle()),
                Some(address as *const _),
                &mut info,
                size_of::<MEMORY_BASIC_INFORMATION>(),
            )
        };
        if written == 0 || info.RegionSize == 0 {
            return None;
        }
        Some(MemoryRegion {
            base: info.BaseAddress as usize,
            size: info.RegionSize,
            state: info.State.0,
            protect: info.Protect.0,
            region_type: info.Type.0,
        })
    }

    pub fn modules(&self) -> Option<Vec<Module>> {
        // SAFETY: 仅枚举已识别进程的模块。成功句柄交给 OwnedHandle。
        let snapshot =
            unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPMODULE, self.identity.pid) }.ok()?;
        let snapshot = unsafe { OwnedHandle::from_raw_handle(snapshot.0) };
        let raw = HANDLE(snapshot.as_raw_handle());
        let mut row = MODULEENTRY32W {
            dwSize: size_of::<MODULEENTRY32W>() as u32,
            ..MODULEENTRY32W::default()
        };
        // SAFETY: 输出结构体初始化了 dwSize，快照有效。
        unsafe { Module32FirstW(raw, &mut row) }.ok()?;
        let mut result = Vec::new();
        loop {
            result.push(Module {
                name: String::from_utf16_lossy(wide_text(&row.szModule)),
                path: PathBuf::from(OsString::from_wide(wide_text(&row.szExePath))),
                base: row.modBaseAddr as usize,
                len: row.modBaseSize as usize,
            });
            // SAFETY: 复用仍有效的快照及输出结构体。
            if unsafe { Module32NextW(raw, &mut row) }.is_err() {
                return Some(result);
            }
        }
    }

    pub fn array<const N: usize>(&self, address: usize) -> Option<[u8; N]> {
        let mut bytes = [0; N];
        self.read_into(address, &mut bytes)?;
        Some(bytes)
    }

    pub fn bytes(&self, address: usize, len: usize) -> Option<Vec<u8>> {
        if len == 0 || len > MAX_READ_BYTES {
            return None;
        }
        let mut bytes = vec![0; len];
        self.read_into(address, &mut bytes)?;
        Some(bytes)
    }

    pub(crate) fn read_into(&self, address: usize, buffer: &mut [u8]) -> Option<()> {
        if address == 0 || address.checked_add(buffer.len()).is_none() {
            return None;
        }
        let mut count = 0;
        // SAFETY: 远程地址仅交给系统 API，目标缓冲区和计数输出在调用期间有效。
        unsafe {
            ReadProcessMemory(
                HANDLE(self.handle.as_raw_handle()),
                address as *const _,
                buffer.as_mut_ptr().cast(),
                buffer.len(),
                Some(&mut count),
            )
        }
        .ok()?;
        (count == buffer.len()).then_some(())
    }
}

pub(crate) struct CandidateDiscovery {
    pub candidates: Vec<ProcessReader>,
    pub unreadable_pid: Option<u32>,
}

/// 查找当前会话内的同名候选进程并校验映像，同时记录无法检查映像的进程 PID 以区分缺席与故障。
pub(crate) fn discover_candidates(names: &[&str], maximum: usize) -> Option<CandidateDiscovery> {
    let pids = process_ids(names)?;
    let mut candidates = Vec::new();
    let mut unreadable_pid = None;
    for pid in pids.into_iter().take(maximum) {
        match ProcessReader::open(pid, names) {
            Ok(reader) => candidates.push(reader),
            Err(error) => {
                // 进程在枚举后恰好退出时返回 ERROR_INVALID_PARAMETER；其余系统错误视为映像不可验证。
                if error
                    .raw_os_error()
                    .is_some_and(|code| code != ERROR_INVALID_PARAMETER.0 as i32)
                {
                    unreadable_pid.get_or_insert(pid);
                }
            }
        }
    }
    Some(CandidateDiscovery {
        candidates,
        unreadable_pid,
    })
}

fn matches_image_name(path: &std::ffi::OsStr, names: &[&str]) -> bool {
    Path::new(path)
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| {
            names
                .iter()
                .any(|expected| name.eq_ignore_ascii_case(expected))
        })
}

pub(crate) fn process_ids(names: &[&str]) -> Option<Vec<u32>> {
    let current_session = session(std::process::id())?;
    Some(
        process_info::process_ids_matching(names)
            .ok()?
            .into_iter()
            .filter_map(|row| (session(row.pid) == Some(current_session)).then_some(row.pid))
            .collect(),
    )
}

fn wide_text(text: &[u16]) -> &[u16] {
    &text[..text
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(text.len())]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_current_exe_pe_fingerprint_from_file_and_process_and_queries_memory() {
        let exe = std::env::current_exe().unwrap();
        let file_fp = PeBuildFingerprint::from_file(&exe).unwrap();
        assert_ne!(file_fp.size_of_image, 0);

        let name = exe.file_name().unwrap().to_str().unwrap();
        let reader = ProcessReader::open(std::process::id(), &[name]).unwrap();
        assert!(reader.is_expected_image(&[name]));

        let modules = reader.modules().unwrap();
        let self_module = modules
            .iter()
            .find(|module| module.name.eq_ignore_ascii_case(name))
            .unwrap();
        let mem_fp = PeBuildFingerprint::from_process(&reader, self_module.base).unwrap();
        assert_eq!(mem_fp, file_fp);

        // 验证 PROCESS_QUERY_INFORMATION 允许 VirtualQueryEx 返回当前进程已提交内存区域。
        let stack_probe = 0_u64;
        let region = reader
            .virtual_query((&raw const stack_probe) as usize)
            .unwrap();
        assert!(region.size > 0);
    }

    #[test]
    fn rejects_invalid_or_out_of_bounds_pe_headers() {
        let mut dos = [0_u8; 64];
        assert!(parse_pe_offset(&dos).is_none());
        dos[0..2].copy_from_slice(b"MZ");
        dos[PEB_OFFSET..PEB_OFFSET + 4].copy_from_slice(&0_i32.to_le_bytes());
        assert!(parse_pe_offset(&dos).is_none());
        dos[PEB_OFFSET..PEB_OFFSET + 4].copy_from_slice(&0x20_000_i32.to_le_bytes());
        assert!(parse_pe_offset(&dos).is_none());
        dos[PEB_OFFSET..PEB_OFFSET + 4].copy_from_slice(&0x80_i32.to_le_bytes());
        assert_eq!(parse_pe_offset(&dos), Some(0x80));

        let mut pe = [0_u8; PE_HEADER_BYTES];
        assert!(parse_pe_header(&pe).is_none());
        pe[0..4].copy_from_slice(&PE_SIGNATURE.to_le_bytes());
        pe[TIME_DATE_STAMP_OFFSET..TIME_DATE_STAMP_OFFSET + 4]
            .copy_from_slice(&0x1234_5678_u32.to_le_bytes());
        let size_at = OPTIONAL_HEADER_OFFSET + SIZE_OF_IMAGE_OFFSET;
        pe[size_at..size_at + 4].copy_from_slice(&4096_u32.to_le_bytes());
        assert_eq!(
            parse_pe_header(&pe),
            Some(PeBuildFingerprint {
                time_date_stamp: 0x1234_5678,
                size_of_image: 4096,
            })
        );
    }
}
