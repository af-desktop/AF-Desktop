//! 媒体播放器激活候选窗口过滤与优先级排序策略。

use std::cmp::Reverse;

const EXCLUDED_WINDOW_CLASSES: [&str; 2] = ["AnimationTimerClass", "TXMenuWindow"];
const QQ_MAIN_CLASS: &str = "TXGuiFoundation";

/// 待评估的媒体应用窗口快照。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WindowCandidate {
    pub handle: usize,
    pub class_name: String,
    pub title: String,
    pub is_visible: bool,
    pub is_iconic: bool,
    pub is_app_window: bool,
    pub has_caption: bool,
}

/// 判断窗口类名是否属于应排除的辅助/菜单类（大小写不敏感）。
pub fn is_excluded_class(class_name: &str) -> bool {
    EXCLUDED_WINDOW_CLASSES
        .iter()
        .any(|excluded| class_name.eq_ignore_ascii_case(excluded))
}

/// 过滤并按激活优先级稳定排序候选窗口，返回窗口句柄列表。
pub fn rank_activation_windows(candidates: &[WindowCandidate]) -> Vec<usize> {
    let mut filtered: Vec<&WindowCandidate> = candidates
        .iter()
        .filter(|c| !is_excluded_class(&c.class_name))
        .filter(|c| {
            // 始终过滤无标题隐藏辅助窗，避免全部候选均为隐藏辅助窗时误选中并 SW_RESTORE 弹出鬼窗。
            c.is_visible
                || !c.title.trim().is_empty()
                || c.class_name.eq_ignore_ascii_case(QQ_MAIN_CLASS)
        })
        .collect();
    if filtered.is_empty() {
        return Vec::new();
    }

    filtered.sort_by_key(|c| {
        (
            Reverse(c.is_visible),
            Reverse(!c.title.trim().is_empty()),
            Reverse(c.class_name.eq_ignore_ascii_case(QQ_MAIN_CLASS)),
            Reverse(c.is_app_window),
            Reverse(c.has_caption),
        )
    });

    filtered.into_iter().map(|c| c.handle).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(
        handle: usize,
        class_name: &str,
        title: &str,
        is_visible: bool,
        is_app_window: bool,
        has_caption: bool,
    ) -> WindowCandidate {
        WindowCandidate {
            handle,
            class_name: class_name.into(),
            title: title.into(),
            is_visible,
            is_iconic: false,
            is_app_window,
            has_caption,
        }
    }

    #[test]
    fn excludes_known_helper_window_classes_case_insensitively() {
        assert!(is_excluded_class("AnimationTimerClass"));
        assert!(is_excluded_class("animationtimerclass"));
        assert!(is_excluded_class("TXMenuWindow"));
        assert!(is_excluded_class("txmenuwindow"));
        assert!(!is_excluded_class("TXGuiFoundation"));

        let candidates = vec![
            window(1, "AnimationTimerClass", "Timer", true, true, true),
            window(2, "txmenuwindow", "Menu", true, true, true),
        ];
        assert!(rank_activation_windows(&[]).is_empty());
        assert!(rank_activation_windows(&candidates).is_empty());
    }

    #[test]
    fn filters_qq_hidden_helper_windows_and_prioritizes_main_window() {
        let candidates = vec![
            window(10, "Chrome_WidgetWin_0", "", false, false, false),
            window(11, "HelperClass", "   ", false, true, true),
            window(12, "txguifoundation", "", false, false, false),
            window(13, "TXGuiFoundation", "QQ音乐", false, true, true),
            window(14, "OtherMain", "QQ音乐 悬浮歌词", false, false, false),
        ];
        assert_eq!(rank_activation_windows(&candidates), vec![13, 14, 12]);
    }

    #[test]
    fn prefers_visible_and_preserves_order_on_ties() {
        let candidates = vec![
            window(1, "TXGuiFoundation", "QQ音乐", false, true, true),
            window(2, "AppClass", "Player", true, false, false),
            window(3, "AppClass", "Player", true, false, true),
            window(4, "AppClass", "Player", true, true, false),
            window(5, "AppClass", "Player", true, true, false),
        ];
        assert_eq!(rank_activation_windows(&candidates), vec![4, 5, 3, 2, 1]);
    }

    #[test]
    fn drops_hidden_untitled_helpers_even_when_no_main_window_exists() {
        let candidates = vec![
            window(1, "HelperA", "", false, false, false),
            window(2, "HelperB", "   ", false, true, true),
        ];
        assert!(rank_activation_windows(&candidates).is_empty());
    }
}
