//! 透明浮层开发示例。窗口、焦点和游戏时钟独立于渲染器。
use std::{
    io::Write as _,
    time::{Duration, Instant},
};

use af_render::{Color, Frame, Gradient, Image, Label, Paint, Rect};
use windows::{
    Win32::{
        Foundation::{CloseHandle, HANDLE, HWND, POINT, WAIT_FAILED},
        Graphics::Gdi::ClientToScreen,
        System::Threading::{
            CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, CreateWaitableTimerExW,
            SYNCHRONIZATION_SYNCHRONIZE, SetWaitableTimer, TIMER_MODIFY_STATE,
        },
        UI::{HiDpi::GetDpiForWindow, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    },
    core::Error,
};

use super::{Input, Window, WindowKind, animations_enabled, set_regions, system_locale, wait};
use crate::native::render::CanvasStatus;

const STEP: Duration = Duration::from_nanos(16_666_667);
const SIZE: (u32, u32) = (544, 368);
const CONTROL: Rect = Rect::new(22., 16., 500., 42.);
const BOARD: Rect = Rect::new(22., 74., 500., 278.);
const CLOSE: Rect = Rect::new(480., 16., 42., 42.);
const SHIP_Y: f32 = 317.;
const CYAN: Color = [129, 247, 227, 255];
const INK: Color = [249, 248, 255, 255];

pub(super) struct FrameTimer(HANDLE);

impl FrameTimer {
    pub(super) fn new() -> Result<Self, String> {
        // SAFETY: 创建未命名的单次计时器，句柄由窗口线程独占。
        unsafe {
            CreateWaitableTimerExW(
                None,
                None,
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                (TIMER_MODIFY_STATE | SYNCHRONIZATION_SYNCHRONIZE).0,
            )
        }
        .map(Self)
        .map_err(|e| e.to_string())
    }

    pub(super) fn wait(&self, delay: Duration) -> Result<(), String> {
        if delay.is_zero() {
            return Ok(());
        }
        let due = -(delay.as_nanos().div_ceil(100) as i64);
        // SAFETY: 相对时间和句柄数组只在同步调用期间借用。输入消息也能唤醒。
        unsafe {
            SetWaitableTimer(self.0, &due, 0, None, None, false).map_err(|e| e.to_string())?;
            if MsgWaitForMultipleObjectsEx(
                Some(&[self.0]),
                u32::MAX,
                QS_ALLINPUT,
                MWMO_INPUTAVAILABLE,
            ) == WAIT_FAILED
            {
                return Err(Error::from_thread().to_string());
            }
        }
        Ok(())
    }
}

impl Drop for FrameTimer {
    fn drop(&mut self) {
        // SAFETY: 本对象持有唯一计时器句柄，关闭句柄取消待处理的等待。
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

struct Labels {
    title: &'static str,
    start: &'static str,
    resume: &'static str,
    active: &'static str,
    help: &'static str,
    options: &'static str,
    delivered: &'static str,
}

const LABELS: [Labels; 4] = [
    Labels {
        title: "星轨接力",
        start: "点击开始",
        resume: "点击继续",
        active: "Esc 暂停",
        help: "用鼠标或左右方向键接住星核",
        options: "F2 素材 · F3 图层 · F4 尾迹 · F5 辉光 · F6 重建",
        delivered: "已接收",
    },
    Labels {
        title: "星軌接力",
        start: "點擊開始",
        resume: "點擊繼續",
        active: "Esc 暫停",
        help: "用滑鼠或左右方向鍵接住星核",
        options: "F2 素材 · F3 圖層 · F4 尾跡 · F5 輝光 · F6 重建",
        delivered: "已接收",
    },
    Labels {
        title: "Orbit Relay",
        start: "Click to start",
        resume: "Click to resume",
        active: "Esc pauses",
        help: "Catch each star core with the mouse or arrow keys",
        options: "F2 Sprite · F3 Layers · F4 Trail · F5 Glow · F6 Rebuild",
        delivered: "Caught",
    },
    Labels {
        title: "Tiếp sức quỹ đạo",
        start: "Bấm để bắt đầu",
        resume: "Bấm để tiếp tục",
        active: "Esc tạm dừng",
        help: "Dùng chuột hoặc phím mũi tên để bắt lõi sao",
        options: "F2 Hình · F3 Lớp · F4 Vệt · F5 Sáng · F6 Tạo lại",
        delivered: "Đã bắt",
    },
];

#[derive(PartialEq)]
enum Click {
    Toggle,
    Close,
}

struct Clock {
    previous: Option<Instant>,
    debt: Duration,
}

impl Clock {
    fn begin(&mut self, at: Instant) {
        self.previous = Some(at);
        self.debt = Duration::ZERO;
    }

    fn stop(&mut self) {
        self.previous = None;
        self.debt = Duration::ZERO;
    }

    fn advance(&mut self, now: Instant) -> u32 {
        let Some(previous) = self.previous.replace(now) else {
            self.previous = None;
            return 0;
        };
        // ponytail: 最多追赶四步。负载超过预算时让模拟放慢，避免占满输入线程。
        self.debt += now.duration_since(previous).min(STEP * 4);
        let count = (self.debt.as_nanos() / STEP.as_nanos()) as u32;
        self.debt -= count * STEP;
        count
    }

    fn delay(&self) -> Option<Duration> {
        self.previous
            .map(|previous| (STEP - self.debt).saturating_sub(previous.elapsed()))
    }
}

struct Game {
    clock: Clock,
    ship_x: f32,
    target_x: f32,
    core_x: f32,
    core_y: f32,
    score: u64,
    round: u32,
    ticks: u64,
    left: bool,
    right: bool,
    sprite: usize,
    guides_front: bool,
    trails: bool,
    glow: usize,
}

impl Game {
    fn new() -> Self {
        Self {
            clock: Clock {
                previous: None,
                debt: Duration::ZERO,
            },
            ship_x: 272.,
            target_x: 272.,
            core_x: 272.,
            core_y: 109.,
            score: 0,
            round: 0,
            ticks: 0,
            left: false,
            right: false,
            sprite: 0,
            guides_front: false,
            trails: true,
            glow: 1,
        }
    }

    fn playing(&self) -> bool {
        self.clock.previous.is_some()
    }

    fn pause(&mut self) {
        self.clock.stop();
        self.left = false;
        self.right = false;
        self.target_x = self.ship_x;
    }

    fn advance(&mut self, now: Instant) -> bool {
        let steps = self.clock.advance(now);
        for _ in 0..steps {
            let direction = i32::from(self.right) - i32::from(self.left);
            if direction != 0 {
                self.target_x = self.ship_x + direction as f32 * 5.4;
            }
            self.ship_x = (self.ship_x + (self.target_x - self.ship_x).clamp(-8., 8.))
                .clamp(BOARD.x + 23., BOARD.x + BOARD.w - 23.);
            self.core_y += 2.5;
            let caught =
                (self.core_y - SHIP_Y).abs() <= 10. && (self.ship_x - self.core_x).abs() < 28.;
            if caught || self.core_y > BOARD.y + BOARD.h + 15. {
                self.score += u64::from(caught);
                self.round = self.round.wrapping_add(1);
                self.core_x = BOARD.x + 44. + ((self.round.wrapping_mul(137) % 410) as f32);
                self.core_y = BOARD.y - 12.;
            }
            self.ticks += 1;
        }
        steps != 0
    }
}

struct Art {
    sprites: [Image; 2],
}

impl Art {
    fn new(window: &Window) -> Result<Self, String> {
        let Some(renderer) = window.renderer.as_ref() else {
            return Err("game renderer unavailable".into());
        };
        let (renderer, device, queue) = renderer.canvas();
        let make = |path, edge| {
            let svg = format!(
                r##"<svg xmlns="http://www.w3.org/2000/svg" width="60" height="32">
                <path d="{path}" fill="{edge}" stroke="#fbf4ff" stroke-width="1.3"/>
                <ellipse cx="30" cy="15" rx="7" ry="4" fill="#182a50"/>
                <path d="M25 25H35" stroke="#fbf4ff" stroke-width="1.6" stroke-linecap="round"/></svg>"##
            );
            renderer.svg(device, queue, [120, 64], svg.as_bytes())
        };
        Ok(Self {
            sprites: [
                make("M3 23L23 7Q30 0 37 7L57 23L37 26L30 31L23 26Z", "#80ebce")?,
                make("M3 19L10 9L30 2L50 9L57 19L46 27H14Z", "#f0a2ed")?,
            ],
        })
    }

    fn frame<'a>(&'a self, game: &Game, labels: &Labels, caption: &'a str, dpi: u32) -> Frame<'a> {
        let mut frame = Frame::new(dpi, game.ticks.min(u32::MAX as u64) as u32 * STEP);
        frame.quad(CONTROL, 10.5, [19, 27, 49, 246]);
        frame.quad(
            CONTROL,
            10.5,
            Paint::Outline {
                color: [138, 171, 223, 148],
                width_dip: 1.,
            },
        );
        name(
            &mut frame,
            labels.title,
            Rect::new(37., 27., 192., 26.),
            17.,
            INK,
        );
        let action = if game.playing() {
            labels.active
        } else if game.ticks == 0 {
            labels.start
        } else {
            labels.resume
        };
        frame.quad(Rect::new(233., 24., 218., 26.), 13., [53, 65, 105, 255]);
        name(
            &mut frame,
            action,
            Rect::new(247., 28., 189., 20.),
            14.,
            CYAN,
        );
        name(&mut frame, "×", Rect::new(495., 25., 22., 22.), 18., INK);
        if !game.playing() {
            return frame;
        }
        frame.quad(
            BOARD,
            69.5,
            Paint::Linear {
                from: [0., 0.],
                to: [1., 1.],
                stops: Gradient {
                    colors: [[16, 24, 51, 234], [26, 30, 67, 242], [38, 23, 58, 238]],
                    middle: 0.58,
                },
            },
        );
        frame.quad(
            BOARD,
            69.5,
            Paint::Outline {
                color: [136, 161, 222, 160],
                width_dip: 1.,
            },
        );
        frame.clip(Some(Rect::new(BOARD.x + 8., 118., BOARD.w - 16., 211.)));
        for i in 0..24u32 {
            let x = BOARD.x + 19. + (i * 67 % 456) as f32;
            let y = 120. + (i * 37 % 205) as f32;
            frame.ellipse(
                Rect::new(x, y, 2., 2.),
                [164, 182, 251, 75 + (i * 31 % 100) as u8],
            );
        }
        if !game.guides_front {
            guides(&mut frame);
        }
        let core = Rect::new(game.core_x - 7., game.core_y - 7., 14., 14.);
        if game.glow != 0 {
            let halo = 15. + 5. * game.glow as f32;
            frame.ellipse(
                Rect::new(game.core_x - halo, game.core_y - halo, 2. * halo, 2. * halo),
                Paint::Radial {
                    center: [0.5, 0.5],
                    radii: [0.5, 0.5],
                    stops: Gradient {
                        colors: [[146, 105, 255, 138], [146, 105, 255, 54], [0, 0, 0, 0]],
                        middle: 0.5,
                    },
                },
            );
        }
        if game.trails {
            let t = frame.time.as_secs_f32();
            for i in 1..=5 {
                let jitter = (t * 10. + i as f32).sin() * 5.;
                frame.ellipse(
                    Rect::new(core.x + jitter + 3., core.y - 9. * i as f32, 5., 5.),
                    [167, 139, 255, 150 - 21 * i],
                );
            }
        }
        frame.ellipse(core, [220, 182, 255, 255]);
        frame.ellipse(Rect::new(core.x + 3., core.y + 3., 5., 5.), INK);
        frame.quad(
            Rect::new(game.ship_x - 25., SHIP_Y - 14., 50., 26.),
            0.,
            Paint::Image(&self.sprites[game.sprite]),
        );
        if game.guides_front {
            guides(&mut frame);
        }
        frame.clip(None);
        name(
            &mut frame,
            labels.help,
            Rect::new(55., 93., 337., 20.),
            13.,
            INK,
        );
        name(
            &mut frame,
            caption,
            Rect::new(400., 91., 96., 24.),
            15.,
            CYAN,
        );
        name(
            &mut frame,
            labels.options,
            Rect::new(67., 329., 423., 19.),
            11.,
            INK,
        );
        frame
    }
}

fn guides(frame: &mut Frame<'_>) {
    for y in [182., 249., 318.] {
        frame.quad(Rect::new(44., y, 456., 1.), 0., [125, 158, 237, 82]);
    }
}

fn name<'a>(frame: &mut Frame<'a>, text: &'a str, bounds: Rect, size: f32, color: Color) {
    frame.text(Label {
        text,
        bounds,
        size,
        color,
        bold: true,
    });
}

fn rect_px(r: Rect, dpi: u32) -> crate::presentation::Rect {
    let scale = dpi as f32 / 96.;
    crate::presentation::Rect {
        x: (r.x * scale).round() as i32,
        y: (r.y * scale).round() as i32,
        w: (r.w * scale).round() as i32,
        h: (r.h * scale).round() as i32,
    }
}

fn hit(r: Rect, point: POINT, dpi: u32) -> bool {
    rect_px(r, dpi).contains(point.x, point.y)
}

fn at_window(hwnd: HWND, x: i32, y: i32) -> bool {
    let mut p = POINT { x, y };
    // SAFETY: 屏幕坐标仅供本机命中检查，POINT 在同步调用期间有效。
    unsafe { ClientToScreen(hwnd, &mut p).as_bool() && WindowFromPoint(p) == hwnd }
}

fn exposed(hwnd: HWND, dpi: u32) -> bool {
    let board = rect_px(BOARD, dpi);
    // SAFETY: 只读当前桌面窗口状态。玩法输入仅在前台且游戏中心未被遮挡时启用。
    (unsafe {
        IsWindowVisible(hwnd).as_bool()
            && !IsIconic(hwnd).as_bool()
            && GetForegroundWindow() == hwnd
    }) && at_window(hwnd, board.x + board.w / 2, board.y + board.h / 2)
}

#[derive(Default)]
struct Evidence {
    starts: u64,
    pauses: u64,
    resting_frames: u64,
    play_frames: u64,
    pause_idle_ms: u128,
    paused_since: Option<Instant>,
    focus_returned: bool,
    resting_passthrough: bool,
    gap_passthrough: bool,
    playfield_hit: bool,
    rebuilds: u64,
    submits_us: Vec<u64>,
    intervals_us: Vec<u64>,
    previous_frame: Option<Instant>,
}

impl Evidence {
    fn update_idle(&mut self) {
        if let Some(since) = self.paused_since {
            self.pause_idle_ms = self.pause_idle_ms.max(since.elapsed().as_millis());
        }
    }

    fn frame(&mut self, active: bool, start: Instant) {
        if active {
            self.play_frames += 1;
            if self.submits_us.len() < 3600 {
                self.submits_us.push(start.elapsed().as_micros() as u64);
                if let Some(previous) = self.previous_frame {
                    self.intervals_us
                        .push(start.duration_since(previous).as_micros() as u64);
                }
            }
            self.previous_frame = Some(start);
        } else {
            self.resting_frames += 1;
            self.previous_frame = None;
            if self.pauses > 0 {
                self.update_idle();
                self.paused_since = Some(Instant::now());
            }
        }
    }

    fn report(mut self, game: &Game, adapter: &str, dpi: u32, size: (u32, u32)) {
        use super::p95;
        self.update_idle();
        let _ = writeln!(
            std::io::stdout(),
            "{}",
            serde_json::json!({
                "case_id": "visual-game", "adapter": adapter, "dpi": dpi, "width_px": size.0, "height_px": size.1, "target_hz": 60,
                "starts": self.starts, "pauses": self.pauses, "simulation_ticks": game.ticks, "caught": game.score,
                "play_frames": self.play_frames, "resting_frames": self.resting_frames,
                "pause_idle_ms": self.pause_idle_ms, "focus_returned": self.focus_returned,
                "resting_passthrough": self.resting_passthrough, "gap_passthrough": self.gap_passthrough,
                "playfield_hit": self.playfield_hit, "rebuilds": self.rebuilds, "p95_submit_us": p95(&mut self.submits_us),
                "p95_frame_interval_us": p95(&mut self.intervals_us),
            })
        );
    }
}

pub(in crate::native) fn run(duration: Option<Duration>) -> Result<(), String> {
    let labels = &LABELS[system_locale()];
    let mut fonts = std::thread::spawn(af_render::new_font_system)
        .join()
        .map_err(|_| "system font initialization failed")?;
    let mut window = Window::new(WindowKind::Overlay, labels.title, SIZE)?;
    let mut art = Art::new(&window)?;
    let frame_timer = FrameTimer::new()?;
    let mut game = Game::new();
    game.trails = animations_enabled();
    let mut ev = Evidence::default();
    // SAFETY: 保存浮层第一次显示前的前台窗口，交还前再次验证。
    let mut restore_focus = unsafe { GetForegroundWindow() };
    let mut click = None;
    let mut dirty = true;
    let mut region = (0, false);
    let mut retry_at = None;
    let mut rebuilt_at: Option<Instant> = None;
    let start = Instant::now();
    // 显示前先约束可命中区域，避免透明窗口首次出现时盖住下方输入。
    let initial_dpi = unsafe { GetDpiForWindow(window.hwnd) }.max(96);
    set_regions(window.hwnd, &[rect_px(CONTROL, initial_dpi)])?;
    // SAFETY: 窗口由本线程创建，首次显示保持前台应用的焦点。
    unsafe {
        let _ = ShowWindow(window.hwnd, SW_SHOWNOACTIVATE);
    }
    'desktop: loop {
        let inputs = window.inputs();
        let now = Instant::now();
        if duration.is_some_and(|d| now.duration_since(start) >= d) {
            break;
        }
        let hwnd = window.hwnd;
        // SAFETY: 查询自有 HWND 的 DPI，失败时沿用标准 DPI。
        let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
        let mut pause = false;
        let mut give_focus_back = false;
        let mut rebuild = false;
        for input in inputs {
            let control = |point| {
                if hit(CLOSE, point, dpi) {
                    Some(Click::Close)
                } else if hit(CONTROL, point, dpi) {
                    Some(Click::Toggle)
                } else {
                    None
                }
            };
            match input {
                Input::Close => break 'desktop,
                Input::Paint => dirty = true,
                Input::Activated(previous) => {
                    restore_focus = previous;
                    dirty = true;
                }
                Input::Settings if !animations_enabled() => {
                    game.trails = false;
                    dirty = true;
                }
                Input::FocusLost | Input::Cancel => {
                    pause = true;
                    click = None;
                }
                Input::Down(point) => click = control(point),
                Input::Up(point) => {
                    let action = click.take();
                    if action.is_none() || action != control(point) {
                        continue;
                    }
                    if action == Some(Click::Close) {
                        break 'desktop;
                    }
                    if game.playing() {
                        pause = true;
                        give_focus_back = true;
                    } else {
                        // SAFETY: 激活由本窗口明确收到的释放操作触发，保存此前的前台窗口。
                        unsafe {
                            let prior = GetForegroundWindow();
                            if prior != hwnd {
                                restore_focus = prior;
                            }
                            if SetForegroundWindow(hwnd).as_bool() {
                                ev.update_idle();
                                ev.paused_since = None;
                                game.clock.begin(now);
                                ev.starts += 1;
                                dirty = true;
                            }
                        }
                    }
                }
                Input::Move(point) if game.playing() && hit(BOARD, point, dpi) => {
                    game.target_x = point.x as f32 * 96. / dpi as f32;
                }
                Input::Key(0x1b) if game.playing() => {
                    pause = true;
                    give_focus_back = true;
                }
                Input::Key(key) if game.playing() => {
                    match VIRTUAL_KEY(key) {
                        VK_LEFT => game.left = true,
                        VK_RIGHT => game.right = true,
                        VK_F2 => game.sprite = 1 - game.sprite,
                        VK_F3 => game.guides_front = !game.guides_front,
                        VK_F4 => game.trails = !game.trails,
                        VK_F5 => game.glow = (game.glow + 1) % 3,
                        VK_F6 => rebuild = true,
                        _ => continue,
                    }
                    dirty = true;
                }
                Input::KeyUp(key) => match VIRTUAL_KEY(key) {
                    VK_LEFT => game.left = false,
                    VK_RIGHT => game.right = false,
                    _ => {}
                },
                _ => {}
            }
        }
        if game.playing() && (pause || rebuild || (region.1 && !exposed(hwnd, dpi))) {
            game.pause();
            ev.pauses += 1;
            dirty = true;
            // SAFETY: 只释放本窗口捕获。Esc 主动交还焦点，焦点已离开时不抢回。
            unsafe {
                if GetCapture() == hwnd {
                    let _ = ReleaseCapture();
                }
                if give_focus_back
                    && GetForegroundWindow() == hwnd
                    && IsWindow(Some(restore_focus)).as_bool()
                {
                    ev.focus_returned |= SetForegroundWindow(restore_focus).as_bool();
                }
            }
        }
        let desired = (dpi, game.playing());
        if region != desired {
            let rects = [rect_px(CONTROL, dpi), rect_px(BOARD, dpi)];
            set_regions(hwnd, &rects[..1 + usize::from(desired.1)])?;
            region = desired;
            dirty = true;
            let [control, board] = rects;
            ev.gap_passthrough |= !at_window(
                hwnd,
                control.x + control.w / 2,
                (control.y + control.h + board.y) / 2,
            );
            let inside = at_window(hwnd, board.x + board.w / 2, board.y + board.h / 2);
            ev.playfield_hit |= desired.1 && inside;
            ev.resting_passthrough |= !desired.1 && !inside;
        }
        let animated = game.advance(now);
        // SAFETY: 隐藏和最小化时跳过呈现。恢复显示由窗口消息请求一个静态帧。
        let visible = unsafe { IsWindowVisible(hwnd).as_bool() && !IsIconic(hwnd).as_bool() };
        if !rebuild && visible && (dirty || animated) && retry_at.is_none_or(|at| now >= at) {
            let caption = format!("{} {}", labels.delivered, game.score);
            let before = Instant::now();
            let size = window.size()?;
            let renderer = window
                .renderer
                .as_mut()
                .ok_or_else(|| "game renderer unavailable".to_owned())?;
            let status =
                renderer.draw_canvas(size, &art.frame(&game, labels, &caption, dpi), &mut fonts)?;
            match status {
                CanvasStatus::Presented => {
                    ev.frame(game.playing(), before);
                    retry_at = None;
                    dirty = false;
                }
                CanvasStatus::Retry => {
                    retry_at = Some(Instant::now() + STEP);
                    dirty = true;
                }
                CanvasStatus::Occluded => {
                    retry_at = None;
                    dirty = false;
                    if game.playing() {
                        game.pause();
                        ev.pauses += 1;
                        continue;
                    }
                }
                CanvasStatus::Lost => rebuild = true,
            }
        }
        if rebuild {
            if rebuilt_at.is_some_and(|previous| previous.elapsed() < Duration::from_secs(2)) {
                return Err("canvas unavailable after device rebuild".into());
            }
            if game.playing() {
                game.pause();
                ev.pauses += 1;
            }
            // 旧设备的图像与窗口表面一并释放，保留游戏状态和字体。
            drop(art);
            window.rebuild_canvas()?;
            art = Art::new(&window)?;
            ev.rebuilds += 1;
            rebuilt_at = Some(Instant::now());
            retry_at = None;
            region = (0, false);
            continue;
        }
        if !window.events.borrow().is_empty() {
            continue;
        }
        let deadline = [
            duration.map(|d| d.saturating_sub(start.elapsed())),
            retry_at
                .filter(|_| visible)
                .map(|at| at.saturating_duration_since(Instant::now())),
        ]
        .into_iter()
        .flatten()
        .min();
        if let Some(frame) = game.clock.delay() {
            frame_timer.wait(deadline.map_or(frame, |left| left.min(frame)))?;
        } else {
            wait(deadline);
        }
    }
    let size = window.size()?;
    // SAFETY: 窗口仍由本线程持有。
    let dpi = unsafe { GetDpiForWindow(window.hwnd) }.max(96);
    let adapter = window
        .renderer
        .as_ref()
        .map_or("unavailable", |renderer| renderer.adapter_name.as_str());
    ev.report(&game, adapter, dpi, size);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paused_time_does_not_advance_simulation_or_leave_keys_pressed() {
        let at = Instant::now();
        let mut game = Game::new();
        game.clock.begin(at);
        game.right = true;
        assert!(game.advance(at + STEP * 2));
        assert_eq!(game.ticks, 2);
        game.pause();
        let position = (game.ship_x, game.core_y);
        let resumed = at + Duration::from_secs(12);
        assert!(!game.advance(resumed));
        game.clock.begin(resumed);
        assert!(!game.advance(resumed + STEP / 2));
        assert_eq!((game.ship_x, game.core_y), position);
        assert!(game.advance(resumed + STEP));
        assert_eq!(game.ticks, 3);
        assert_eq!(game.ship_x, position.0);
        assert_eq!(game.core_y, position.1 + 2.5);
    }
}
