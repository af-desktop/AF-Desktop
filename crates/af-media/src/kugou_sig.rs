//! 酷狗音乐 x64 PE32+ 模块内存布局签名解析（纯字节离线分析）。

/// 播放器对象中指向当前歌曲对象的字段偏移。
pub const SONG_POINTER_OFFSET: usize = 0x30;
/// 歌曲对象中指向标题字符串指针的字段偏移。
pub const CAPTION_POINTER_OFFSET: usize = 0xF8;
/// 歌曲对象中总时长字段偏移。
pub const DURATION_OFFSET: usize = 0x118;
/// 歌曲对象中当前播放进度字段偏移。
pub const POSITION_OFFSET: usize = 0x120;
/// 歌曲对象中 MixSongId 字段偏移。
pub const MIX_SONG_ID_OFFSET: usize = 0x128;

const DOS_MAGIC: u16 = 0x5A4D;
const PE_SIGNATURE: [u8; 4] = *b"PE\0\0";
const IMAGE_FILE_MACHINE_AMD64: u16 = 0x8664;
const PE32_PLUS_MAGIC: u16 = 0x020B;
const COFF_HEADER_SIZE: usize = 20;
const SECTION_HEADER_SIZE: usize = 40;

const MEM_EXECUTE: u32 = 0x2000_0000;
const MEM_READ: u32 = 0x4000_0000;
const MEM_WRITE: u32 = 0x8000_0000;

const SONG_CTOR_SCAN_WINDOW: usize = 80;
const POINTER_SIZE: usize = 8;

const SINGLETON_PREFIX: [u8; 3] = [0x48, 0x8B, 0x05];

const SINGLETON: &[i16] = &[
    0x48, 0x8B, 0x05, -1, -1, -1, -1, 0xBB, 0x01, 0x00, 0x00, 0x00, 0x48, 0x3B, 0xC3, 0x77, -1,
    0x33, 0xC0, 0xF0, 0x48, 0x0F, 0xB1, 0x1D, -1, -1, -1, -1, 0x75, -1, 0x8D, 0x4B, 0x47, 0xE8, -1,
    -1, -1, -1, 0x48, 0x89, 0x44, 0x24, 0x30, 0x48, 0x85, 0xC0, 0x74, 0x0D, 0x48, 0x8B, 0xC8, 0xE8,
    -1, -1, -1, -1, 0x48, 0x8B, 0xD8, 0xEB, 0x02, 0x33, 0xDB, 0xE8, -1, -1, -1, -1, 0x48, 0x8B,
    0xD3, 0x48, 0x8B, 0xC8, 0xE8, -1, -1, -1, -1, 0x48, 0x89, 0x1D, -1, -1, -1, -1,
];

const ROOT_CONSTRUCTOR: &[i16] = &[
    0x48, 0x89, 0x5C, 0x24, 0x18, 0x48, 0x89, 0x4C, 0x24, 0x08, 0x57, 0x48, 0x83, 0xEC, 0x20, 0x48,
    0x8B, 0xF9, 0x48, 0x8D, 0x15, -1, -1, -1, -1, 0xE8, -1, -1, -1, -1, 0x90, 0x48, 0x8D, 0x05, -1,
    -1, -1, -1, 0x48, 0x89, 0x07, 0x48, 0x8D, 0x05, -1, -1, -1, -1, 0x48, 0x89, 0x47, 0x20, 0x33,
    0xDB, 0x88, 0x5F, 0x28, 0xB9, 0x60, 0x03, 0x00, 0x00, 0xE8, -1, -1, -1, -1, 0x48, 0x89, 0x44,
    0x24, 0x38, 0x48, 0x85, 0xC0, 0x74, 0x0A, 0x48, 0x8B, 0xC8, 0xE8, -1, -1, -1, -1, 0xEB, 0x03,
    0x48, 0x8B, 0xC3, 0x48, 0x89, 0x47, 0x30,
];

const SONG_VTABLE_SETUP: &[i16] = &[
    0x48, 0x8D, 0x05, -1, -1, -1, -1, 0x48, 0x89, 0x06, 0x48, 0x8D, 0x05, -1, -1, -1, -1, 0x48,
    0x89, 0x46, 0x08,
];

/// 从酷狗主模块 PE32+ 镜像解析出的关键 RVA 布局。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct KuGouModuleLayout {
    pub root_rva: usize,
    pub player_vtable_rva: usize,
    pub song_vtable_rva: usize,
}

impl KuGouModuleLayout {
    pub const SONG_POINTER_OFFSET: usize = self::SONG_POINTER_OFFSET;
    pub const CAPTION_POINTER_OFFSET: usize = self::CAPTION_POINTER_OFFSET;
    pub const DURATION_OFFSET: usize = self::DURATION_OFFSET;
    pub const POSITION_OFFSET: usize = self::POSITION_OFFSET;
    pub const MIX_SONG_ID_OFFSET: usize = self::MIX_SONG_ID_OFFSET;

    /// 从完整 PE32+ 镜像字节流解析唯一确定的布局。
    pub fn resolve(image: &[u8]) -> Option<Self> {
        self::resolve(image)
    }
}

#[derive(Clone, Copy)]
struct PeSection {
    virtual_size: u32,
    virtual_address: u32,
    raw_size: u32,
    raw_offset: u32,
    characteristics: u32,
}

impl PeSection {
    fn is_executable(self) -> bool {
        (self.characteristics & MEM_EXECUTE) != 0
    }

    fn is_writable(self) -> bool {
        (self.characteristics & MEM_WRITE) != 0
    }

    fn is_vtable_section(self) -> bool {
        (self.characteristics & MEM_READ) != 0
            && (self.characteristics & (MEM_WRITE | MEM_EXECUTE)) == 0
    }

    fn virtual_span(self) -> u64 {
        let span = if self.virtual_size != 0 {
            self.virtual_size
        } else {
            self.raw_size
        };
        u64::from(span)
    }

    fn contains_virtual_range(self, rva: usize, len: usize) -> bool {
        let Ok(rva) = u64::try_from(rva) else {
            return false;
        };
        let Ok(len) = u64::try_from(len) else {
            return false;
        };
        let start = u64::from(self.virtual_address);
        let Some(end) = start.checked_add(self.virtual_span()) else {
            return false;
        };
        let Some(req_end) = rva.checked_add(len) else {
            return false;
        };
        rva >= start && req_end <= end
    }

    fn raw_bytes(self, image: &[u8]) -> &[u8] {
        let raw_start = self.raw_offset as usize;
        if raw_start >= image.len() {
            return &[];
        }
        let max_in_file = image.len() - raw_start;
        let mut len = (self.raw_size as usize).min(max_in_file);
        if self.virtual_size != 0 {
            len = len.min(self.virtual_size as usize);
        }
        &image[raw_start..raw_start + len]
    }
}

/// 从 x64 PE32+ 镜像字节流扫描并反解酷狗单例与虚表 RVA。
///
/// 镜像非法、非 x64 PE32+、签名不匹配或存在多个歧义候选时均返回 `None`。
pub fn resolve(image: &[u8]) -> Option<KuGouModuleLayout> {
    let sections = parse_pe32_plus_sections(image)?;
    let mut resolved: Option<KuGouModuleLayout> = None;

    for section in sections.iter().copied().filter(|s| s.is_executable()) {
        let code = section.raw_bytes(image);
        if code.len() < SINGLETON.len() {
            continue;
        }
        let last_start = code.len() - SINGLETON.len();
        for offset in 0..=last_start {
            if code[offset..offset + SINGLETON_PREFIX.len()] != SINGLETON_PREFIX {
                continue;
            }
            let singleton_slice = &code[offset..offset + SINGLETON.len()];
            if !matches_pattern(singleton_slice, SINGLETON) {
                continue;
            }
            let Some(singleton_rva) = (section.virtual_address as usize).checked_add(offset) else {
                continue;
            };
            let Some(candidate) =
                try_resolve_candidate(image, &sections, singleton_slice, singleton_rva)
            else {
                continue;
            };
            match resolved {
                None => resolved = Some(candidate),
                Some(existing) if existing == candidate => {}
                Some(_) => return None,
            }
        }
    }

    resolved
}

fn try_resolve_candidate(
    image: &[u8],
    sections: &[PeSection],
    singleton_slice: &[u8],
    singleton_rva: usize,
) -> Option<KuGouModuleLayout> {
    let root_rva = read_rip_target(singleton_slice, singleton_rva, 3)?;
    let root_rva_cmpxchg = read_rip_target(singleton_slice, singleton_rva, 24)?;
    let root_rva_store = read_rip_target(singleton_slice, singleton_rva, 82)?;
    if root_rva != root_rva_cmpxchg || root_rva != root_rva_store {
        return None;
    }
    if !is_writable_range(sections, root_rva, POINTER_SIZE) {
        return None;
    }

    let root_ctor_rva = read_rip_target(singleton_slice, singleton_rva, 52)?;
    let root_ctor_bytes = executable_slice_at_rva(image, sections, root_ctor_rva)?;
    if root_ctor_bytes.len() < ROOT_CONSTRUCTOR.len()
        || !matches_pattern(&root_ctor_bytes[..ROOT_CONSTRUCTOR.len()], ROOT_CONSTRUCTOR)
    {
        return None;
    }

    let player_vtable_rva = read_rip_target(root_ctor_bytes, root_ctor_rva, 34)?;
    if !is_vtable_range(sections, player_vtable_rva, POINTER_SIZE) {
        return None;
    }

    let song_ctor_rva = read_rip_target(root_ctor_bytes, root_ctor_rva, 81)?;
    let song_vtable_rva = resolve_song_vtable(image, sections, song_ctor_rva)?;
    if player_vtable_rva == song_vtable_rva {
        return None;
    }

    Some(KuGouModuleLayout {
        root_rva,
        player_vtable_rva,
        song_vtable_rva,
    })
}

fn resolve_song_vtable(
    image: &[u8],
    sections: &[PeSection],
    song_ctor_rva: usize,
) -> Option<usize> {
    let tail = executable_slice_at_rva(image, sections, song_ctor_rva)?;
    let window = &tail[..tail.len().min(SONG_CTOR_SCAN_WINDOW)];
    if window.len() < SONG_VTABLE_SETUP.len() {
        return None;
    }

    let mut found: Option<usize> = None;
    let last_start = window.len() - SONG_VTABLE_SETUP.len();
    for pos in 0..=last_start {
        if !matches_pattern(
            &window[pos..pos + SONG_VTABLE_SETUP.len()],
            SONG_VTABLE_SETUP,
        ) {
            continue;
        }
        let Some(primary) = read_rip_target(window, song_ctor_rva, pos + 3) else {
            continue;
        };
        let Some(secondary) = read_rip_target(window, song_ctor_rva, pos + 13) else {
            continue;
        };
        if primary == secondary
            || !is_vtable_range(sections, primary, POINTER_SIZE)
            || !is_vtable_range(sections, secondary, POINTER_SIZE)
        {
            continue;
        }
        match found {
            None => found = Some(primary),
            Some(existing) if existing == primary => {}
            Some(_) => return None,
        }
    }

    found
}

fn parse_pe32_plus_sections(image: &[u8]) -> Option<Vec<PeSection>> {
    if image.len() < 0x40 || read_u16_le(image, 0)? != DOS_MAGIC {
        return None;
    }

    let pe_offset = usize::try_from(read_u32_le(image, 0x3C)?).ok()?;
    let pe_sig_end = pe_offset.checked_add(4)?;
    if image.get(pe_offset..pe_sig_end)? != PE_SIGNATURE {
        return None;
    }

    let coff_offset = pe_sig_end;
    let opt_offset = coff_offset.checked_add(COFF_HEADER_SIZE)?;
    if opt_offset > image.len() {
        return None;
    }
    if read_u16_le(image, coff_offset)? != IMAGE_FILE_MACHINE_AMD64 {
        return None;
    }
    let section_count = usize::from(read_u16_le(image, coff_offset + 2)?);
    let optional_header_size = usize::from(read_u16_le(image, coff_offset + 16)?);
    if section_count == 0 || optional_header_size < 2 {
        return None;
    }

    let sections_offset = opt_offset.checked_add(optional_header_size)?;
    if sections_offset > image.len() || read_u16_le(image, opt_offset)? != PE32_PLUS_MAGIC {
        return None;
    }

    let table_size = section_count.checked_mul(SECTION_HEADER_SIZE)?;
    if sections_offset.checked_add(table_size)? > image.len() {
        return None;
    }

    let mut sections = Vec::with_capacity(section_count);
    for idx in 0..section_count {
        let entry = sections_offset + idx * SECTION_HEADER_SIZE;
        sections.push(PeSection {
            virtual_size: read_u32_le(image, entry + 8)?,
            virtual_address: read_u32_le(image, entry + 12)?,
            raw_size: read_u32_le(image, entry + 16)?,
            raw_offset: read_u32_le(image, entry + 20)?,
            characteristics: read_u32_le(image, entry + 36)?,
        });
    }

    Some(sections)
}

fn executable_slice_at_rva<'a>(
    image: &'a [u8],
    sections: &[PeSection],
    rva: usize,
) -> Option<&'a [u8]> {
    for section in sections.iter().copied().filter(|s| s.is_executable()) {
        let start = section.virtual_address as usize;
        let Some(rel) = rva.checked_sub(start) else {
            continue;
        };
        let bytes = section.raw_bytes(image);
        if rel < bytes.len() {
            return Some(&bytes[rel..]);
        }
    }
    None
}

fn is_writable_range(sections: &[PeSection], rva: usize, len: usize) -> bool {
    sections
        .iter()
        .copied()
        .any(|s| s.is_writable() && s.contains_virtual_range(rva, len))
}

fn is_vtable_range(sections: &[PeSection], rva: usize, len: usize) -> bool {
    sections
        .iter()
        .copied()
        .any(|s| s.is_vtable_section() && s.contains_virtual_range(rva, len))
}

fn matches_pattern(bytes: &[u8], pattern: &[i16]) -> bool {
    bytes.len() >= pattern.len()
        && pattern
            .iter()
            .zip(bytes)
            .all(|(&expected, &actual)| expected < 0 || u8::try_from(expected) == Ok(actual))
}

fn read_rip_target(bytes: &[u8], base_rva: usize, disp_offset: usize) -> Option<usize> {
    let end = disp_offset.checked_add(4)?;
    let raw: [u8; 4] = bytes.get(disp_offset..end)?.try_into().ok()?;
    let disp = i64::from(i32::from_le_bytes(raw));
    let next_rip = i64::try_from(base_rva.checked_add(end)?).ok()?;
    let target = next_rip.checked_add(disp)?;
    if !(1..=i64::from(i32::MAX)).contains(&target) {
        return None;
    }
    usize::try_from(target).ok()
}

fn read_u16_le(bytes: &[u8], offset: usize) -> Option<u16> {
    let end = offset.checked_add(2)?;
    let raw: [u8; 2] = bytes.get(offset..end)?.try_into().ok()?;
    Some(u16::from_le_bytes(raw))
}

fn read_u32_le(bytes: &[u8], offset: usize) -> Option<u32> {
    let end = offset.checked_add(4)?;
    let raw: [u8; 4] = bytes.get(offset..end)?.try_into().ok()?;
    Some(u32::from_le_bytes(raw))
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT_RVA: usize = 0x1000;
    const TEXT_RAW: usize = 0x200;
    const TEXT_SIZE: usize = 0x400;

    const RDATA_RVA: usize = 0x2000;
    const RDATA_RAW: usize = 0x600;
    const RDATA_SIZE: usize = 0x200;

    const DATA_RVA: usize = 0x3000;
    const DATA_RAW: usize = 0x800;
    const DATA_SIZE: usize = 0x200;

    const SINGLETON_RVA: usize = TEXT_RVA + 0x20;
    const ROOT_CTOR_RVA: usize = TEXT_RVA + 0x100;
    const SONG_CTOR_RVA: usize = TEXT_RVA + 0x200;

    const ROOT_SLOT_RVA: usize = DATA_RVA + 0x40;
    const PLAYER_VTABLE_RVA: usize = RDATA_RVA + 0x10;
    const SONG_VTABLE_RVA: usize = RDATA_RVA + 0x80;
    const SONG_SECONDARY_VTABLE_RVA: usize = RDATA_RVA + 0xA0;

    fn write_u16(buf: &mut [u8], offset: usize, value: u16) {
        buf[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
    }

    fn write_u32(buf: &mut [u8], offset: usize, value: u32) {
        buf[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn write_section(buf: &mut [u8], entry_offset: usize, name: &[u8; 8], section: PeSection) {
        buf[entry_offset..entry_offset + 8].copy_from_slice(name);
        write_u32(buf, entry_offset + 8, section.virtual_size);
        write_u32(buf, entry_offset + 12, section.virtual_address);
        write_u32(buf, entry_offset + 16, section.raw_size);
        write_u32(buf, entry_offset + 20, section.raw_offset);
        write_u32(buf, entry_offset + 36, section.characteristics);
    }

    fn write_pattern(buf: &mut [u8], raw_offset: usize, pattern: &[i16]) {
        for (i, &byte) in pattern.iter().enumerate() {
            buf[raw_offset + i] = if byte < 0 { 0x90 } else { byte as u8 };
        }
    }

    fn patch_rip(
        buf: &mut [u8],
        base_raw: usize,
        base_rva: usize,
        disp_offset: usize,
        target_rva: usize,
    ) {
        let next_rip = (base_rva + disp_offset + 4) as i64;
        let disp = (target_rva as i64 - next_rip) as i32;
        buf[base_raw + disp_offset..base_raw + disp_offset + 4]
            .copy_from_slice(&disp.to_le_bytes());
    }

    fn write_singleton_at(buf: &mut [u8], rva: usize, root_rva: usize, root_ctor_rva: usize) {
        let raw = TEXT_RAW + (rva - TEXT_RVA);
        write_pattern(buf, raw, SINGLETON);
        patch_rip(buf, raw, rva, 3, root_rva);
        patch_rip(buf, raw, rva, 24, root_rva);
        patch_rip(buf, raw, rva, 52, root_ctor_rva);
        patch_rip(buf, raw, rva, 82, root_rva);
    }

    fn build_valid_image() -> Vec<u8> {
        let mut image = vec![0u8; DATA_RAW + DATA_SIZE];
        write_u16(&mut image, 0, DOS_MAGIC);
        write_u32(&mut image, 0x3C, 0x80);

        image[0x80..0x84].copy_from_slice(&PE_SIGNATURE);
        write_u16(&mut image, 0x84, IMAGE_FILE_MACHINE_AMD64);
        write_u16(&mut image, 0x86, 3);
        write_u16(&mut image, 0x94, 0xF0);
        write_u16(&mut image, 0x98, PE32_PLUS_MAGIC);

        let table = 0x98 + 0xF0;
        write_section(
            &mut image,
            table,
            b".text\0\0\0",
            PeSection {
                virtual_size: TEXT_SIZE as u32,
                virtual_address: TEXT_RVA as u32,
                raw_size: TEXT_SIZE as u32,
                raw_offset: TEXT_RAW as u32,
                characteristics: MEM_EXECUTE | MEM_READ | 0x0000_0020,
            },
        );
        write_section(
            &mut image,
            table + SECTION_HEADER_SIZE,
            b".rdata\0\0",
            PeSection {
                virtual_size: RDATA_SIZE as u32,
                virtual_address: RDATA_RVA as u32,
                raw_size: RDATA_SIZE as u32,
                raw_offset: RDATA_RAW as u32,
                characteristics: MEM_READ | 0x0000_0040,
            },
        );
        write_section(
            &mut image,
            table + SECTION_HEADER_SIZE * 2,
            b".data\0\0\0",
            PeSection {
                virtual_size: DATA_SIZE as u32,
                virtual_address: DATA_RVA as u32,
                raw_size: DATA_SIZE as u32,
                raw_offset: DATA_RAW as u32,
                characteristics: MEM_READ | MEM_WRITE | 0x0000_0040,
            },
        );

        write_singleton_at(&mut image, SINGLETON_RVA, ROOT_SLOT_RVA, ROOT_CTOR_RVA);

        let root_raw = TEXT_RAW + (ROOT_CTOR_RVA - TEXT_RVA);
        write_pattern(&mut image, root_raw, ROOT_CONSTRUCTOR);
        patch_rip(&mut image, root_raw, ROOT_CTOR_RVA, 34, PLAYER_VTABLE_RVA);
        patch_rip(&mut image, root_raw, ROOT_CTOR_RVA, 81, SONG_CTOR_RVA);

        let setup_rva = SONG_CTOR_RVA + 12;
        let setup_raw = TEXT_RAW + (setup_rva - TEXT_RVA);
        write_pattern(&mut image, setup_raw, SONG_VTABLE_SETUP);
        patch_rip(&mut image, setup_raw, setup_rva, 3, SONG_VTABLE_RVA);
        patch_rip(
            &mut image,
            setup_raw,
            setup_rva,
            13,
            SONG_SECONDARY_VTABLE_RVA,
        );

        image
    }

    #[test]
    fn resolves_valid_synthetic_pe32_plus_image() {
        let image = build_valid_image();
        let expected = KuGouModuleLayout {
            root_rva: ROOT_SLOT_RVA,
            player_vtable_rva: PLAYER_VTABLE_RVA,
            song_vtable_rva: SONG_VTABLE_RVA,
        };
        assert_eq!(resolve(&image), Some(expected));
        assert_eq!(KuGouModuleLayout::resolve(&image), Some(expected));
        assert_eq!(KuGouModuleLayout::SONG_POINTER_OFFSET, 0x30);
        assert_eq!(KuGouModuleLayout::CAPTION_POINTER_OFFSET, 0xF8);
        assert_eq!(KuGouModuleLayout::DURATION_OFFSET, 0x118);
        assert_eq!(KuGouModuleLayout::POSITION_OFFSET, 0x120);
        assert_eq!(KuGouModuleLayout::MIX_SONG_ID_OFFSET, 0x128);
    }

    #[test]
    fn rejects_non_x64_and_truncated_images() {
        assert_eq!(resolve(&[]), None);
        assert_eq!(resolve(&[0x4D, 0x5A]), None);

        let mut x86 = build_valid_image();
        write_u16(&mut x86, 0x84, 0x014C);
        assert_eq!(resolve(&x86), None);

        let mut pe32 = build_valid_image();
        write_u16(&mut pe32, 0x98, 0x010B);
        assert_eq!(resolve(&pe32), None);

        let valid = build_valid_image();
        assert_eq!(resolve(&valid[..0x120]), None);
        assert_eq!(resolve(&valid[..TEXT_RAW + 0x100]), None);
    }

    #[test]
    fn rejects_invalid_section_permissions_and_vtable_collisions() {
        let mut readonly_slot = build_valid_image();
        write_singleton_at(
            &mut readonly_slot,
            SINGLETON_RVA,
            RDATA_RVA + 0x40,
            ROOT_CTOR_RVA,
        );
        assert_eq!(resolve(&readonly_slot), None);

        let mut writable_vtable = build_valid_image();
        let root_raw = TEXT_RAW + (ROOT_CTOR_RVA - TEXT_RVA);
        patch_rip(
            &mut writable_vtable,
            root_raw,
            ROOT_CTOR_RVA,
            34,
            DATA_RVA + 0x10,
        );
        assert_eq!(resolve(&writable_vtable), None);

        let mut same_vtables = build_valid_image();
        let setup_rva = SONG_CTOR_RVA + 12;
        let setup_raw = TEXT_RAW + (setup_rva - TEXT_RVA);
        patch_rip(
            &mut same_vtables,
            setup_raw,
            setup_rva,
            3,
            PLAYER_VTABLE_RVA,
        );
        assert_eq!(resolve(&same_vtables), None);

        let mut identical_primary_secondary = build_valid_image();
        patch_rip(
            &mut identical_primary_secondary,
            setup_raw,
            setup_rva,
            13,
            SONG_VTABLE_RVA,
        );
        assert_eq!(resolve(&identical_primary_secondary), None);
    }

    #[test]
    fn rejects_ambiguous_layout_and_song_vtable_candidates() {
        let mut two_layouts = build_valid_image();
        write_singleton_at(
            &mut two_layouts,
            TEXT_RVA + 0x280,
            DATA_RVA + 0x80,
            ROOT_CTOR_RVA,
        );
        assert_eq!(resolve(&two_layouts), None);

        let mut two_song_vtables = build_valid_image();
        let second_setup_rva = SONG_CTOR_RVA + 40;
        let second_setup_raw = TEXT_RAW + (second_setup_rva - TEXT_RVA);
        write_pattern(&mut two_song_vtables, second_setup_raw, SONG_VTABLE_SETUP);
        patch_rip(
            &mut two_song_vtables,
            second_setup_raw,
            second_setup_rva,
            3,
            RDATA_RVA + 0xC0,
        );
        patch_rip(
            &mut two_song_vtables,
            second_setup_raw,
            second_setup_rva,
            13,
            RDATA_RVA + 0xE0,
        );
        assert_eq!(resolve(&two_song_vtables), None);
    }
}
