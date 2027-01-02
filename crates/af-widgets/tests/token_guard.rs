//! 轻量防复发门禁：扫描 `crates/af-widgets/src/` 生产代码，拦截新增裸字号、裸字重与裸 RGBA 色值。

use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, PartialEq, Eq)]
struct Violation {
    file: String,
    line: usize,
    reason: String,
}

fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if path.file_name().is_some_and(|n| n == "tests") {
                continue;
            }
            collect_rs_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs")
            && path.file_name().is_some_and(|n| n != "tests.rs")
        {
            out.push(path);
        }
    }
}

/// 剥离注释、字符串/字符字面量及 `#[cfg(test)]` 块，保留原始换行符以维持精确行号。
fn strip_non_prod_code(source: &str) -> String {
    let bytes = source.as_bytes();
    let len = bytes.len();
    let mut out = Vec::with_capacity(len);
    let mut i = 0;

    while i < len {
        // 行注释 //
        if bytes[i] == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
            while i < len && bytes[i] != b'\n' {
                out.push(b' ');
                i += 1;
            }
            continue;
        }
        // 嵌套块注释 /* ... */
        if bytes[i] == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            let mut depth = 1usize;
            out.push(b' ');
            out.push(b' ');
            i += 2;
            while i < len && depth > 0 {
                if bytes[i] == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
                    depth += 1;
                    out.push(b' ');
                    out.push(b' ');
                    i += 2;
                } else if bytes[i] == b'*' && i + 1 < len && bytes[i + 1] == b'/' {
                    depth -= 1;
                    out.push(b' ');
                    out.push(b' ');
                    i += 2;
                } else {
                    out.push(if bytes[i] == b'\n' { b'\n' } else { b' ' });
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
                out.extend(std::iter::repeat_n(b' ', j - i + 1));
                i = j + 1;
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
                            out.extend(std::iter::repeat_n(b' ', hashes + 1));
                            i += 1 + hashes;
                            break;
                        }
                    }
                    out.push(if bytes[i] == b'\n' { b'\n' } else { b' ' });
                    i += 1;
                }
                continue;
            }
        }
        // 普通字符串 "..." / b"..."
        if bytes[i] == b'"' && !(i > 0 && bytes[i - 1] == b'\'') {
            out.push(b' ');
            i += 1;
            while i < len {
                if bytes[i] == b'\\' && i + 1 < len {
                    out.push(if bytes[i] == b'\n' { b'\n' } else { b' ' });
                    out.push(if bytes[i + 1] == b'\n' { b'\n' } else { b' ' });
                    i += 2;
                    continue;
                }
                let ch = bytes[i];
                out.push(if ch == b'\n' { b'\n' } else { b' ' });
                i += 1;
                if ch == b'"' {
                    break;
                }
            }
            continue;
        }
        // 字符字面量 'x' / '\n'（避免干扰生命周期 'a）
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
                out.extend(std::iter::repeat_n(b' ', end - i + 1));
                i = end + 1;
                continue;
            }
        }
        // #[cfg(test)] 后接的整个 item（大括号块或分号语句）
        if source[i..].starts_with("#[cfg(test)]") {
            let attr_end = i + "#[cfg(test)]".len();
            let mut k = attr_end;
            // 允许中间夹杂空白、其他属性与注释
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
            // 找到 item 结束位置（匹配 `{ ... }` 或到 `;`）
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
            for &b in &bytes[i..k] {
                out.push(if b == b'\n' { b'\n' } else { b' ' });
            }
            i = k;
            continue;
        }

        out.push(bytes[i]);
        i += 1;
    }

    String::from_utf8_lossy(&out).into_owned()
}

fn is_ident_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn is_ident_char_before(bytes: &[u8], idx: usize) -> bool {
    idx > 0 && is_ident_char(bytes[idx - 1])
}

fn line_number_at(source: &str, byte_idx: usize) -> usize {
    source[..byte_idx.min(source.len())]
        .bytes()
        .filter(|&b| b == b'\n')
        .count()
        + 1
}

fn skip_ws(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

fn parse_int_literal(bytes: &[u8], mut i: usize) -> Option<usize> {
    if i >= bytes.len() {
        return None;
    }
    if bytes[i] == b'0' && i + 1 < bytes.len() && (bytes[i + 1] == b'x' || bytes[i + 1] == b'X') {
        i += 2;
        let start = i;
        while i < bytes.len() && (bytes[i].is_ascii_hexdigit() || bytes[i] == b'_') {
            i += 1;
        }
        if i == start {
            return None;
        }
    } else if bytes[i].is_ascii_digit() {
        while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'_') {
            i += 1;
        }
    } else {
        return None;
    }
    if bytes[i..].starts_with(b"_u8") {
        i += 3;
    } else if bytes[i..].starts_with(b"u8") {
        i += 2;
    }
    // 排除浮点字面量（如 1.0）
    if i < bytes.len() && bytes[i] == b'.' {
        return None;
    }
    Some(i)
}

fn scan_call_bare_weights(
    file_label: &str,
    cleaned: &str,
    needle: &str,
    reason: &str,
    violations: &mut Vec<Violation>,
) {
    let bytes = cleaned.as_bytes();
    let mut call_from = 0;
    while let Some(rel) = cleaned[call_from..].find(needle) {
        let start = call_from + rel;
        call_from = start + needle.len();
        if is_ident_char_before(bytes, start) {
            continue;
        }
        let mut depth = 1usize;
        let mut k = call_from;
        while k < bytes.len() && depth > 0 {
            if bytes[k] == b'(' {
                depth += 1;
            } else if bytes[k] == b')' {
                depth -= 1;
            }
            k += 1;
        }
        let args = &cleaned[call_from..k.saturating_sub(1)];
        let arg_bytes = args.as_bytes();
        let mut a = 0;
        while a < arg_bytes.len() {
            let ok_start = a == 0 || (!is_ident_char(arg_bytes[a - 1]) && arg_bytes[a - 1] != b'.');
            if arg_bytes[a].is_ascii_digit() && ok_start {
                let num_start = a;
                while a < arg_bytes.len() && arg_bytes[a].is_ascii_digit() {
                    a += 1;
                }
                let ok_end =
                    a == arg_bytes.len() || (!is_ident_char(arg_bytes[a]) && arg_bytes[a] != b'.');
                if ok_end
                    && matches!(
                        &args[num_start..a],
                        "100" | "200" | "300" | "400" | "500" | "600" | "700" | "800" | "900"
                    )
                {
                    violations.push(Violation {
                        file: file_label.to_owned(),
                        line: line_number_at(cleaned, call_from + num_start),
                        reason: reason.to_owned(),
                    });
                }
            } else {
                a += 1;
            }
        }
    }
}

fn scan_source(file_label: &str, source: &str) -> Vec<Violation> {
    let cleaned = strip_non_prod_code(source);
    let bytes = cleaned.as_bytes();
    let mut violations = Vec::new();

    let patterns: &[(&str, &str)] = &[
        ("font_size_dip:", "bare font_size_dip literal"),
        ("size_dip:", "bare size_dip literal"),
        (".text_size(", "bare .text_size(...) literal"),
        (".title_size(", "bare .title_size(...) literal"),
        (".artist_size(", "bare .artist_size(...) literal"),
        ("translation_weight:", "bare translation_weight literal"),
        ("weight:", "bare weight literal"),
        (".weight(", "bare .weight(...) literal"),
    ];

    for &(needle, reason) in patterns {
        let mut search_from = 0;
        while let Some(rel) = cleaned[search_from..].find(needle) {
            let start = search_from + rel;
            let after = start + needle.len();
            search_from = after;

            // 确保字段/方法名是完整边界（如避免命中 `my_weight:`）。
            if !needle.starts_with('.') && is_ident_char_before(bytes, start) {
                continue;
            }
            let next = skip_ws(bytes, after);
            if next < bytes.len() && bytes[next].is_ascii_digit() {
                violations.push(Violation {
                    file: file_label.to_owned(),
                    line: line_number_at(&cleaned, start),
                    reason: reason.to_owned(),
                });
            }
        }
    }

    // 扫描 draw_text / shape_line / shape_wrapped_lines 调用中的裸标准字重字面量（100..=900 整百数）。
    for &(needle, reason) in &[
        ("draw_text(", "bare font weight literal in draw_text(...)"),
        ("shape_line(", "bare font weight literal in shape_line(...)"),
        (
            "shape_wrapped_lines(",
            "bare font weight literal in shape_wrapped_lines(...)",
        ),
    ] {
        scan_call_bare_weights(file_label, &cleaned, needle, reason, &mut violations);
    }

    // 扫描裸 RGBA 四元组字面量 `[r, g, b, a]`。
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'[' {
            let mut j = skip_ws(bytes, i + 1);
            let mut matched = true;
            for part in 0..4 {
                let Some(next) = parse_int_literal(bytes, j) else {
                    matched = false;
                    break;
                };
                j = skip_ws(bytes, next);
                if part < 3 {
                    if j >= bytes.len() || bytes[j] != b',' {
                        matched = false;
                        break;
                    }
                    j = skip_ws(bytes, j + 1);
                } else {
                    if j < bytes.len() && bytes[j] == b',' {
                        j = skip_ws(bytes, j + 1);
                    }
                    if j >= bytes.len() || bytes[j] != b']' {
                        matched = false;
                        break;
                    }
                }
            }
            if matched {
                violations.push(Violation {
                    file: file_label.to_owned(),
                    line: line_number_at(&cleaned, i),
                    reason: "bare RGBA array literal [r, g, b, a]".to_owned(),
                });
                i = j + 1;
                continue;
            }
        }
        i += 1;
    }

    violations
}

#[test]
fn af_widgets_src_has_no_bare_font_sizes_weights_or_rgba_literals() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let src_dir = manifest_dir.join("src");
    let mut files = Vec::new();
    collect_rs_files(&src_dir, &mut files);
    files.sort();
    assert!(!files.is_empty(), "expected Rust sources under src/");

    let mut violations = Vec::new();
    for path in files {
        let rel = path
            .strip_prefix(&manifest_dir)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        let content = fs::read_to_string(&path).expect("read source file");
        violations.extend(scan_source(&rel, &content));
    }

    assert!(
        violations.is_empty(),
        "found bare style tokens in crates/af-widgets/src:\n{}",
        violations
            .iter()
            .map(|v| format!("  {}:{}: {}", v.file, v.line, v.reason))
            .collect::<Vec<_>>()
            .join("\n")
    );
}

#[test]
fn hover_bar_has_no_bare_style_tokens() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../apps/af-host/src/native/hover_bar.rs");
    let content = fs::read_to_string(&path).expect("read hover_bar.rs");
    let violations = scan_source("apps/af-host/src/native/hover_bar.rs", &content);
    assert!(
        violations.is_empty(),
        "found bare style tokens in apps/af-host/src/native/hover_bar.rs:\n{}",
        violations
            .iter()
            .map(|v| format!("  {}:{}: {}", v.file, v.line, v.reason))
            .collect::<Vec<_>>()
            .join("\n")
    );
}

#[test]
fn overlay_popups_have_no_bare_style_tokens() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let guarded = [
        "apps/af-host/src/native/overlays/surface.rs",
        "apps/af-host/src/native/overlays/menu_popup.rs",
        "apps/af-host/src/native/overlays/audio_shared.rs",
        "apps/af-host/src/native/overlays/compact_audio.rs",
        "apps/af-host/src/native/overlays/audio_control.rs",
        "apps/af-host/src/native/overlays/track_toast.rs",
        "apps/af-host/src/native/overlays/edit_toolbar/mod.rs",
        "apps/af-host/src/native/overlays/edit_toolbar/shell.rs",
        "apps/af-host/src/native/overlays/edit_toolbar/media_bar.rs",
        "apps/af-host/src/native/overlays/edit_toolbar/media_bar_tabs.rs",
        "apps/af-host/src/native/overlays/edit_toolbar/media_bar_tabs_ext.rs",
        "apps/af-host/src/native/overlays/edit_toolbar/apply.rs",
        "apps/af-host/src/native/overlays/edit_toolbar/timer.rs",
        "apps/af-host/src/native/overlays/edit_toolbar/metrics.rs",
        "apps/af-host/src/native/desktop_card/render.rs",
        "apps/af-host/src/native/desktop_card/progress.rs",
        "apps/af-host/src/native/desktop_card/ambient.rs",
        "apps/af-host/src/native/timer_card/render.rs",
    ];
    let mut violations = Vec::new();
    for rel in guarded {
        let path = manifest_dir.join("../..").join(rel);
        let content = fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {rel}: {e}"));
        violations.extend(scan_source(rel, &content));
    }
    assert!(
        violations.is_empty(),
        "found bare style tokens in overlay popups:\n{}",
        violations
            .iter()
            .map(|v| format!("  {}:{}: {}", v.file, v.line, v.reason))
            .collect::<Vec<_>>()
            .join("\n")
    );
}

fn read_prod_source(rel: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(rel);
    let content = fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {rel}: {e}"));
    strip_non_prod_code(&content)
}

#[test]
fn backdrop_single_authority() {
    let native_dir =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../apps/af-host/src/native");
    let mut files = Vec::new();
    collect_rs_files(&native_dir, &mut files);
    files.sort();
    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut violations = Vec::new();
    for path in files {
        let rel = path
            .strip_prefix(&repo_root)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        if rel == "apps/af-host/src/native/backdrop.rs" {
            continue;
        }
        let content = fs::read_to_string(&path).expect("read native source");
        let cleaned = strip_non_prod_code(&content);
        for forbidden in ["DWMWA_SYSTEMBACKDROP_TYPE", "DwmExtendFrameIntoClientArea"] {
            if cleaned.contains(forbidden) {
                violations.push(format!("{rel}: contains {forbidden}"));
            }
        }
    }
    assert!(
        violations.is_empty(),
        "DWM backdrop calls must live solely in backdrop.rs:\n{}",
        violations.join("\n")
    );
}

#[test]
fn glass_windows_use_unified_backdrop_base() {
    for rel in [
        "apps/af-host/src/native/overlays/surface.rs",
        "apps/af-host/src/native/desktop_card/demo.rs",
        "apps/af-host/src/native/desktop_card_shell.rs",
        "apps/af-host/src/native/design_lab/window.rs",
    ] {
        let cleaned = read_prod_source(rel);
        assert!(
            cleaned.contains("glass_window_styles"),
            "{rel} must create its HWND via backdrop::glass_window_styles"
        );
        assert!(
            cleaned.contains("handle_glass_nc_message"),
            "{rel} must delegate NC/background messages to backdrop::handle_glass_nc_message"
        );
        assert!(
            cleaned.contains("is_glass_theme_message"),
            "{rel} must filter theme/DWM/setting changes via backdrop::is_glass_theme_message"
        );
    }

    for rel in [
        "apps/af-host/src/native/desktop_card/host.rs",
        "apps/af-host/src/native/timer_card/host.rs",
    ] {
        let cleaned = read_prod_source(rel);
        assert!(
            cleaned.contains("DesktopCardShell"),
            "{rel} must delegate window lifecycle and rendering orchestration to DesktopCardShell"
        );
        assert!(
            cleaned.contains("dispatch_card_wndproc"),
            "{rel} must delegate WndProc handling to dispatch_card_wndproc"
        );
        assert!(
            !cleaned.contains("CreateWindowExW"),
            "{rel} must not call CreateWindowExW directly; use DesktopCardShell"
        );
    }

    let hover_bar = read_prod_source("apps/af-host/src/native/hover_bar.rs");
    assert!(
        !hover_bar.contains("apply_window_backdrop"),
        "hover_bar.rs must not duplicate DWM backdrop application"
    );
    assert!(
        !hover_bar.contains("WS_THICKFRAME"),
        "TransparentHoverWindow in hover_bar.rs must remain frameless pure transparent"
    );
}

#[test]
fn glass_surfaces_use_unified_surface_frame() {
    for rel in [
        "apps/af-host/src/native/overlays/compact_audio.rs",
        "apps/af-host/src/native/overlays/audio_control.rs",
        "apps/af-host/src/native/overlays/menu_popup.rs",
        "apps/af-host/src/native/overlays/track_toast.rs",
        "apps/af-host/src/native/overlays/edit_toolbar/shell.rs",
        "apps/af-host/src/native/hover_bar.rs",
        "apps/af-host/src/native/desktop_card/render.rs",
        "apps/af-host/src/native/timer_card/render.rs",
    ] {
        let cleaned = read_prod_source(rel);
        assert!(
            !cleaned.contains("SurfaceFrame::new"),
            "{rel} must use draw_overlay_surface* / paint_tooltip_scene instead of direct SurfaceFrame::new"
        );
        assert!(
            cleaned.contains("draw_overlay_surface"),
            "{rel} must route glass surface drawing through draw_overlay_surface*"
        );
    }
}

#[test]
fn independent_surfaces_never_use_taskbar_sampled_light() {
    let cleaned = read_prod_source("apps/af-host/src/native/desktop_loop.rs");
    assert!(
        !cleaned.contains("active_sampled_light"),
        "desktop_loop.rs must not compute active_sampled_light for independent glass surfaces"
    );
    // 确保每一处 resolve_skin_cached 调用均显式传入 None（绝不泄漏任务栏局部采样）。
    let mut from = 0;
    let mut calls = 0;
    while let Some(rel) = cleaned[from..].find("resolve_skin_cached(") {
        let start = from + rel + "resolve_skin_cached(".len();
        // 跳过函数定义
        if cleaned[..from + rel].trim_end().ends_with("fn") {
            from = start;
            continue;
        }
        let mut depth = 1usize;
        let bytes = cleaned.as_bytes();
        let mut k = start;
        while k < bytes.len() && depth > 0 {
            if bytes[k] == b'(' {
                depth += 1;
            } else if bytes[k] == b')' {
                depth -= 1;
            }
            k += 1;
        }
        let args = &cleaned[start..k.saturating_sub(1)];
        let last_arg = args
            .trim_end()
            .trim_end_matches(',')
            .rsplit(',')
            .next()
            .unwrap_or("")
            .trim();
        assert_eq!(
            last_arg, "None",
            "resolve_skin_cached in desktop_loop.rs must pass None for independent surfaces, got args: {args}"
        );
        calls += 1;
        from = k;
    }
    assert!(
        calls >= 1,
        "expected at least one resolve_skin_cached call in desktop_loop.rs"
    );
}

#[test]
fn no_primary_blue_fill_on_playback_buttons() {
    for rel in [
        "apps/af-host/src/native/desktop_card/render.rs",
        "apps/af-host/src/native/desktop_card/progress.rs",
        "apps/af-host/src/native/desktop_card/ambient.rs",
        "apps/af-host/src/native/timer_card/render.rs",
        "apps/af-host/src/native/hover_bar.rs",
        "apps/af-host/src/native/render/media.rs",
    ] {
        let cleaned = read_prod_source(rel);
        assert!(
            !cleaned.contains(".primary(true)"),
            "{rel} must not set .primary(true) on playback/control buttons"
        );
        assert!(
            !cleaned.contains("ControlSlot::PlayPause;\n")
                && !cleaned.contains("= slot == ControlSlot::PlayPause"),
            "{rel} must not special-case PlayPause as primary button"
        );
        assert!(
            !cleaned.contains(".primary(slot == ControlSlot::PlayPause)"),
            "{rel} must not set .primary(slot == ControlSlot::PlayPause)"
        );
        assert!(
            !cleaned.contains("icon_color(skin, true,"),
            "{rel} must not tint playback icon with primary_foreground"
        );
    }
}

#[test]
fn no_implicit_icon_ratio_scaling() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let repo_root = manifest_dir.join("../..");
    let scan_dirs = [
        manifest_dir.join("src"),
        repo_root.join("apps/af-host/src/native"),
    ];
    let mut files = Vec::new();
    for dir in &scan_dirs {
        collect_rs_files(dir, &mut files);
    }
    files.sort();
    assert!(!files.is_empty(), "expected production Rust sources");

    let mut violations = Vec::new();
    for path in files {
        let rel = path
            .strip_prefix(&repo_root)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        let content = fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {rel}: {e}"));
        let cleaned = strip_non_prod_code(&content);
        for forbidden in ["default_icon_size_dip", "DEFAULT_ICON_RATIO"] {
            if let Some(pos) = cleaned.find(forbidden) {
                violations.push(format!(
                    "{rel}:{}: forbidden {forbidden}",
                    line_number_at(&cleaned, pos)
                ));
            }
        }
    }
    assert!(
        violations.is_empty(),
        "implicit icon ratio scaling must stay removed:\n{}",
        violations.join("\n")
    );
}

fn extract_fn_body<'a>(cleaned: &'a str, fn_name: &str) -> &'a str {
    let needle = format!("fn {fn_name}");
    let bytes = cleaned.as_bytes();
    let mut from = 0;
    let fn_start = loop {
        let Some(rel) = cleaned[from..].find(&needle) else {
            panic!("function `{fn_name}` not found");
        };
        let pos = from + rel;
        let after = pos + needle.len();
        let before_ok = !is_ident_char_before(bytes, pos);
        let after_ok = after >= bytes.len() || !is_ident_char(bytes[after]);
        if before_ok && after_ok {
            break after;
        }
        from = after;
    };

    // 先匹配参数列表圆括号，再定位函数体 `{ ... }`，避免泛型/where 或默认值干扰。
    let Some(paren_rel) = cleaned[fn_start..].find('(') else {
        panic!("parameter list for `{fn_name}` not found");
    };
    let mut p_depth = 0usize;
    let mut k = fn_start + paren_rel;
    while k < bytes.len() {
        if bytes[k] == b'(' {
            p_depth += 1;
        } else if bytes[k] == b')' {
            p_depth -= 1;
            if p_depth == 0 {
                k += 1;
                break;
            }
        }
        k += 1;
    }
    let Some(brace_rel) = cleaned[k..].find('{') else {
        panic!("body opening brace for `{fn_name}` not found");
    };
    let body_start = k + brace_rel;
    let mut b_depth = 0usize;
    let mut j = body_start;
    while j < bytes.len() {
        if bytes[j] == b'{' {
            b_depth += 1;
        } else if bytes[j] == b'}' {
            b_depth -= 1;
            if b_depth == 0 {
                return &cleaned[body_start..=j];
            }
        }
        j += 1;
    }
    panic!("unclosed body brace for `{fn_name}`");
}

fn strip_high_contrast_when_blocks(body: &str) -> String {
    let needle = ".when(skin.high_contrast";
    let bytes = body.as_bytes();
    let mut out = String::with_capacity(body.len());
    let mut i = 0;
    while let Some(rel) = body[i..].find(needle) {
        let start = i + rel;
        out.push_str(&body[i..start]);
        let mut p_depth = 0usize;
        let mut k = start + ".when".len();
        while k < bytes.len() {
            if bytes[k] == b'(' {
                p_depth += 1;
            } else if bytes[k] == b')' {
                p_depth -= 1;
                if p_depth == 0 {
                    k += 1;
                    break;
                }
            }
            k += 1;
        }
        i = k;
    }
    out.push_str(&body[i..]);
    out
}

#[test]
fn no_opaque_shell_on_transparent_toolbars() {
    let card_render = read_prod_source("apps/af-host/src/native/desktop_card/render.rs");
    let edit_overlay = extract_fn_body(&card_render, "draw_card_edit_overlay");
    assert!(
        !edit_overlay.contains("colors.popover"),
        "draw_card_edit_overlay must stay pill-free without colors.popover"
    );

    let hover_bar = read_prod_source("apps/af-host/src/native/hover_bar.rs");
    let hover_fn = extract_fn_body(&hover_bar, "build_hover_controls_element");
    assert!(
        hover_fn.contains(".when(skin.high_contrast"),
        "build_hover_controls_element must guard opaque shell styling with .when(skin.high_contrast, ...)"
    );
    let outside_hc = strip_high_contrast_when_blocks(hover_fn);
    assert!(
        !outside_hc.contains(".bg(surface_bg)"),
        "build_hover_controls_element must not apply unconditional .bg(surface_bg)"
    );
    assert!(
        !outside_hc.contains(".bg(skin.colors.popover)")
            && !outside_hc.contains(".bg(skin.colors.surface)"),
        "build_hover_controls_element must not apply an opaque shell background outside high_contrast"
    );
    assert!(
        !outside_hc.contains(".border(skin.radius.border_width_dip, skin.colors.border)"),
        "build_hover_controls_element must not apply an outer shell border outside high_contrast"
    );
}

#[test]
fn token_guard_scanner_catches_forbidden_patterns_and_ignores_non_prod_code() {
    let bad = r#"
        fn bad() {
            let a = TextSpec { size_dip: 14.0, weight: 600, ..x };
            let b = LyricStyle { font_size_dip: 18.0, translation_weight: 400 };
            let c = text("hi").text_size(13.0).weight(700);
            let d = TrackText::new(r, "a", "b").title_size(15.0).artist_size(12.0);
            draw_text(frame, "C", rect, size, color, 600, fam, align);
            shape_line(fonts, "hi", 12.0, 600, fam);
            let e = [255, 255, 255, 255];
            let f = [0xFF, 0x00, 0x11, 0xAA_u8];
        }
    "#;
    let found = scan_source("bad.rs", bad);
    assert_eq!(found.len(), 12, "expected 12 violations, got {found:#?}");

    let good = r##"
        // size_dip: 14.0 weight: 700 [255, 0, 0, 255]
        /* font_size_dip: 18.0 translation_weight: 400 [1, 2, 3, 4] */
        fn good(skin: &Skin) {
            let _s = "size_dip: 14.0 weight: 600 [255, 255, 255, 255]";
            let _raw = r#"weight: 700 [0, 0, 0, 255]"#;
            let _spec = TextSpec {
                size_dip: skin.typography.card_body_dip,
                weight: skin.typography.weights.regular,
                color: skin.colors.foreground,
                ..x
            };
            let _el = text("ok").text_role(TextSize::Tooltip).weight(FontWeight::Regular);
            let _arr = [0, 1, 2];
            draw_text(frame, "C", rect, size, skin.colors.foreground, skin.typography.weights.semibold, fam, align);
            shape_line(fonts, "hi", 12.0, skin.typography.weights.regular, fam);
        }

        #[cfg(test)]
        mod tests {
            fn allowed_in_tests() {
                let _c = [10, 20, 30, 255];
                let _w = TextSpec { size_dip: 14.0, weight: 700, ..x };
            }
        }
    "##;
    let clean = scan_source("good.rs", good);
    assert!(clean.is_empty(), "expected clean scan, got {clean:#?}");
}
