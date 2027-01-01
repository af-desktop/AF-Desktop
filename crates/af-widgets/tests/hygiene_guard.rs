//! 轻量工程卫生与棘轮门禁（纳入 `cargo test`）：
//! 1. 纯生产 `.rs` 文件（剥离 `#[cfg(test)]` 块）新建 ≤ 800 行，存量超标老文件按棘轮基线表只减不增（+50 行缓冲）；
//! 2. 拦截 `af-host` 与 `af-widgets` 生产代码新增本地 `fn with_alpha(` 或重复定义 `const WHEEL_NOTCH`。

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

const MAX_NEW_PROD_LINES: usize = 800;
const LEGACY_BUFFER_LINES: usize = 50;

/// 存量超 800 行纯生产代码的棘轮基线表（键为仓库相对路径，值为当前基线纯生产行数；允许 +50 行缓冲，只减不增）。
const LEGACY_LINE_RATCHET: &[(&str, usize)] = &[
    ("apps/af-cli/src/lib.rs", 834),
    ("apps/af-host/src/native/acceptance_export.rs", 5502),
    ("apps/af-host/src/native/acceptance_gate.rs", 2824),
    ("apps/af-host/src/native/bg_sampler.rs", 964),
    ("apps/af-host/src/native/controls.rs", 1551),
    ("apps/af-host/src/native/design_lab/scene.rs", 2073),
    ("apps/af-host/src/native/design_lab/window.rs", 854),
    ("apps/af-host/src/native/design_lab.rs", 917),
    ("apps/af-host/src/native/desktop_card/demo.rs", 1096),
    ("apps/af-host/src/native/desktop_card/host.rs", 1465),
    ("apps/af-host/src/native/desktop_card/layout.rs", 1421),
    ("apps/af-host/src/native/desktop_card_shell.rs", 2190),
    ("apps/af-host/src/native/desktop_loop.rs", 3987),
    ("apps/af-host/src/native/gpu_context.rs", 1231),
    ("apps/af-host/src/native/host.rs", 4288),
    ("apps/af-host/src/native/hover_bar.rs", 4473),
    ("apps/af-host/src/native/input.rs", 2489),
    ("apps/af-host/src/native/media.rs", 3105),
    ("apps/af-host/src/native/menu.rs", 1497),
    ("apps/af-host/src/native/overlays/audio_control.rs", 2379),
    ("apps/af-host/src/native/overlays/compact_audio.rs", 1115),
    ("apps/af-host/src/native/overlays/export.rs", 1867),
    ("apps/af-host/src/native/overlays/menu_popup.rs", 1534),
    ("apps/af-host/src/native/overlays/surface.rs", 1685),
    ("apps/af-host/src/native/overlays/track_toast.rs", 1250),
    ("apps/af-host/src/native/preferences.rs", 1895),
    ("apps/af-host/src/native/probe.rs", 885),
    ("apps/af-host/src/native/render/media.rs", 2389),
    ("apps/af-host/src/native/render/replica.rs", 1650),
    ("apps/af-host/src/native/render/visual.rs", 1215),
    ("apps/af-host/src/native/taskbar_export.rs", 3470),
    ("apps/af-host/src/native/timer_card/host.rs", 843),
    ("apps/af-host/src/native/win32.rs", 959),
    ("apps/af-runtime/src/audio/core/loopback.rs", 1483),
    ("apps/af-runtime/src/http/client.rs", 1348),
    ("apps/af-runtime/src/kugou.rs", 1205),
    ("apps/af-runtime/src/lyrics/apple_music.rs", 1137),
    ("apps/af-runtime/src/lyrics/coordinator.rs", 991),
    ("apps/af-runtime/src/metrics/windows.rs", 1090),
    ("apps/af-runtime/src/netease.rs", 857),
    ("apps/af-runtime/src/pipe/bus.rs", 1098),
    ("apps/af-runtime/src/pipe/dispatch.rs", 1127),
    ("apps/af-runtime/src/pipe.rs", 867),
    ("apps/af-runtime/src/safe_mode.rs", 1292),
    ("apps/af-runtime/src/smtc.rs", 1453),
    ("apps/af-runtime/src/smtc_worker.rs", 954),
    ("apps/af-settings/src/pages/media_control.rs", 2151),
    ("apps/af-settings/src/window.rs", 2623),
    ("crates/af-contract/src/settings.rs", 1665),
    ("crates/af-lyrics/src/simplified.rs", 1386),
    ("crates/af-render/src/gpu/glyphs.rs", 1555),
    ("crates/af-render/src/gpu.rs", 1348),
    ("crates/af-render/src/lib.rs", 1479),
    ("crates/af-skin/src/hct.rs", 1150),
    ("crates/af-skin/src/lib.rs", 1326),
    ("crates/af-widgets/src/lyric_view.rs", 3423),
    ("crates/af-widgets/src/spectrum_view/mod.rs", 1122),
    ("crates/af-widgets/src/spectrum_view/styles.rs", 895),
    ("crates/af-widgets/src/ui/layout.rs", 805),
];

fn collect_prod_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if path
                .file_name()
                .is_some_and(|n| n == "tests" || n == "examples" || n == "benches")
            {
                continue;
            }
            collect_prod_rs_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if name == "tests.rs" || name.ends_with("_tests.rs") {
                continue;
            }
            out.push(path);
        }
    }
}

fn is_ident_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn is_ident_char_before(bytes: &[u8], idx: usize) -> bool {
    idx > 0 && is_ident_char(bytes[idx - 1])
}

/// 剥离 `#[cfg(test)]` 关联的整个 item（不保留其换行，用于精确统计纯生产代码行数），
/// 同时可选择将注释与字面量替换为空格用于代码模式扫描。
fn strip_cfg_test_items(source: &str, blank_comments_and_strings: bool) -> String {
    let bytes = source.as_bytes();
    let len = bytes.len();
    let mut out = Vec::with_capacity(len);
    let mut i = 0;

    while i < len {
        // 行注释 //
        if bytes[i] == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
            while i < len && bytes[i] != b'\n' {
                out.push(if blank_comments_and_strings {
                    b' '
                } else {
                    bytes[i]
                });
                i += 1;
            }
            continue;
        }
        // 嵌套块注释 /* ... */
        if bytes[i] == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            let mut depth = 1usize;
            for _ in 0..2 {
                out.push(if blank_comments_and_strings {
                    b' '
                } else {
                    bytes[i]
                });
                i += 1;
            }
            while i < len && depth > 0 {
                if bytes[i] == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
                    depth += 1;
                    for _ in 0..2 {
                        out.push(if blank_comments_and_strings {
                            b' '
                        } else {
                            bytes[i]
                        });
                        i += 1;
                    }
                } else if bytes[i] == b'*' && i + 1 < len && bytes[i + 1] == b'/' {
                    depth -= 1;
                    for _ in 0..2 {
                        out.push(if blank_comments_and_strings {
                            b' '
                        } else {
                            bytes[i]
                        });
                        i += 1;
                    }
                } else {
                    let b = bytes[i];
                    out.push(if blank_comments_and_strings && b != b'\n' {
                        b' '
                    } else {
                        b
                    });
                    i += 1;
                }
            }
            continue;
        }
        // 原始字符串 r#"..."# / br#"..."#
        if (bytes[i] == b'r' || (bytes[i] == b'b' && i + 1 < len && bytes[i + 1] == b'r'))
            && !is_ident_char_before(bytes, i)
        {
            let prefix_len = if bytes[i] == b'b' { 2 } else { 1 };
            let mut j = i + prefix_len;
            let mut hashes = 0usize;
            while j < len && bytes[j] == b'#' {
                hashes += 1;
                j += 1;
            }
            if j < len && bytes[j] == b'"' {
                while i <= j {
                    out.push(if blank_comments_and_strings {
                        b' '
                    } else {
                        bytes[i]
                    });
                    i += 1;
                }
                while i < len {
                    if bytes[i] == b'"' {
                        let mut matched = 0usize;
                        while matched < hashes
                            && i + 1 + matched < len
                            && bytes[i + 1 + matched] == b'#'
                        {
                            matched += 1;
                        }
                        if matched == hashes {
                            for _ in 0..=hashes {
                                out.push(if blank_comments_and_strings {
                                    b' '
                                } else {
                                    bytes[i]
                                });
                                i += 1;
                            }
                            break;
                        }
                    }
                    let b = bytes[i];
                    out.push(if blank_comments_and_strings && b != b'\n' {
                        b' '
                    } else {
                        b
                    });
                    i += 1;
                }
                continue;
            }
        }
        // 普通字符串 "..."
        if bytes[i] == b'"' && !(i > 0 && bytes[i - 1] == b'\'') {
            out.push(if blank_comments_and_strings {
                b' '
            } else {
                b'"'
            });
            i += 1;
            while i < len {
                if bytes[i] == b'\\' && i + 1 < len {
                    for _ in 0..2 {
                        let b = bytes[i];
                        out.push(if blank_comments_and_strings && b != b'\n' {
                            b' '
                        } else {
                            b
                        });
                        i += 1;
                    }
                    continue;
                }
                let b = bytes[i];
                out.push(if blank_comments_and_strings && b != b'\n' {
                    b' '
                } else {
                    b
                });
                i += 1;
                if b == b'"' {
                    break;
                }
            }
            continue;
        }
        // 字符字面量 'x' / '\n'
        if bytes[i] == b'\'' && i + 2 < len {
            let char_end = if bytes[i + 1] == b'\\' {
                let mut k = i + 2;
                while k < len && bytes[k] != b'\'' && bytes[k] != b'\n' && k - i <= 12 {
                    k += 1;
                }
                (k < len && bytes[k] == b'\'').then_some(k)
            } else if bytes[i + 2] == b'\'' {
                Some(i + 2)
            } else {
                None
            };
            if let Some(end) = char_end {
                while i <= end {
                    out.push(if blank_comments_and_strings {
                        b' '
                    } else {
                        bytes[i]
                    });
                    i += 1;
                }
                continue;
            }
        }
        // #[cfg(test)] item
        if bytes[i..].starts_with(b"#[cfg(test)]") {
            let mut k = i + "#[cfg(test)]".len();
            loop {
                while k < len && bytes[k].is_ascii_whitespace() {
                    k += 1;
                }
                if k + 1 < len && bytes[k] == b'/' && bytes[k + 1] == b'/' {
                    while k < len && bytes[k] != b'\n' {
                        k += 1;
                    }
                    continue;
                }
                if k < len && bytes[k] == b'#' && k + 1 < len && bytes[k + 1] == b'[' {
                    let mut adepth = 1usize;
                    k += 2;
                    while k < len && adepth > 0 {
                        if bytes[k] == b'[' {
                            adepth += 1;
                        } else if bytes[k] == b']' {
                            adepth -= 1;
                        }
                        k += 1;
                    }
                    continue;
                }
                break;
            }
            let mut brace_depth = 0usize;
            let mut saw_brace = false;
            while k < len {
                let b = bytes[k];
                if b == b'/' && k + 1 < len && bytes[k + 1] == b'/' {
                    while k < len && bytes[k] != b'\n' {
                        k += 1;
                    }
                    continue;
                }
                if b == b'/' && k + 1 < len && bytes[k + 1] == b'*' {
                    let mut cdepth = 1usize;
                    k += 2;
                    while k < len && cdepth > 0 {
                        if bytes[k] == b'/' && k + 1 < len && bytes[k + 1] == b'*' {
                            cdepth += 1;
                            k += 2;
                        } else if bytes[k] == b'*' && k + 1 < len && bytes[k + 1] == b'/' {
                            cdepth -= 1;
                            k += 2;
                        } else {
                            k += 1;
                        }
                    }
                    continue;
                }
                if b == b'"' {
                    k += 1;
                    while k < len {
                        if bytes[k] == b'\\' && k + 1 < len {
                            k += 2;
                            continue;
                        }
                        let ch = bytes[k];
                        k += 1;
                        if ch == b'"' {
                            break;
                        }
                    }
                    continue;
                }
                if b == b'{' {
                    saw_brace = true;
                    brace_depth += 1;
                } else if b == b'}' && saw_brace {
                    brace_depth -= 1;
                    if brace_depth == 0 {
                        k += 1;
                        break;
                    }
                } else if b == b';' && !saw_brace {
                    k += 1;
                    break;
                }
                k += 1;
            }
            if blank_comments_and_strings {
                for &b in &bytes[i..k] {
                    out.push(if b == b'\n' { b'\n' } else { b' ' });
                }
            }
            i = k;
            continue;
        }

        out.push(bytes[i]);
        i += 1;
    }

    String::from_utf8_lossy(&out).into_owned()
}

fn count_prod_lines(source: &str) -> usize {
    let prod = strip_cfg_test_items(source, false);
    prod.lines().count()
}

fn line_number_at(source: &str, byte_idx: usize) -> usize {
    source[..byte_idx.min(source.len())]
        .bytes()
        .filter(|&b| b == b'\n')
        .count()
        + 1
}

#[test]
fn production_file_line_ratchet() {
    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut files = Vec::new();
    for dir in ["apps", "crates"] {
        collect_prod_rs_files(&repo_root.join(dir), &mut files);
    }
    files.sort();
    assert!(!files.is_empty(), "expected production Rust sources");

    let ratchet: HashMap<&str, usize> = LEGACY_LINE_RATCHET.iter().copied().collect();
    let mut violations = Vec::new();
    for path in files {
        let rel = path
            .strip_prefix(&repo_root)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        let content = fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {rel}: {e}"));
        let prod_lines = count_prod_lines(&content);
        if let Some(&baseline) = ratchet.get(rel.as_str()) {
            let cap = baseline + LEGACY_BUFFER_LINES;
            if prod_lines > cap {
                violations.push(format!(
                    "  (\"{rel}\", {prod_lines}), // exceeded ratchet cap {cap} (baseline {baseline} + {LEGACY_BUFFER_LINES})"
                ));
            }
        } else if prod_lines > MAX_NEW_PROD_LINES {
            violations.push(format!("  (\"{rel}\", {prod_lines}),"));
        }
    }

    assert!(
        violations.is_empty(),
        "production .rs file line ratchet exceeded (new files <= {MAX_NEW_PROD_LINES}, legacy <= baseline + {LEGACY_BUFFER_LINES}):\n{}",
        violations.join("\n")
    );
}

#[test]
fn no_duplicate_with_alpha_or_wheel_notch_in_host_and_widgets() {
    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut files = Vec::new();
    for dir in ["apps/af-host/src", "crates/af-widgets/src"] {
        collect_prod_rs_files(&repo_root.join(dir), &mut files);
    }
    files.sort();
    assert!(!files.is_empty(), "expected host/widgets Rust sources");

    let mut violations = Vec::new();
    for path in files {
        let rel = path
            .strip_prefix(&repo_root)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        let content = fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {rel}: {e}"));
        let cleaned = strip_cfg_test_items(&content, true);

        if let Some(pos) = cleaned.find("fn with_alpha(") {
            violations.push(format!(
                "  {rel}:{}: forbidden local `fn with_alpha(` (use `af_render::with_alpha`)",
                line_number_at(&cleaned, pos)
            ));
        }

        if rel != "crates/af-widgets/src/ui/interaction.rs"
            && let Some(pos) = cleaned.find("const WHEEL_NOTCH")
        {
            violations.push(format!(
                "  {rel}:{}: forbidden duplicate `const WHEEL_NOTCH` (use `af_widgets::ui::WHEEL_NOTCH`)",
                line_number_at(&cleaned, pos)
            ));
        }
    }

    assert!(
        violations.is_empty(),
        "found forbidden duplicate helpers in af-host/af-widgets:\n{}",
        violations.join("\n")
    );
}
