//! 窗口和离屏目标共用的 wgpu 2D 绘制。布局和输入由宿主负责。
#![forbid(unsafe_code)]

mod block_on;
mod dashes;
mod gpu;
pub mod offscreen;
mod text;

pub use block_on::block_on;

use std::cell::Cell;
#[cfg(target_os = "windows")]
use std::collections::{HashMap, HashSet};
#[cfg(target_os = "windows")]
use std::path::{Path as FsPath, PathBuf};
#[cfg(target_os = "windows")]
use std::sync::LazyLock;

use glyphon::cosmic_text::{Buffer, Fallback, fontdb};
use unicode_script::Script;

pub use glyphon::FontSystem;
pub use gpu::{
    GlyphSprite, GradientRamp, Image, RenderStats, Renderer, ShaderEffect, ShapedGlyph, ShapedLine,
    SurfaceState, shape_line, shape_wrapped_lines,
};
pub use lyon::{
    path::{LineCap, LineJoin, Path},
    tessellation::{FillOptions, StrokeOptions},
};

/// 默认无衬线中文字体族（Windows 优先微软雅黑 UI）。
pub const DEFAULT_SANS_FAMILY: &str = "Microsoft YaHei UI";

#[derive(Clone, Copy, Debug, Default)]
struct AfFallback;

impl Fallback for AfFallback {
    fn common_fallback(&self) -> &'static [&'static str] {
        &[
            "Microsoft YaHei UI",
            "Segoe UI",
            "Segoe UI Emoji",
            "Segoe UI Symbol",
            "Segoe UI Historic",
        ]
    }

    fn forbidden_fallback(&self) -> &'static [&'static str] {
        &[]
    }

    fn script_fallback(&self, script: Script, locale: &str) -> &'static [&'static str] {
        match script {
            Script::Han => han_fallback_families(locale),
            Script::Hiragana | Script::Katakana => &[
                "Yu Gothic UI",
                "Yu Gothic",
                "Meiryo UI",
                "Microsoft YaHei UI",
            ],
            Script::Hangul => &["Malgun Gothic", "Microsoft YaHei UI"],
            Script::Arabic => &["Segoe UI", "Arial", "Tahoma"],
            Script::Armenian | Script::Georgian => &["Segoe UI", "Sylfaen"],
            Script::Bengali => &["Nirmala UI", "Vrinda"],
            Script::Bopomofo => &["Microsoft JhengHei UI", "Microsoft YaHei UI"],
            Script::Braille => &["Segoe UI Symbol"],
            Script::Canadian_Aboriginal => &["Gadugi", "Euphemia"],
            Script::Cherokee => &["Gadugi", "Plantagenet Cherokee"],
            Script::Cyrillic | Script::Greek | Script::Latin => &["Segoe UI", "Arial"],
            Script::Devanagari => &["Nirmala UI", "Mangal"],
            Script::Ethiopic => &["Ebrima", "Nyala"],
            Script::Gujarati => &["Nirmala UI", "Shruti"],
            Script::Gurmukhi => &["Nirmala UI", "Raavi"],
            Script::Hebrew => &["Segoe UI", "Arial", "Tahoma"],
            Script::Kannada => &["Nirmala UI", "Tunga"],
            Script::Khmer => &["Leelawadee UI", "Khmer UI"],
            Script::Lao => &["Leelawadee UI", "Lao UI"],
            Script::Malayalam => &["Nirmala UI", "Kartika"],
            Script::Mongolian => &["Mongolian Baiti"],
            Script::Myanmar => &["Myanmar Text"],
            Script::Oriya => &["Nirmala UI", "Kalinga"],
            Script::Sinhala => &["Nirmala UI", "Iskoola Pota"],
            Script::Syriac => &["Segoe UI Historic", "Estrangelo Edessa"],
            Script::Tamil => &["Nirmala UI", "Latha"],
            Script::Telugu => &["Nirmala UI", "Gautami"],
            Script::Thaana => &["MV Boli"],
            Script::Thai => &["Leelawadee UI", "Tahoma"],
            Script::Tibetan => &["Microsoft Himalaya"],
            _ => &[],
        }
    }
}

fn starts_with_ignore_ascii_case(text: &str, prefix: &str) -> bool {
    text.get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
}

fn is_ja_locale(locale: &str) -> bool {
    let norm = locale.trim();
    norm.eq_ignore_ascii_case("ja")
        || starts_with_ignore_ascii_case(norm, "ja-")
        || starts_with_ignore_ascii_case(norm, "ja_")
}

fn han_fallback_families(locale: &str) -> &'static [&'static str] {
    let norm = locale.trim();
    if norm.eq_ignore_ascii_case("zh-TW")
        || norm.eq_ignore_ascii_case("zh_TW")
        || starts_with_ignore_ascii_case(norm, "zh-TW.")
        || starts_with_ignore_ascii_case(norm, "zh_TW.")
        || starts_with_ignore_ascii_case(norm, "zh-Hant-TW")
    {
        &[
            "Microsoft JhengHei UI",
            "Microsoft YaHei UI",
            "Microsoft YaHei",
            "SimSun",
        ]
    } else if norm.eq_ignore_ascii_case("zh-HK")
        || norm.eq_ignore_ascii_case("zh_HK")
        || starts_with_ignore_ascii_case(norm, "zh-HK.")
        || starts_with_ignore_ascii_case(norm, "zh_HK.")
        || starts_with_ignore_ascii_case(norm, "zh-Hant-HK")
    {
        &[
            "MingLiU_HKSCS",
            "Microsoft JhengHei UI",
            "Microsoft YaHei UI",
        ]
    } else if is_ja_locale(norm) {
        &[
            "Yu Gothic UI",
            "Yu Gothic",
            "Meiryo UI",
            "Microsoft YaHei UI",
        ]
    } else if norm.eq_ignore_ascii_case("ko")
        || starts_with_ignore_ascii_case(norm, "ko-")
        || starts_with_ignore_ascii_case(norm, "ko_")
    {
        &["Malgun Gothic", "Microsoft YaHei UI"]
    } else {
        &[
            "Microsoft YaHei UI",
            "Microsoft YaHei",
            "DengXian",
            "SimHei",
            "SimSun",
        ]
    }
}

#[cfg(target_os = "windows")]
const CORE_FONT_FILES: &[&str] = &[
    "msyh.ttc",
    "segoeui.ttf",
    "CascadiaMono.ttf",
    "consola.ttf",
    "seguisym.ttf",
];

#[cfg(target_os = "windows")]
const FAMILY_FILE_ALIASES: &[(&str, &[&str])] = &[
    (
        "arial",
        &["arial.ttf", "arialbd.ttf", "ariali.ttf", "arialbi.ttf"],
    ),
    ("simsun", &["simsun.ttc", "simsunb.ttf", "SimsunExtG.ttf"]),
    ("simhei", &["simhei.ttf"]),
    ("dengxian", &["Deng.ttf", "Dengb.ttf", "Dengl.ttf"]),
    (
        "microsoft jhenghei",
        &["msjh.ttc", "msjhbd.ttc", "msjhl.ttc"],
    ),
    (
        "microsoft jhenghei ui",
        &["msjh.ttc", "msjhbd.ttc", "msjhl.ttc"],
    ),
    ("mingliu_hkscs", &["mingliub.ttc"]),
    ("yu gothic", &["YuGothR.ttc", "YuGothB.ttc"]),
    ("yu gothic ui", &["YuGothR.ttc", "YuGothB.ttc"]),
    ("meiryo", &["meiryo.ttc", "meiryob.ttc"]),
    ("meiryo ui", &["meiryo.ttc", "meiryob.ttc"]),
    (
        "malgun gothic",
        &["malgun.ttf", "malgunbd.ttf", "malgunsl.ttf"],
    ),
    ("cascadia code", &["CascadiaCode.ttf"]),
    ("tahoma", &["tahoma.ttf", "tahomabd.ttf"]),
    ("nirmala ui", &["Nirmala.ttc"]),
    (
        "calibri",
        &[
            "calibri.ttf",
            "calibrib.ttf",
            "calibrii.ttf",
            "calibriz.ttf",
        ],
    ),
    (
        "times new roman",
        &["times.ttf", "timesbd.ttf", "timesi.ttf", "timesbi.ttf"],
    ),
    (
        "georgia",
        &[
            "georgia.ttf",
            "georgiab.ttf",
            "georgiai.ttf",
            "georgiaz.ttf",
        ],
    ),
    (
        "verdana",
        &[
            "verdana.ttf",
            "verdanab.ttf",
            "verdanai.ttf",
            "verdanaz.ttf",
        ],
    ),
    (
        "courier new",
        &["cour.ttf", "courbd.ttf", "couri.ttf", "courbi.ttf"],
    ),
    ("cambria", &["cambria.ttc"]),
    (
        "trebuchet ms",
        &["trebuc.ttf", "trebucbd.ttf", "trebucit.ttf", "trebucbi.ttf"],
    ),
];

#[cfg(target_os = "windows")]
type FontFamilyIndex = HashMap<String, Vec<PathBuf>>;

/// 不可变只读系统字体目录文件名缓存（避免重复 `stat` 不存在的字体文件，不跨 `FontSystem` 实例污染）。
#[cfg(target_os = "windows")]
static WINDOWS_FONT_DIR_FILES: LazyLock<HashSet<String>> = LazyLock::new(|| {
    let dir = windows_fonts_dir();
    let mut files = HashSet::new();
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            if let Some(name) = entry.file_name().to_str() {
                files.insert(name.to_ascii_lowercase());
            }
        }
    }
    files
});

#[cfg(target_os = "windows")]
fn collect_family_paths(db: &fontdb::Database) -> FontFamilyIndex {
    let mut index: FontFamilyIndex = HashMap::new();
    for face in db.faces() {
        let path = match &face.source {
            fontdb::Source::File(p) | fontdb::Source::SharedFile(p, _) => p,
            fontdb::Source::Binary(_) => continue,
        };
        for (family, _) in &face.families {
            let key = family.trim().to_ascii_lowercase();
            if key.is_empty() {
                continue;
            }
            let entry = index.entry(key).or_default();
            if !entry.iter().any(|existing| existing == path) {
                entry.push(path.clone());
            }
        }
    }
    index
}

/// 不可变只读用户自装字体索引（按需惰性构建一次；各 `FontSystem` 实例按需加载自身缺失的文件）。
#[cfg(target_os = "windows")]
static USER_FONT_INDEX: LazyLock<FontFamilyIndex> = LazyLock::new(|| {
    let mut db = fontdb::Database::new();
    if let Some(home) = std::env::var_os("USERPROFILE") {
        let home = PathBuf::from(home);
        db.load_fonts_dir(home.join(r"AppData\Local\Microsoft\Windows\Fonts"));
        db.load_fonts_dir(home.join(r"AppData\Roaming\Microsoft\Windows\Fonts"));
    }
    collect_family_paths(&db)
});

/// 不可变只读系统字体索引（按需惰性构建一次；各 `FontSystem` 实例按需加载自身缺失的文件，互不污染）。
#[cfg(target_os = "windows")]
static SYSTEM_FONT_INDEX: LazyLock<FontFamilyIndex> = LazyLock::new(|| {
    let mut db = fontdb::Database::new();
    db.load_system_fonts();
    collect_family_paths(&db)
});

fn db_has_family(db: &fontdb::Database, candidate: &str) -> bool {
    db.faces()
        .any(|face| face.families.iter().any(|(name, _)| name == candidate))
}

fn db_has_family_ignore_ascii_case(db: &fontdb::Database, candidate: &str) -> bool {
    db.faces().any(|face| {
        face.families
            .iter()
            .any(|(name, _)| name.eq_ignore_ascii_case(candidate))
    })
}

fn db_has_normal_family(db: &fontdb::Database, candidate: &str) -> bool {
    db.faces().any(|face| {
        face.style == fontdb::Style::Normal
            && face.families.iter().any(|(name, _)| name == candidate)
    })
}

#[cfg(target_os = "windows")]
fn windows_fonts_dir() -> std::path::PathBuf {
    std::env::var_os("SYSTEMROOT")
        .map(|root| std::path::PathBuf::from(root).join("Fonts"))
        .unwrap_or_else(|| std::path::PathBuf::from(r"C:\Windows\Fonts"))
}

#[cfg(target_os = "windows")]
fn load_windows_font_files(db: &mut fontdb::Database, filenames: &[&str]) -> usize {
    let dir = windows_fonts_dir();
    let before = db.faces().count();
    for file in filenames {
        let path = dir.join(file);
        if path.is_file() {
            let _ = db.load_font_file(&path);
        }
    }
    db.faces().count().saturating_sub(before)
}

#[cfg(target_os = "windows")]
fn db_has_font_path(db: &fontdb::Database, path: &FsPath) -> bool {
    db.faces().any(|face| match &face.source {
        fontdb::Source::File(p) | fontdb::Source::SharedFile(p, _) => p == path,
        fontdb::Source::Binary(_) => false,
    })
}

#[cfg(target_os = "windows")]
fn windows_font_exists(file: &str, path: &FsPath) -> bool {
    let known = &*WINDOWS_FONT_DIR_FILES;
    if known.is_empty() {
        path.is_file()
    } else {
        known.contains(&file.to_ascii_lowercase())
    }
}

#[cfg(target_os = "windows")]
fn load_windows_font_files_if_needed(fonts: &mut FontSystem, filenames: &[&str]) -> bool {
    let dir = windows_fonts_dir();
    let missing: Vec<PathBuf> = filenames
        .iter()
        .filter_map(|file| {
            let path = dir.join(file);
            (!db_has_font_path(fonts.db(), &path) && windows_font_exists(file, &path))
                .then_some(path)
        })
        .collect();
    if missing.is_empty() {
        return false;
    }
    let before = fonts.db().faces().count();
    let db = fonts.db_mut();
    for path in missing {
        let _ = db.load_font_file(path);
    }
    db.faces().count() > before
}

#[cfg(target_os = "windows")]
fn load_first_available_windows_font(fonts: &mut FontSystem, candidates: &[&str]) -> bool {
    let dir = windows_fonts_dir();
    let mut first_available: Option<PathBuf> = None;
    for file in candidates {
        let path = dir.join(file);
        if db_has_font_path(fonts.db(), &path) {
            return false;
        }
        if first_available.is_none() && windows_font_exists(file, &path) {
            first_available = Some(path);
        }
    }
    let Some(path) = first_available else {
        return false;
    };
    let before = fonts.db().faces().count();
    let db = fonts.db_mut();
    let _ = db.load_font_file(path);
    db.faces().count() > before
}

#[cfg(target_os = "windows")]
fn load_font_paths_if_needed(fonts: &mut FontSystem, paths: &[PathBuf]) -> bool {
    let missing: Vec<&PathBuf> = paths
        .iter()
        .filter(|path| !db_has_font_path(fonts.db(), path) && path.is_file())
        .collect();
    if missing.is_empty() {
        return false;
    }
    let before = fonts.db().faces().count();
    let db = fonts.db_mut();
    for path in missing {
        let _ = db.load_font_file(path);
    }
    db.faces().count() > before
}

#[cfg(target_os = "windows")]
fn locale_extra_font_files(locale: &str) -> &'static [&'static str] {
    let norm = locale.trim();
    if norm.eq_ignore_ascii_case("zh-TW")
        || norm.eq_ignore_ascii_case("zh_TW")
        || starts_with_ignore_ascii_case(norm, "zh-TW.")
        || starts_with_ignore_ascii_case(norm, "zh_TW.")
        || starts_with_ignore_ascii_case(norm, "zh-Hant-TW")
    {
        &["msjh.ttc", "msjhbd.ttc", "msjhl.ttc"]
    } else if norm.eq_ignore_ascii_case("zh-HK")
        || norm.eq_ignore_ascii_case("zh_HK")
        || starts_with_ignore_ascii_case(norm, "zh-HK.")
        || starts_with_ignore_ascii_case(norm, "zh_HK.")
        || starts_with_ignore_ascii_case(norm, "zh-Hant-HK")
    {
        &["mingliub.ttc", "msjh.ttc", "msjhbd.ttc", "msjhl.ttc"]
    } else if is_ja_locale(norm) {
        &["YuGothR.ttc"]
    } else if norm.eq_ignore_ascii_case("ko")
        || starts_with_ignore_ascii_case(norm, "ko-")
        || starts_with_ignore_ascii_case(norm, "ko_")
    {
        &["malgun.ttf", "malgunbd.ttf", "malgunsl.ttf"]
    } else {
        &[]
    }
}

/// 按需确保指定字体族已载入 `FontSystem`；已存在时零 I/O 返回 `true`。
pub fn ensure_font_family(fonts: &mut FontSystem, family: &str) -> bool {
    let name = family.trim();
    if name.is_empty() {
        return false;
    }
    if db_has_family_ignore_ascii_case(fonts.db(), name) {
        return true;
    }
    #[cfg(target_os = "windows")]
    {
        // 1) 优先命中常见 Windows 字体文件名映射表，精准单文件按需加载。
        if let Some((_, files)) = FAMILY_FILE_ALIASES
            .iter()
            .find(|(alias, _)| alias.eq_ignore_ascii_case(name))
        {
            let _ = load_windows_font_files_if_needed(fonts, files);
            if db_has_family_ignore_ascii_case(fonts.db(), name) {
                return true;
            }
        }

        let key = name.to_ascii_lowercase();

        // 2) 查询只读用户自装字体索引，仅向当前实例加载目标字体文件（无跨实例污染）。
        if let Some(paths) = USER_FONT_INDEX.get(&key) {
            let _ = load_font_paths_if_needed(fonts, paths);
            if db_has_family_ignore_ascii_case(fonts.db(), name) {
                return true;
            }
        }

        // 3) 兜底查询只读系统字体索引，仅向当前实例加载目标字体文件（无跨实例污染）。
        if let Some(paths) = SYSTEM_FONT_INDEX.get(&key) {
            let _ = load_font_paths_if_needed(fonts, paths);
            if db_has_family_ignore_ascii_case(fonts.db(), name) {
                return true;
            }
        }

        false
    }
    #[cfg(not(target_os = "windows"))]
    {
        false
    }
}

/// 在塑形前按目标字体族与文本包含的 Unicode 脚本按需补载对应字体文件。
pub(crate) fn ensure_fonts_for_text(fonts: &mut FontSystem, family: FontFamily<'_>, text: &str) {
    if let FontFamily::Named(name) = family {
        let _ = ensure_font_family(fonts, name);
    }
    #[cfg(target_os = "windows")]
    {
        if text.is_ascii() {
            return;
        }
        let mut need_emoji = false;
        let mut need_jp = false;
        let mut need_kr = false;
        let mut need_bopomofo = false;
        let mut need_sea = false;
        let mut need_indic = false;
        let mut need_myanmar = false;
        let mut need_tibetan = false;
        let mut need_mongolian = false;
        let mut need_ethiopic = false;
        let mut need_canadian_cherokee = false;
        let mut need_armenian_georgian = false;
        for ch in text.chars() {
            let code = ch as u32;
            if code < 0x0530 {
                continue;
            }
            match code {
                0x2600..=0x27BF | 0x1F000..=0x1FAFF => need_emoji = true,
                0x3040..=0x30FF | 0x31F0..=0x31FF => need_jp = true,
                0xAC00..=0xD7AF | 0x1100..=0x11FF | 0x3130..=0x318F => need_kr = true,
                0x3100..=0x312F => need_bopomofo = true,
                0x0E00..=0x0EFF | 0x1780..=0x17FF => need_sea = true,
                0x0900..=0x0DFF => need_indic = true,
                0x1000..=0x109F => need_myanmar = true,
                0x0F00..=0x0FFF => need_tibetan = true,
                0x1800..=0x18AF => need_mongolian = true,
                0x1200..=0x137F => need_ethiopic = true,
                0x13A0..=0x167F => need_canadian_cherokee = true,
                0x0530..=0x058F | 0x10A0..=0x10FF => need_armenian_georgian = true,
                _ => {}
            }
        }
        if need_emoji && !db_has_family(fonts.db(), "Segoe UI Emoji") {
            let _ = load_windows_font_files_if_needed(fonts, &["seguiemj.ttf"]);
        }
        if need_jp
            && !db_has_family(fonts.db(), "Yu Gothic UI")
            && !db_has_family(fonts.db(), "Meiryo UI")
        {
            let _ = load_first_available_windows_font(fonts, &["YuGothR.ttc", "meiryo.ttc"]);
        }
        if need_kr && !db_has_family(fonts.db(), "Malgun Gothic") {
            let _ = load_windows_font_files_if_needed(
                fonts,
                &["malgun.ttf", "malgunbd.ttf", "malgunsl.ttf"],
            );
        }
        if need_bopomofo && !db_has_family(fonts.db(), "Microsoft JhengHei UI") {
            let _ =
                load_windows_font_files_if_needed(fonts, &["msjh.ttc", "msjhbd.ttc", "msjhl.ttc"]);
        }
        if need_sea && !db_has_family(fonts.db(), "Leelawadee UI") {
            let _ = load_windows_font_files_if_needed(fonts, &["LeelawUI.ttf", "LeelUIsl.ttf"]);
        }
        if need_indic && !db_has_family(fonts.db(), "Nirmala UI") {
            let _ = load_windows_font_files_if_needed(fonts, &["Nirmala.ttc"]);
        }
        if need_myanmar && !db_has_family(fonts.db(), "Myanmar Text") {
            let _ = load_windows_font_files_if_needed(fonts, &["mmrtext.ttf", "mmrtextb.ttf"]);
        }
        if need_tibetan && !db_has_family(fonts.db(), "Microsoft Himalaya") {
            let _ = load_windows_font_files_if_needed(fonts, &["himalaya.ttf"]);
        }
        if need_mongolian && !db_has_family(fonts.db(), "Mongolian Baiti") {
            let _ = load_windows_font_files_if_needed(fonts, &["monbaiti.ttf"]);
        }
        if need_ethiopic && !db_has_family(fonts.db(), "Ebrima") {
            let _ = load_windows_font_files_if_needed(fonts, &["ebrima.ttf", "ebrimabd.ttf"]);
        }
        if need_canadian_cherokee && !db_has_family(fonts.db(), "Gadugi") {
            let _ = load_windows_font_files_if_needed(fonts, &["gadugi.ttf", "gadugib.ttf"]);
        }
        if need_armenian_georgian && !db_has_family(fonts.db(), "Sylfaen") {
            let _ = load_windows_font_files_if_needed(fonts, &["sylfaen.ttf"]);
        }
    }
    #[cfg(not(target_os = "windows"))]
    let _ = text;
}

/// 在塑形前按显式粗体字重（`>= 650`）与文本内容按需补载粗体字面，避免启动期常驻加载。
pub(crate) fn ensure_fonts_for_weight(fonts: &mut FontSystem, weight: u16, text: &str) {
    if weight < 650 || text.is_empty() {
        return;
    }
    #[cfg(target_os = "windows")]
    {
        if contains_han(text) {
            let _ = load_windows_font_files_if_needed(fonts, &["msyhbd.ttc", "msyhbd.ttf"]);
        }
        if contains_latin_or_ascii(text) {
            let _ = load_windows_font_files_if_needed(
                fonts,
                &["segoeuib.ttf", "seguisb.ttf", "consolab.ttf"],
            );
        }
    }
    #[cfg(not(target_os = "windows"))]
    let _ = fonts;
}

fn collect_missing_glyph_chars(buffer: &Buffer) -> Vec<char> {
    let mut missing = Vec::new();
    for run in buffer.layout_runs() {
        for glyph in run.glyphs {
            if glyph.glyph_id != 0 {
                continue;
            }
            if let Some(ch) = run
                .text
                .get(glyph.start..glyph.end)
                .and_then(|s| s.chars().next())
                && !ch.is_whitespace()
                && !ch.is_control()
                && !missing.contains(&ch)
            {
                missing.push(ch);
            }
        }
    }
    missing
}

#[cfg(any(target_os = "windows", test))]
fn fallback_files_for_char(ch: char) -> &'static [&'static str] {
    match ch as u32 {
        0x2E80..=0x2FFF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF => {
            &["simsun.ttc", "Deng.ttf", "simhei.ttf"]
        }
        0x20000..=0x323AF => &["simsunb.ttf", "SimsunExtG.ttf"],
        0x3040..=0x30FF | 0x31F0..=0x31FF => &["YuGothR.ttc"],
        0xAC00..=0xD7AF | 0x1100..=0x11FF | 0x3130..=0x318F => &["malgun.ttf"],
        0x3100..=0x312F => &["msjh.ttc"],
        0x0E00..=0x0EFF | 0x1780..=0x17FF => &["LeelawUI.ttf"],
        0x0900..=0x0DFF => &["Nirmala.ttc"],
        0x1000..=0x109F => &["mmrtext.ttf"],
        0x0F00..=0x0FFF => &["himalaya.ttf"],
        0x1800..=0x18AF => &["monbaiti.ttf"],
        0x1200..=0x137F => &["ebrima.ttf"],
        0x13A0..=0x167F => &["gadugi.ttf"],
        0x0530..=0x058F | 0x10A0..=0x10FF => &["sylfaen.ttf"],
        0x0080..=0x052F | 0x0590..=0x074F | 0x1E00..=0x1EFF => &["arial.ttf", "tahoma.ttf"],
        0x2000..=0x2E7F | 0x1F000..=0x1FAFF => &["seguisym.ttf", "seguiemj.ttf", "seguihis.ttf"],
        _ => &[],
    }
}

#[cfg(any(target_os = "windows", test))]
fn fallback_files_for_chars(chars: &[char]) -> Vec<&'static str> {
    let mut files = Vec::new();
    for &ch in chars {
        for &file in fallback_files_for_char(ch) {
            if !files.contains(&file) {
                files.push(file);
            }
        }
    }
    files
}

/// 塑形后若存在缺失字形（`glyph_id == 0`），仅按当前 `FontSystem` 实例的已加载字体库
/// 按缺失字符所属 Unicode 区块补载对应单字体文件（不触发全盘扫描，且不跨实例污染）。
/// 返回 `true` 表示已加载新字体文件，调用方应重新塑形一次。
pub(crate) fn supplement_missing_glyphs(fonts: &mut FontSystem, buffer: &Buffer) -> bool {
    let missing = collect_missing_glyph_chars(buffer);
    if missing.is_empty() {
        return false;
    }
    #[cfg(target_os = "windows")]
    {
        let mut loaded = false;
        let files = fallback_files_for_chars(&missing);
        if files.contains(&"YuGothR.ttc") {
            let other_files: Vec<&str> = files
                .iter()
                .copied()
                .filter(|&file| file != "YuGothR.ttc")
                .collect();
            if !other_files.is_empty() && load_windows_font_files_if_needed(fonts, &other_files) {
                loaded = true;
            }
            let dir = windows_fonts_dir();
            let yugoth_path = dir.join("YuGothR.ttc");
            let meiryo_path = dir.join("meiryo.ttc");
            if !db_has_font_path(fonts.db(), &yugoth_path)
                && !db_has_font_path(fonts.db(), &meiryo_path)
                && (load_windows_font_files_if_needed(fonts, &["YuGothR.ttc"])
                    || load_windows_font_files_if_needed(fonts, &["meiryo.ttc"]))
            {
                loaded = true;
            }
        } else if !files.is_empty() && load_windows_font_files_if_needed(fonts, &files) {
            loaded = true;
        }
        if loaded {
            return true;
        }
    }
    #[cfg(not(target_os = "windows"))]
    let _ = fonts;
    false
}

/// 保留接口兼容（当前按各 `FontSystem` 实例自身 `db` 状态去重，不再写全局静态未命中集合）。
pub(crate) fn record_uncovered_glyphs(_buffer: &Buffer) {}

/// 创建带 AFD 默认中文字体族与回退链的 `FontSystem`。
pub fn new_font_system() -> FontSystem {
    let locale = std::env::var("LANG")
        .ok()
        .map(|value| value.split('.').next().unwrap_or("").replace('_', "-"))
        .filter(|value| {
            !value.is_empty()
                && !value.eq_ignore_ascii_case("C")
                && !value.eq_ignore_ascii_case("POSIX")
        })
        .unwrap_or_else(|| "zh-CN".to_owned());
    new_font_system_with_locale(locale)
}

/// 使用指定 locale 创建带 AFD 默认中文字体族与回退链的 `FontSystem`。
pub fn new_font_system_with_locale(locale: String) -> FontSystem {
    let mut db = fontdb::Database::new();
    #[cfg(target_os = "windows")]
    {
        let _ = load_windows_font_files(&mut db, CORE_FONT_FILES);
        let extra = locale_extra_font_files(&locale);
        if !extra.is_empty() {
            let loaded = load_windows_font_files(&mut db, extra);
            if loaded == 0 && is_ja_locale(&locale) {
                let _ = load_windows_font_files(&mut db, &["meiryo.ttc"]);
            }
        }
        if db.is_empty() {
            db.load_system_fonts();
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        db.load_system_fonts();
    }

    if let Some(family) = [DEFAULT_SANS_FAMILY, "Microsoft YaHei", "Segoe UI"]
        .into_iter()
        .find(|&candidate| db_has_family(&db, candidate))
    {
        db.set_sans_serif_family(family);
    }
    if let Some(family) = ["Cascadia Mono", "Consolas"]
        .into_iter()
        .find(|&candidate| db_has_family(&db, candidate))
    {
        db.set_monospace_family(family);
    }
    if db_has_family(&db, "SimSun") {
        db.set_serif_family("SimSun");
    }

    FontSystem::new_with_locale_and_db_and_fallback(locale, db, AfFallback)
}

const SHAPE_RUN_TRIM_INTERVAL: u32 = 256;

thread_local! {
    static SHAPE_RUN_SINCE_TRIM: Cell<u32> = const { Cell::new(0) };
}

/// 裁剪字体匹配缓存（注：`glyphon 0.12.0` 未启用 `cosmic-text` 的 `shape-run-cache` feature，
/// `shape_run_cache` 实际占用 0 字节；此处经 `db_mut()` 清空 `font_matches_cache`，保留已加载字体面）。
pub fn trim_shape_run_cache(fonts: &mut FontSystem, _keep_ages: u64) {
    let _ = fonts.db_mut();
}

/// 重置字体匹配缓存（配合 `Renderer::trim_track_caches` 控制切歌场景塑形/光栅化内存上限）。
pub fn reset_shape_run_cache(fonts: &mut FontSystem) {
    let _ = fonts.db_mut();
}

pub(crate) fn note_shape_run_and_maybe_trim(fonts: &mut FontSystem) {
    let should_trim = SHAPE_RUN_SINCE_TRIM.with(|count| {
        let next = count.get().saturating_add(1);
        if next >= SHAPE_RUN_TRIM_INTERVAL {
            count.set(0);
            true
        } else {
            count.set(next);
            false
        }
    });
    if should_trim {
        let _ = fonts.db_mut();
    }
}

fn contains_han(text: &str) -> bool {
    text.chars().any(|ch| {
        matches!(
            ch as u32,
            0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0x20000..=0x2A6DF
        )
    })
}

#[cfg(target_os = "windows")]
fn contains_latin_or_ascii(text: &str) -> bool {
    text.chars()
        .any(|ch| ch.is_ascii_graphic() || matches!(ch as u32, 0x00C0..=0x024F | 0x1E00..=0x1EFF))
}

fn snap_static_weight(requested: u16, candidates: impl IntoIterator<Item = u16>) -> u16 {
    let mut best_nearest: Option<u16> = None;
    let mut best_le: Option<u16> = None;
    let mut best_lt_bold: Option<u16> = None;
    let mut lightest_any: Option<u16> = None;

    for candidate in candidates {
        if candidate == requested {
            return requested;
        }
        if candidate <= requested {
            best_le = Some(best_le.map_or(candidate, |prev| prev.max(candidate)));
        }
        if candidate < 700 {
            best_lt_bold = Some(best_lt_bold.map_or(candidate, |prev| prev.min(candidate)));
        }
        lightest_any = Some(lightest_any.map_or(candidate, |prev| prev.min(candidate)));

        let replace = match best_nearest {
            None => true,
            Some(prev) => {
                let cand_dist = candidate.abs_diff(requested);
                let prev_dist = prev.abs_diff(requested);
                cand_dist < prev_dist
                    || (cand_dist == prev_dist
                        && if requested >= 650 {
                            candidate > prev
                        } else {
                            candidate < prev
                        })
            }
        };
        if replace {
            best_nearest = Some(candidate);
        }
    }

    let resolved = if requested > 400 && requested < 650 {
        // Medium / Semibold 在缺乏对应静态字重时（如微软雅黑仅 290/400/700）禁止向上吸附至 Bold。
        best_le.or(best_lt_bold).or(lightest_any)
    } else {
        best_nearest
    };
    resolved.unwrap_or(requested).clamp(100, 900)
}

/// 对含 CJK 汉字的文本将请求字重对齐到目标汉族可用的静态字重，避免
/// `cosmic-text` 因严格字重过滤跳过微软雅黑并误回退至日文字体。
pub(crate) fn resolve_shaping_weight(
    fonts: &FontSystem,
    family: FontFamily<'_>,
    text: &str,
    requested_weight: u16,
) -> u16 {
    if text.is_empty() || !contains_han(text) {
        return requested_weight;
    }
    let requested = requested_weight.clamp(100, 900);
    let db = fonts.db();
    let han_families = han_fallback_families(fonts.locale());
    let Some(target_family) = (match family {
        FontFamily::Named(name)
            if han_families.contains(&name) && db_has_normal_family(db, name) =>
        {
            Some(name)
        }
        _ => han_families
            .iter()
            .copied()
            .find(|&candidate| db_has_normal_family(db, candidate)),
    }) else {
        return requested;
    };

    let weights = db.faces().filter_map(|face| {
        (face.style == fontdb::Style::Normal
            && face.families.iter().any(|(name, _)| name == target_family))
        .then_some(face.weight.0)
    });
    snap_static_weight(requested, weights)
}

/// 直通 alpha 的 sRGB 颜色。
pub type Color = [u8; 4];

/// 替换 RGBA 颜色的 alpha 通道（保留 RGB 通道不变）。
pub const fn with_alpha(color: Color, alpha: u8) -> Color {
    [color[0], color[1], color[2], alpha]
}

/// 逻辑像素（DIP）与物理像素（PX）换算因子（以 96 DPI 为 1.0 基线）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DpiScale {
    dpi: u32,
    factor: f32,
}

impl DpiScale {
    pub const BASE_DPI: u32 = 96;

    pub const fn from_dpi(dpi: u32) -> Self {
        let effective = if dpi < Self::BASE_DPI {
            Self::BASE_DPI
        } else {
            dpi
        };
        Self {
            dpi: effective,
            factor: effective as f32 / Self::BASE_DPI as f32,
        }
    }

    pub const fn dpi(self) -> u32 {
        self.dpi
    }

    pub const fn factor(self) -> f32 {
        self.factor
    }

    /// 将逻辑像素（DIP）按四舍五入换算为物理像素（PX）。
    pub fn dip_to_px(self, dip: f32) -> i32 {
        if dip.is_finite() {
            (dip * self.factor).round() as i32
        } else {
            0
        }
    }

    /// 将逻辑尺寸（DIP）换算为至少 `1 px` 的物理尺寸。
    pub fn dip_to_px_size(self, dip: f32) -> i32 {
        self.dip_to_px(dip).max(1)
    }

    /// 将整数物理像素（PX）换算为逻辑像素（DIP）。
    pub fn px_to_dip(self, px: i32) -> f32 {
        px as f32 / self.factor
    }

    /// 将浮点物理像素（PX）换算为逻辑像素（DIP）。
    pub fn px_to_dip_f32(self, px: f32) -> f32 {
        if px.is_finite() {
            px / self.factor
        } else {
            0.0
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    /// 逻辑像素矩形。
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn union(self, other: Self) -> Self {
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        Self::new(
            x,
            y,
            (self.x + self.w).max(other.x + other.w) - x,
            (self.y + self.h).max(other.y + other.h) - y,
        )
    }

    fn valid(self) -> bool {
        [self.x, self.y, self.w, self.h]
            .into_iter()
            .all(f32::is_finite)
            && self.w > 0.
            && self.h > 0.
    }
}

/// 三色标渐变。首尾位于 0 和 1，中间色标位置为 0 到 1 之间。
#[derive(Clone, Copy)]
pub struct Gradient {
    pub colors: [Color; 3],
    pub middle: f32,
}

/// 颜色与其在 0..=1 范围内的位置。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GradientStop {
    pub at: f32,
    pub color: Color,
}

/// 坐标以图元边界、路径边界或文字框归一化。
#[derive(Clone, Copy)]
pub enum GradientPosition {
    Linear { from: [f32; 2], to: [f32; 2] },
    Radial { center: [f32; 2], radii: [f32; 2] },
}

#[derive(Clone, Copy)]
pub enum Paint<'a> {
    Solid(Color),
    /// 描边位于轮廓内侧。
    Outline {
        color: Color,
        width_dip: f32,
    },
    /// 起止点是图元内归一化坐标。
    Linear {
        from: [f32; 2],
        to: [f32; 2],
        stops: Gradient,
    },
    /// 中心和半径是图元内归一化坐标。
    Radial {
        center: [f32; 2],
        radii: [f32; 2],
        stops: Gradient,
    },
    Image(&'a Image),
    Ramp {
        ramp: &'a GradientRamp,
        position: GradientPosition,
        dither: bool,
    },
    /// 采样已绘制为整帧背景的应用内图像。模糊半径以 DIP 计。
    Backdrop {
        source: &'a Image,
        tint: Color,
        blur_dip: f32,
    },
}

impl From<Color> for Paint<'_> {
    fn from(color: Color) -> Self {
        Self::Solid(color)
    }
}

/// 解析图元，尺寸和线宽使用 DIP。圆弧角度从右侧顺时针开始。
#[derive(Clone, Copy, Debug)]
pub enum Shape {
    Rectangle {
        radius_dip: f32,
    },
    Ellipse,
    Ring {
        width_dip: f32,
    },
    Arc {
        width_dip: f32,
        start: f32,
        sweep: f32,
        round: bool,
    },
    Superellipse {
        exponent: f32,
    },
}

pub struct Mesh(Vec<[f32; 2]>, Rect);

impl Mesh {
    /// 使用 lyon 填充 Bézier 路径。默认填充规则可通过 options 调整。
    pub fn fill(path: &Path, options: &FillOptions) -> Result<Self, String> {
        use lyon::tessellation::*;
        let mut mesh = VertexBuffers::<[f32; 2], u32>::new();
        FillTessellator::new()
            .tessellate_path(
                path,
                options,
                &mut BuffersBuilder::new(&mut mesh, |v: FillVertex<'_>| v.position().to_array()),
            )
            .map_err(|e| format!("path fill: {e:?}"))?;
        Ok(Self::unindex(mesh))
    }

    /// 使用 lyon 描边。宽度、端点、连接和容差由 options 提供。
    pub fn stroke(path: &Path, options: &StrokeOptions) -> Result<Self, String> {
        use lyon::tessellation::*;
        let mut mesh = VertexBuffers::<[f32; 2], u32>::new();
        StrokeTessellator::new()
            .tessellate_path(
                path,
                options,
                &mut BuffersBuilder::new(&mut mesh, |v: StrokeVertex<'_, '_>| {
                    v.position().to_array()
                }),
            )
            .map_err(|e| format!("path stroke: {e:?}"))?;
        Ok(Self::unindex(mesh))
    }

    /// 按 DIP 间隔与偏移生成虚线，描边端点和连接沿用 lyon 选项。
    pub fn dashed_stroke(
        path: &Path,
        options: &StrokeOptions,
        pattern_dip: &[f32],
        offset_dip: f32,
    ) -> Result<Self, String> {
        let dashed = dashes::split(path, pattern_dip, offset_dip, options.tolerance)?;
        Self::stroke(&dashed, options)
    }

    fn unindex(mesh: lyon::tessellation::VertexBuffers<[f32; 2], u32>) -> Self {
        let [min_x, min_y, max_x, max_y] = mesh.vertices.iter().fold(
            [
                f32::INFINITY,
                f32::INFINITY,
                f32::NEG_INFINITY,
                f32::NEG_INFINITY,
            ],
            |[left, top, right, bottom], &[x, y]| {
                [left.min(x), top.min(y), right.max(x), bottom.max(y)]
            },
        );
        Self(
            mesh.indices
                .into_iter()
                .map(|index| mesh.vertices[index as usize])
                .collect(),
            Rect::new(
                min_x,
                min_y,
                (max_x - min_x).max(f32::EPSILON),
                (max_y - min_y).max(f32::EPSILON),
            ),
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Label<'a> {
    pub text: &'a str,
    pub bounds: Rect,
    pub size: f32,
    pub color: Color,
    pub bold: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FontFamily<'a> {
    #[default]
    SansSerif,
    Monospace,
    Named(&'a str),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TextAlign {
    #[default]
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextSpec<'a> {
    pub text: &'a str,
    pub bounds: Rect,
    pub size_dip: f32,
    pub line_height_dip: Option<f32>,
    pub color: Color,
    pub weight: u16,
    pub family: FontFamily<'a>,
    pub align: TextAlign,
}

impl<'a> From<Label<'a>> for TextSpec<'a> {
    fn from(label: Label<'a>) -> Self {
        Self {
            text: label.text,
            bounds: label.bounds,
            size_dip: label.size,
            line_height_dip: None,
            color: label.color,
            weight: if label.bold { 600 } else { 400 },
            family: FontFamily::SansSerif,
            align: TextAlign::Left,
        }
    }
}

enum Command<'a> {
    Quad(Rect, Shape, Paint<'a>),
    Mesh(&'a Mesh, [f32; 2], Paint<'a>),
    OwnedMesh(Box<Mesh>, [f32; 2], Paint<'a>),
    Text(TextSpec<'a>),
    OwnedText(String, TextSpec<'a>),
    GlyphSprites(&'a [GlyphSprite]),
    Layer(Layer, Frame<'a>, Option<Frame<'a>>, Option<Box<Effect>>),
}

/// 图层合成算子。蒙版算子使用输入的 alpha 覆盖率。
#[repr(u32)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Blend {
    #[default]
    Over = 0,
    Replace = 1,
    Add = 2,
    Subtract = 3,
    Multiply = 4,
    MaskAdd = 5,
    MaskRemove = 6,
    MaskMultiply = 7,
}

/// 取样当前隔离组或已合成的下层。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EffectSource {
    Layer,
    Backdrop,
}

#[derive(Clone, Debug)]
pub enum Effect {
    Blur {
        source: EffectSource,
        radius_dip: f32,
    },
    BlurSaturated {
        source: EffectSource,
        radius_dip: f32,
        saturation: f32,
    },
    Bloom {
        source: EffectSource,
        radius_dip: f32,
        threshold: f32,
        intensity: f32,
    },
    Glass {
        radius_dip: f32,
        corner_dip: f32,
        tint: Color,
    },
    Wgsl {
        source: EffectSource,
        program: ShaderEffect,
        params: [f32; 4],
    },
    WgslWithData {
        source: EffectSource,
        program: ShaderEffect,
        params: [f32; 4],
        extra: [[f32; 4]; 6],
    },
}

/// 隔离图层的 DIP 边界与合成参数。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layer {
    pub bounds: Rect,
    pub opacity: f32,
    pub blend: Blend,
}

impl Layer {
    pub fn new(bounds: Rect) -> Self {
        Self {
            bounds,
            opacity: 1.,
            blend: Blend::Over,
        }
    }
}

/// 按写入顺序绘制的一帧。坐标和裁剪为 DIP。
pub struct Frame<'a> {
    pub dpi: u32,
    pub time: std::time::Duration,
    clip: Option<Rect>,
    commands: Vec<(Option<Rect>, Command<'a>)>,
    damage: Option<Rect>,
    show_damage: bool,
}

impl<'a> Frame<'a> {
    pub fn new(dpi: u32, time: std::time::Duration) -> Self {
        Self {
            dpi,
            time,
            clip: None,
            commands: Vec::new(),
            damage: None,
            show_damage: false,
        }
    }

    /// 为后续命令设置矩形裁剪，直到下次更改。
    pub fn clip(&mut self, clip: Option<Rect>) {
        self.clip = clip;
    }

    /// 返回当前生效的矩形裁剪（供局部临时切换后恢复外层裁剪）。
    pub fn current_clip(&self) -> Option<Rect> {
        self.clip
    }

    /// 标注连续帧中的变更范围。移动或移除时要包含旧边界。
    /// 完整命令仍须提交，以便恢复重叠图层和效果。
    pub fn damage(&mut self, changed: Rect) {
        if changed.valid() {
            self.damage = Some(
                self.damage
                    .map_or(changed, |previous| previous.union(changed)),
            );
        }
    }

    /// 在解析输出中显示重绘边界，留存纹理不含标记。
    pub fn show_damage(&mut self, show: bool) {
        self.show_damage = show;
    }

    pub fn quad(&mut self, rect: Rect, radius: f32, paint: impl Into<Paint<'a>>) {
        let shape = if radius == f32::INFINITY {
            Shape::Ellipse
        } else {
            Shape::Rectangle { radius_dip: radius }
        };
        self.shape(rect, shape, paint);
    }

    pub fn shape(&mut self, rect: Rect, shape: Shape, paint: impl Into<Paint<'a>>) {
        if rect.valid() {
            self.commands
                .push((self.clip, Command::Quad(rect, shape, paint.into())));
        }
    }

    pub fn ellipse(&mut self, rect: Rect, paint: impl Into<Paint<'a>>) {
        self.shape(rect, Shape::Ellipse, paint);
    }

    pub fn mesh(&mut self, mesh: &'a Mesh, offset: [f32; 2], color: Color) {
        self.mesh_paint(mesh, offset, color);
    }

    pub fn mesh_paint(&mut self, mesh: &'a Mesh, offset: [f32; 2], paint: impl Into<Paint<'a>>) {
        self.commands
            .push((self.clip, Command::Mesh(mesh, offset, paint.into())));
    }

    /// 使用 lyon `Mesh::fill` 填充任意闭合多边形（UV 按多边形自身包围盒归一化）。
    pub fn fill_polygon(&mut self, points: &[[f32; 2]], paint: impl Into<Paint<'a>>) {
        self.fill_polygon_with_bounds(points, None, paint);
    }

    /// 使用 lyon `Mesh::fill` 填充任意闭合多边形，并将渐变 UV 锚定到 `uv_bounds`。
    pub fn fill_polygon_in_bounds(
        &mut self,
        points: &[[f32; 2]],
        uv_bounds: Rect,
        paint: impl Into<Paint<'a>>,
    ) {
        self.fill_polygon_with_bounds(points, Some(uv_bounds), paint);
    }

    fn fill_polygon_with_bounds(
        &mut self,
        points: &[[f32; 2]],
        uv_bounds: Option<Rect>,
        paint: impl Into<Paint<'a>>,
    ) {
        if points.len() < 3 || !points.iter().all(|&[x, y]| x.is_finite() && y.is_finite()) {
            return;
        }
        let mut builder = Path::builder();
        builder.begin(lyon::math::point(points[0][0], points[0][1]));
        for &[x, y] in &points[1..] {
            builder.line_to(lyon::math::point(x, y));
        }
        builder.close();
        if let Ok(mut mesh) = Mesh::fill(&builder.build(), &FillOptions::default())
            && !mesh.0.is_empty()
        {
            if let Some(bounds) = uv_bounds
                && bounds.valid()
            {
                mesh.1 = bounds;
            }
            self.commands.push((
                self.clip,
                Command::OwnedMesh(Box::new(mesh), [0.0, 0.0], paint.into()),
            ));
        }
    }

    pub fn text(&mut self, label: Label<'a>) {
        self.text_spec(label.into());
    }

    pub fn text_spec(&mut self, spec: TextSpec<'a>) {
        if spec.bounds.valid()
            && spec.size_dip.is_finite()
            && spec.size_dip > 0.
            && spec
                .line_height_dip
                .is_none_or(|lh| lh.is_finite() && lh > 0.)
        {
            self.commands.push((self.clip, Command::Text(spec)));
        }
    }

    /// 提交持有所有权文本的排版指令（适用于绘制期临时格式化的时间刻度/标签）。
    pub fn text_spec_owned(&mut self, text: String, spec: TextSpec<'a>) {
        if spec.bounds.valid()
            && spec.size_dip.is_finite()
            && spec.size_dip > 0.
            && spec
                .line_height_dip
                .is_none_or(|lh| lh.is_finite() && lh > 0.)
        {
            self.commands
                .push((self.clip, Command::OwnedText(text, spec)));
        }
    }

    /// 通过文字覆盖率绘制画刷。常规 `text` 保留 Emoji 自身颜色。
    pub fn text_paint(&mut self, label: Label<'a>, paint: impl Into<Paint<'a>>) {
        self.text_spec_paint(label.into(), paint);
    }

    /// 通过富排印文字覆盖率绘制画刷。常规 `text_spec` 保留 Emoji 自身颜色。
    pub fn text_spec_paint(&mut self, spec: TextSpec<'a>, paint: impl Into<Paint<'a>>) {
        let mut mask = Self::new(self.dpi, self.time);
        mask.text_spec(TextSpec {
            color: [255, 255, 255, spec.color[3]],
            ..spec
        });
        let mut fill = Self::new(self.dpi, self.time);
        fill.quad(spec.bounds, 0., paint);
        self.layer(Layer::new(spec.bounds), fill, Some(mask));
    }

    /// 提交一批可变换字形精灵（支持亚像素平移、缩放、旋转、模糊与辉光）。
    pub fn glyph_sprites(&mut self, sprites: &'a [GlyphSprite]) {
        if !sprites.is_empty() {
            self.commands
                .push((self.clip, Command::GlyphSprites(sprites)));
        }
    }

    /// 在当前顺序插入隔离组。内容与可选蒙版使用父帧的 DIP、DPI 和帧时间。
    pub fn layer(&mut self, layer: Layer, content: Frame<'a>, mask: Option<Frame<'a>>) {
        self.push_layer(layer, content, mask, None);
    }

    /// 按图层边界应用效果。可嵌套图层以串联效果。
    pub fn effect(
        &mut self,
        layer: Layer,
        content: Frame<'a>,
        mask: Option<Frame<'a>>,
        effect: Effect,
    ) {
        self.push_layer(layer, content, mask, Some(effect));
    }

    fn push_layer(
        &mut self,
        layer: Layer,
        content: Frame<'a>,
        mask: Option<Frame<'a>>,
        effect: Option<Effect>,
    ) {
        if layer.bounds.valid() && layer.opacity.is_finite() && layer.opacity > 0. {
            self.commands.push((
                self.clip,
                Command::Layer(layer, content, mask, effect.map(Box::new)),
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snap_static_weight_never_promotes_medium_or_semibold_to_bold() {
        let yahei = [290u16, 400, 700];
        assert_eq!(snap_static_weight(300, yahei), 290);
        assert_eq!(snap_static_weight(400, yahei), 400);
        assert_eq!(snap_static_weight(500, yahei), 400);
        assert_eq!(snap_static_weight(550, yahei), 400);
        assert_eq!(snap_static_weight(600, yahei), 400);
        assert_eq!(snap_static_weight(650, yahei), 700);
        assert_eq!(snap_static_weight(700, yahei), 700);
        assert_eq!(snap_static_weight(800, yahei), 700);

        let cjk_four = [300u16, 400, 500, 700];
        assert_eq!(snap_static_weight(500, cjk_four), 500);
        assert_eq!(snap_static_weight(600, cjk_four), 500);
        assert_eq!(snap_static_weight(700, cjk_four), 700);

        let cjk_five = [300u16, 400, 500, 600, 700];
        assert_eq!(snap_static_weight(600, cjk_five), 600);
        assert_eq!(snap_static_weight(700, cjk_five), 700);

        assert_eq!(snap_static_weight(600, [700u16]), 700);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn resolve_shaping_weight_keeps_han_normal_until_explicit_bold() {
        let mut fonts = new_font_system_with_locale("zh-CN".to_owned());
        let family = FontFamily::Named(DEFAULT_SANS_FAMILY);
        assert_eq!(
            resolve_shaping_weight(&fonts, family, "常规文案提示", 600),
            400
        );
        // 显式 Bold（>= 650）触发按需补载 msyhbd.ttc 后解析到 700；Medium/Semibold 仍不向上吸附至 700。
        ensure_fonts_for_weight(&mut fonts, 700, "显式加粗");
        assert_eq!(resolve_shaping_weight(&fonts, family, "显式加粗", 700), 700);
        assert_eq!(
            resolve_shaping_weight(&fonts, family, "常规文案提示", 500),
            400
        );
        assert_eq!(
            resolve_shaping_weight(&fonts, family, "常规文案提示", 600),
            400
        );
        assert_eq!(
            resolve_shaping_weight(&fonts, family, "Hello 600", 600),
            600
        );
    }

    #[test]
    fn han_fallback_prefers_simplified_chinese_by_default() {
        assert_eq!(han_fallback_families("zh-CN")[0], DEFAULT_SANS_FAMILY);
        assert_eq!(han_fallback_families("en-US")[0], DEFAULT_SANS_FAMILY);
        assert_eq!(han_fallback_families("zh-TW")[0], "Microsoft JhengHei UI");
        assert_eq!(han_fallback_families("zh-HK")[0], "MingLiU_HKSCS");
        assert_eq!(han_fallback_families("ja")[0], "Yu Gothic UI");
        assert_eq!(han_fallback_families("ko")[0], "Malgun Gothic");
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn curated_core_fonts_stay_compact_and_supplement_on_demand() {
        let mut fonts = new_font_system_with_locale("zh-CN".to_owned());
        let initial_faces = fonts.db().faces().count();
        assert!(
            initial_faces > 0 && initial_faces < 120,
            "expected compact core font set (<120 faces), got {initial_faces}"
        );
        assert!(db_has_family(fonts.db(), DEFAULT_SANS_FAMILY));
        assert!(db_has_family(fonts.db(), "Segoe UI"));
        assert!(
            !db_has_family(fonts.db(), "Segoe UI Emoji"),
            "emoji font should be loaded lazily on demand"
        );
        assert!(
            db_has_family(fonts.db(), "Cascadia Mono") || db_has_family(fonts.db(), "Consolas")
        );

        // 中文、西文、Emoji、等宽、日文假名与韩文塑形无缺失字形。
        let samples = [
            (
                "AF-Desktop 正在播放",
                FontFamily::Named(DEFAULT_SANS_FAMILY),
                400,
            ),
            (
                "AF-Desktop 正在播放",
                FontFamily::Named(DEFAULT_SANS_FAMILY),
                700,
            ),
            ("Hello 🎵✨ 12:34", FontFamily::SansSerif, 400),
            ("01:23 / 04:56", FontFamily::Monospace, 400),
            ("ひらがな カタカナ", FontFamily::SansSerif, 400),
            ("한국어 테스트", FontFamily::SansSerif, 400),
        ];
        for (text, family, weight) in samples {
            let line = shape_line(&mut fonts, text, 14.0, weight, family);
            assert!(
                !line.glyphs.is_empty(),
                "expected glyphs for '{text}' ({family:?})"
            );
            assert!(
                line.glyphs.iter().all(|g| g.glyph_id != 0),
                "unexpected missing glyph (id 0) in '{text}' ({family:?})"
            );
        }
        assert!(db_has_family(fonts.db(), "Segoe UI Emoji"));

        // 按需补载常见字体 Arial 与不存在字体族。
        assert!(ensure_font_family(&mut fonts, "Arial"));
        assert!(!ensure_font_family(
            &mut fonts,
            "__AFD_NonExistent_Font_XYZ__"
        ));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn separate_font_system_instances_do_not_pollute_each_other() {
        let mut fonts_a = new_font_system_with_locale("zh-CN".to_owned());
        // 实例 A 触发完整系统字体索引扫描并查询不存在字体。
        assert!(!ensure_font_family(
            &mut fonts_a,
            "__AFD_NonExistent_Instance_A__"
        ));

        // 实例 B 是全新紧凑实例，仍须能从只读系统索引补载未在核心/别名表中的系统字体。
        let mut fonts_b = new_font_system_with_locale("zh-CN".to_owned());
        let extra_family = SYSTEM_FONT_INDEX
            .keys()
            .find(|key| {
                !db_has_family_ignore_ascii_case(fonts_b.db(), key)
                    && !FAMILY_FILE_ALIASES
                        .iter()
                        .any(|(alias, _)| alias.eq_ignore_ascii_case(key))
            })
            .cloned();
        if let Some(family) = extra_family {
            assert!(
                ensure_font_family(&mut fonts_b, &family),
                "instance B must independently load system font '{family}' after instance A scanned"
            );
            assert!(db_has_family_ignore_ascii_case(fonts_b.db(), &family));
            // 隔离验证：实例 B 加载的字体不应影响实例 A 的数据库。
            assert!(!db_has_family_ignore_ascii_case(fonts_a.db(), &family));
        }

        // 缺失字形补载在各自实例独立生效，互不阻塞（以仅含西文的 DB 起步避免 cosmic-text 无默认字体 panic）。
        let mut db_a = fontdb::Database::new();
        let mut db_b = fontdb::Database::new();
        if load_windows_font_files(&mut db_a, &["arial.ttf"]) > 0
            && load_windows_font_files(&mut db_b, &["arial.ttf"]) > 0
        {
            let mut empty_a = FontSystem::new_with_locale_and_db_and_fallback(
                "zh-CN".to_owned(),
                db_a,
                AfFallback,
            );
            let mut empty_b = FontSystem::new_with_locale_and_db_and_fallback(
                "zh-CN".to_owned(),
                db_b,
                AfFallback,
            );
            let line_a = shape_line(&mut empty_a, "中文", 14.0, 400, FontFamily::SansSerif);
            let line_b = shape_line(&mut empty_b, "中文", 14.0, 400, FontFamily::SansSerif);
            assert!(line_a.glyphs.iter().all(|g| g.glyph_id != 0));
            assert!(line_b.glyphs.iter().all(|g| g.glyph_id != 0));
        }
    }

    #[test]
    fn fallback_files_for_chars_maps_unicode_blocks_and_dedups_without_pua_scan() {
        assert_eq!(
            fallback_files_for_chars(&['中']),
            vec!["simsun.ttc", "Deng.ttf", "simhei.ttf"]
        );
        assert_eq!(
            fallback_files_for_chars(&['\u{20000}']),
            vec!["simsunb.ttf", "SimsunExtG.ttf"]
        );
        assert_eq!(fallback_files_for_chars(&['あ', 'ア']), vec!["YuGothR.ttc"]);
        assert_eq!(fallback_files_for_chars(&['한']), vec!["malgun.ttf"]);
        assert_eq!(
            fallback_files_for_chars(&['🎵']),
            vec!["seguisym.ttf", "seguiemj.ttf", "seguihis.ttf"]
        );
        assert_eq!(
            fallback_files_for_chars(&['中', '\u{20000}', '文', '🎵', '\u{20001}', '✨']),
            vec![
                "simsun.ttc",
                "Deng.ttf",
                "simhei.ttf",
                "simsunb.ttf",
                "SimsunExtG.ttf",
                "seguisym.ttf",
                "seguiemj.ttf",
                "seguihis.ttf",
            ]
        );
        assert!(fallback_files_for_chars(&['\u{E000}', '\u{F8FF}', 'A']).is_empty());
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn japanese_text_loads_at_most_one_japanese_font_file() {
        let mut fonts = new_font_system_with_locale("zh-CN".to_owned());
        let line = shape_line(
            &mut fonts,
            "ひらがな カタカナ",
            14.0,
            400,
            FontFamily::SansSerif,
        );
        assert!(
            !line.glyphs.is_empty(),
            "expected shaped glyphs for Japanese kana"
        );
        assert!(
            line.glyphs.iter().all(|g| g.glyph_id != 0),
            "unexpected missing glyph (id 0) in Japanese kana"
        );

        let jp_font_files: HashSet<String> = fonts
            .db()
            .faces()
            .filter_map(|face| match &face.source {
                fontdb::Source::File(p) | fontdb::Source::SharedFile(p, _) => p
                    .file_name()
                    .and_then(|name| name.to_str())
                    .map(|name| name.to_ascii_lowercase()),
                fontdb::Source::Binary(_) => None,
            })
            .filter(|name| name.starts_with("yugoth") || name.starts_with("meiryo"))
            .collect();
        assert!(
            jp_font_files.len() <= 1,
            "expected at most 1 Japanese font file loaded, got {jp_font_files:?}"
        );
    }

    #[test]
    fn shape_run_cache_trim_reset_and_periodic_trim_keep_shaping_healthy() {
        let mut fonts = new_font_system_with_locale("zh-CN".to_owned());

        let initial = shape_line(&mut fonts, "AFD initial", 14.0, 400, FontFamily::SansSerif);
        assert!(!initial.glyphs.is_empty());

        for _ in 0..(SHAPE_RUN_TRIM_INTERVAL + 16) {
            note_shape_run_and_maybe_trim(&mut fonts);
        }
        let after_auto_trim = shape_line(
            &mut fonts,
            "after auto trim",
            14.0,
            400,
            FontFamily::SansSerif,
        );
        assert!(!after_auto_trim.glyphs.is_empty());

        trim_shape_run_cache(&mut fonts, 2);
        let after_trim = shape_line(
            &mut fonts,
            "trim check 123",
            14.0,
            400,
            FontFamily::SansSerif,
        );
        assert!(!after_trim.glyphs.is_empty());

        reset_shape_run_cache(&mut fonts);
        let after_reset = shape_line(
            &mut fonts,
            "reset check 456",
            14.0,
            400,
            FontFamily::SansSerif,
        );
        assert!(!after_reset.glyphs.is_empty());
    }

    #[test]
    fn fill_polygon_builds_owned_mesh_and_skips_invalid_inputs() {
        let mut frame = Frame::new(96, std::time::Duration::ZERO);
        let clip = Rect::new(1.0, 2.0, 40.0, 30.0);
        frame.clip(Some(clip));
        assert_eq!(frame.current_clip(), Some(clip));

        frame.fill_polygon(
            &[[0.0, 0.0], [10.0, 0.0]],
            Paint::Solid([255, 255, 255, 255]),
        );
        frame.fill_polygon(
            &[[0.0, 0.0], [f32::NAN, 1.0], [10.0, 10.0]],
            Paint::Solid([255, 255, 255, 255]),
        );
        assert!(frame.commands.is_empty());

        let tri = [[2.0, 10.0], [20.0, 2.0], [30.0, 20.0]];
        frame.fill_polygon(&tri, Paint::Solid([255, 255, 255, 255]));
        assert_eq!(frame.commands.len(), 1);
        match &frame.commands[0].1 {
            Command::OwnedMesh(mesh, offset, _) => {
                assert!(!mesh.0.is_empty());
                assert_eq!(*offset, [0.0, 0.0]);
            }
            _ => panic!("expected OwnedMesh command"),
        }

        let bounds = Rect::new(0.0, 0.0, 40.0, 30.0);
        frame.fill_polygon_in_bounds(&tri, bounds, Paint::Solid([255, 255, 255, 255]));
        assert_eq!(frame.commands.len(), 2);
        match &frame.commands[1].1 {
            Command::OwnedMesh(mesh, _, _) => assert_eq!(mesh.1, bounds),
            _ => panic!("expected OwnedMesh command"),
        }
    }
}
