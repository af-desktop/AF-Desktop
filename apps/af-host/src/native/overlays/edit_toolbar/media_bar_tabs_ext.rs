//! 媒体栏内联编辑浮卡后 3 个标签页（`歌词 / 频谱 / 交互`）与循环步进/即时预览逻辑（零缩写完整中文）。

use af_contract::settings::{LyricHighlightGranularity, LyricMotionStyle};
use af_skin::{LYRIC_HIGHLIGHT_SWATCH_HEXES, Skin};
use af_widgets::ui::{CycleSelector, Element, form_row, form_sub_panel, form_sub_row, h_divider};

use super::{
    EditToolbarAction, EditToolbarHit, EditToolbarState, ToolbarPulses,
    media_bar::apply_slider_preview,
    media_bar_tabs::{
        ANCHOR_PRESETS, COVER_HOVER_OPTIONS, FONT_PRESETS, FONT_WEIGHT_PRESETS, HOVER_MODE_OPTIONS,
        LYRIC_FILL_OPTIONS, LYRIC_GRANULARITY_OPTIONS, LYRIC_MOTION_OPTIONS, LYRIC_PRESETS,
        QUICK_CONTROL_OPTIONS, SPECTRUM_COLOR_OPTIONS, SPECTRUM_SOURCE_OPTIONS,
        SPECTRUM_STYLE_PRESETS, anchor_index, chip, chips_wrap, cycle_full, font_family_index,
        font_weight_index, lyric_preset_index, seg_full, slider_full, spectrum_style_index,
        swatch_row,
    },
    metrics::{METRICS_STYLE_PRESETS, metrics_style_index},
};

/// 4) `歌词`：行数、预设、内容开关、条件高亮色板、4 轴自定义与条件参数子面板。
pub(super) fn build_lyrics_rows(
    st: &EditToolbarState,
    hov: Option<EditToolbarHit>,
    prs: Option<EditToolbarHit>,
    pul: Option<ToolbarPulses<'_>>,
    skin: &Skin,
) -> Vec<Element<EditToolbarHit>> {
    let preset_label = lyric_preset_index(st).map_or("自定义", |i| LYRIC_PRESETS[i].1);
    let mut rows = vec![
        form_row(
            "显示行数",
            seg_full(
                &[(1u8, "单行"), (2u8, "双行")],
                st.lyrics_lines,
                EditToolbarHit::LyricsLines,
                hov,
                prs,
                skin,
            ),
            skin,
        ),
        form_row(
            "快捷预设",
            cycle_full(
                preset_label,
                EditToolbarHit::LyricsPresetCycle,
                hov,
                prs,
                pul,
                skin,
            ),
            skin,
        ),
        form_row(
            "内容开关",
            chips_wrap(vec![
                chip(
                    "逐字同步",
                    EditToolbarHit::LyricsWordByWord,
                    st.lyrics_word_by_word,
                    false,
                    hov,
                    prs,
                    skin,
                ),
                chip(
                    "显示译文",
                    EditToolbarHit::LyricsTranslation,
                    st.lyrics_translation,
                    false,
                    hov,
                    prs,
                    skin,
                ),
                chip(
                    "罗马音",
                    EditToolbarHit::LyricsRomanization,
                    st.lyrics_romanization,
                    false,
                    hov,
                    prs,
                    skin,
                ),
                chip(
                    "繁转简",
                    EditToolbarHit::LyricsSimplified,
                    st.lyrics_simplified,
                    false,
                    hov,
                    prs,
                    skin,
                ),
                chip(
                    "自动取色",
                    EditToolbarHit::LyricsAutoColor,
                    st.lyrics_auto_color,
                    false,
                    hov,
                    prs,
                    skin,
                ),
            ]),
            skin,
        ),
    ];

    if !st.lyrics_auto_color {
        rows.push(form_sub_panel(
            vec![form_sub_row(
                "高亮色",
                swatch_row(
                    &LYRIC_HIGHLIGHT_SWATCH_HEXES,
                    st.lyrics_custom_highlight_hex.as_deref(),
                    EditToolbarHit::LyricsHighlightSwatch,
                    hov,
                    skin,
                ),
                skin,
            )],
            skin,
        ));
    }

    let (gran, fill, motion, word_glow, unsung_defocus) = st.resolved_lyric_axes();
    rows.push(h_divider(skin));
    rows.push(form_row(
        "高亮粒度",
        seg_full(
            &LYRIC_GRANULARITY_OPTIONS,
            gran,
            EditToolbarHit::LyricsGranularity,
            hov,
            prs,
            skin,
        ),
        skin,
    ));
    rows.push(form_row(
        "填充方式",
        seg_full(
            &LYRIC_FILL_OPTIONS,
            fill,
            EditToolbarHit::LyricsFill,
            hov,
            prs,
            skin,
        ),
        skin,
    ));
    rows.push(form_row(
        "动效风格",
        seg_full(
            &LYRIC_MOTION_OPTIONS,
            motion,
            EditToolbarHit::LyricsMotion,
            hov,
            prs,
            skin,
        ),
        skin,
    ));
    rows.push(form_row(
        "光学特效",
        chips_wrap(vec![
            chip(
                "逐字辉光",
                EditToolbarHit::LyricsWordGlow,
                word_glow,
                false,
                hov,
                prs,
                skin,
            ),
            chip(
                "未唱虚化",
                EditToolbarHit::LyricsUnsungDefocus,
                unsung_defocus,
                false,
                hov,
                prs,
                skin,
            ),
        ]),
        skin,
    ));

    if motion != LyricMotionStyle::None || word_glow || unsung_defocus {
        let mut sub_rows = Vec::new();
        if motion != LyricMotionStyle::None {
            let l = st.lyrics_spring_lift_tenths_px;
            sub_rows.push(form_sub_row(
                "动效幅度",
                slider_full(
                    EditToolbarHit::LyricsSpringLift,
                    format!("{}.{} px", l / 10, l % 10),
                    i32::from(l),
                    (10, 90),
                    hov,
                    prs,
                    pul,
                    skin,
                ),
                skin,
            ));
        }
        if word_glow {
            sub_rows.push(form_sub_row(
                "辉光强度",
                slider_full(
                    EditToolbarHit::LyricsGlowStrength,
                    format!("{}%", st.lyrics_glow_strength),
                    i32::from(st.lyrics_glow_strength),
                    (0, 100),
                    hov,
                    prs,
                    pul,
                    skin,
                ),
                skin,
            ));
        }
        if unsung_defocus {
            let b = st.lyrics_inactive_blur_tenths_px;
            sub_rows.push(form_sub_row(
                "虚化程度",
                slider_full(
                    EditToolbarHit::LyricsInactiveBlur,
                    format!("{}.{} px", b / 10, b % 10),
                    i32::from(b),
                    (0, 40),
                    hov,
                    prs,
                    pul,
                    skin,
                ),
                skin,
            ));
        }
        rows.push(form_sub_panel(sub_rows, skin));
    }

    rows
}

/// 5) `频谱`：样式循环、配色方案、音频来源、柱数/帧率/灵敏度滑块与静音采集开关。
pub(super) fn build_spectrum_rows(
    st: &EditToolbarState,
    hov: Option<EditToolbarHit>,
    prs: Option<EditToolbarHit>,
    pul: Option<ToolbarPulses<'_>>,
    skin: &Skin,
) -> Vec<Element<EditToolbarHit>> {
    let style_label = SPECTRUM_STYLE_PRESETS[spectrum_style_index(st.spectrum_style)].1;
    vec![
        form_row(
            "频谱样式",
            cycle_full(
                style_label,
                EditToolbarHit::SpectrumStyleCycle,
                hov,
                prs,
                pul,
                skin,
            ),
            skin,
        ),
        form_row(
            "配色方案",
            seg_full(
                &SPECTRUM_COLOR_OPTIONS,
                st.spectrum_color_mode,
                EditToolbarHit::SpectrumColorMode,
                hov,
                prs,
                skin,
            ),
            skin,
        ),
        form_row(
            "音频来源",
            seg_full(
                &SPECTRUM_SOURCE_OPTIONS,
                st.spectrum_source,
                EditToolbarHit::SpectrumSourceMode,
                hov,
                prs,
                skin,
            ),
            skin,
        ),
        form_row(
            "频段柱数",
            slider_full(
                EditToolbarHit::SpectrumBands,
                format!("{} 柱", st.spectrum_bands),
                i32::from(st.spectrum_bands),
                (9, 32),
                hov,
                prs,
                pul,
                skin,
            ),
            skin,
        ),
        form_row(
            "刷新帧率",
            slider_full(
                EditToolbarHit::SpectrumFps,
                format!("{} FPS", st.spectrum_fps),
                i32::from(st.spectrum_fps),
                (5, 30),
                hov,
                prs,
                pul,
                skin,
            ),
            skin,
        ),
        form_row(
            "灵敏度",
            slider_full(
                EditToolbarHit::SpectrumSensitivity,
                format!("{}%", st.spectrum_sensitivity),
                i32::from(st.spectrum_sensitivity),
                (10, 400),
                hov,
                prs,
                pul,
                skin,
            ),
            skin,
        ),
        form_row(
            "采集选项",
            chips_wrap(vec![chip(
                "忽略系统静音",
                EditToolbarHit::SpectrumIgnoreMute,
                st.spectrum_ignore_endpoint_mute,
                false,
                hov,
                prs,
                skin,
            )]),
            skin,
        ),
    ]
}

/// 6) `交互`：悬停控制、封面悬停、提示通知（条件展开通知位置子面板）与快捷按钮多选。
pub(super) fn build_interaction_rows(
    st: &EditToolbarState,
    hov: Option<EditToolbarHit>,
    prs: Option<EditToolbarHit>,
    pul: Option<ToolbarPulses<'_>>,
    skin: &Skin,
) -> Vec<Element<EditToolbarHit>> {
    let mut rows = vec![
        form_row(
            "悬停控制",
            seg_full(
                &HOVER_MODE_OPTIONS,
                st.hover_mode,
                EditToolbarHit::HoverMode,
                hov,
                prs,
                skin,
            ),
            skin,
        ),
        form_row(
            "封面悬停",
            seg_full(
                &COVER_HOVER_OPTIONS,
                st.cover_hover,
                EditToolbarHit::CoverHover,
                hov,
                prs,
                skin,
            ),
            skin,
        ),
        form_row(
            "提示通知",
            chips_wrap(vec![
                chip(
                    "悬停气泡提示",
                    EditToolbarHit::TooltipEnabled,
                    st.tooltip_enabled,
                    false,
                    hov,
                    prs,
                    skin,
                ),
                chip(
                    "切歌灵动通知",
                    EditToolbarHit::TrackToastEnabled,
                    st.track_toast_enabled,
                    false,
                    hov,
                    prs,
                    skin,
                ),
            ]),
            skin,
        ),
    ];

    if st.track_toast_enabled {
        let anchor_label = ANCHOR_PRESETS[anchor_index(st.track_toast_anchor)].1;
        rows.push(form_sub_panel(
            vec![form_sub_row(
                "通知位置",
                cycle_full(
                    anchor_label,
                    EditToolbarHit::TrackToastAnchorCycle,
                    hov,
                    prs,
                    pul,
                    skin,
                ),
                skin,
            )],
            skin,
        ));
    }

    rows.push(h_divider(skin));
    let quick_chips = QUICK_CONTROL_OPTIONS
        .iter()
        .map(|&(btn, label)| {
            chip(
                label,
                EditToolbarHit::QuickControl(btn),
                st.quick_control_buttons.contains(&btn),
                false,
                hov,
                prs,
                skin,
            )
        })
        .collect();
    rows.push(form_row("快捷按钮", chips_wrap(quick_chips), skin));
    rows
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
            FONT_WEIGHT_PRESETS[step(font_weight_index(st.font_weight), FONT_WEIGHT_PRESETS.len())]
                .0,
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
