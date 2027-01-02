use std::time::Duration;

use af_lyrics::{Content, Format, Word};
use af_skin::{BuiltinSkinId, Skin};

use super::*;

fn sample_doc() -> Document {
    Document {
        format: Format::Yrc,
        content: Content::Lyrics,
        lines: vec![
            Line {
                start_ms: 0,
                end_ms: 3000,
                text: "Hello world".into(),
                translation: Some("你好世界".into()),
                romanization: None,
                words: vec![
                    Word {
                        start_ms: 0,
                        end_ms: 1500,
                        text: "Hello".into(),
                    },
                    Word {
                        start_ms: 1500,
                        end_ms: 3000,
                        text: "world".into(),
                    },
                ],
                is_background: false,
            },
            Line {
                start_ms: 3000,
                end_ms: 6000,
                text: "Second line".into(),
                translation: None,
                romanization: None,
                words: Vec::new(),
                is_background: false,
            },
        ],
    }
}

fn long_word_by_word_doc() -> Document {
    let words_0 = [
        "Alpha", "Bravo", "Charlie", "Delta", "Echo", "Foxtrot", "Golf", "Hotel", "India",
        "Juliet", "Kilo", "Lima",
    ];
    let mut line0_words = Vec::with_capacity(words_0.len());
    for (i, word) in words_0.iter().enumerate() {
        let start = (i as u64) * 500;
        line0_words.push(Word {
            start_ms: start,
            end_ms: start + 500,
            text: (*word).into(),
        });
    }

    let words_1 = ["Next", "long", "line", "starts", "fresh", "from", "left"];
    let mut line1_words = Vec::with_capacity(words_1.len());
    for (i, word) in words_1.iter().enumerate() {
        let start = 6000 + (i as u64) * 500;
        line1_words.push(Word {
            start_ms: start,
            end_ms: start + 500,
            text: (*word).into(),
        });
    }

    Document {
        format: Format::Yrc,
        content: Content::Lyrics,
        lines: vec![
            Line {
                start_ms: 0,
                end_ms: 6000,
                text: words_0.join(" "),
                translation: Some("超长双语译文测试行".into()),
                romanization: None,
                words: line0_words,
                is_background: false,
            },
            Line {
                start_ms: 6000,
                end_ms: 9500,
                text: words_1.join(" "),
                translation: None,
                romanization: None,
                words: line1_words,
                is_background: false,
            },
        ],
    }
}

#[test]
fn lyric_view_settles_to_idle_when_paused_and_reduced() {
    let mut fonts = af_render::new_font_system();
    let skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
    let mut view = LyricView::default();
    view.set_policy(MotionPolicy::Reduced);
    view.set_document(Some(sample_doc()), "");
    let bounds = Rect::new(0.0, 0.0, 400.0, 220.0);

    let req = view.update(
        &mut fonts,
        &skin,
        bounds,
        800.0,
        false,
        0.016,
        FontFamily::SansSerif,
    );
    assert_eq!(req, FrameRequest::Idle);
    assert!(!view.sprites.is_empty());
}

#[test]
fn word_progress_tracks_unsung_active_and_sung_glyphs() {
    let mut fonts = af_render::new_font_system();
    let doc = sample_doc();
    let spans = build_word_spans(&doc.lines[0]);
    assert_eq!(spans.len(), 2);
    let shaped = shape_line(
        &mut fonts,
        &doc.lines[0].text,
        18.0,
        600,
        FontFamily::SansSerif,
    );
    let first_word_idx = shaped
        .glyphs
        .iter()
        .position(|g| g.cluster < 5)
        .expect("first word glyph");
    let second_word_idx = shaped
        .glyphs
        .iter()
        .position(|g| g.cluster >= 6)
        .expect("second word glyph");

    let (g_wait, w_wait) = eval_glyph_progress(&shaped, second_word_idx, &spans, 500.0);
    assert_eq!(g_wait, 0.0);
    assert_eq!(w_wait, 0.0);

    let (_g_sing, w_sing) = eval_glyph_progress(&shaped, first_word_idx, &spans, 750.0);
    assert!((w_sing - 0.5).abs() < 1e-4);

    let (g_done, w_done) = eval_glyph_progress(&shaped, first_word_idx, &spans, 1600.0);
    assert_eq!(g_done, 1.0);
    assert_eq!(w_done, 1.0);
}

#[test]
fn word_spans_never_panic_on_multibyte_utf8_mismatch() {
    let line = Line {
        start_ms: 0,
        end_ms: 3000,
        text: "紫色の向日葵".into(),
        translation: None,
        romanization: None,
        words: vec![
            Word {
                start_ms: 0,
                end_ms: 1000,
                text: "a".into(),
            },
            Word {
                start_ms: 1000,
                end_ms: 2000,
                text: "bc".into(),
            },
            Word {
                start_ms: 2000,
                end_ms: 3000,
                text: "向日葵".into(),
            },
        ],
        is_background: false,
    };
    let spans = build_word_spans(&line);
    assert_eq!(spans.len(), 3);
    for span in &spans {
        assert!(line.text.is_char_boundary(span.byte_start));
        assert!(line.text.is_char_boundary(span.byte_end));
    }
}

#[test]
fn playing_plain_lrc_settles_to_idle_with_next_line_wake_delay() {
    let mut fonts = af_render::new_font_system();
    let skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
    let doc = Document {
        format: Format::Lrc,
        content: Content::Lyrics,
        lines: vec![
            Line {
                start_ms: 0,
                end_ms: 3000,
                text: "短句一".into(),
                translation: None,
                romanization: None,
                words: Vec::new(),
                is_background: false,
            },
            Line {
                start_ms: 3000,
                end_ms: 6000,
                text: "短句二".into(),
                translation: None,
                romanization: None,
                words: Vec::new(),
                is_background: false,
            },
        ],
    };

    // 任务栏模式：普通不溢出 LRC 收敛后返回 Idle，并指向下一行起点。
    let mut taskbar = LyricView::new_taskbar(TaskbarLyricTune::default());
    taskbar.set_document(Some(doc.clone()), "");
    let taskbar_bounds = Rect::new(0.0, 0.0, 200.0, 40.0);
    let req = taskbar.update(
        &mut fonts,
        &skin,
        taskbar_bounds,
        500.0,
        true,
        1.0 / 60.0,
        FontFamily::SansSerif,
    );
    assert_eq!(req, FrameRequest::Idle);
    assert_eq!(taskbar.next_wake_delay_ms(), Some(2500));

    // 切换到末行：先走弹簧过渡 Continue，收敛后归 Idle 且无后续唤醒。
    let trans_req = taskbar.update(
        &mut fonts,
        &skin,
        taskbar_bounds,
        3100.0,
        true,
        1.0 / 60.0,
        FontFamily::SansSerif,
    );
    assert_eq!(trans_req, FrameRequest::Continue);
    assert_eq!(taskbar.next_wake_delay_ms(), None);

    let mut settled_req = trans_req;
    for _ in 0..180 {
        settled_req = taskbar.update(
            &mut fonts,
            &skin,
            taskbar_bounds,
            3100.0,
            true,
            1.0 / 60.0,
            FontFamily::SansSerif,
        );
        if settled_req == FrameRequest::Idle {
            break;
        }
    }
    assert_eq!(settled_req, FrameRequest::Idle);
    assert_eq!(taskbar.next_wake_delay_ms(), None);

    // 桌面卡模式：普通 LRC 收敛后同样返回 Idle 并给出下一行延迟。
    let mut desktop = LyricView::default();
    desktop.set_document(Some(doc), "");
    let desktop_bounds = Rect::new(0.0, 0.0, 400.0, 220.0);
    let req = desktop.update(
        &mut fonts,
        &skin,
        desktop_bounds,
        500.0,
        true,
        1.0 / 60.0,
        FontFamily::SansSerif,
    );
    assert_eq!(req, FrameRequest::Idle);
    assert_eq!(desktop.next_wake_delay_ms(), Some(2500));
}

#[test]
fn reduced_policy_returns_idle_with_wake_delay_while_playing() {
    let mut fonts = af_render::new_font_system();
    let skin = Skin::builtin(BuiltinSkinId::DarkFrosted);

    // 任务栏模式：超长逐字行在 Reduced 策略下仍返回 Idle 并指向下一行。
    let mut taskbar = LyricView::new_taskbar(TaskbarLyricTune::default());
    taskbar.set_policy(MotionPolicy::Reduced);
    taskbar.set_document(Some(long_word_by_word_doc()), "");
    let req = taskbar.update(
        &mut fonts,
        &skin,
        Rect::new(0.0, 0.0, 140.0, 40.0),
        1200.0,
        true,
        1.0 / 60.0,
        FontFamily::SansSerif,
    );
    assert_eq!(req, FrameRequest::Idle);
    assert_eq!(taskbar.next_wake_delay_ms(), Some(4800));

    // 桌面卡模式：逐字行在 Reduced 策略下也返回 Idle 并指向下一行。
    let mut desktop = LyricView::default();
    desktop.set_policy(MotionPolicy::Reduced);
    desktop.set_document(Some(sample_doc()), "");
    let req = desktop.update(
        &mut fonts,
        &skin,
        Rect::new(0.0, 0.0, 400.0, 220.0),
        800.0,
        true,
        1.0 / 60.0,
        FontFamily::SansSerif,
    );
    assert_eq!(req, FrameRequest::Idle);
    assert_eq!(desktop.next_wake_delay_ms(), Some(2200));
}

#[test]
fn standard_word_sweep_window_continues_and_idles_outside_window() {
    let mut fonts = af_render::new_font_system();
    let skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
    let doc = Document {
        format: Format::Yrc,
        content: Content::Lyrics,
        lines: vec![
            Line {
                start_ms: 0,
                end_ms: 4000,
                text: "Hello world".into(),
                translation: None,
                romanization: None,
                words: vec![
                    Word {
                        start_ms: 1000,
                        end_ms: 1800,
                        text: "Hello".into(),
                    },
                    Word {
                        start_ms: 1800,
                        end_ms: 2500,
                        text: "world".into(),
                    },
                ],
                is_background: false,
            },
            Line {
                start_ms: 4000,
                end_ms: 7000,
                text: "Next".into(),
                translation: None,
                romanization: None,
                words: Vec::new(),
                is_background: false,
            },
        ],
    };

    for (mut view, bounds) in [
        (
            LyricView::new_taskbar(TaskbarLyricTune::default()),
            Rect::new(0.0, 0.0, 200.0, 40.0),
        ),
        (LyricView::default(), Rect::new(0.0, 0.0, 400.0, 220.0)),
    ] {
        view.set_document(Some(doc.clone()), "");

        // 首字开始前的静止段：Idle + 唤醒到首字 start_ms（1000 - 200 = 800ms）。
        let before = view.update(
            &mut fonts,
            &skin,
            bounds,
            200.0,
            true,
            1.0 / 60.0,
            FontFamily::SansSerif,
        );
        assert_eq!(before, FrameRequest::Idle);
        assert_eq!(view.next_wake_delay_ms(), Some(800));

        // 逐字活跃窗口内：Continue + next_wake_delay_ms 为 None。
        let active = view.update(
            &mut fonts,
            &skin,
            bounds,
            1500.0,
            true,
            1.0 / 60.0,
            FontFamily::SansSerif,
        );
        assert_eq!(active, FrameRequest::Continue);
        assert_eq!(view.next_wake_delay_ms(), None);

        // 末字结束后的静止段：Idle + 唤醒到下一行 start_ms（4000 - 3000 = 1000ms）。
        let after = view.update(
            &mut fonts,
            &skin,
            bounds,
            3000.0,
            true,
            1.0 / 60.0,
            FontFamily::SansSerif,
        );
        assert_eq!(after, FrameRequest::Idle);
        assert_eq!(view.next_wake_delay_ms(), Some(1000));
    }
}

#[test]
fn taskbar_horizontal_scroll_tracks_65_percent_playhead_and_resets_on_new_line() {
    let mut fonts = af_render::new_font_system();
    let skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
    let mut view = LyricView::new_taskbar(TaskbarLyricTune::default());
    view.set_document(Some(long_word_by_word_doc()), "");
    let bounds = Rect::new(0.0, 0.0, 140.0, 40.0);

    // 首字处于 65% 锚点之前：横向偏移保持为 0。
    view.update(
        &mut fonts,
        &skin,
        bounds,
        100.0,
        true,
        1.0 / 60.0,
        FontFamily::SansSerif,
    );
    let inner_pad = skin.spacing.xs_dip.min(bounds.w * 0.08);
    let inner_w = bounds.w - inner_pad * 2.0;
    let line0_w = view.lines[0].primary[0].width_dip;
    let overflow = (line0_w - inner_w).max(0.0);
    assert!(overflow > 40.0, "expected overflowing line, got {overflow}");
    assert_eq!(view.horizontal_scroll.value, 0.0);
    assert!(!view.sprites.is_empty());

    // 唱头越过 65% 锚点后单调增大，且始终夹取不超过 overflow。
    let mut prev_scroll = 0.0f32;
    for &ms in &[2000.0, 3200.0, 4400.0, 5800.0] {
        for _ in 0..45 {
            view.update(
                &mut fonts,
                &skin,
                bounds,
                ms,
                true,
                1.0 / 60.0,
                FontFamily::SansSerif,
            );
        }
        let scroll = view.horizontal_scroll.value;
        assert!(
            scroll >= prev_scroll,
            "expected monotonic scroll at {ms}ms: {scroll} < {prev_scroll}"
        );
        assert!(
            scroll <= overflow + 1e-3,
            "scroll {scroll} exceeded overflow {overflow}"
        );
        prev_scroll = scroll;
    }
    assert!(prev_scroll > 0.0);

    // 换行至新行开头，横向滚动复位为 0。
    view.update(
        &mut fonts,
        &skin,
        bounds,
        6050.0,
        true,
        1.0 / 60.0,
        FontFamily::SansSerif,
    );
    assert_eq!(view.horizontal_scroll.value, 0.0);

    let mut frame = Frame::new(96, Duration::ZERO);
    view.paint(&mut frame);
}

#[test]
fn taskbar_single_and_two_line_layout_respects_bounds_and_secondary_priority() {
    let mut fonts = af_render::new_font_system();
    let skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
    let mut view = LyricView::new_taskbar(TaskbarLyricTune::default());
    let doc = Document {
        format: Format::Lrc,
        content: Content::Lyrics,
        lines: vec![
            Line {
                start_ms: 0,
                end_ms: 3000,
                text: "Primary line".into(),
                translation: Some("译文副行".into()),
                romanization: Some("yin yi fu hang".into()),
                words: Vec::new(),
                is_background: false,
            },
            Line {
                start_ms: 3000,
                end_ms: 6000,
                text: "Next preview line".into(),
                translation: None,
                romanization: None,
                words: Vec::new(),
                is_background: false,
            },
        ],
    };
    view.set_document(Some(doc), "");

    // 高度充足（40 DIP）：双行排布且不重叠不越界，优先显示译文。
    let tall = Rect::new(10.0, 4.0, 200.0, 40.0);
    view.update(
        &mut fonts,
        &skin,
        tall,
        500.0,
        false,
        1.0 / 60.0,
        FontFamily::SansSerif,
    );
    assert_eq!(view.text_runs.len(), 2);
    let primary_rect = view.text_runs[0].bounds;
    let secondary_rect = view.text_runs[1].bounds;
    assert_eq!(view.text_runs[1].text, "译文副行");
    assert!(primary_rect.y >= tall.y - 1e-3);
    assert!(secondary_rect.y >= primary_rect.y + primary_rect.h - 1e-3);
    assert!(secondary_rect.y + secondary_rect.h <= tall.y + tall.h + 1e-3);

    // 关闭译文：降级到音译。
    let mut tune = TaskbarLyricTune {
        show_translation: false,
        ..TaskbarLyricTune::default()
    };
    view.set_taskbar_tune(tune);
    view.update(
        &mut fonts,
        &skin,
        tall,
        500.0,
        false,
        1.0 / 60.0,
        FontFamily::SansSerif,
    );
    assert_eq!(view.text_runs.len(), 2);
    assert_eq!(view.text_runs[1].text, "yin yi fu hang");

    // 同时关闭音译：进入无翻译双行独立滚动（Standard 走双行 GlyphSprite，Reduced 退回双行静态文本）。
    tune.show_romanization = false;
    view.set_taskbar_tune(tune);
    view.update(
        &mut fonts,
        &skin,
        tall,
        500.0,
        false,
        1.0 / 60.0,
        FontFamily::SansSerif,
    );
    assert!(view.text_runs.is_empty() && !view.sprites.is_empty());

    view.set_policy(MotionPolicy::Reduced);
    view.update(
        &mut fonts,
        &skin,
        tall,
        500.0,
        false,
        1.0 / 60.0,
        FontFamily::SansSerif,
    );
    assert_eq!(view.text_runs.len(), 2);
    assert_eq!(view.text_runs[1].text, "Next preview line");

    // 高度不足（24 DIP）：自动退化为安全边距内的单行垂直居中。
    let short = Rect::new(10.0, 4.0, 200.0, 24.0);
    view.update(
        &mut fonts,
        &skin,
        short,
        500.0,
        false,
        1.0 / 60.0,
        FontFamily::SansSerif,
    );
    assert_eq!(view.text_runs.len(), 1);
    let r = view.text_runs[0].bounds;
    assert!(r.y >= short.y + 2.0 - 1e-3);
    assert!(r.y + r.h <= short.y + short.h - 1.0 + 1e-3);
    let run_cy = r.y + r.h * 0.5;
    let safe_cy = short.y + 2.0 + (short.h - 3.0) * 0.5;
    assert!((run_cy - safe_cy).abs() < 0.5);
}

#[test]
fn taskbar_returns_idle_when_paused_and_settled_or_reduced() {
    let mut fonts = af_render::new_font_system();
    let skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
    let bounds = Rect::new(0.0, 0.0, 140.0, 40.0);
    let doc = long_word_by_word_doc();

    // Reduced + 暂停：首帧即 Idle。
    let mut reduced = LyricView::new_taskbar(TaskbarLyricTune::default());
    reduced.set_policy(MotionPolicy::Reduced);
    reduced.set_document(Some(doc.clone()), "");
    assert_eq!(
        reduced.update(
            &mut fonts,
            &skin,
            bounds,
            2500.0,
            false,
            1.0 / 60.0,
            FontFamily::SansSerif,
        ),
        FrameRequest::Idle
    );

    // Standard + 暂停：顺延换行时先 Continue，待弹簧收敛后返回 Idle。
    let mut view = LyricView::new_taskbar(TaskbarLyricTune::default());
    view.set_document(Some(doc.clone()), "");
    assert_eq!(
        view.update(
            &mut fonts,
            &skin,
            bounds,
            500.0,
            false,
            1.0 / 60.0,
            FontFamily::SansSerif,
        ),
        FrameRequest::Idle
    );
    // 相同文档与状态重复设置不重置弹簧状态。
    view.set_document(Some(doc), "");
    assert!(view.initialized_positions);

    let transition_req = view.update(
        &mut fonts,
        &skin,
        bounds,
        6100.0,
        false,
        1.0 / 60.0,
        FontFamily::SansSerif,
    );
    assert_eq!(transition_req, FrameRequest::Continue);

    let mut final_req = transition_req;
    for _ in 0..180 {
        final_req = view.update(
            &mut fonts,
            &skin,
            bounds,
            6100.0,
            false,
            1.0 / 60.0,
            FontFamily::SansSerif,
        );
        if final_req == FrameRequest::Idle {
            break;
        }
    }
    assert_eq!(final_req, FrameRequest::Idle);

    // 暂停时横向唱头弹簧未收敛须返回 Continue，收敛后回到 Idle。
    let mut h_view = LyricView::new_taskbar(TaskbarLyricTune::default());
    h_view.set_document(Some(long_word_by_word_doc()), "");
    assert_eq!(
        h_view.update(
            &mut fonts,
            &skin,
            bounds,
            200.0,
            false,
            1.0 / 60.0,
            FontFamily::SansSerif,
        ),
        FrameRequest::Idle
    );
    let h_moving = h_view.update(
        &mut fonts,
        &skin,
        bounds,
        4500.0,
        false,
        1.0 / 60.0,
        FontFamily::SansSerif,
    );
    assert_eq!(h_moving, FrameRequest::Continue);
    let mut h_final = h_moving;
    for _ in 0..180 {
        h_final = h_view.update(
            &mut fonts,
            &skin,
            bounds,
            4500.0,
            false,
            1.0 / 60.0,
            FontFamily::SansSerif,
        );
        if h_final == FrameRequest::Idle {
            break;
        }
    }
    assert_eq!(h_final, FrameRequest::Idle);
}

#[test]
fn taskbar_non_word_overflow_secondary_and_status_emit_text_runs() {
    let mut fonts = af_render::new_font_system();
    let skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
    let bounds = Rect::new(0.0, 0.0, 120.0, 40.0);

    // 状态提示走单行垂直居中 TaskbarTextRun。
    let mut view = LyricView::new_taskbar(TaskbarLyricTune::default());
    view.set_document(None, "正在获取歌词，请稍候...");
    let req = view.update(
        &mut fonts,
        &skin,
        bounds,
        0.0,
        false,
        1.0 / 60.0,
        FontFamily::SansSerif,
    );
    assert_eq!(req, FrameRequest::Idle);
    assert!(view.sprites.is_empty());
    assert_eq!(view.text_runs.len(), 1);
    assert_eq!(view.text_runs[0].text, "正在获取歌词，请稍候...");

    // 非逐字超长主行在 Standard 策略下按行时长平滑横向慢滚（GlyphSprite），副行仍走省略号。
    let plain_doc = Document {
        format: Format::Lrc,
        content: Content::Lyrics,
        lines: vec![Line {
            start_ms: 0,
            end_ms: 5000,
            text: "This is a very long non-syllable lyric line that overflows taskbar width".into(),
            translation: Some("这是一条非常长且会超出任务栏宽度的译文副行内容".into()),
            romanization: None,
            words: Vec::new(),
            is_background: false,
        }],
    };
    view.set_document(Some(plain_doc), "");
    view.update(
        &mut fonts,
        &skin,
        bounds,
        2500.0,
        true,
        1.0 / 60.0,
        FontFamily::SansSerif,
    );
    assert!(!view.sprites.is_empty());
    assert_eq!(view.text_runs.len(), 1);
    assert!(view.horizontal_scroll.value > 0.0);
    // 所有字形保持均匀不透明（无逐字未唱半透明灰暗）。
    assert!(view.sprites.iter().all(|s| s.color[3] == 255));

    // Reduced 策略下超长普通 LRC 回退 TaskbarTextRun 走省略号且偏移归零。
    view.set_policy(MotionPolicy::Reduced);
    view.update(
        &mut fonts,
        &skin,
        bounds,
        2500.0,
        false,
        1.0 / 60.0,
        FontFamily::SansSerif,
    );
    assert!(view.sprites.is_empty());
    assert_eq!(view.text_runs.len(), 2);
    assert_eq!(view.horizontal_scroll.value, 0.0);

    // Reduced 策略下超长逐字主行也回退 TaskbarTextRun 走省略号。
    view.set_document(Some(long_word_by_word_doc()), "");
    view.update(
        &mut fonts,
        &skin,
        bounds,
        2500.0,
        false,
        1.0 / 60.0,
        FontFamily::SansSerif,
    );
    assert!(view.sprites.is_empty());
    assert_eq!(view.text_runs.len(), 2);

    let mut frame = Frame::new(96, Duration::ZERO);
    view.paint(&mut frame);
}

#[test]
fn plain_lrc_scroll_pans_head_mid_tail_and_skips_short_lines() {
    let mut fonts = af_render::new_font_system();
    let skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
    let bounds = Rect::new(0.0, 0.0, 140.0, 40.0);
    let long_doc = Document {
        format: Format::Lrc,
        content: Content::Lyrics,
        lines: vec![Line {
            start_ms: 0,
            end_ms: 5000,
            text: "这是一条足够长的普通逐行歌词用来验证任务栏头停中滚尾停平滑慢滚效果".into(),
            translation: None,
            romanization: None,
            words: Vec::new(),
            is_background: false,
        }],
    };

    let mut view = LyricView::new_taskbar(TaskbarLyricTune::default());
    view.set_document(Some(long_doc), "");

    // 头部停顿（< 12%）偏移为 0
    view.update(
        &mut fonts,
        &skin,
        bounds,
        200.0,
        true,
        1.0 / 60.0,
        FontFamily::SansSerif,
    );
    assert_eq!(view.horizontal_scroll.target, 0.0);

    // 中段推进（50%）偏移约为溢出宽度一半
    for _ in 0..40 {
        view.update(
            &mut fonts,
            &skin,
            bounds,
            2500.0,
            true,
            1.0 / 60.0,
            FontFamily::SansSerif,
        );
    }
    let mid_scroll = view.horizontal_scroll.target;
    assert!(mid_scroll > 20.0);

    // 尾部停顿（> 88%）偏移抵达完整溢出宽度
    for _ in 0..40 {
        view.update(
            &mut fonts,
            &skin,
            bounds,
            4800.0,
            true,
            1.0 / 60.0,
            FontFamily::SansSerif,
        );
    }
    assert!(view.horizontal_scroll.target > mid_scroll * 1.5);
    assert!(!view.sprites.is_empty());

    // 未超长普通 LRC 保持走 text_run，不触发滚动
    let short_doc = Document {
        format: Format::Lrc,
        content: Content::Lyrics,
        lines: vec![Line {
            start_ms: 0,
            end_ms: 5000,
            text: "短句".into(),
            translation: None,
            romanization: None,
            words: Vec::new(),
            is_background: false,
        }],
    };
    view.set_document(Some(short_doc), "");
    view.update(
        &mut fonts,
        &skin,
        bounds,
        2500.0,
        true,
        1.0 / 60.0,
        FontFamily::SansSerif,
    );
    assert!(view.sprites.is_empty());
    assert_eq!(view.text_runs.len(), 1);
    assert_eq!(view.horizontal_scroll.value, 0.0);
}

#[test]
fn taskbar_dual_line_fits_38_and_40_dip_with_enlarged_typography() {
    let mut fonts = af_render::new_font_system();
    let skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
    assert!((skin.typography.taskbar_primary_dip - 14.5).abs() < 1e-4);
    assert!((skin.typography.taskbar_secondary_dip - 12.0).abs() < 1e-4);

    for h in [38.0_f32, 40.0_f32] {
        let bounds = Rect::new(0.0, 2.0, 200.0, h);
        let mut view = LyricView::new_taskbar(TaskbarLyricTune::default());
        view.set_document(Some(sample_doc()), "");
        view.update(
            &mut fonts,
            &skin,
            bounds,
            500.0,
            true,
            1.0 / 60.0,
            FontFamily::SansSerif,
        );
        assert!(
            !view.sprites.is_empty(),
            "expected primary word sprites at height {h}"
        );
        assert_eq!(
            view.text_runs.len(),
            1,
            "expected secondary translation run at height {h}"
        );
        let sec = &view.text_runs[0];
        assert!(
            sec.bounds.y >= bounds.y - 0.1,
            "secondary top {} < bounds top {} at height {h}",
            sec.bounds.y,
            bounds.y
        );
        assert!(
            sec.bounds.y + sec.bounds.h <= bounds.y + bounds.h + 0.1,
            "secondary bottom {} > bounds bottom {} at height {h}",
            sec.bounds.y + sec.bounds.h,
            bounds.y + bounds.h
        );
    }
}

#[test]
fn taskbar_top_safe_margin_prevents_clipping_at_peak_word_lift() {
    let mut fonts = af_render::new_font_system();
    let skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
    let bounds = Rect::new(0.0, 4.0, 220.0, 40.0);

    let mut no_trans = sample_doc();
    no_trans.lines[0].translation = None;

    for doc in [sample_doc(), no_trans] {
        let mut view = LyricView::new_taskbar(TaskbarLyricTune::default());
        view.set_document(Some(doc), "");
        // 750ms 正处首字 [0..1500] 中点，arch = 1.0（最高微抬与微放大）。
        view.update(
            &mut fonts,
            &skin,
            bounds,
            750.0,
            true,
            1.0 / 60.0,
            FontFamily::SansSerif,
        );
        let sharp: Vec<_> = view
            .sprites
            .iter()
            .filter(|s| s.blur_sigma_dip <= 0.15)
            .collect();
        assert!(!sharp.is_empty());
        for s in sharp {
            let top_est = s.anchor_dip[1] + (s.pen_dip[1] - s.size_dip * 0.9) * s.axes[3];
            assert!(
                top_est >= bounds.y,
                "glyph top {top_est} clipped above bounds.y {}",
                bounds.y
            );
        }
    }
}

#[test]
fn taskbar_word_contrast_separates_sung_and_unsung_in_alpha_and_rgb() {
    let mut fonts = af_render::new_font_system();
    let doc = Document {
        format: Format::Yrc,
        content: Content::Lyrics,
        lines: vec![Line {
            start_ms: 0,
            end_ms: 3000,
            text: "AB".into(),
            translation: None,
            romanization: None,
            words: vec![
                Word {
                    start_ms: 0,
                    end_ms: 1000,
                    text: "A".into(),
                },
                Word {
                    start_ms: 1500,
                    end_ms: 2500,
                    text: "B".into(),
                },
            ],
            is_background: false,
        }],
    };
    let bounds = Rect::new(0.0, 0.0, 200.0, 40.0);

    let dark = Skin::builtin(BuiltinSkinId::DarkFrosted);
    let mut view = LyricView::new_taskbar(TaskbarLyricTune::default());
    view.set_document(Some(doc.clone()), "");
    view.update(
        &mut fonts,
        &dark,
        bounds,
        1200.0,
        true,
        1.0 / 60.0,
        FontFamily::SansSerif,
    );
    let sharp: Vec<_> = view
        .sprites
        .iter()
        .filter(|s| s.blur_sigma_dip <= 0.15)
        .collect();
    let sung = sharp
        .iter()
        .find(|s| s.glyph.cluster == 0)
        .expect("sung glyph");
    let unsung = sharp
        .iter()
        .find(|s| s.glyph.cluster == 1)
        .expect("unsung glyph");
    let (expected_hi, expected_base, _) = resolve_lyric_colors(&dark, true, None, None);
    assert!(f32::from(sung.color[3] - unsung.color[3]) / 255.0 >= 0.5);
    assert_eq!(&sung.color[..3], &expected_hi[..3]);
    assert_eq!(&unsung.color[..3], &expected_base[..3]);
    assert_ne!(&sung.color[..3], &unsung.color[..3]);

    // 高对比度皮肤未唱 alpha 保底 >= 0.55。
    let hc = Skin::builtin(BuiltinSkinId::HighContrast);
    view.update(
        &mut fonts,
        &hc,
        bounds,
        1200.0,
        true,
        1.0 / 60.0,
        FontFamily::SansSerif,
    );
    let hc_unsung = view
        .sprites
        .iter()
        .find(|s| s.blur_sigma_dip <= 0.15 && s.glyph.cluster == 1)
        .expect("hc unsung glyph");
    assert!(f32::from(hc_unsung.color[3]) / 255.0 >= 0.545);
}

#[test]
fn taskbar_44_dip_at_130_percent_scale_clamps_two_line_lyrics_without_vertical_clipping() {
    let mut fonts = af_render::new_font_system();
    let mut big_skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
    big_skin.typography.taskbar_primary_dip *= 1.30;
    big_skin.typography.taskbar_secondary_dip *= 1.30;

    let doc = Document {
        format: Format::Yrc,
        content: Content::Lyrics,
        lines: vec![
            Line {
                start_ms: 0,
                end_ms: 4000,
                text: "夜航星辰穿越深海微光".into(),
                translation: Some("Starlight sails across the deep sea".into()),
                romanization: None,
                words: vec![
                    Word {
                        start_ms: 0,
                        end_ms: 1500,
                        text: "夜航星辰".into(),
                    },
                    Word {
                        start_ms: 1500,
                        end_ms: 4000,
                        text: "穿越深海微光".into(),
                    },
                ],
                is_background: false,
            },
            Line {
                start_ms: 4000,
                end_ms: 8000,
                text: "第二句歌词继续播放".into(),
                translation: Some("Second line keeps playing".into()),
                romanization: None,
                words: vec![],
                is_background: false,
            },
        ],
    };
    let bounds = Rect::new(0.0, 0.0, 260.0, 44.0);
    let mut view = LyricView::new_taskbar(TaskbarLyricTune::default());
    view.set_document(Some(doc), "");
    view.update(
        &mut fonts,
        &big_skin,
        bounds,
        1200.0,
        true,
        1.0 / 60.0,
        FontFamily::SansSerif,
    );
    assert!(!view.sprites.is_empty(), "expected primary lyric sprites");
    for s in &view.sprites {
        assert!(
            s.size_dip < big_skin.typography.taskbar_primary_dip,
            "expected Fit-to-Height to clamp 130% size {:.2} below raw {:.2}",
            s.size_dip,
            big_skin.typography.taskbar_primary_dip
        );
        let top_est = s.anchor_dip[1] + (s.pen_dip[1] - s.size_dip * 0.9) * s.axes[3];
        let bottom_est = s.anchor_dip[1] + (s.pen_dip[1] + s.size_dip * 0.25) * s.axes[3];
        assert!(
            top_est >= bounds.y - 1.5,
            "sprite top {:.2} clipped above bounds.y {:.2}",
            top_est,
            bounds.y
        );
        assert!(
            bottom_est <= bounds.y + bounds.h + 1.5,
            "sprite bottom {:.2} clipped below bounds bottom {:.2}",
            bottom_est,
            bounds.y + bounds.h
        );
    }
    for run in &view.text_runs {
        assert!(run.bounds.y >= bounds.y - 0.5);
        assert!(run.bounds.y + run.bounds.h <= bounds.y + bounds.h + 0.5);
    }
}

#[test]
fn taskbar_rolling_two_line_animates_independently_and_preserves_paired_secondary() {
    let mut fonts = af_render::new_font_system();
    let skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
    let bounds = Rect::new(0.0, 0.0, 220.0, 40.0);
    let rolling_doc = Document {
        format: Format::Lrc,
        content: Content::Lyrics,
        lines: vec![
            Line {
                start_ms: 0,
                end_ms: 3000,
                text: "First line".into(),
                translation: None,
                romanization: None,
                words: Vec::new(),
                is_background: false,
            },
            Line {
                start_ms: 3000,
                end_ms: 6000,
                text: "Second line".into(),
                translation: None,
                romanization: None,
                words: Vec::new(),
                is_background: false,
            },
            Line {
                start_ms: 6000,
                end_ms: 9000,
                text: "Third line".into(),
                translation: None,
                romanization: None,
                words: Vec::new(),
                is_background: false,
            },
        ],
    };

    let mut view = LyricView::new_taskbar(TaskbarLyricTune::default());
    view.set_document(Some(rolling_doc), "");
    view.update(
        &mut fonts,
        &skin,
        bounds,
        500.0,
        true,
        1.0 / 60.0,
        FontFamily::SansSerif,
    );
    let row1_y = view.lines[0].y.value;
    let row2_y = view.lines[1].y.value;
    let below_y = view.lines[2].y.value;
    let sec_scale = view.lines[1].scale.value;
    assert!(row1_y < row2_y && row2_y < below_y);
    assert!((view.lines[0].focus.value - 1.0).abs() < 1e-3);
    assert!(view.lines[1].focus.value.abs() < 1e-3);
    assert!((view.lines[1].opacity.value - 1.0).abs() < 1e-3);
    assert!(view.lines[2].opacity.value.abs() < 1e-3);

    // 切至行 1 推进数帧：行 0 上移淡出，行 1 由 row2_y 上移至 row1_y 且 focus/scale 增大，行 2 由 below_y 淡入上移。
    for _ in 0..6 {
        view.update(
            &mut fonts,
            &skin,
            bounds,
            3100.0,
            true,
            1.0 / 60.0,
            FontFamily::SansSerif,
        );
    }
    assert!(view.lines[0].y.value < row1_y && view.lines[0].opacity.value < 1.0);
    assert!(view.lines[1].y.value < row2_y && view.lines[1].y.value > row1_y);
    assert!(view.lines[1].focus.value > 0.0 && view.lines[1].scale.value > sec_scale);
    assert!(view.lines[2].y.value < below_y && view.lines[2].y.value > row2_y);
    assert!(view.lines[2].opacity.value > 0.0);

    // 收敛后行 1 稳居 row1_y，行 2 稳居 row2_y；切到末行后行 2 仍稳居 row1_y。
    for _ in 0..180 {
        if view.update(
            &mut fonts,
            &skin,
            bounds,
            3100.0,
            true,
            1.0 / 60.0,
            FontFamily::SansSerif,
        ) == FrameRequest::Idle
        {
            break;
        }
    }
    assert!((view.lines[1].y.value - row1_y).abs() < 1e-2);
    assert!((view.lines[2].y.value - row2_y).abs() < 1e-2);

    for _ in 0..180 {
        if view.update(
            &mut fonts,
            &skin,
            bounds,
            6100.0,
            true,
            1.0 / 60.0,
            FontFamily::SansSerif,
        ) == FrameRequest::Idle
        {
            break;
        }
    }
    assert!((view.lines[2].y.value - row1_y).abs() < 1e-2);
    assert!((view.lines[2].focus.value - 1.0).abs() < 1e-2);

    // 有翻译时仍走成对切换（paired_secondary 随当前行渲染）。
    view.set_document(Some(sample_doc()), "");
    view.update(
        &mut fonts,
        &skin,
        bounds,
        500.0,
        true,
        1.0 / 60.0,
        FontFamily::SansSerif,
    );
    assert_eq!(view.text_runs.len(), 1);
    assert_eq!(view.text_runs[0].text, "你好世界");
}

#[test]
fn taskbar_body_sprites_use_unit_max_scale_and_settled_secondary_shapes_at_1x() {
    let mut fonts = af_render::new_font_system();
    let skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
    let bounds = Rect::new(4.0, 6.0, 220.0, 40.0);
    let doc = Document {
        format: Format::Lrc,
        content: Content::Lyrics,
        lines: vec![
            Line {
                start_ms: 0,
                end_ms: 3000,
                text: "First line".into(),
                translation: None,
                romanization: None,
                words: Vec::new(),
                is_background: false,
            },
            Line {
                start_ms: 3000,
                end_ms: 6000,
                text: "Second line".into(),
                translation: None,
                romanization: None,
                words: Vec::new(),
                is_background: false,
            },
        ],
    };

    let mut view = LyricView::new_taskbar(TaskbarLyricTune::default());
    view.set_document(Some(doc), "");
    view.update(
        &mut fonts,
        &skin,
        bounds,
        500.0,
        true,
        1.0 / 60.0,
        FontFamily::SansSerif,
    );
    assert!(view.lines[1].is_settled());
    assert!(view.lines[1].secondary_shaped.is_some());

    let sharp: Vec<_> = view
        .sprites
        .iter()
        .filter(|s| s.blur_sigma_dip <= 0.15)
        .collect();
    assert!(!sharp.is_empty());
    assert!(
        sharp
            .iter()
            .all(|s| (s.max_scale - TASKBAR_GLYPH_MAX_SCALE).abs() < 1e-6),
        "expected taskbar body glyph sprites to use max_scale == 1.0"
    );

    let secondary_sprites: Vec<_> = sharp
        .iter()
        .filter(|s| (s.size_dip - skin.typography.taskbar_secondary_dip).abs() < 1e-4)
        .collect();
    assert!(
        !secondary_sprites.is_empty(),
        "expected settled rolling secondary line to shape at taskbar_secondary_dip"
    );
    assert!(
        secondary_sprites
            .iter()
            .all(|s| (s.axes[0] - 1.0).abs() < 1e-6 && (s.axes[3] - 1.0).abs() < 1e-6),
        "expected settled rolling secondary line to render at 1.0x scale"
    );

    let clip = view.paint_clip_rect();
    assert_eq!(clip.x, bounds.x);
    assert_eq!(clip.w, bounds.w);
    assert_eq!(clip.y, bounds.y - TASKBAR_VERTICAL_BLEED_DIP);
    assert_eq!(clip.h, bounds.h + TASKBAR_VERTICAL_BLEED_DIP * 2.0);
    let mut frame = Frame::new(96, Duration::ZERO);
    view.paint(&mut frame);

    let mut desktop = LyricView::default();
    desktop.set_document(Some(sample_doc()), "");
    desktop.update(
        &mut fonts,
        &skin,
        bounds,
        500.0,
        false,
        1.0 / 60.0,
        FontFamily::SansSerif,
    );
    assert_eq!(desktop.paint_clip_rect(), bounds);
}

#[test]
fn taskbar_rolling_two_line_entering_secondary_keeps_weight_size_and_baseline() {
    let mut fonts = af_render::new_font_system();
    let skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
    let bounds = Rect::new(0.0, 0.0, 220.0, 40.0);
    let doc = Document {
        format: Format::Lrc,
        content: Content::Lyrics,
        lines: vec![
            Line {
                start_ms: 0,
                end_ms: 3000,
                text: "First rolling line".into(),
                translation: None,
                romanization: None,
                words: Vec::new(),
                is_background: false,
            },
            Line {
                start_ms: 3000,
                end_ms: 6000,
                text: "Second rolling line".into(),
                translation: None,
                romanization: None,
                words: Vec::new(),
                is_background: false,
            },
            Line {
                start_ms: 6000,
                end_ms: 9000,
                text: "Third entering line".into(),
                translation: None,
                romanization: None,
                words: Vec::new(),
                is_background: false,
            },
        ],
    };

    let tune = TaskbarLyricTune::default();
    let mut view = LyricView::new_taskbar(tune);
    view.set_document(Some(doc), "");
    view.update(
        &mut fonts,
        &skin,
        bounds,
        500.0,
        true,
        1.0 / 60.0,
        FontFamily::SansSerif,
    );
    let row1_y = view.lines[0].y.value;
    let row2_y = view.lines[1].y.value;
    assert!(
        (row1_y - row1_y.round()).abs() < 1e-4 && (row2_y - row2_y.round()).abs() < 1e-4,
        "expected row1_y ({row1_y}) and row2_y ({row2_y}) aligned to integer DIP grid"
    );

    // 切到行 1，推进至第 2 行（索引 2）正在向上进场且弹簧尚未收敛的中途帧。
    let mut mid_line2_sprites = Vec::new();
    let mut mid_line2_y = 0.0_f32;
    let mut saw_leaving_line0_primary = false;
    for _ in 0..30 {
        let req = view.update(
            &mut fonts,
            &skin,
            bounds,
            3100.0,
            true,
            1.0 / 60.0,
            FontFamily::SansSerif,
        );
        assert_eq!(req, FrameRequest::Continue);

        let line0_y = view.lines[0].y.value;
        if view.lines[0].opacity.value > 0.05 {
            let line0_sprites: Vec<_> = view
                .sprites
                .iter()
                .filter(|s| s.blur_sigma_dip <= 0.15 && (s.anchor_dip[1] - line0_y).abs() < 1e-3)
                .collect();
            if !line0_sprites.is_empty() {
                assert!(
                    line0_sprites
                        .iter()
                        .all(|s| (s.size_dip - skin.typography.taskbar_primary_dip).abs() < 1e-4),
                    "leaving line (i < active_idx) must stay on primary_shaped"
                );
                saw_leaving_line0_primary = true;
            }
        }

        if !view.lines[2].is_settled()
            && view.lines[2].opacity.value > 0.05
            && (view.lines[2].y.value - row2_y).abs() > 0.5
        {
            mid_line2_y = view.lines[2].y.value;
            mid_line2_sprites = view
                .sprites
                .iter()
                .filter(|s| {
                    s.blur_sigma_dip <= 0.15 && (s.anchor_dip[1] - mid_line2_y).abs() < 1e-3
                })
                .copied()
                .collect();
            if !mid_line2_sprites.is_empty() {
                break;
            }
        }
    }
    assert!(
        saw_leaving_line0_primary,
        "expected to observe leaving line 0 using primary_shaped mid-transition"
    );
    assert!(
        !view.lines[2].is_settled(),
        "expected entering line 2 to be unsettled mid-transition"
    );
    assert!(
        !mid_line2_sprites.is_empty(),
        "expected entering line 2 to emit sharp glyph sprites mid-transition"
    );

    // 继续推进直到完全收敛稳态。
    let mut final_req = FrameRequest::Continue;
    for _ in 0..240 {
        final_req = view.update(
            &mut fonts,
            &skin,
            bounds,
            3100.0,
            true,
            1.0 / 60.0,
            FontFamily::SansSerif,
        );
        if final_req == FrameRequest::Idle {
            break;
        }
    }
    assert_eq!(final_req, FrameRequest::Idle);
    assert!(view.lines[2].is_settled());
    let settled_line2_y = view.lines[2].y.value;
    assert!((settled_line2_y - row2_y).abs() < 1e-2);
    assert!(
        mid_line2_y > settled_line2_y + 0.5,
        "expected line 2 to move upward from {mid_line2_y} to {settled_line2_y}"
    );

    let settled_line2_sprites: Vec<_> = view
        .sprites
        .iter()
        .filter(|s| s.blur_sigma_dip <= 0.15 && (s.anchor_dip[1] - settled_line2_y).abs() < 1e-3)
        .copied()
        .collect();
    let expected_secondary = view.lines[2]
        .secondary_shaped
        .as_ref()
        .expect("line 2 secondary_shaped");
    assert_eq!(mid_line2_sprites.len(), expected_secondary.glyphs.len());
    assert_eq!(settled_line2_sprites.len(), expected_secondary.glyphs.len());

    let expected_weight_tag = format!("weight: {}", tune.translation_weight);
    for (idx, ((mid, settled), shaped_glyph)) in mid_line2_sprites
        .iter()
        .zip(&settled_line2_sprites)
        .zip(&expected_secondary.glyphs)
        .enumerate()
    {
        assert!(
            (mid.size_dip - settled.size_dip).abs() < 1e-6
                && (mid.size_dip - skin.typography.taskbar_secondary_dip).abs() < 1e-4,
            "glyph #{idx} size_dip jumped: mid={}, settled={}",
            mid.size_dip,
            settled.size_dip
        );
        assert!(
            (mid.axes[0] - 1.0).abs() < 1e-5
                && (mid.axes[3] - 1.0).abs() < 1e-5
                && (settled.axes[0] - 1.0).abs() < 1e-5
                && (settled.axes[3] - 1.0).abs() < 1e-5,
            "glyph #{idx} scale drifted from 1.0: mid={:?}, settled={:?}",
            mid.axes,
            settled.axes
        );
        let mid_glyph_dbg = format!("{:?}", mid.glyph);
        let settled_glyph_dbg = format!("{:?}", settled.glyph);
        let expected_glyph_dbg = format!("{:?}", shaped_glyph);
        assert_eq!(
            mid_glyph_dbg, settled_glyph_dbg,
            "glyph #{idx} (including weight) changed between entering and settled"
        );
        assert_eq!(
            mid_glyph_dbg, expected_glyph_dbg,
            "glyph #{idx} did not come from secondary_shaped"
        );
        assert!(
            mid_glyph_dbg.contains(&expected_weight_tag),
            "glyph #{idx} expected {expected_weight_tag}, got {mid_glyph_dbg}"
        );
        assert!(
            (mid.pen_dip[1] - settled.pen_dip[1]).abs() < 1e-6,
            "glyph #{idx} baseline offset relative to anchor_dip[1] jumped: mid={}, settled={}",
            mid.pen_dip[1],
            settled.pen_dip[1]
        );
    }
}

fn three_word_doc() -> Document {
    Document {
        format: Format::Yrc,
        content: Content::Lyrics,
        lines: vec![Line {
            start_ms: 0,
            end_ms: 3000,
            text: "ABC".into(),
            translation: None,
            romanization: None,
            words: vec![
                Word {
                    start_ms: 0,
                    end_ms: 1000,
                    text: "A".into(),
                },
                Word {
                    start_ms: 1000,
                    end_ms: 2000,
                    text: "B".into(),
                },
                Word {
                    start_ms: 2000,
                    end_ms: 3000,
                    text: "C".into(),
                },
            ],
            is_background: false,
        }],
    }
}

fn multi_line_doc(count: usize) -> Document {
    Document {
        format: Format::Lrc,
        content: Content::Lyrics,
        lines: (0..count)
            .map(|i| Line {
                start_ms: (i as u64) * 1000,
                end_ms: ((i as u64) + 1) * 1000,
                text: format!("Lyric line {:02}", i + 1),
                translation: None,
                romanization: None,
                words: Vec::new(),
                is_background: false,
            })
            .collect(),
    }
}

#[test]
fn word_effects_all_five_modes_work_in_desktop_and_taskbar() {
    let mut fonts = af_render::new_font_system();
    let skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
    let doc = three_word_doc();
    let desktop_bounds = Rect::new(0.0, 0.0, 400.0, 220.0);
    let taskbar_bounds = Rect::new(0.0, 0.0, 220.0, 40.0);

    for is_taskbar in [false, true] {
        let render_effect = |fonts: &mut FontSystem,
                             effect: LyricWordEffectKind,
                             policy: MotionPolicy|
         -> Vec<GlyphSprite> {
            let mut view = if is_taskbar {
                LyricView::new_taskbar(TaskbarLyricTune {
                    word_effect: effect,
                    ..TaskbarLyricTune::default()
                })
            } else {
                LyricView::new(LyricStyle {
                    word_effect: effect,
                    ..LyricStyle::default()
                })
            };
            view.set_policy(policy);
            view.set_document(Some(doc.clone()), "");
            let bounds = if is_taskbar {
                taskbar_bounds
            } else {
                desktop_bounds
            };
            view.update(
                fonts,
                &skin,
                bounds,
                1500.0,
                true,
                1.0 / 60.0,
                FontFamily::SansSerif,
            );
            view.sprites.clone()
        };

        // 1) Sweep：精准双层扫字，无辉光、无失焦、纯未唱/纯已唱零多余 draw。
        let sweep_sprites = render_effect(
            &mut fonts,
            LyricWordEffectKind::Sweep,
            MotionPolicy::Standard,
        );
        assert!(sweep_sprites.iter().all(|s| s.blur_sigma_dip <= 0.15));
        let sweep_a: Vec<_> = sweep_sprites
            .iter()
            .filter(|s| s.glyph.cluster == 0)
            .collect();
        let sweep_b: Vec<_> = sweep_sprites
            .iter()
            .filter(|s| s.glyph.cluster == 1)
            .collect();
        let sweep_c: Vec<_> = sweep_sprites
            .iter()
            .filter(|s| s.glyph.cluster == 2)
            .collect();
        assert_eq!(sweep_a.len(), 1, "fully sung word should emit 1 sprite");
        assert_eq!(
            sweep_b.len(),
            2,
            "mid-sweep word should emit base + highlight"
        );
        assert_eq!(sweep_c.len(), 1, "fully unsung word should emit 1 sprite");
        assert!(
            sweep_b
                .iter()
                .any(|s| (s.sweep[0] - 0.5).abs() < 1e-3 && s.sweep[1] == 0.0)
        );

        // 2) Feather：纯柔和渐变羽化边缘（sweep[1] >= 0.4），彻底无外扩散模糊辉光精灵。
        let feather_sprites = render_effect(
            &mut fonts,
            LyricWordEffectKind::Feather,
            MotionPolicy::Standard,
        );
        assert!(
            feather_sprites
                .iter()
                .any(|s| s.glyph.cluster == 1 && s.sweep[1] >= 0.4 && s.blur_sigma_dip <= 0.15),
            "expected Feather highlight sprite with sweep[1] >= 0.4"
        );
        assert!(
            feather_sprites.iter().all(|s| s.blur_sigma_dip <= 0.15),
            "Feather must not emit any outer blur/glow sprite"
        );

        // 3) SpringLift：正唱字负 pen_dip[1] 上浮且微放大，已唱字保留轻微 hold 上浮。
        let lift_sprites = render_effect(
            &mut fonts,
            LyricWordEffectKind::SpringLift,
            MotionPolicy::Standard,
        );
        let lift_b = lift_sprites
            .iter()
            .find(|s| s.glyph.cluster == 1 && s.sweep[0] < 0.999)
            .expect("SpringLift active sprite");
        let lift_a = lift_sprites
            .iter()
            .find(|s| s.glyph.cluster == 0)
            .expect("SpringLift sung sprite");
        let sweep_b_pen_y = sweep_b[0].pen_dip[1];
        let sweep_a_pen_y = sweep_a[0].pen_dip[1];
        let min_b_lift = if is_taskbar { 1.2 } else { 1.5 };
        assert!(
            lift_b.pen_dip[1] < sweep_b_pen_y - min_b_lift,
            "expected SpringLift negative lift: got {}, sweep {}",
            lift_b.pen_dip[1],
            sweep_b_pen_y
        );
        assert!(
            lift_a.pen_dip[1] < sweep_a_pen_y - 0.25,
            "expected SpringLift hold lift on sung word: got {}, sweep {}",
            lift_a.pen_dip[1],
            sweep_a_pen_y
        );
        assert!(lift_b.axes[0] > sweep_b[0].axes[0] + 0.03);

        // 4) LuminousGlow：正唱字产出双层明显可辨的亮核 + 外扩散氛围辉光精灵，且已唱字保有氛围辉光。
        let glow_sprites = render_effect(
            &mut fonts,
            LyricWordEffectKind::LuminousGlow,
            MotionPolicy::Standard,
        );
        let b_glow: Vec<_> = glow_sprites
            .iter()
            .filter(|s| s.glyph.cluster == 1 && s.blur_sigma_dip > 0.5)
            .collect();
        assert_eq!(
            b_glow.len(),
            2,
            "expected dual-layer glow sprites for LuminousGlow, got {:?}",
            b_glow.iter().map(|s| s.blur_sigma_dip).collect::<Vec<_>>()
        );
        assert!(b_glow.iter().all(|s| s.blur_sigma_dip <= 16.0));
        assert!((b_glow[0].blur_sigma_dip - b_glow[1].blur_sigma_dip).abs() > 1.5);
        assert!(
            b_glow.iter().any(|s| s.color[3] > 128),
            "expected bright LuminousGlow core sprite alpha > 0.5, got {:?}",
            b_glow.iter().map(|s| s.color[3]).collect::<Vec<_>>()
        );
        let a_glow_count = glow_sprites
            .iter()
            .filter(|s| s.glyph.cluster == 0 && s.blur_sigma_dip > 0.5)
            .count();
        assert_eq!(
            a_glow_count, 2,
            "expected sung word in LuminousGlow to keep dual-layer ambient glow"
        );

        // 5) FocusDepth：整字不切边，未唱字失焦模糊，正唱字清晰且微放大，已唱字轻柔景深。
        let focus_sprites = render_effect(
            &mut fonts,
            LyricWordEffectKind::FocusDepth,
            MotionPolicy::Standard,
        );
        assert!(
            focus_sprites
                .iter()
                .all(|s| (s.sweep[0] - 1.0).abs() < 1e-6 && s.sweep[1] == 0.0)
        );
        let focus_a = focus_sprites
            .iter()
            .find(|s| s.glyph.cluster == 0)
            .expect("FocusDepth sung");
        let focus_b = focus_sprites
            .iter()
            .find(|s| s.glyph.cluster == 1)
            .expect("FocusDepth active");
        let focus_c = focus_sprites
            .iter()
            .find(|s| s.glyph.cluster == 2)
            .expect("FocusDepth unsung");
        assert!(focus_c.blur_sigma_dip > 1.0);
        assert_eq!(focus_b.blur_sigma_dip, 0.0);
        assert!(focus_b.axes[0] > sweep_b[0].axes[0] + 0.04);
        assert!(focus_a.blur_sigma_dip > 0.15 && focus_a.blur_sigma_dip < focus_c.blur_sigma_dip);

        // 6) MotionPolicy::Reduced：所有 5 款特效禁用位移/缩放/模糊/辉光。
        for effect in [
            LyricWordEffectKind::Sweep,
            LyricWordEffectKind::Feather,
            LyricWordEffectKind::SpringLift,
            LyricWordEffectKind::LuminousGlow,
            LyricWordEffectKind::FocusDepth,
        ] {
            let reduced = render_effect(&mut fonts, effect, MotionPolicy::Reduced);
            assert!(!reduced.is_empty());
            assert!(
                reduced.iter().all(|s| s.blur_sigma_dip <= 0.01),
                "Reduced must disable blur/glow for {effect:?}"
            );
            for s in reduced.iter().filter(|s| s.glyph.cluster == 1) {
                assert!((s.pen_dip[1] - sweep_b_pen_y).abs() < 1e-4);
                assert!((s.axes[0] - sweep_b[0].axes[0]).abs() < 1e-4);
            }
        }
    }
}

#[test]
fn custom_color_mode_and_auto_contrast_resolution() {
    let mut fonts = af_render::new_font_system();
    let dark = Skin::builtin(BuiltinSkinId::DarkFrosted);
    let light = Skin::builtin(BuiltinSkinId::LightMinimal);
    let hc = Skin::builtin(BuiltinSkinId::HighContrast);

    // 自动配色在深浅皮肤与极低对比 accent 皮肤下均满足 WCAG AA >= 4.5。
    for skin in [&dark, &light] {
        let (hi, base, _glow) = resolve_lyric_colors(skin, true, None, None);
        assert!(af_skin::contrast_ratio(hi, skin.colors.surface) >= 4.5);
        assert_eq!(base, skin.colors.muted_foreground);
    }
    let mut low_contrast = dark.clone();
    low_contrast.colors.accent = low_contrast.colors.surface;
    let (hi_fixed, _, _) = resolve_lyric_colors(&low_contrast, true, None, None);
    assert!(af_skin::contrast_ratio(hi_fixed, low_contrast.colors.surface) >= 4.5);

    // 亮合成底纹（bg_luminance = 0.14，对应深色皮肤下浅白封面叠加暗纱后的真实底面）下
    // 高亮色应显著高于原低彩度淡紫且满足可读对比度，未唱底字适度提亮。
    let mut pale_accent_dark = dark.clone();
    pale_accent_dark.colors.accent = [196, 188, 214, 255];
    let orig_chroma = af_skin::Hct::from_rgba(pale_accent_dark.colors.accent).chroma;
    let (hi_elev, base_elev, _) =
        resolve_lyric_colors_on_bg(&pale_accent_dark, Some(0.14), true, None, None);
    let elev_chroma = af_skin::Hct::from_rgba(hi_elev).chroma;
    assert!(
        elev_chroma > orig_chroma,
        "expected boosted lyric highlight chroma on elevated bg ({elev_chroma:.2} <= {orig_chroma:.2})"
    );
    let elev_bg = af_skin::Hct::new(0.0, 0.0, 44.2).to_rgba(255);
    assert!(
        af_skin::contrast_ratio(hi_elev, elev_bg) >= 3.2,
        "expected readable highlight on elevated bg, got {:.2}",
        af_skin::contrast_ratio(hi_elev, elev_bg)
    );
    assert!(
        af_skin::relative_luminance(base_elev)
            > af_skin::relative_luminance(pale_accent_dark.colors.muted_foreground)
    );

    // 高对比度始终回退前景强对比色，忽略自定义色槽。
    let custom_hi = [255, 64, 128, 255];
    let custom_base = [90, 110, 140, 255];
    let (hc_hi, hc_base, _) = resolve_lyric_colors(&hc, false, Some(custom_hi), Some(custom_base));
    assert_eq!(hc_hi, hc.colors.foreground);
    assert_eq!(hc_base, hc.colors.foreground);

    // 非高对比 + auto_color = false：桌面与任务栏精确应用自定义双色槽。
    let doc = three_word_doc();
    let mut desktop = LyricView::new(LyricStyle {
        auto_color: false,
        custom_highlight: Some(custom_hi),
        custom_base: Some(custom_base),
        ..LyricStyle::default()
    });
    desktop.set_policy(MotionPolicy::Reduced);
    desktop.set_document(Some(doc.clone()), "");
    desktop.update(
        &mut fonts,
        &dark,
        Rect::new(0.0, 0.0, 400.0, 220.0),
        1500.0,
        true,
        1.0 / 60.0,
        FontFamily::SansSerif,
    );
    let d_sung = desktop
        .sprites
        .iter()
        .find(|s| s.glyph.cluster == 0)
        .expect("desktop sung");
    let d_unsung = desktop
        .sprites
        .iter()
        .find(|s| s.glyph.cluster == 2)
        .expect("desktop unsung");
    assert_eq!(d_sung.color, custom_hi);
    assert_eq!(d_unsung.color, custom_base);

    let mut taskbar = LyricView::new_taskbar(TaskbarLyricTune {
        auto_color: false,
        custom_highlight: Some(custom_hi),
        custom_base: Some(custom_base),
        ..TaskbarLyricTune::default()
    });
    taskbar.set_policy(MotionPolicy::Reduced);
    taskbar.set_document(Some(doc), "");
    taskbar.update(
        &mut fonts,
        &dark,
        Rect::new(0.0, 0.0, 220.0, 40.0),
        1500.0,
        true,
        1.0 / 60.0,
        FontFamily::SansSerif,
    );
    let t_sung = taskbar
        .sprites
        .iter()
        .find(|s| s.glyph.cluster == 0)
        .expect("taskbar sung");
    let t_unsung = taskbar
        .sprites
        .iter()
        .find(|s| s.glyph.cluster == 2)
        .expect("taskbar unsung");
    assert_eq!(t_sung.color, custom_hi);
    assert_eq!(t_unsung.color, custom_base);
}

#[test]
fn desktop_inactive_blur_and_hover_clarity() {
    let mut fonts = af_render::new_font_system();
    let skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
    let doc = multi_line_doc(5);
    let bounds = Rect::new(0.0, 0.0, 400.0, 360.0);

    // inactive_blur_dip = 0.0：完全无非活跃行失焦模糊。
    let mut sharp_view = LyricView::new(LyricStyle {
        inactive_blur_dip: 0.0,
        ..LyricStyle::default()
    });
    sharp_view.set_document(Some(doc.clone()), "");
    sharp_view.update(
        &mut fonts,
        &skin,
        bounds,
        2500.0,
        false,
        1.0 / 60.0,
        FontFamily::SansSerif,
    );
    assert!(!sharp_view.sprites.is_empty());
    assert!(sharp_view.sprites.iter().all(|s| s.blur_sigma_dip == 0.0));

    // 默认 inactive_blur_dip = 1.9：当前行清晰，非活跃行按距离递增模糊。
    let mut blur_view = LyricView::default();
    assert!((blur_view.style.inactive_blur_dip - 1.9).abs() < 1e-6);
    blur_view.set_document(Some(doc), "");
    blur_view.update(
        &mut fonts,
        &skin,
        bounds,
        2500.0,
        false,
        1.0 / 60.0,
        FontFamily::SansSerif,
    );
    let line_blur_of = |view: &LyricView, idx: usize| -> f32 {
        let y = view.lines[idx].y.value + view.browse_offset_y.value;
        view.sprites
            .iter()
            .find(|s| (s.anchor_dip[1] - y).abs() < 1.0)
            .expect("line sprite")
            .blur_sigma_dip
    };
    assert_eq!(line_blur_of(&blur_view, 2), 0.0);
    let blur_dist1 = line_blur_of(&blur_view, 1);
    let blur_dist2 = line_blur_of(&blur_view, 0);
    assert!(
        blur_dist1 > 1.0,
        "expected dist=1 blur > 1.0, got {blur_dist1}"
    );
    assert!(
        blur_dist2 > blur_dist1,
        "expected dist=2 blur > dist=1 blur"
    );

    // 悬停非活跃行 1：强制清晰（blur = 0.0）并提升不透明度至 >= 0.92，同时返回裁剪后的悬停矩形。
    blur_view.set_hovered_line(Some(1));
    blur_view.update(
        &mut fonts,
        &skin,
        bounds,
        2500.0,
        false,
        1.0 / 60.0,
        FontFamily::SansSerif,
    );
    assert_eq!(line_blur_of(&blur_view, 1), 0.0);
    let line1_y = blur_view.lines[1].y.value + blur_view.browse_offset_y.value;
    let line1_alpha = blur_view
        .sprites
        .iter()
        .find(|s| (s.anchor_dip[1] - line1_y).abs() < 1.0)
        .expect("hovered line sprite")
        .color[3];
    assert!(
        f32::from(line1_alpha) / 255.0 >= 0.91,
        "expected hovered line opacity >= 0.92, got {}",
        f32::from(line1_alpha) / 255.0
    );
    let hover_rect = blur_view.hovered_line_rect().expect("hovered_line_rect");
    assert!(hover_rect.x >= bounds.x && hover_rect.y >= bounds.y);
    assert!(hover_rect.x + hover_rect.w <= bounds.x + bounds.w + 1e-3);
    assert!(hover_rect.y + hover_rect.h <= bounds.y + bounds.h + 1e-3);
}

#[test]
fn desktop_tall_card_renders_more_than_seven_lines_with_edge_fade() {
    let mut fonts = af_render::new_font_system();
    let skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
    let doc = multi_line_doc(18);
    let bounds = Rect::new(0.0, 0.0, 420.0, 680.0);

    let mut view = LyricView::default();
    view.set_policy(MotionPolicy::Reduced);
    view.set_document(Some(doc), "");
    view.update(
        &mut fonts,
        &skin,
        bounds,
        8500.0,
        false,
        1.0 / 60.0,
        FontFamily::SansSerif,
    );
    assert!(
        view.rendered_line_rects.len() > 7,
        "expected tall 680 dip card to render > 7 lines, got {}",
        view.rendered_line_rects.len()
    );

    // 边缘行受上下边缘渐隐影响，alpha 低于中段同类非活跃行。
    let fade_h = (bounds.h * 0.22).clamp(24.0, 56.0);
    let mut edge_alpha: Option<u8> = None;
    let mut mid_far_alpha: Option<u8> = None;
    for hit in &view.rendered_line_rects {
        let dist = (hit.index as isize - 8).unsigned_abs();
        if dist < 3 {
            continue;
        }
        let line_y = view.lines[hit.index].y.value;
        let alpha = view
            .sprites
            .iter()
            .find(|s| (s.anchor_dip[1] - line_y).abs() < 1.0)
            .map(|s| s.color[3]);
        if let Some(a) = alpha {
            let near_edge =
                line_y - bounds.y < fade_h * 0.85 || (bounds.y + bounds.h) - line_y < fade_h * 0.85;
            if near_edge {
                edge_alpha = Some(edge_alpha.map_or(a, |prev| prev.min(a)));
            } else {
                mid_far_alpha = Some(mid_far_alpha.map_or(a, |prev| prev.max(a)));
            }
        }
    }
    let edge_a = edge_alpha.expect("expected at least one line inside edge fade zone");
    let mid_a = mid_far_alpha.expect("expected at least one mid-card far line");
    assert!(
        edge_a < mid_a,
        "expected edge line alpha ({edge_a}) < mid-card line alpha ({mid_a})"
    );
}

#[test]
fn desktop_scroll_browse_clamps_and_auto_returns_after_delay() {
    let mut fonts = af_render::new_font_system();
    let skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
    let doc = multi_line_doc(16);
    let bounds = Rect::new(0.0, 0.0, 420.0, 320.0);

    let mut view = LyricView::default();
    assert!(!view.has_lines());
    view.set_document(Some(doc), "");
    assert!(view.has_lines());
    assert!(!view.is_browsing());

    view.update(
        &mut fonts,
        &skin,
        bounds,
        500.0,
        false,
        1.0 / 60.0,
        FontFamily::SansSerif,
    );
    let center_y = view.target_ys[0];
    let last_y = *view.target_ys.last().expect("last target y");
    let expected_min = center_y - last_y;
    assert!(expected_min < -200.0);

    // 极端向下/向上滚轮均钳制到首末行居中边界。
    view.scroll_desktop(-10_000.0);
    assert!(view.is_browsing());
    assert!((view.browse_target_y - expected_min).abs() < 1e-3);

    view.scroll_desktop(20_000.0);
    assert!((view.browse_target_y - 0.0).abs() < 1e-3);

    // 滚动到 -140 DIP 并等待弹簧收敛：进入 Idle，同时给出停滚 3.5s 回弹唤醒延迟。
    view.scroll_desktop(-140.0);
    let mut settled_req = FrameRequest::Continue;
    for _ in 0..120 {
        settled_req = view.update(
            &mut fonts,
            &skin,
            bounds,
            500.0,
            false,
            1.0 / 60.0,
            FontFamily::SansSerif,
        );
        if settled_req == FrameRequest::Idle {
            break;
        }
    }
    assert_eq!(settled_req, FrameRequest::Idle);
    assert!(view.is_browsing());
    assert!((view.browse_offset_y.value + 140.0).abs() < 0.2);
    let wake_ms = view
        .next_wake_delay_ms()
        .expect("expected browse auto-return wake delay");
    assert!(wake_ms > 0 && wake_ms <= (BROWSE_RETURN_DELAY_SECS * 1000.0) as u32);

    // 推进剩余停滚时间达到 3.5s：自动退出浏览态并平滑回弹归零。
    let trigger_req = view.update(
        &mut fonts,
        &skin,
        bounds,
        500.0,
        false,
        BROWSE_RETURN_DELAY_SECS,
        FontFamily::SansSerif,
    );
    assert!(!view.is_browsing());
    assert_eq!(view.browse_target_y, 0.0);
    assert_eq!(trigger_req, FrameRequest::Continue);

    let mut returned_req = trigger_req;
    for _ in 0..180 {
        returned_req = view.update(
            &mut fonts,
            &skin,
            bounds,
            500.0,
            false,
            1.0 / 60.0,
            FontFamily::SansSerif,
        );
        if returned_req == FrameRequest::Idle {
            break;
        }
    }
    assert_eq!(returned_req, FrameRequest::Idle);
    assert!(view.browse_offset_y.value.abs() < 1e-2);
    assert_eq!(view.next_wake_delay_ms(), None);
}

#[test]
fn desktop_hit_test_line_and_track_change_resets_browse() {
    let mut fonts = af_render::new_font_system();
    let skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
    let doc = multi_line_doc(8);
    let bounds = Rect::new(10.0, 20.0, 400.0, 360.0);

    let mut view = LyricView::default();
    view.set_policy(MotionPolicy::Reduced);
    view.set_document(Some(doc.clone()), "");
    view.update(
        &mut fonts,
        &skin,
        bounds,
        2500.0,
        false,
        1.0 / 60.0,
        FontFamily::SansSerif,
    );
    assert!(view.rendered_line_rects.len() >= 3);

    for expected in view.rendered_line_rects.clone() {
        let pt = [
            expected.rect.x + expected.rect.w * 0.5,
            expected.rect.y + expected.rect.h * 0.5,
        ];
        let hit = view.hit_test_line(pt).expect("expected line hit");
        assert_eq!(hit.index, expected.index);
        assert_eq!(hit.start_ms, doc.lines[expected.index].start_ms);
    }
    // 落在 bounds 外永远返回 None。
    assert_eq!(view.hit_test_line([5.0, 100.0]), None);
    assert_eq!(view.hit_test_line([100.0, 5.0]), None);

    // 切歌自动重置浏览态、悬停行与命中缓存。
    view.scroll_desktop(-80.0);
    view.set_hovered_line(Some(1));
    assert!(view.is_browsing());
    assert!(view.browse_offset_y.value < -10.0);

    view.set_document(Some(sample_doc()), "");
    assert!(!view.is_browsing());
    assert_eq!(view.browse_target_y, 0.0);
    assert_eq!(view.browse_offset_y.value, 0.0);
    assert_eq!(view.browse_idle_secs, 0.0);
    assert_eq!(view.hovered_line, None);
    assert_eq!(view.hovered_line_rect(), None);
    assert!(view.rendered_line_rects.is_empty());
}

#[test]
fn taskbar_short_slot_spring_lift_preserves_two_rows_across_text_scales() {
    let mut fonts = af_render::new_font_system();
    let base_skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
    let bounds = Rect::new(0.0, 0.0, 260.0, 40.0);

    // 1) 配对译文双行 + 2) 无译文双行滚动
    let paired_doc = Document {
        format: Format::Lrc,
        content: Content::Lyrics,
        lines: vec![
            Line {
                start_ms: 0,
                end_ms: 3000,
                text: "一二三".into(),
                translation: Some("译文第二行".into()),
                romanization: None,
                words: vec![
                    Word {
                        start_ms: 0,
                        end_ms: 1000,
                        text: "一".into(),
                    },
                    Word {
                        start_ms: 1000,
                        end_ms: 2000,
                        text: "二".into(),
                    },
                    Word {
                        start_ms: 2000,
                        end_ms: 3000,
                        text: "三".into(),
                    },
                ],
                is_background: false,
            },
            Line {
                start_ms: 3000,
                end_ms: 6000,
                text: "下一行歌词".into(),
                translation: Some("下一行译文".into()),
                romanization: None,
                words: Vec::new(),
                is_background: false,
            },
        ],
    };
    let rolling_doc = Document {
        format: Format::Lrc,
        content: Content::Lyrics,
        lines: vec![
            Line {
                start_ms: 0,
                end_ms: 3000,
                text: "当前行歌词".into(),
                translation: None,
                romanization: None,
                words: vec![Word {
                    start_ms: 0,
                    end_ms: 3000,
                    text: "当前行歌词".into(),
                }],
                is_background: false,
            },
            Line {
                start_ms: 3000,
                end_ms: 6000,
                text: "滚动第二行".into(),
                translation: None,
                romanization: None,
                words: Vec::new(),
                is_background: false,
            },
        ],
    };

    for scale in [1.0_f32, 1.25_f32] {
        let mut skin = base_skin.clone();
        skin.typography.taskbar_primary_dip = base_skin.typography.taskbar_primary_dip * scale;
        skin.typography.taskbar_secondary_dip = base_skin.typography.taskbar_secondary_dip * scale;

        let sweep_metrics = compute_taskbar_row_metrics(
            bounds,
            skin.typography.taskbar_primary_dip,
            skin.typography.taskbar_secondary_dip,
            2.0,
            skin.typography.taskbar_primary_dip * 1.3,
            skin.typography.taskbar_secondary_dip * 1.3,
            TaskbarLyricTune {
                word_effect: LyricWordEffectKind::Sweep,
                ..TaskbarLyricTune::default()
            },
            MotionPolicy::Standard,
        );
        let lift_metrics = compute_taskbar_row_metrics(
            bounds,
            skin.typography.taskbar_primary_dip,
            skin.typography.taskbar_secondary_dip,
            2.0,
            skin.typography.taskbar_primary_dip * 1.3,
            skin.typography.taskbar_secondary_dip * 1.3,
            TaskbarLyricTune {
                word_effect: LyricWordEffectKind::SpringLift,
                ..TaskbarLyricTune::default()
            },
            MotionPolicy::Standard,
        );
        assert_eq!(
            lift_metrics.fits_two_rows, sweep_metrics.fits_two_rows,
            "SpringLift must match Sweep two-row budget at scale={scale}"
        );
        assert_eq!(lift_metrics.usable_h, sweep_metrics.usable_h);
        assert!(
            lift_metrics.fits_two_rows,
            "40 DIP slot must fit two rows at scale={scale}"
        );

        // 配对译文模式：第二行 text_run 真实产出且落在槽内。
        let mut paired = LyricView::new_taskbar(TaskbarLyricTune {
            word_effect: LyricWordEffectKind::SpringLift,
            show_translation: true,
            ..TaskbarLyricTune::default()
        });
        paired.set_document(Some(paired_doc.clone()), "");
        paired.update(
            &mut fonts,
            &skin,
            bounds,
            1500.0,
            true,
            1.0 / 60.0,
            FontFamily::SansSerif,
        );
        assert!(
            paired.text_runs.iter().any(|r| r.text == "译文第二行"
                && r.bounds.y >= bounds.y
                && r.bounds.y + r.bounds.h <= bounds.y + bounds.h + 1.0),
            "paired secondary row missing or out of bounds at scale={scale}: {:?}",
            paired.text_runs
        );

        // 无译文滚动模式：至少产出两个垂直分离的行中心。
        let mut rolling = LyricView::new_taskbar(TaskbarLyricTune {
            word_effect: LyricWordEffectKind::SpringLift,
            show_translation: false,
            show_romanization: false,
            ..TaskbarLyricTune::default()
        });
        rolling.set_document(Some(rolling_doc.clone()), "");
        rolling.update(
            &mut fonts,
            &skin,
            bounds,
            1500.0,
            true,
            1.0 / 60.0,
            FontFamily::SansSerif,
        );
        let min_y = rolling
            .sprites
            .iter()
            .map(|s| s.anchor_dip[1])
            .fold(f32::INFINITY, f32::min);
        let max_y = rolling
            .sprites
            .iter()
            .map(|s| s.anchor_dip[1])
            .fold(f32::NEG_INFINITY, f32::max);
        assert!(
            max_y - min_y >= 10.0,
            "rolling two-line SpringLift collapsed into one row at scale={scale}: min_y={min_y}, max_y={max_y}"
        );
    }
}

#[test]
fn desktop_browse_clears_all_blur_and_highlights_hover_then_restores_on_return() {
    let mut fonts = af_render::new_font_system();
    let skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
    let mut view = LyricView::new(LyricStyle {
        inactive_blur_dip: 2.0,
        ..LyricStyle::default()
    });
    view.set_document(Some(sample_doc()), "");
    let bounds = Rect::new(0.0, 0.0, 360.0, 220.0);

    // 初始播放态非活跃行存在景深模糊。
    view.update(
        &mut fonts,
        &skin,
        bounds,
        500.0,
        true,
        1.0 / 60.0,
        FontFamily::SansSerif,
    );
    assert!(
        view.sprites.iter().any(|s| s.blur_sigma_dip > 0.2),
        "expected inactive line depth blur before browsing"
    );

    // 滚轮 browsings 开始后，视口内全部可见歌词行立即锐利清晰。
    view.scroll_desktop(-24.0);
    view.set_hovered_line(Some(1));
    view.update(
        &mut fonts,
        &skin,
        bounds,
        500.0,
        true,
        1.0 / 60.0,
        FontFamily::SansSerif,
    );
    assert!(view.is_browsing());
    assert!(
        view.sprites.iter().all(|s| s.blur_sigma_dip == 0.0),
        "all visible lyric sprites must be sharp during wheel browsing"
    );

    // 停滚超过自动回弹延迟后退出浏览态，景深模糊重新平滑恢复。
    view.set_hovered_line(None);
    view.update(
        &mut fonts,
        &skin,
        bounds,
        500.0,
        true,
        BROWSE_RETURN_DELAY_SECS + 0.1,
        FontFamily::SansSerif,
    );
    assert!(!view.is_browsing());
    for _ in 0..30 {
        view.update(
            &mut fonts,
            &skin,
            bounds,
            500.0,
            true,
            1.0 / 60.0,
            FontFamily::SansSerif,
        );
    }
    assert!(
        view.sprites.iter().any(|s| s.blur_sigma_dip > 0.2),
        "expected depth blur to smoothly restore after browse return"
    );
}

#[test]
fn taskbar_secondary_lyric_uses_neutral_translucent_foreground_not_accent() {
    let mut fonts = af_render::new_font_system();
    let mut skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
    skin.colors.accent = [255, 64, 160, 255];
    let doc = sample_doc();
    let mut view = LyricView::new_taskbar(TaskbarLyricTune {
        show_translation: true,
        auto_color: false,
        custom_highlight: Some([255, 64, 160, 255]),
        custom_base: Some([255, 180, 0, 255]),
        ..TaskbarLyricTune::default()
    });
    view.set_document(Some(doc), "");
    view.update(
        &mut fonts,
        &skin,
        Rect::new(0.0, 0.0, 280.0, 44.0),
        800.0,
        true,
        1.0 / 60.0,
        FontFamily::SansSerif,
    );
    let sec_run = view
        .text_runs
        .iter()
        .find(|r| r.text == "你好世界")
        .expect("paired secondary line");
    assert_eq!(sec_run.color[0], skin.colors.foreground[0]);
    assert_eq!(sec_run.color[1], skin.colors.foreground[1]);
    assert_eq!(sec_run.color[2], skin.colors.foreground[2]);
    assert!(sec_run.color[3] < 255 && sec_run.color[3] > 120);
}

#[test]
fn four_axis_lyric_effect_mix_combines_orthogonally() {
    let mut fonts = af_render::new_font_system();
    let skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
    let custom_effect = LyricEffectConfig {
        granularity: LyricHighlightGranularity::Word,
        fill: LyricFillStyle::SoftFeather,
        motion: LyricMotionStyle::SpringLift,
        spring_lift_dip: 7.0,
        word_glow: true,
        glow_radius_dip: 20.0,
        glow_strength: 0.85,
        unsung_defocus: true,
        inactive_blur_dip: 1.5,
    };
    let mut view = LyricView::new(LyricStyle {
        effect: Some(custom_effect),
        ..LyricStyle::default()
    });
    view.set_document(Some(sample_doc()), "");
    view.update(
        &mut fonts,
        &skin,
        Rect::new(0.0, 0.0, 380.0, 220.0),
        750.0,
        true,
        1.0 / 60.0,
        FontFamily::SansSerif,
    );
    assert!(
        view.sprites.iter().any(|s| s.sweep[1] > 0.2),
        "SoftFeather axis should emit feathered sweep"
    );
    assert!(
        view.sprites.iter().any(|s| s.blur_sigma_dip >= 3.0),
        "word_glow axis should emit outer glow sprites"
    );
    assert!(
        view.sprites
            .iter()
            .any(|s| (s.blur_sigma_dip - 2.1).abs() < 0.05),
        "unsung_defocus axis should blur unsung words"
    );
}

#[test]
fn cross_char_soft_feather_spans_multiple_glyphs_and_word_mode_preserved() {
    let mut fonts = af_render::new_font_system();
    let skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
    let doc = sample_doc();

    // 1) Char + SoftFeather => 跨字连续世界坐标柔光羽化，带宽 2.0..=2.5 * size_dip。
    let mut char_view = LyricView::new(LyricStyle {
        effect: Some(LyricEffectConfig {
            granularity: LyricHighlightGranularity::Char,
            fill: LyricFillStyle::SoftFeather,
            ..LyricEffectConfig::default()
        }),
        ..LyricStyle::default()
    });
    char_view.set_document(Some(doc.clone()), "");
    char_view.update(
        &mut fonts,
        &skin,
        Rect::new(0.0, 0.0, 400.0, 220.0),
        750.0,
        true,
        1.0 / 60.0,
        FontFamily::SansSerif,
    );
    let feathered: Vec<_> = char_view
        .sprites
        .iter()
        .filter(|s| s.sweep[3] > 0.001)
        .collect();
    assert!(
        feathered.len() >= 2,
        "expected world-space feather band to span >= 2 glyphs simultaneously, got {}",
        feathered.len()
    );
    for s in &feathered {
        let ratio = s.sweep[3] / s.size_dip;
        assert!(
            (2.0..=2.55).contains(&ratio),
            "expected feather band 2.0..=2.5 * size_dip, got ratio={ratio}"
        );
    }

    // 2) Word + SoftFeather => 保留英文逐词模式原样语义（sweep[3] == 0.0，走整词 feather）。
    let mut word_view = LyricView::new(LyricStyle {
        effect: Some(LyricEffectConfig {
            granularity: LyricHighlightGranularity::Word,
            fill: LyricFillStyle::SoftFeather,
            ..LyricEffectConfig::default()
        }),
        ..LyricStyle::default()
    });
    word_view.set_document(Some(doc), "");
    word_view.update(
        &mut fonts,
        &skin,
        Rect::new(0.0, 0.0, 400.0, 220.0),
        750.0,
        true,
        1.0 / 60.0,
        FontFamily::SansSerif,
    );
    assert!(
        word_view.sprites.iter().all(|s| s.sweep[3] == 0.0),
        "Word granularity must keep per-word sweep semantics"
    );
    assert!(
        word_view.sprites.iter().any(|s| s.sweep[1] >= 0.4),
        "Word + SoftFeather must still emit feathered sweep[1]"
    );
}

#[test]
fn taskbar_parity_unsung_alpha_blur_and_afterglow_settle() {
    assert!((TaskbarLyricTune::default().unsung_alpha - 0.48).abs() < 1e-6);
    assert!((TASKBAR_GLYPH_MAX_SCALE - 1.15).abs() < 1e-6);

    let doc = sample_doc();
    let max_end_ms = doc.lines[0]
        .words
        .iter()
        .map(|w| w.end_ms)
        .max()
        .unwrap_or(0) as f64;
    let spans = build_word_spans(&doc.lines[0]);
    assert!(has_active_word_sweep(
        &spans,
        max_end_ms + 100.0,
        MotionPolicy::Standard,
        true
    ));
    assert!(!has_active_word_sweep(
        &spans,
        max_end_ms + AFTERGLOW_MS + 10.0,
        MotionPolicy::Standard,
        true
    ));
    let mid_afterglow = word_afterglow_factor(&spans, max_end_ms + AFTERGLOW_MS * 0.5);
    assert!(
        (mid_afterglow - 0.5).abs() < 0.05,
        "mid_afterglow={mid_afterglow}"
    );
    assert_eq!(
        word_afterglow_factor(&spans, max_end_ms + AFTERGLOW_MS),
        0.0
    );

    // Taskbar leaving blur respects inactive_blur_dip even when enable_depth_blur is false.
    let mut fonts = af_render::new_font_system();
    let skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
    let mut view = LyricView::new_taskbar(TaskbarLyricTune {
        enable_depth_blur: false,
        inactive_blur_dip: 2.0,
        ..TaskbarLyricTune::default()
    });
    view.set_document(Some(doc), "");
    view.update(
        &mut fonts,
        &skin,
        Rect::new(0.0, 0.0, 260.0, 40.0),
        100.0,
        true,
        1.0 / 60.0,
        FontFamily::SansSerif,
    );
    view.update(
        &mut fonts,
        &skin,
        Rect::new(0.0, 0.0, 260.0, 40.0),
        5000.0,
        true,
        1.0 / 60.0,
        FontFamily::SansSerif,
    );
    assert!(
        view.lines[0].blur.target > 0.25,
        "expected taskbar leaving blur target > 0.25 from inactive_blur_dip, got {}",
        view.lines[0].blur.target
    );
}
