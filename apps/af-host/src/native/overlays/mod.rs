//! Wave 3 Win11 原生 Acrylic 磨砂浮层集群（共享底座、自绘菜单、任务栏轻弹窗、托盘音频控制、切歌通知、编辑微工具条）。

pub(super) mod audio_control;
pub(super) mod audio_shared;
pub(super) mod compact_audio;
pub(super) mod edit_toolbar;
pub(super) mod export;
pub(super) mod menu_popup;
pub(super) mod panel_spring;
pub(super) mod surface;
pub(super) mod timer_toast;
pub(super) mod track_toast;

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use af_audio::device::Direction;
use af_contract::settings::NotificationSettings;
use af_render::FontSystem;
use af_skin::Skin;
use windows::Win32::Foundation::POINT;

use super::{
    gpu_context::SharedGpuContext,
    media::{DecodedCover, Song},
    menu,
};
use audio_control::AudioControlOverlay;
use audio_shared::{AudioAction, AudioControlSnapshot};
use compact_audio::{CompactAudioMode, CompactAudioOverlay};
use edit_toolbar::{EditToolbarAction, EditToolbarOverlay, EditToolbarState};
use menu_popup::{MenuPopupOverlay, MenuTickOutcome};
use surface::PopupPlacement;
use track_toast::TrackToastOverlay;

const LOW_FREQ_OVERLAY_DESTROY_AFTER: Duration = Duration::from_secs(5);
const TRACK_TOAST_OVERLAY_DESTROY_AFTER: Duration = Duration::from_secs(300);

/// 统一管理 Wave 3 全部磨砂浮层（共享进程级 `SharedGpuContext`），确保严格按「先窗口后设备」RAII 销毁。
pub(super) struct Wave3Overlays {
    menu: MenuPopupOverlay,
    compact_audio: CompactAudioOverlay,
    audio_control: AudioControlOverlay,
    track_toast: TrackToastOverlay,
    edit_toolbar: EditToolbarOverlay,
}

impl Default for Wave3Overlays {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for Wave3Overlays {
    fn drop(&mut self) {
        self.destroy();
    }
}

impl Wave3Overlays {
    pub(super) fn new() -> Self {
        Self {
            menu: MenuPopupOverlay::new(),
            compact_audio: CompactAudioOverlay::new(),
            audio_control: AudioControlOverlay::new(),
            track_toast: TrackToastOverlay::new(),
            edit_toolbar: EditToolbarOverlay::new(),
        }
    }

    /// 显式销毁所有浮窗表面并卸载外点钩子（不销毁外层共享 DX12 `Device` 与 `Renderer`）。
    pub(super) fn destroy(&mut self) {
        surface::uninstall_outside_click_hook();
        self.menu.destroy();
        self.compact_audio.destroy();
        self.audio_control.destroy();
        self.track_toast.destroy();
        self.edit_toolbar.destroy();
    }

    /// 回收隐藏超时的浮窗表面（低频弹窗 5s 回收，高频切歌通知 5min 空闲回收 DX12 SwapChain）。
    pub(super) fn trim_hidden(&mut self, now: Instant) {
        self.menu.trim_hidden(now, LOW_FREQ_OVERLAY_DESTROY_AFTER);
        self.compact_audio
            .trim_hidden(now, LOW_FREQ_OVERLAY_DESTROY_AFTER);
        self.audio_control
            .trim_hidden(now, LOW_FREQ_OVERLAY_DESTROY_AFTER);
        self.track_toast
            .trim_hidden(now, TRACK_TOAST_OVERLAY_DESTROY_AFTER);
        self.edit_toolbar
            .trim_hidden(now, LOW_FREQ_OVERLAY_DESTROY_AFTER);
    }

    /// 关闭所有交互式浮层（菜单/轻弹窗/托盘音频控制），保留独立通知生命周期并卸载外点钩子。
    pub(super) fn dismiss_interactive(&mut self) {
        self.menu.close();
        self.compact_audio.close();
        self.audio_control.close();
        surface::uninstall_outside_click_hook();
    }

    /// 轮询全局外点点击标记；触发时立即关闭全部交互式浮层（滑块挂起提交仍会通过 `tick_*` 刷盘）。
    pub(super) fn poll_outside_click_dismiss(&mut self) -> bool {
        if !surface::take_outside_click_dismiss() {
            return false;
        }
        self.menu.dismiss_from_outside_click();
        self.compact_audio.dismiss_from_outside_click();
        self.audio_control.dismiss_from_outside_click();
        surface::uninstall_outside_click_hook();
        true
    }

    /// 将当前全部可见交互式弹窗矩形（含下拉/子菜单）同步到 `WH_MOUSE_LL` 外点守卫。
    pub(super) fn sync_outside_click_guard(&self) {
        let mut rects = Vec::with_capacity(4);
        self.menu.active_rects(&mut rects);
        self.compact_audio.active_rects(&mut rects);
        self.audio_control.active_rects(&mut rects);
        surface::sync_outside_click_rects(&rects);
    }

    /// 是否有交互式浮层正在显示（用于抑制悬停条与 ToolTip 互相遮挡）。
    pub(super) fn has_interactive_open(&self) -> bool {
        self.menu.is_open() || self.compact_audio.is_open() || self.audio_control.is_open()
    }

    pub(super) const fn wants_spectrum(&self) -> bool {
        false
    }

    pub(super) const fn wants_lyrics(&self) -> bool {
        false
    }

    /// 打开非阻塞自绘 Acrylic 菜单。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn open_menu(
        &mut self,
        gpu: &mut SharedGpuContext,
        point: POINT,
        placement: Option<PopupPlacement>,
        entries: Vec<menu::Entry>,
        origin: Option<menu::Origin>,
        skin: &Skin,
        overlay_opacity: f32,
        fonts: &mut FontSystem,
    ) -> bool {
        self.dismiss_interactive();
        let opened = self.menu.open(
            gpu,
            point,
            placement,
            entries,
            origin,
            skin,
            overlay_opacity,
            fonts,
        );
        self.sync_outside_click_guard();
        opened
    }

    /// 打开视频 2 任务栏轻弹窗（输出设备 / 输入设备 / 竖向应用音量）。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn open_compact_audio(
        &mut self,
        gpu: &mut SharedGpuContext,
        placement: PopupPlacement,
        mode: CompactAudioMode,
        snapshot: AudioControlSnapshot,
        skin: &Skin,
        overlay_opacity: f32,
        fonts: &mut FontSystem,
    ) -> bool {
        self.dismiss_interactive();
        let opened =
            self.compact_audio
                .open(gpu, placement, mode, snapshot, skin, overlay_opacity, fonts);
        self.sync_outside_click_guard();
        opened
    }

    /// 打开视频 3 托盘「音频控制」聚合弹窗。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn open_audio_control(
        &mut self,
        gpu: &mut SharedGpuContext,
        placement: PopupPlacement,
        snapshot: AudioControlSnapshot,
        skin: &Skin,
        overlay_opacity: f32,
        fonts: &mut FontSystem,
    ) -> bool {
        self.dismiss_interactive();
        let opened =
            self.audio_control
                .open(gpu, placement, snapshot, skin, overlay_opacity, fonts);
        self.sync_outside_click_guard();
        opened
    }

    /// 将后台异步刷新到的音频快照同步到当前打开的轻弹窗或托盘音频控制弹窗。
    pub(super) fn update_audio_snapshot(
        &mut self,
        gpu: &SharedGpuContext,
        snapshot: AudioControlSnapshot,
    ) {
        if self.compact_audio.is_open() {
            self.compact_audio.update_snapshot(gpu, snapshot);
        } else if self.audio_control.is_open() {
            self.audio_control.update_snapshot(gpu, snapshot);
        }
    }

    /// 将后台回读到的单应用输出/输入路由状态回填至托盘音频控制弹窗。
    pub(super) fn update_app_route(
        &mut self,
        application_id: &str,
        direction: Direction,
        endpoint_id: Option<String>,
        status: Option<String>,
    ) {
        self.audio_control
            .update_app_route(application_id, direction, endpoint_id, status);
    }

    /// 每帧推进自绘菜单。
    pub(super) fn tick_menu(
        &mut self,
        gpu: &mut SharedGpuContext,
        skin: &Skin,
        overlay_opacity: f32,
        fonts: &mut FontSystem,
    ) -> MenuTickOutcome {
        let outcome = self.menu.tick(gpu, skin, overlay_opacity, fonts);
        self.sync_outside_click_guard();
        outcome
    }

    /// 每帧推进任务栏轻弹窗，返回待异步提交到 `af-runtime` 的动作列表（外点关闭后的挂起滑块提交也会在此刷出）。
    pub(super) fn tick_compact_audio(
        &mut self,
        gpu: &mut SharedGpuContext,
        skin: &Skin,
        overlay_opacity: f32,
        fonts: &mut FontSystem,
    ) -> Vec<AudioAction> {
        let actions = self.compact_audio.tick(gpu, skin, overlay_opacity, fonts);
        self.sync_outside_click_guard();
        actions
    }

    /// 每帧推进托盘「音频控制」聚合弹窗。
    pub(super) fn tick_audio_control(
        &mut self,
        gpu: &mut SharedGpuContext,
        skin: &Skin,
        overlay_opacity: f32,
        fonts: &mut FontSystem,
    ) -> Vec<AudioAction> {
        let actions = self.audio_control.tick(gpu, skin, overlay_opacity, fonts);
        self.sync_outside_click_guard();
        actions
    }

    /// 排空外点关闭前刷入的延迟动作或驱动关闭退场动画（即使交互浮层已标记非打开态）。
    pub(super) fn has_deferred_actions(&self) -> bool {
        self.menu.is_closing() || self.compact_audio.wants_tick() || self.audio_control.wants_tick()
    }

    /// 复用切歌灵动通知原生磨砂浮窗发送计时器到期柔和提醒（兼容无标签入口）。
    #[cfg(test)]
    pub(super) fn notify_timer_completed(
        &mut self,
        phase: Option<af_contract::timer::PomodoroPhase>,
        completed_focus_count: u32,
    ) {
        self.notify_timer_completed_with_label(phase, completed_focus_count, "");
    }

    /// 发送带自定义任务标签与快捷操作按钮的计时器到期灵动横幅。
    pub(super) fn notify_timer_completed_with_label(
        &mut self,
        phase: Option<af_contract::timer::PomodoroPhase>,
        completed_focus_count: u32,
        task_label: &str,
    ) {
        let label = task_label.trim();
        let (title, artist, icon_id) = match phase {
            Some(af_contract::timer::PomodoroPhase::Focus) => (
                if label.is_empty() {
                    "专注阶段已完成".into()
                } else {
                    format!("{label} · 专注已完成")
                },
                format!("已完成第 {completed_focus_count} 轮专注，休息一下吧"),
                af_skin::IconId::Repeat,
            ),
            Some(af_contract::timer::PomodoroPhase::ShortBreak) => (
                "短休结束".into(),
                "准备好开始下一轮专注了".into(),
                af_skin::IconId::Repeat,
            ),
            Some(af_contract::timer::PomodoroPhase::LongBreak) => (
                "长休结束".into(),
                "精力恢复完成，开启新一轮节奏".into(),
                af_skin::IconId::Repeat,
            ),
            None => (
                if label.is_empty() {
                    "计时结束".into()
                } else {
                    format!("{label} · 计时结束")
                },
                "倒计时已到达设定时长".into(),
                af_skin::IconId::Timer,
            ),
        };
        self.track_toast.push_custom_toast(
            track_toast::TrackToastContent {
                title,
                artist,
                source_label: "计时器提醒".into(),
                icon_override: Some(icon_id),
                timer_actions: Some(timer_toast::TimerToastMeta {
                    phase,
                    completed_focus_count,
                }),
            },
            Instant::now(),
        );
    }

    /// 每帧同步切歌/计时到期灵动通知（6 锚点 + 弹簧进退场 + 悬停保活 + 快捷按钮点击）。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn tick_track_toast(
        &mut self,
        gpu: &mut SharedGpuContext,
        song: Option<&Arc<Song>>,
        cover: Option<&DecodedCover>,
        settings: &NotificationSettings,
        skin: &Skin,
        overlay_opacity: f32,
        fonts: &mut FontSystem,
    ) -> Option<timer_toast::TimerToastAction> {
        self.track_toast
            .sync(gpu, song, cover, settings, skin, overlay_opacity, fonts)
    }

    /// 仅轮询任务栏编辑态微工具条的输入动作与外观变更事件（不触发渲染提交）。
    pub(super) fn poll_edit_toolbar_actions(&mut self) -> Vec<EditToolbarAction> {
        self.edit_toolbar.poll_actions()
    }

    /// 仅执行任务栏编辑态微工具条的布局锚定、脏检与渲染呈现（不入 `WH_MOUSE_LL` 外点关闭矩形）。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn sync_edit_toolbar_present(
        &mut self,
        gpu: &mut SharedGpuContext,
        state: EditToolbarState,
        trigger_rect: windows::Win32::Foundation::RECT,
        taskbar_rect: windows::Win32::Foundation::RECT,
        work_area: windows::Win32::Foundation::RECT,
        edge: surface::TaskbarEdge,
        dpi: u32,
        skin: &Skin,
        overlay_opacity: f32,
        fonts: &mut FontSystem,
    ) {
        self.edit_toolbar.sync_present(
            gpu,
            state,
            trigger_rect,
            taskbar_rect,
            work_area,
            edge,
            dpi,
            skin,
            overlay_opacity,
            fonts,
        );
    }

    /// 推进编辑态微工具条退场动画并在完成后隐藏窗口。
    pub(super) fn close_edit_toolbar_step(
        &mut self,
        gpu: &mut SharedGpuContext,
        fonts: &mut FontSystem,
    ) {
        self.edit_toolbar.close_step(gpu, fonts);
    }

    pub(super) fn hide_edit_toolbar(&mut self) {
        self.edit_toolbar.hide();
    }

    pub(super) fn edit_toolbar_rect(&self) -> Option<windows::Win32::Foundation::RECT> {
        self.edit_toolbar.window_rect()
    }

    /// 消费任一浮层收到的系统外观/主题变更事件（避免短路，确保全部浮层标志均被清零）。
    pub(super) fn take_system_appearance_changed(&mut self) -> bool {
        let menu = self.menu.take_system_appearance_changed();
        let compact = self.compact_audio.take_system_appearance_changed();
        let control = self.audio_control.take_system_appearance_changed();
        let toast = self.track_toast.take_system_appearance_changed();
        let toolbar = self.edit_toolbar.take_system_appearance_changed();
        menu || compact || control || toast || toolbar
    }

    /// 是否有浮层处于活跃动画或挂起定时器，需要缩短主循环等待间隔。
    pub(super) fn wants_tick(&self) -> bool {
        self.menu.wants_tick()
            || self.compact_audio.wants_tick()
            || self.audio_control.wants_tick()
            || self.track_toast.wants_tick()
            || self.edit_toolbar.wants_tick()
    }

    #[cfg(test)]
    pub(super) fn active_toast_title(&self) -> Option<&str> {
        self.track_toast.active_toast_title()
    }

    #[cfg(test)]
    pub(in crate::native::overlays) fn track_toast_mut(&mut self) -> &mut TrackToastOverlay {
        &mut self.track_toast
    }

    #[cfg(test)]
    #[allow(dead_code)]
    pub(super) fn _unused_rect_type(_: windows::Win32::Foundation::RECT) {}
}
