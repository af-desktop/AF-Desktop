//! 媒体栏内联编辑条扩展页签（`歌词 / 频谱 / 交互`），与 `media_bar_tabs.rs` 共享构建器与预设表。

use af_contract::settings::{LyricHighlightGranularity, LyricMotionStyle};
use af_skin::{LYRIC_HIGHLIGHT_SWATCH_HEXES, Skin};
use af_widgets::ui::{CycleSelector, Element, div};

use super::{
    EditToolbarAction, EditToolbarHit, EditToolbarState, ToolbarPulses,
    media_bar::apply_slider_preview,
    media_bar_tabs::{
        ANCHOR_PRESETS, COMPACT_ROW_GAP_DIP, COVER_HOVER_OPTIONS, FONT_PRESETS,
        FONT_WEIGHT_PRESETS, HOVER_MODE_OPTIONS, LYRIC_FILL_OPTIONS, LYRIC_GRANULARITY_OPTIONS,
        LYRIC_MOTION_OPTIONS, LYRIC_PRESETS, QUICK_CONTROL_OPTIONS, SPECTRUM_COLOR_OPTIONS,
        SPECTRUM_SOURCE_OPTIONS, SPECTRUM_STYLE_PRESETS, TIGHT_ROW_GAP_DIP, anchor_index, chip,
        cycle, font_family_index, font_weight_index, lyric_preset_index, seg, slider,
        spectrum_style_index, swatch_row,
    },
    metrics::{METRICS_STYLE_PRESETS, metrics_style_index},
};

/// 4) `歌词`（2 行，4 轴三滑块与高亮色点条全开仍严格 ≤ 640 DIP）。
pub(super) fn build_lyrics_rows(
    st: &EditToolbarState,
    hov: Option<EditToolbarHit>,
    prs: Option<EditToolbarHit>,
    pul: Option<ToolbarPulses<'_>>,
    skin: &Skin,
) -> Vec<Element<EditToolbarHit>> {
    let preset_label = lyric_preset_index(st).map_or("自定", |i| LYRIC_PRESETS[i].1);
    let mut r1 = div()
        .flex_row()
        .items_center()
        .gap(COMPACT_ROW_GAP_DIP)
        .child(seg(
            None,
            &[(1u8, "1行"), (2u8, "2行")],
            st.lyrics_lines,
            EditToolbarHit::LyricsLines,
            hov,
            prs,
            skin,
        ))
        .child(chip(
            "逐字",
            EditToolbarHit::LyricsWordByWord,
            st.lyrics_word_by_word,
            false,
            hov,
            prs,
            skin,
        ))
        .child(cycle(
            Some("预设"),
            preset_label,
            EditToolbarHit::LyricsPresetCycle,
            hov,
            prs,
            pul,
            skin,
        ))
        .child(chip(
            "译文",
            EditToolbarHit::LyricsTranslation,
            st.lyrics_translation,
            false,
            hov,
            prs,
            skin,
        ))
        .child(chip(
            "罗马音",
            EditToolbarHit::LyricsRomanization,
            st.lyrics_romanization,
            false,
            hov,
            prs,
            skin,
        ))
        .child(chip(
            "繁转简",
            EditToolbarHit::LyricsSimplified,
            st.lyrics_simplified,
            false,
            hov,
            prs,
            skin,
        ))
        .child(chip(
            "自动色",
            EditToolbarHit::LyricsAutoColor,
            st.lyrics_auto_color,
            false,
            hov,
            prs,
            skin,
        ));
    if !st.lyrics_auto_color {
        r1 = r1.child(swatch_row(
            &LYRIC_HIGHLIGHT_SWATCH_HEXES,
            st.lyrics_custom_highlight_hex.as_deref(),
            EditToolbarHit::LyricsHighlightSwatch,
            hov,
            skin,
        ));
    }

    let (gran, fill, motion, word_glow, unsung_defocus) = st.resolved_lyric_axes();
    let mut r2 = div()
        .flex_row()
        .items_center()
        .gap(TIGHT_ROW_GAP_DIP)
        .child(seg(
            Some("粒度"),
            &LYRIC_GRANULARITY_OPTIONS,
            gran,
            EditToolbarHit::LyricsGranularity,
            hov,
            prs,
            skin,
        ))
        .child(seg(
            Some("填充"),
            &LYRIC_FILL_OPTIONS,
            fill,
            EditToolbarHit::LyricsFill,
            hov,
            prs,
            skin,
        ))
        .child(seg(
            Some("动效"),
            &LYRIC_MOTION_OPTIONS,
            motion,
            EditToolbarHit::LyricsMotion,
            hov,
            prs,
            skin,
        ));
    if motion != LyricMotionStyle::None {
        let l = st.lyrics_spring_lift_tenths_px;
        r2 = r2.child(slider(
            EditToolbarHit::LyricsSpringLift,
            "幅度",
            format!("{}.{}", l / 10, l % 10),
            i32::from(l),
            (10, 90),
            64.0,
            hov,
            prs,
            pul,
            skin,
        ));
    }
    r2 = r2.child(chip(
        "辉光",
        EditToolbarHit::LyricsWordGlow,
        word_glow,
        false,
        hov,
        prs,
        skin,
    ));
    if word_glow {
        r2 = r2.child(slider(
            EditToolbarHit::LyricsGlowStrength,
            "强度",
            format!("{}", st.lyrics_glow_strength),
            i32::from(st.lyrics_glow_strength),
            (0, 100),
            64.0,
            hov,
            prs,
            pul,
            skin,
        ));
    }
    r2 = r2.child(chip(
        "虚化",
        EditToolbarHit::LyricsUnsungDefocus,
        unsung_defocus,
        false,
        hov,
        prs,
        skin,
    ));
    if unsung_defocus {
        let b = st.lyrics_inactive_blur_tenths_px;
        r2 = r2.child(slider(
            EditToolbarHit::LyricsInactiveBlur,
            "程度",
            format!("{}.{}", b / 10, b % 10),
            i32::from(b),
            (0, 40),
            64.0,
            hov,
            prs,
            pul,
            skin,
        ));
    }
    vec![r1, r2]
}

/// 5) `频谱`（2 行）。
pub(super) fn build_spectrum_rows(
    st: &EditToolbarState,
    hov: Option<EditToolbarHit>,
    prs: Option<EditToolbarHit>,
    pul: Option<ToolbarPulses<'_>>,
    skin: &Skin,
) -> Vec<Element<EditToolbarHit>> {
    let gap = skin.spacing.xs_dip;
    let style_label = SPECTRUM_STYLE_PRESETS[spectrum_style_index(st.spectrum_style)].1;
    let r1 = div()
        .flex_row()
        .items_center()
        .gap(gap)
        .child(cycle(
            Some("样式"),
            style_label,
            EditToolbarHit::SpectrumStyleCycle,
            hov,
            prs,
            pul,
            skin,
        ))
        .child(seg(
            Some("配色"),
            &SPECTRUM_COLOR_OPTIONS,
            st.spectrum_color_mode,
            EditToolbarHit::SpectrumColorMode,
            hov,
            prs,
            skin,
        ))
        .child(seg(
            Some("采集"),
            &SPECTRUM_SOURCE_OPTIONS,
            st.spectrum_source,
            EditToolbarHit::SpectrumSourceMode,
            hov,
            prs,
            skin,
        ))
        .child(chip(
            "忽略静音",
            EditToolbarHit::SpectrumIgnoreMute,
            st.spectrum_ignore_endpoint_mute,
            false,
            hov,
            prs,
            skin,
        ));
    let r2 = div()
        .flex_row()
        .items_center()
        .gap(gap)
        .child(slider(
            EditToolbarHit::SpectrumBands,
            "柱数",
            format!("{}", st.spectrum_bands),
            i32::from(st.spectrum_bands),
            (9, 32),
            92.0,
            hov,
            prs,
            pul,
            skin,
        ))
        .child(slider(
            EditToolbarHit::SpectrumFps,
            "帧率",
            format!("{}", st.spectrum_fps),
            i32::from(st.spectrum_fps),
            (5, 30),
            92.0,
            hov,
            prs,
            pul,
            skin,
        ))
        .child(slider(
            EditToolbarHit::SpectrumSensitivity,
            "灵敏度",
            format!("{}%", st.spectrum_sensitivity),
            i32::from(st.spectrum_sensitivity),
            (10, 400),
            116.0,
            hov,
            prs,
            pul,
            skin,
        ));
    vec![r1, r2]
}

/// 6) `交互`（2 行）。
pub(super) fn build_interaction_rows(
    st: &EditToolbarState,
    hov: Option<EditToolbarHit>,
    prs: Option<EditToolbarHit>,
    pul: Option<ToolbarPulses<'_>>,
    skin: &Skin,
) -> Vec<Element<EditToolbarHit>> {
    let gap = skin.spacing.xs_dip;
    let anchor_label = ANCHOR_PRESETS[anchor_index(st.track_toast_anchor)].1;
    let r1 = div()
        .flex_row()
        .items_center()
        .gap(gap)
        .child(seg(
            Some("控制"),
            &HOVER_MODE_OPTIONS,
            st.hover_mode,
            EditToolbarHit::HoverMode,
            hov,
            prs,
            skin,
        ))
        .child(seg(
            Some("封面"),
            &COVER_HOVER_OPTIONS,
            st.cover_hover,
            EditToolbarHit::CoverHover,
            hov,
            prs,
            skin,
        ))
        .child(chip(
            "悬停提示",
            EditToolbarHit::TooltipEnabled,
            st.tooltip_enabled,
            false,
            hov,
            prs,
            skin,
        ))
        .child(chip(
            "切歌通知",
            EditToolbarHit::TrackToastEnabled,
            st.track_toast_enabled,
            false,
            hov,
            prs,
            skin,
        ))
        .child(cycle(
            Some("位置"),
            anchor_label,
            EditToolbarHit::TrackToastAnchorCycle,
            hov,
            prs,
            pul,
            skin,
        ));
    let mut r2 = div().flex_row().items_center().gap(gap);
    for &(btn, label) in &QUICK_CONTROL_OPTIONS {
        r2 = r2.child(chip(
            label,
            EditToolbarHit::QuickControl(btn),
            st.quick_control_buttons.contains(&btn),
            false,
            hov,
            prs,
            skin,
        ));
    }
    vec![r1, r2]
}

pub(super) fn cycle_step_action(
    st: &EditToolbarState,
    hit: EditToolbarHit,
    d: i32,
) -> Option<EditToolbarAction> {
    let step = |cur, len| CycleSelector::<EditToolbarHit>::step_index(cur, len, d);
    Some(match hit.canonical_key() {
        EditToolbarHit::FontFamilyCycle(_) => EditToolbarAction::SetFontFamily(
            FONT_PRESETS[step(
                font_family_index(st.font_family.as_deref()),
                FONT_PRESETS.len(),
            )]
            .0,
        ),
        EditToolbarHit::FontWeightCycle(_) => EditToolbarAction::SetFontWeight(
            FONT_WEIGHT_PRESETS[step(font_weight_index(st.font_weight), FONT_WEIGHT_PRESETS.len())],
        ),
        EditToolbarHit::LyricsPresetCycle(_) => EditToolbarAction::ApplyLyricsPreset(
            LYRIC_PRESETS[step(lyric_preset_index(st).unwrap_or(0), LYRIC_PRESETS.len())].0,
        ),
        EditToolbarHit::SpectrumStyleCycle(_) => EditToolbarAction::SetSpectrumStyle(
            SPECTRUM_STYLE_PRESETS[step(
                spectrum_style_index(st.spectrum_style),
                SPECTRUM_STYLE_PRESETS.len(),
            )]
            .0,
        ),
        EditToolbarHit::TrackToastAnchorCycle(_) => EditToolbarAction::SetTrackToastAnchor(
            ANCHOR_PRESETS[step(anchor_index(st.track_toast_anchor), ANCHOR_PRESETS.len())].0,
        ),
        EditToolbarHit::MetricsStyleCycle(_) => EditToolbarAction::SetMetricsStyle(
            METRICS_STYLE_PRESETS[step(
                metrics_style_index(st.metrics_style),
                METRICS_STYLE_PRESETS.len(),
            )]
            .0,
        ),
        _ => return None,
    })
}

/// 将滑块/循环选择器变更即时同步至内存快照 `last_state`，确保宿主未回写前连续步进不丢失。
pub(super) fn apply_preview(st: &mut EditToolbarState, action: EditToolbarAction) {
    if apply_slider_preview(st, action) {
        return;
    }
    match action {
        EditToolbarAction::SetFontFamily(opt) => st.font_family = opt.map(str::to_owned),
        EditToolbarAction::SetFontWeight(w) => st.font_weight = w,
        EditToolbarAction::ApplyLyricsPreset(p) => {
            let (g, f, m, glow, defocus) = p.preset_axes();
            st.lyrics_word_effect = p;
            st.lyrics_highlight_granularity = g;
            st.lyrics_fill_style = f;
            st.lyrics_motion_style = m;
            st.lyrics_word_glow = glow;
            st.lyrics_unsung_defocus = defocus;
            st.lyrics_effect_customized = false;
            st.lyrics_word_by_word = g != LyricHighlightGranularity::Line;
        }
        EditToolbarAction::SetSpectrumStyle(v) => st.spectrum_style = v,
        EditToolbarAction::SetTrackToastAnchor(v) => st.track_toast_anchor = v,
        EditToolbarAction::SetMetricsStyle(v) => st.metrics_style = v,
        _ => {}
    }
}
