//! 事件循环接线：Wayland socket ↔ [`ImState`] ↔ 引擎，中间不加第二层业务逻辑。
//!
//! 三条形状上的决定，出处都记在 `docs/phase-6.md` §8/§11：
//!
//! 1. **`Dispatch` 回调里直接发协议请求**：proxy 是廉价的克隆句柄，请求由 backend
//!    缓冲、循环再 `flush`。阶段 6 那条"协议回调中不做耗时计算"靠的就是回调里只有
//!    "状态机 + 发请求"这两件事。
//! 2. **socket 源只负责唤醒**：真正读事件用 `prepare_read()` 守卫 + `dispatch_pending()`。
//!    守卫必须在 poll **之前**创建（`wayland-backend` 的 `ReadEventsGuard` 文档原话
//!    "you must *always* create the `ReadEventsGuard` *before* polling the socket"），
//!    超时后直接 drop —— 同一份文档写着"Dropping the guard is valid and will cancel
//!    the prepared read"。
//! 3. **自管重复借用 `dispatch` 的 timeout**，不注册 timer 源：按住不放时合成器不会
//!    再发来事件，循环需要一个自己的唤醒点；把"还有多久该重复"当作 poll 超时，
//!    没有待办时就是 `None`（睡到下一个事件），不空转。

use std::fs::File;
use std::io::{self, Read, Seek};
use std::os::fd::{AsFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use calloop::generic::Generic;
use calloop::{Error as LoopError, EventLoop, Interest, Mode, PostAction};
use ime_config::{Action, Config, Loaded, SystemScheme, Watcher};
use ime_core::dict::Dict;
use ime_core::engine_impl::PinyinEngine;
use ime_core::fuzzy::FuzzyTable;
use ime_core::prefix::KeyPrefixes;
use ime_core::{BareModifier, Key, Modifiers};
use ime_ui::{Hit, Rect};
use wayland_client::backend::WaylandError;
use wayland_client::protocol::wl_buffer::WlBuffer;
use wayland_client::protocol::wl_compositor::WlCompositor;
use wayland_client::protocol::wl_keyboard::{KeyState, KeymapFormat};
use wayland_client::protocol::wl_output::{self, WlOutput};
use wayland_client::protocol::wl_pointer::WlPointer;
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_seat::{self, WlSeat};
use wayland_client::protocol::wl_shm::WlShm;
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{
    ConnectError, Connection, Dispatch, DispatchError, EventQueue, Proxy, QueueHandle, WEnum,
};
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1;
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_v1::{
    self, WpFractionalScaleV1,
};
use wayland_protocols::wp::viewporter::client::wp_viewport::WpViewport;
use wayland_protocols::wp::viewporter::client::wp_viewporter::WpViewporter;

use crate::keysyms::{Keyboard, KeymapError};
use crate::proto::input_method_v2::client::zwp_input_method_keyboard_grab_v2::{
    self, ZwpInputMethodKeyboardGrabV2,
};
use crate::proto::input_method_v2::client::zwp_input_method_manager_v2::ZwpInputMethodManagerV2;
use crate::proto::input_method_v2::client::zwp_input_method_v2::{self, ZwpInputMethodV2};
use crate::proto::input_method_v2::client::zwp_input_popup_surface_v2::{
    self, ZwpInputPopupSurfaceV2,
};
use crate::shm::{row_damage, ShmCanvas};
// `content_hint`/`content_purpose` 是 text-input-v3 的枚举，input-method-v2 的事件引用它们。
use crate::proto::text_input_v3::client::zwp_text_input_v3::ContentHint;
use crate::proto::virtual_keyboard::client::zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1;
use crate::proto::virtual_keyboard::client::zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1;
use crate::state::{CompositorEvent, ImState, KeyInput, Request};
/// 引擎别名：词库活进程的整个生命周期，所以是 `'static`。
pub type Engine = PinyinEngine<'static>;
/// 状态机别名。
pub type Machine = ImState<Engine>;

/// `virtual-keyboard` 的 `key` 参数里"抬起"的值。
///
/// 这份 XML **没有**定义 `key_state` 枚举（`state` 是裸 `uint`），值只能按它镜像的
/// `wl_keyboard.key_state` 取：`released=0`、`pressed=1`（`wayland.xml` 的两条 entry）。
const VK_RELEASED: u32 = 0;
/// 见 [`VK_RELEASED`]。
const VK_PRESSED: u32 = 1;

/// 起不来的原因，每条都要能直接打印给用户（S4 判据要的就是这句话 + 非 0 退出码）。
#[derive(Debug)]
pub enum StartError {
    /// 连不上合成器（没有 `WAYLAND_DISPLAY`，或 socket 不可达）。
    Connect(ConnectError),
    /// 会话里没有 `wl_seat`。
    NoSeat,
    /// 合成器不提供 `zwp_input_method_manager_v2`。
    ///
    /// 这条就是 S4 的判据：**必须明确报出来并以非 0 退出**。拿不到 manager 却去
    /// 转发按键，用户看到的就是丢键。
    NoInputMethodManager,
    /// grab 建好却等不到 `keymap` 事件：翻译不了键码，只能放弃接管。
    NoKeymap,
    /// keymap 读不动或 libxkbcommon 编译失败。
    Keymap(KeymapError),
    /// 事件循环初始化之类的 IO 失败。
    Io(io::Error),
    /// 与合成器的连接中断。
    Backend(WaylandError),
    /// 事件分发失败（消息与接口不符，或后端断了）。
    Dispatch(DispatchError),
    /// calloop 自身出错。
    Loop(LoopError),
    /// 词库打不开或前缀集合建不出来（`--dict` 指错、产物没构建）。
    Dict(String),
}

impl std::fmt::Display for StartError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Connect(e) => {
                write!(f, "连不上 Wayland 合成器: {e}")?;
                // 只有 DISPLAY 没有 WAYLAND_DISPLAY，基本就是 X11 会话：本版本没有 X11
                // 前端，重试也不会变成支持，直接把出路写在同一句报错里。
                if std::env::var_os("WAYLAND_DISPLAY").is_none()
                    && std::env::var_os("DISPLAY").is_some()
                {
                    write!(
                        f,
                        "\n当前会话只有 DISPLAY（X11）：本版本没有 X11/XIM 前端，\
                         请改用 Wayland 会话，或等 IBus 前端。"
                    )?;
                }
                Ok(())
            }
            Self::NoSeat => write!(f, "会话里没有 wl_seat global"),
            Self::NoInputMethodManager => write!(
                f,
                "合成器没有 zwp_input_method_manager_v2 global：input-method-v2 是 wlroots 系的协议，\n\
                 GNOME/Mutter 与 KWin 不提供（支持矩阵见 docs/phase-6.md §8 第 7 条）。\n\
                 请在 sway / Hyprland / niri / river 会话里启动本程序；它不会退化成\"抢了键盘又不干活\"。"
            ),
            Self::NoKeymap => write!(f, "等不到 keymap 事件，无法翻译键码，已放弃接管键盘"),
            Self::Keymap(e) => write!(f, "keymap 不可用: {e}"),
            Self::Io(e) => write!(f, "IO 失败: {e}"),
            Self::Backend(e) => write!(f, "与合成器的连接中断: {e}"),
            Self::Dispatch(e) => write!(f, "事件分发失败: {e}"),
            Self::Loop(e) => write!(f, "事件循环出错: {e}"),
            Self::Dict(e) => write!(f, "词库不可用: {e}"),
        }
    }
}

impl std::error::Error for StartError {}

/// 合成器时钟 ⇄ 单调时钟的换算。
///
/// `key` 事件的时间戳是"毫秒粒度、基准未定义"（XML 原话），跟 `Instant` 没有共同原点，
/// 所以记一次"事件时刻 + 收到的瞬时"，之后按流逝时间往外推。
struct Clock {
    /// 最近一次真实事件的合成器时刻。
    last_ms: u32,
    /// 那次事件的接收时刻。
    at: Instant,
}

impl Clock {
    fn new() -> Self {
        Self {
            last_ms: 0,
            at: Instant::now(),
        }
    }

    fn observe(&mut self, ms: u32) {
        self.last_ms = ms;
        self.at = Instant::now();
    }

    /// 现在相当于合成器时钟的哪一刻（与状态机一样用 wrapping 口径，见 `state.rs`）。
    fn now_ms(&self) -> u32 {
        let elapsed = u32::try_from(self.at.elapsed().as_millis()).unwrap_or(u32::MAX);
        self.last_ms.wrapping_add(elapsed)
    }

    /// 到 `next_ms` 还要等多久。
    fn wait_for(&self, next_ms: u32) -> Duration {
        Duration::from_millis(u64::from(next_ms.wrapping_sub(self.now_ms())))
    }
}

/// `next_ms` 是否已经到了（回绕安全的"现在 >= 目标"）。
fn due(now_ms: u32, next_ms: u32) -> bool {
    // 无符号回绕：差值落在"还没到"的半圈里就是没到。半圈取 1<<31 与 Clock 的 wrapping 口径一致。
    now_ms.wrapping_sub(next_ms) < (1 << 31)
}

/// 一个 `wl_output` 的几何信息（用于整数缩放与 80% 屏宽上限）。
#[derive(Clone)]
struct OutputInfo {
    output: WlOutput,
    scale: i32,
    width: i32,
    height: i32,
}

/// 屏幕逻辑宽度 × 0.8 与主题上限取小；`mode_w == 0` 表示还没收到 mode。
fn screen_capped_max_w(base: f32, min: f32, mode_w: i32, scale: f32) -> f32 {
    if mode_w <= 0 || !scale.is_finite() || scale <= 0.0 {
        return base;
    }
    #[allow(clippy::cast_precision_loss)]
    let logical = mode_w as f32 / scale;
    (base.min(logical * 0.8)).max(min)
}

/// 循环的可变状态：状态机 + 手上握着的协议对象。
pub struct Frontend {
    machine: Machine,
    /// 键码翻译层；`None` 表示 keymap 还没到或者坏了（坏了会连带放开 grab）。
    keyboard: Option<Keyboard>,
    /// 注册表（`bind` 新对象要用它）。
    registry: WlRegistry,
    seat: Option<WlSeat>,
    manager: Option<ZwpInputMethodManagerV2>,
    vkbd_manager: Option<ZwpVirtualKeyboardManagerV1>,
    compositor: Option<WlCompositor>,
    im: Option<ZwpInputMethodV2>,
    grab: Option<ZwpInputMethodKeyboardGrabV2>,
    vkbd: Option<ZwpVirtualKeyboardV1>,
    /// popup 自己那份 surface：popup 只是它的包装，popup 销毁后 surface 还能重建 popup。
    surface: Option<WlSurface>,
    popup: Option<ZwpInputPopupSurfaceV2>,
    /// 合成器给的候选窗锚点（阶段 7 渲染摆位用）。
    popup_rect: (i32, i32, i32, i32),
    /// `wl_shm` global（候选窗的像素要靠它送上去）。
    shm: Option<WlShm>,
    /// 双缓冲画布：尺寸变了就重建。
    canvas: Option<ShmCanvas>,
    /// 上一帧的像素，用来算 damage 矩形（相同就不提交）。
    last_frame: Option<tiny_skia::Pixmap>,
    /// 队列句柄：建缓冲、建 surface 都要它，存在这里省得每个回调都往下传。
    qh: QueueHandle<Self>,
    /// 视图层：字体、图标、阴影与排版缓存都跨帧活着。
    renderer: ime_ui::Renderer,
    /// 当前主题（会话内不变，配置热重载/系统配色变化时换一份）。
    theme: ime_ui::Theme,
    /// 配置（键位、每页条数、字体、动效、透明度）。
    config: Config,
    /// 词库与前缀集合（`Copy`，重连/热重载时重新建引擎用）。
    dicts: Dicts,
    /// 当前配置展开出的模糊音表；`None` = 模糊音全关。
    fuzzy_table: Option<&'static FuzzyTable>,
    /// 配置文件 mtime 轮询。
    watcher: Watcher,
    /// 系统配色偏好（portal，无 portal 时为未知）。
    scheme: SystemScheme,
    /// 上一次采用的系统偏好，用来判断"系统换深/浅色了"。
    last_system_dark: Option<bool>,
    /// 自定义图标目录（随包或用户覆盖）。
    icons_dir: Option<PathBuf>,
    /// `wp_viewporter`：把物理像素缓冲缩放到逻辑尺寸（分数缩放必需）。
    viewporter: Option<WpViewporter>,
    /// 候选窗 surface 的 viewport。
    viewport: Option<WpViewport>,
    /// `wp_fractional_scale_manager_v1`：合成器告诉我们应该按 1.25/1.5 画。
    fractional_manager: Option<WpFractionalScaleManagerV1>,
    /// 候选窗 surface 的 fractional-scale 对象。
    fractional: Option<WpFractionalScaleV1>,
    /// 已知输出及其整数缩放/模式尺寸。
    outputs: Vec<OutputInfo>,
    /// 候选窗当前落在哪个输出上（`surface.enter` 事件）。
    surface_output: Option<WlOutput>,
    /// 合成器建议的分数倍率（120 分之一单位换算后）；`None` = 只能用整数输出缩放。
    last_fractional: Option<f32>,
    /// 主题里配置的最大宽度（屏幕 80% 上限在它下面再夹一次）。
    base_max_w: f32,
    /// 缩放倍率（合成器给的是 120 分之一单位；无分数缩放时回退输出整数倍）。
    scale: f32,
    /// `wl_pointer`：鼠标点击/滚轮（键盘焦点仍然在应用那边）。
    pointer: Option<WlPointer>,
    /// 指针最近一次在候选窗里的位置（表面逻辑坐标）。
    pointer_pos: (f64, f64),
    /// 当前悬停的候选项（用于 hover 高亮）。
    hovered: Option<usize>,
    /// 上一帧的布局：命中测试直接用它，避免重排一遍。
    last_layout: Option<ime_ui::Layout>,
    /// 本次出现的起点（`None` = 不在淡入）。
    appear_start: Option<Instant>,
    /// 高亮滑移的起点矩形与起始时刻。
    highlight_from: Option<Rect>,
    highlight_start: Option<Instant>,
    /// 上一帧的选中项与页码（判断"高亮是不是移动了"）。
    last_selected: Option<usize>,
    last_page: Option<u32>,
    /// 淡出：保留最后一张完整帧作为底图。
    fade_out: Option<(tiny_skia::Pixmap, Instant)>,
    /// 连续慢帧后自动关闭动效（低性能环境）。
    motion_disabled: bool,
    slow_frames: u8,
    /// 有没有未提交的重绘。合并渲染的开关：一个事件循环轮次内只画一次。
    dirty: bool,
    /// 候选窗当前是否挂在屏上（unmap 时置 false，避免重复 attach(None)）。
    popup_visible: bool,
    /// 上一帧的耗时（微秒），`RUST_IME_TRACE=1` 时打到 stderr。
    last_frame_us: u64,
    /// keymap 原文的 fd + 长度：`virtual-keyboard` 明写"发 `key` 之前必须先 `keymap`"，
    /// 而那个 fd 已经被我们读成字符串了，所以留一份 `File`（`as_fd()` 可借）+ size。
    keymap_file: Option<(File, u32)>,
    clock: Clock,
    /// 下一次自管重复的合成器时刻（`None` = 现在没有按住要重复的键）。
    repeat_at: Option<u32>,
}

impl Frontend {
    fn new(
        registry: WlRegistry,
        dicts: Dicts,
        fuzzy_table: Option<&'static FuzzyTable>,
        config: Config,
        scheme: SystemScheme,
        qh: &QueueHandle<Self>,
    ) -> Self {
        let engine = dicts.engine(&config, config.start_english(), fuzzy_table);
        ime_config::set_perf_stats(config.advanced.perf_stats || ime_config::perf_stats_from_env());
        ime_config::set_log_level(config.advanced.log_level);
        let theme = config.resolve_theme(scheme.prefers_dark());
        let base_max_w = theme.geometry.max_w;
        let icons_dir = icons_dir();
        let mut renderer = ime_ui::Renderer::new(
            &theme,
            // 随包的拉丁字体（数字/拼音/箭头用它）。
            latin_font_dir().as_deref(),
            icons_dir.as_deref(),
        );
        // 中文：优先随包的 Noto Sans CJK（= 思源同源字形），干净系统上也能正常出字。
        if let Some(dir) = cjk_font_dir() {
            renderer.text.load_font_dir(&dir);
        }
        // 启动时预热：把首帧的字体/字形/图标/阴影成本放在这里，用户第一次打字不卡。
        renderer.prewarm(&theme, 1.0);
        Self {
            machine: ImState::new(engine),
            keyboard: None,
            registry,
            qh: qh.clone(),
            renderer,
            theme,
            config,
            dicts,
            fuzzy_table,
            watcher: Watcher::new(),
            last_system_dark: scheme.prefers_dark(),
            scheme,
            icons_dir,
            viewporter: None,
            viewport: None,
            fractional_manager: None,
            fractional: None,
            outputs: Vec::new(),
            surface_output: None,
            last_fractional: None,
            base_max_w,
            scale: 1.0,
            pointer: None,
            pointer_pos: (0.0, 0.0),
            hovered: None,
            last_layout: None,
            appear_start: None,
            highlight_from: None,
            highlight_start: None,
            last_selected: None,
            last_page: None,
            fade_out: None,
            motion_disabled: false,
            slow_frames: 0,
            dirty: true,
            popup_visible: false,
            last_frame_us: 0,
            seat: None,
            manager: None,
            vkbd_manager: None,
            compositor: None,
            im: None,
            grab: None,
            vkbd: None,
            surface: None,
            popup: None,
            popup_rect: (0, 0, 0, 0),
            shm: None,
            canvas: None,
            last_frame: None,
            keymap_file: None,
            clock: Clock::new(),
            repeat_at: None,
        }
    }

    /// 候选窗该摆在哪（合成器给的 `text_input_rectangle`）。
    #[must_use = "查询结果需要被使用"]
    pub fn popup_rect(&self) -> (i32, i32, i32, i32) {
        self.popup_rect
    }

    /// 把状态机吐出的请求写成协议调用。所有回调共用这一个出口，避免"两处映射不一致"。
    ///
    /// 末尾顺带重画候选窗：一次按键走到这里一次，所以"一次按键只提交一次 surface"
    /// 是结构成立的，不需要额外记账。
    fn send(&mut self, reqs: &[Request]) {
        for req in reqs {
            match req {
                // 协议侧光标是 `cursor_begin`/`cursor_end` 一对且为 i32；引擎的 caret
                // 恒在末尾，状态机已把两个填成同一个值。
                Request::SetPreedit {
                    text,
                    caret_begin,
                    caret_end,
                } => {
                    if let Some(im) = &self.im {
                        im.set_preedit_string(
                            text.clone(),
                            i32::try_from(*caret_begin).unwrap_or(i32::MAX),
                            i32::try_from(*caret_end).unwrap_or(i32::MAX),
                        );
                    }
                }
                Request::CommitString { text } => {
                    if let Some(im) = &self.im {
                        im.commit_string(text.clone());
                    }
                }
                Request::DeleteSurrounding { before, after } => {
                    if let Some(im) = &self.im {
                        im.delete_surrounding_text(*before, *after);
                    }
                }
                Request::Commit { serial } => {
                    if let Some(im) = &self.im {
                        im.commit(*serial);
                    }
                }
                Request::ForwardKey { time, raw, pressed } => {
                    if let Some(vkbd) = &self.vkbd {
                        let state = if *pressed { VK_PRESSED } else { VK_RELEASED };
                        vkbd.key(*time, *raw, state);
                    }
                }
                Request::SetModifiers {
                    depressed,
                    latched,
                    locked,
                    group,
                } => {
                    if let Some(vkbd) = &self.vkbd {
                        vkbd.modifiers(*depressed, *latched, *locked, *group);
                    }
                }
            }
        }
        // 注意：这里**不再同步重绘**。渲染推到事件循环的批末（`paint`），
        // 这样一轮里来十个按键也只画最后一帧（Spec 阶段 9 §3.3）。
        self.dirty = true;
    }

    /// 合成器事件 → 状态机 → 协议请求。
    fn feed(&mut self, ev: CompositorEvent) {
        let reqs = self.machine.on_compositor(ev);
        self.send(&reqs);
        self.track_repeat();
    }

    /// 按键进来：翻译层先出面，配置层的翻页/选词重映射再做，状态机做决定，请求写回协议。
    fn on_key(&mut self, time: u32, raw: u32, pressed: bool) {
        self.clock.observe(time);
        let Some(keyboard) = &mut self.keyboard else {
            // 没 keymap 就翻译不出来。grab 已经放开（见 `load_keymap`），正常路径走不到这里。
            return;
        };
        let input: KeyInput = keyboard.apply_key(raw, pressed, time);
        let input = self.remap_configured(input);
        let reqs = self.machine.on_key(input);
        if ime_config::perf_stats_enabled() {
            eprintln!(
                "key {:?} pressed={} raw={} reqs={} preedit={:?}",
                input.key,
                input.pressed,
                input.raw,
                reqs.len(),
                self.machine.preedit()
            );
        }
        self.send(&reqs);
        self.track_repeat();
    }

    /// 把配置里的翻页/选词键翻译成引擎认识的语义键。
    ///
    /// 只在组合中生效：没在打字时 `-`/`,` 必须原样进应用。
    fn remap_configured(&self, mut input: KeyInput) -> KeyInput {
        let Some(key) = input.key else {
            return input;
        };
        if input.mods.has_action_modifier() || self.machine.preedit().is_empty() {
            return input;
        }
        let Some(action) = self.config.keys.action(key, true) else {
            return input;
        };
        input.key = Some(match action {
            Action::NextPage => Key::PageDown,
            Action::PrevPage => Key::PageUp,
            Action::Select(2) => Key::Digit(2),
            Action::Select(3) => Key::Digit(3),
            Action::Select(_) => return input,
        });
        input
    }

    // ---- 鼠标：指针事件只做"命中 + 合成按键"，绝不碰键盘焦点 ----

    fn pointer_motion(&mut self, x: f64, y: f64) {
        self.pointer_pos = (x, y);
        let Some(layout) = &self.last_layout else {
            return;
        };
        #[allow(clippy::cast_possible_truncation)]
        let (px, py) = ((x as f32) * self.scale, (y as f32) * self.scale);
        let hovered = match layout.hit(px, py) {
            Some(Hit::Candidate(i)) => Some(i),
            _ => None,
        };
        if hovered != self.hovered {
            if ime_config::perf_stats_enabled() {
                eprintln!("hover {hovered:?}");
            }
            self.hovered = hovered;
            self.dirty = true;
        }
    }

    fn pointer_leave(&mut self) {
        if self.hovered.take().is_some() {
            self.dirty = true;
        }
    }

    fn pointer_click(&mut self) {
        let Some(layout) = &self.last_layout else {
            return;
        };
        #[allow(clippy::cast_possible_truncation)]
        let (px, py) = (
            (self.pointer_pos.0 as f32) * self.scale,
            (self.pointer_pos.1 as f32) * self.scale,
        );
        let hit = layout.hit(px, py);
        if ime_config::perf_stats_enabled() {
            eprintln!("click {hit:?}");
        }
        self.pointer_leave();
        match hit {
            Some(Hit::Candidate(i)) => {
                if let Ok(digit) = u8::try_from(i + 1) {
                    if digit <= 9 {
                        self.synthetic_key(Key::Digit(digit), true);
                    }
                }
            }
            Some(Hit::PrevPage) => self.synthetic_key(Key::PageUp, true),
            Some(Hit::NextPage) => self.synthetic_key(Key::PageDown, true),
            Some(Hit::Language) => self.toggle_mode_by_shift(),
            Some(Hit::Keyboard) => self.keyboard_hook(),
            Some(Hit::Settings) => self.settings_hook(),
            None => {}
        }
    }

    fn pointer_wheel(&mut self, value: f64) {
        if ime_config::perf_stats_enabled() {
            eprintln!("wheel {value}");
        }
        if value == 0.0 {
            return;
        }
        let key = if value > 0.0 {
            Key::PageDown
        } else {
            Key::PageUp
        };
        self.synthetic_key(key, true);
    }

    /// 不经过物理键盘的一次按键（鼠标点选、滚轮翻页）。
    fn synthetic_key(&mut self, key: Key, pressed: bool) {
        let input = KeyInput {
            time: self.clock.now_ms(),
            // raw=0 只在引擎不消费时才可能被转发；鼠标路径发出的键在组合中必定被消费。
            raw: 0,
            pressed,
            key: Some(key),
            mods: Modifiers::NONE,
        };
        let reqs = self.machine.on_key(input);
        self.send(&reqs);
    }

    fn toggle_mode_by_shift(&mut self) {
        self.synthetic_key(Key::BareModifier(BareModifier::Shift), true);
        self.synthetic_key(Key::BareModifier(BareModifier::Shift), false);
    }

    fn keyboard_hook(&mut self) {
        let Ok(command) = std::env::var("RUSTIME_KEYBOARD") else {
            eprintln!(
                "软键盘：hook 已触发（完整功能不在本次范围，可设 RUSTIME_KEYBOARD 指向键盘程序）"
            );
            return;
        };
        if let Err(e) = std::process::Command::new(&command).spawn() {
            eprintln!("软键盘起不来（{command}）: {e}");
        }
    }

    fn settings_hook(&mut self) {
        let command = std::env::var("RUSTIME_SETTINGS").unwrap_or_else(|_| "ime-settings".into());
        if let Err(e) = std::process::Command::new(&command).spawn() {
            eprintln!("设置界面起不来（{command}）: {e}");
        }
    }

    /// 状态机说"下一次重复在该时刻"，循环把它变成 poll 超时。
    fn track_repeat(&mut self) {
        self.repeat_at = self.machine.next_repeat_at_ms();
    }

    /// 到点就重放一次按住着的键。
    fn tick(&mut self) {
        self.poll_config();
        if self.animation_active() {
            // 动效需要下一帧：16ms 后醒来重画（空闲时不会走到这里）。
            self.dirty = true;
        }
        let Some(next) = self.repeat_at else {
            return;
        };
        let now = self.clock.now_ms();
        if !due(now, next) {
            return;
        }
        let reqs = self.machine.on_repeat_tick(now);
        self.send(&reqs);
        self.track_repeat();
    }

    /// 配置热重载。引擎相关字段（页容量/模糊音/默认模式/标点）变了就重建引擎，
    /// 并把仍在应用侧的 preedit 清掉；主题类字段只换渲染层。
    pub fn poll_config(&mut self) {
        if let Some(result) = self.watcher.poll() {
            match result {
                Ok(loaded) => self.apply_config(loaded),
                Err(e) => eprintln!("配置重载失败，继续用上一份: {e}"),
            }
        }
        let system_dark = self.scheme.prefers_dark();
        if system_dark != self.last_system_dark {
            self.last_system_dark = system_dark;
            if self
                .config
                .theme
                .ui
                .color_scheme
                .trim()
                .eq_ignore_ascii_case("auto")
            {
                eprintln!(
                    "系统配色变为 {}，切换主题",
                    if system_dark == Some(true) {
                        "深色"
                    } else {
                        "浅色"
                    }
                );
                self.refresh_theme();
            }
        }
    }

    fn apply_config(&mut self, loaded: Loaded) {
        let old = core::mem::replace(&mut self.config, loaded.config);
        ime_config::set_perf_stats(
            self.config.advanced.perf_stats || ime_config::perf_stats_from_env(),
        );
        ime_config::set_log_level(self.config.advanced.log_level);
        let engine_changed = old.engine_settings_differ(&self.config);
        if engine_changed {
            // 默认模式是"启动默认"：热重载时保持用户当前的中/英状态，不把他踢回中文。
            let start_english = self.machine.mode() == ime_core::InputMode::English;
            let fuzzy = make_fuzzy_table(&self.config);
            self.fuzzy_table = fuzzy;
            let engine = self.dicts.engine(&self.config, start_english, fuzzy);
            let reqs = self.machine.replace_engine(engine);
            self.send(&reqs);
            self.dirty = true;
            eprintln!(
                "配置: 引擎已按新设置重建（每页 {} 条、模糊音{}、标点{}、默认{}）",
                self.config.page_size(),
                if self.config.fuzzy.any_enabled() {
                    "开"
                } else {
                    "关"
                },
                if self.config.halfwidth_punctuation() {
                    "半角"
                } else {
                    "全角"
                },
                if self.config.start_english() {
                    "英文"
                } else {
                    "中文"
                }
            );
        }
        for warning in &loaded.warnings {
            eprintln!("配置: {warning}");
        }
        if ime_config::log_enabled(ime_config::LogLevel::Info) {
            eprintln!("配置已重载: {}", loaded.source.describe());
        }
        self.refresh_theme();
    }

    fn refresh_theme(&mut self) {
        let theme = self.config.resolve_theme(self.last_system_dark);
        if theme != self.theme {
            if ime_config::perf_stats_enabled() {
                eprintln!("主题切换: {} → {}", self.theme.name, theme.name);
            }
            self.base_max_w = theme.geometry.max_w;
            self.theme = theme;
            self.renderer
                .reconfigure(&self.theme, self.icons_dir.as_deref());
            // 换主题会清缓存；在热重载路径上付掉冷启动，下一次按键直接用热的。
            self.renderer.prewarm(&self.theme, self.scale);
            self.last_frame = None;
        }
        if !self.motion_on() {
            self.appear_start = None;
            self.highlight_from = None;
            self.highlight_start = None;
            self.fade_out = None;
        }
        self.apply_output_geometry();
        self.dirty = true;
    }

    /// 根据候选窗当前所在输出重算缩放与 80% 屏宽上限。
    fn apply_output_geometry(&mut self) {
        let Some(current) = self.surface_output.as_ref() else {
            self.theme.geometry.max_w = self.base_max_w;
            return;
        };
        let Some(info) = self.outputs.iter().find(|i| &i.output == current).cloned() else {
            return;
        };
        #[allow(clippy::cast_precision_loss)]
        let output_scale = info.scale.max(1) as f32;
        let effective = match self.last_fractional {
            Some(f) if self.viewport.is_some() => f,
            Some(f) => f.round().max(1.0),
            None => output_scale,
        }
        .clamp(1.0, 4.0);
        let mut changed = false;
        if (effective - self.scale).abs() > 0.001 {
            self.scale = effective;
            self.renderer.prewarm(&self.theme, self.scale);
            changed = true;
        }
        let capped = screen_capped_max_w(
            self.base_max_w,
            self.theme.geometry.min_w,
            info.width,
            self.scale,
        );
        if (capped - self.theme.geometry.max_w).abs() > 0.5 {
            self.theme.geometry.max_w = capped;
            changed = true;
        }
        if changed {
            self.last_frame = None;
            self.dirty = true;
            if ime_config::perf_stats_enabled() {
                eprintln!(
                    "输出几何: {}×{} @{}× → scale {:.3}, max_w {:.0}",
                    info.width, info.height, info.scale, self.scale, self.theme.geometry.max_w
                );
            }
        }
    }

    /// 循环该睡多久：有动效/重复待办就等到下一帧，否则每秒醒一次检查配置/系统配色。
    fn poll_timeout(&self) -> Option<Duration> {
        const CONFIG_TICK: Duration = Duration::from_secs(1);
        const ANIM_TICK: Duration = Duration::from_millis(16);
        let base = if self.animation_active() {
            ANIM_TICK
        } else {
            CONFIG_TICK
        };
        match self.repeat_at {
            Some(next) => Some(self.clock.wait_for(next).min(base)),
            None => Some(base),
        }
    }

    /// 收 `keymap` 事件：fd 读成文本给翻译层，同一份 fd 留着给 virtual keyboard 复述。
    fn load_keymap(&mut self, fd: OwnedFd, size: u32) {
        let mut file = File::from(fd);
        let mut buf = Vec::new();
        let parsed = file.read_to_end(&mut buf).and_then(|_| {
            String::from_utf8(buf)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
                .and_then(|text| match Keyboard::from_keymap_string(&text) {
                    Ok(kb) => Ok(kb),
                    Err(e) => Err(io::Error::new(io::ErrorKind::InvalidData, e)),
                })
        });
        match parsed {
            Ok(keyboard) => {
                self.keyboard = Some(keyboard);
                self.keymap_file = Some((file, size));
            }
            Err(_) => {
                // 翻译不了键码就**绝不**握着 grab：放开，让合成器照常处理键盘。
                // 这是 §9 的 R3，也是"绝不吞键"在前端这一侧唯一的落地方式。
                self.release_grab();
            }
        }
    }

    /// 主动放开键盘抓取：合成器恢复对键盘的正常处理（不吞键的兜底出口）。
    fn release_grab(&mut self) {
        if let Some(grab) = self.grab.take() {
            grab.release();
        }
        self.keyboard = None;
    }

    /// global 出现时认领我们认的那几个。
    fn on_global(&mut self, name: u32, interface: &str, version: u32, qh: &QueueHandle<Self>) {
        // registry.bind 直接按合成器报的版本绑；版本对不上由协议错误处理，
        // 我们不在这里自作聪明降版本（降了反而可能绑到一个不支持所需请求的旧接口）。
        let registry = &self.registry;
        match interface {
            "wl_seat" => {
                if self.seat.is_none() {
                    self.seat = Some(registry.bind::<WlSeat, (), _>(name, version, qh, ()));
                }
            }
            "wl_compositor" => {
                self.compositor = Some(registry.bind::<WlCompositor, (), _>(name, version, qh, ()));
            }
            "wl_shm" => {
                self.shm = Some(registry.bind::<WlShm, (), _>(name, version, qh, ()));
            }
            "wp_viewporter" => {
                self.viewporter =
                    Some(registry.bind::<WpViewporter, (), _>(name, version.min(1), qh, ()));
            }
            "wp_fractional_scale_manager_v1" => {
                self.fractional_manager = Some(registry.bind::<WpFractionalScaleManagerV1, (), _>(
                    name,
                    version.min(1),
                    qh,
                    (),
                ));
            }
            "wl_output" => {
                let output = registry.bind::<WlOutput, (), _>(name, version.min(4), qh, ());
                if !self.outputs.iter().any(|o| o.output == output) {
                    self.outputs.push(OutputInfo {
                        output,
                        scale: 1,
                        width: 0,
                        height: 0,
                    });
                }
            }
            "zwp_input_method_manager_v2" => {
                self.manager =
                    Some(registry.bind::<ZwpInputMethodManagerV2, (), _>(name, version, qh, ()));
            }
            "zwp_virtual_keyboard_manager_v1" => {
                self.vkbd_manager = Some(registry.bind::<ZwpVirtualKeyboardManagerV1, (), _>(
                    name,
                    version,
                    qh,
                    (),
                ));
            }
            _ => {}
        }
    }
}

/// `virtual-keyboard` 要求"发 `key` 之前必须先发过 `keymap`"（XML 原话）。
/// 绑定建好时 keymap 通常已经在了，所以这里补发一次；没有 keymap 就干脆别建 vkbd。
fn push_keymap_to_virtual_keyboard(data: &mut Frontend) {
    let (Some(vkbd), Some((file, size))) = (&data.vkbd, &mut data.keymap_file) else {
        return;
    };
    // 我们为了自己解析已经把文件读到末尾，而合成器侧多半是 lseek+read 或 mmap：
    // 倒回去再发，拿到的才是完整文本。
    if file.rewind().is_ok() {
        vkbd.keymap(KeymapFormat::XkbV1, file.as_fd(), *size);
    }
}

/// 枚举型事件参数取原始值：`Unknown` 分支要留原值，不能塌成 0。
fn enum_raw<T: Into<u32>>(w: WEnum<T>) -> u32 {
    match w {
        WEnum::Value(v) => v.into(),
        WEnum::Unknown(raw) => raw,
    }
}

/// `content_hint` 是 bitfield（生成出来是 bitflags 类型，不是 enum）。
fn hint_raw(w: WEnum<ContentHint>) -> u32 {
    match w {
        WEnum::Value(v) => v.bits(),
        WEnum::Unknown(raw) => raw,
    }
}

impl Dispatch<WlRegistry, ()> for Frontend {
    fn event(
        state: &mut Self,
        _proxy: &WlRegistry,
        event: <WlRegistry as Proxy>::Event,
        _data: &(),
        _conn: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::Global {
                name,
                interface,
                version,
            } => state.on_global(name, &interface, version, qh),
            // global 撤除（拔设备/合成器退出）交给 S5 的重连逻辑统一处理：
            // 在这里做半吊子的"局部失效"反而更容易留下一个握着的 grab。
            wl_registry::Event::GlobalRemove { .. } => {}
            _ => {}
        }
    }
}

impl Dispatch<ZwpInputMethodV2, ()> for Frontend {
    fn event(
        state: &mut Self,
        _proxy: &ZwpInputMethodV2,
        event: <ZwpInputMethodV2 as Proxy>::Event,
        _data: &(),
        _conn: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        use zwp_input_method_v2::Event as E;
        match event {
            E::Activate => {
                state.feed(CompositorEvent::Activate);
                // 激活时才建 popup（协议要求 surface 还没被赋予角色；重复建会被合成器报错）。
                if state.popup.is_none() {
                    state.ensure_popup(qh);
                }
            }
            E::Deactivate => {
                if ime_config::perf_stats_enabled() {
                    eprintln!("compositor deactivate");
                }
                state.feed(CompositorEvent::Deactivate);
            }
            E::Done => state.feed(CompositorEvent::Done),
            E::Unavailable => state.feed(CompositorEvent::Unavailable),
            E::SurroundingText {
                text,
                cursor,
                anchor,
            } => state.feed(CompositorEvent::SurroundingText {
                text,
                cursor,
                anchor,
            }),
            E::TextChangeCause { cause } => state.feed(CompositorEvent::TextChangeCause {
                cause: enum_raw(cause),
            }),
            E::ContentType { hint, purpose } => state.feed(CompositorEvent::ContentType {
                hint: hint_raw(hint),
                purpose: enum_raw(purpose),
            }),
        }
    }
}

impl Dispatch<ZwpInputMethodKeyboardGrabV2, ()> for Frontend {
    fn event(
        state: &mut Self,
        _proxy: &ZwpInputMethodKeyboardGrabV2,
        event: <ZwpInputMethodKeyboardGrabV2 as Proxy>::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        use zwp_input_method_keyboard_grab_v2::Event as E;
        match event {
            E::Keymap { fd, size, .. } => {
                state.load_keymap(fd, size);
                push_keymap_to_virtual_keyboard(state);
            }
            E::Key {
                time,
                key,
                state: key_state,
                ..
            } => {
                // `Repeated` 也算按下：Grab 之后重复由我们自己按 `repeat_info` 定时，
                // 合成器若仍发来重复（各家行为不一，S6 真机上验），走的是同一条翻译路径。
                let pressed = matches!(
                    key_state,
                    WEnum::Value(KeyState::Pressed) | WEnum::Value(KeyState::Repeated)
                );
                state.on_key(time, key, pressed);
            }
            E::Modifiers {
                mods_depressed,
                mods_latched,
                mods_locked,
                group,
                ..
            } => {
                if let Some(vkbd) = &state.vkbd {
                    vkbd.modifiers(mods_depressed, mods_latched, mods_locked, group);
                }
            }
            E::RepeatInfo { rate, delay } => {
                state.machine.on_repeat_info(rate, delay);
                state.track_repeat();
            }
        }
    }
}

impl Dispatch<ZwpInputPopupSurfaceV2, ()> for Frontend {
    fn event(
        state: &mut Self,
        _proxy: &ZwpInputPopupSurfaceV2,
        event: <ZwpInputPopupSurfaceV2 as Proxy>::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        use zwp_input_popup_surface_v2::Event as E;
        match event {
            E::TextInputRectangle {
                x,
                y,
                width,
                height,
            } => {
                let rect = (x, y, width, height);
                if state.popup_rect != rect {
                    state.popup_rect = rect;
                    if ime_config::perf_stats_enabled() {
                        eprintln!("popup_rect: {x} {y} {width} {height}");
                    }
                }
            }
        }
    }
}

/// 剩下这几个接口我们只发请求、不收事件，但 `bind`/`create_*` 要求它们有 `Dispatch`。
macro_rules! ignore_events {
    ($($proxy:path),* $(,)?) => {
        $(
            impl Dispatch<$proxy, ()> for Frontend {
                fn event(
                    _state: &mut Self,
                    _proxy: &$proxy,
                    _event: <$proxy as Proxy>::Event,
                    _data: &(),
                    _conn: &Connection,
                    _qh: &QueueHandle<Self>,
                ) {}
            }
        )*
    };
}

use wayland_client::protocol::wl_shm_pool::WlShmPool;

ignore_events!(
    WlShmPool,
    WlCompositor,
    ZwpInputMethodManagerV2,
    ZwpVirtualKeyboardManagerV1,
    ZwpVirtualKeyboardV1,
    WpViewporter,
    WpViewport,
    WpFractionalScaleManagerV1
);

impl Dispatch<WlOutput, ()> for Frontend {
    fn event(
        state: &mut Self,
        output: &WlOutput,
        event: <WlOutput as Proxy>::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        match event {
            wl_output::Event::Mode {
                flags: WEnum::Value(flags),
                width,
                height,
                ..
            } if flags.contains(wl_output::Mode::Current) => {
                if let Some(info) = state.outputs.iter_mut().find(|i| &i.output == output) {
                    info.width = width;
                    info.height = height;
                }
                if state.surface_output.as_ref() == Some(output) {
                    state.apply_output_geometry();
                }
            }
            wl_output::Event::Scale { factor } => {
                if let Some(info) = state.outputs.iter_mut().find(|i| &i.output == output) {
                    info.scale = factor.max(1);
                }
                if state.surface_output.as_ref() == Some(output) {
                    state.apply_output_geometry();
                }
            }
            wl_output::Event::Done if state.surface_output.as_ref() == Some(output) => {
                state.apply_output_geometry();
            }
            _ => {}
        }
    }
}

impl Dispatch<WlSurface, ()> for Frontend {
    fn event(
        state: &mut Self,
        _surface: &WlSurface,
        event: <WlSurface as Proxy>::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        match event {
            wayland_client::protocol::wl_surface::Event::Enter { output, .. } => {
                state.surface_output = Some(output);
                if ime_config::perf_stats_enabled() {
                    eprintln!("候选窗进入输出");
                }
                state.apply_output_geometry();
            }
            wayland_client::protocol::wl_surface::Event::Leave { output, .. }
                if state.surface_output.as_ref() == Some(&output) =>
            {
                state.surface_output = None;
                if ime_config::perf_stats_enabled() {
                    eprintln!("候选窗离开输出");
                }
                state.apply_output_geometry();
            }
            _ => {}
        }
    }
}

impl Dispatch<WlSeat, ()> for Frontend {
    fn event(
        state: &mut Self,
        seat: &WlSeat,
        event: <WlSeat as Proxy>::Event,
        _data: &(),
        _conn: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(caps),
        } = event
        {
            if caps.contains(wl_seat::Capability::Pointer) {
                if state.pointer.is_none() {
                    state.pointer = Some(seat.get_pointer(qh, ()));
                    if ime_config::perf_stats_enabled() {
                        eprintln!("指针能力: 有");
                    }
                }
            } else {
                if state.pointer.take().is_some() && ime_config::perf_stats_enabled() {
                    eprintln!("指针能力: 无");
                }
                state.pointer = None;
            }
        }
    }
}

impl Dispatch<WlPointer, ()> for Frontend {
    fn event(
        state: &mut Self,
        _pointer: &WlPointer,
        event: <WlPointer as Proxy>::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        use wayland_client::protocol::wl_pointer::{Axis, ButtonState, Event as P};
        match event {
            P::Enter {
                surface,
                surface_x,
                surface_y,
                ..
            } => {
                if state.surface.as_ref() == Some(&surface) {
                    state.pointer_motion(surface_x, surface_y);
                }
            }
            P::Leave { .. } => state.pointer_leave(),
            P::Motion {
                surface_x,
                surface_y,
                ..
            } => state.pointer_motion(surface_x, surface_y),
            P::Button {
                button: 0x110,
                state: WEnum::Value(ButtonState::Pressed),
                ..
            } => state.pointer_click(),
            P::Axis {
                axis: WEnum::Value(Axis::VerticalScroll),
                value,
                ..
            } => state.pointer_wheel(value),
            _ => {}
        }
    }
}

impl Dispatch<WpFractionalScaleV1, ()> for Frontend {
    fn event(
        state: &mut Self,
        _proxy: &WpFractionalScaleV1,
        event: <WpFractionalScaleV1 as Proxy>::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = event {
            #[allow(clippy::cast_precision_loss)]
            let suggested = scale as f32 / 120.0;
            state.last_fractional = Some(suggested);
            state.apply_output_geometry();
            eprintln!(
                "分数缩放: 合成器建议 {:.3}×，按 {:.3}× 渲染{}",
                suggested,
                state.scale,
                if state.viewport.is_some() {
                    ""
                } else {
                    "（无 wp_viewporter，已取整）"
                }
            );
        }
    }
}

impl Frontend {
    /// 用 `wl_compositor` 造 surface 并包成 input popup（候选窗的落点）。
    fn ensure_popup(&mut self, qh: &QueueHandle<Self>) {
        let (Some(compositor), Some(im)) = (self.compositor.clone(), self.im.clone()) else {
            return;
        };
        let surface = compositor.create_surface(qh, ());
        self.popup = Some(im.get_input_popup_surface(&surface, qh, ()));
        // 分数缩放：viewport 负责"物理像素缓冲 → 逻辑尺寸"，fractional-scale 负责"逻辑 → 建议倍率"。
        // 两个都缺就按 1× 画（合成器会自己缩放，可能糊，但不会错位）。
        if let Some(viewporter) = &self.viewporter {
            self.viewport = Some(viewporter.get_viewport(&surface, qh, ()));
        }
        if let Some(manager) = &self.fractional_manager {
            self.fractional = Some(manager.get_fractional_scale(&surface, qh, ()));
        }
        self.surface = Some(surface);
    }

    /// 标记需要重绘。真正的绘制在[`Self::paint`] 里做，由事件循环在批末调一次。
    pub fn request_paint(&mut self) {
        self.dirty = true;
    }

    /// 如果这一轮有变化就画一帧。
    ///
    /// 一个事件循环轮次里可能连着处理好几个按键/协议事件，这里只画**最新状态**一次：
    /// 过期帧从结构上就被丢弃了（Spec 阶段 9 §3.3）。
    pub fn paint(&mut self) {
        if !self.dirty {
            return;
        }
        self.dirty = false;
        self.render_frame();
    }

    /// 上一帧的绘制耗时（微秒）：日志与基准都读它。
    #[must_use = "查询结果需要被使用"]
    pub fn last_frame_us(&self) -> u64 {
        self.last_frame_us
    }

    /// 重画候选窗：状态机 → `ime_ui` 布局/绘制 → `wl_shm` → `attach`/`damage`/`commit`。
    ///
    /// 没有 popup / 没有 shm / 没有 surface 时直接返回：候选窗画不出来不影响打字
    /// （preedit 走的是 text-input 那条路），所以这里绝不 panic 也不退出。
    fn render_frame(&mut self) {
        let qh = self.qh.clone();
        // popup 用 "attach(None) + commit" 收起/展开同一个 surface，**不销毁**对象：
        // 销毁之后要等下一次 `activate` 才会重建，而用户连续打字期间不会再来 activate。
        if self.popup.is_none() {
            self.ensure_popup(&qh);
        }
        let (Some(_popup), Some(shm), Some(surface)) =
            (self.popup.clone(), self.shm.clone(), self.surface.clone())
        else {
            return;
        };

        let page = self.machine.candidates();
        let preedit = self.machine.preedit().to_owned();
        let committed = if self.config.theme.ui.show_committed {
            self.machine.committed().to_owned()
        } else {
            String::new()
        };
        if self.hovered.is_some_and(|i| i >= usize::from(page.len)) {
            self.hovered = None;
        }
        // 空组合时收起（unmap），但对象留着，下一次有内容时直接再 attach 上来。
        // 动效开着就先淡出（≤100ms）：把最后一张完整帧按 alpha 递减再贴几帧。
        if preedit.is_empty() && page.len == 0 {
            if self.fade_out.is_some() {
                self.paint_fade_frame(&surface, &shm, &qh);
                return;
            }
            if self.popup_visible {
                if self.motion_on() {
                    if let Some(base) = self.last_frame.take() {
                        self.fade_out = Some((base, Instant::now()));
                        self.paint_fade_frame(&surface, &shm, &qh);
                        return;
                    }
                }
                self.unmap_popup(&surface);
            }
            return;
        }
        // 新内容进来了：取消未完成的淡出（否则旧帧会盖住新候选）。
        self.fade_out = None;

        let started = Instant::now();
        let current_selected = (page.len > 0)
            .then(|| usize::try_from(page.selected).unwrap_or(0))
            .filter(|i| *i < usize::from(page.len));
        let previous_layout = self.last_layout.clone();
        let now = Instant::now();

        // 高亮滑移：只在同一页内、选中项真的变了时启动；翻页/换页不播。
        if !self.motion_on() {
            self.highlight_from = None;
            self.highlight_start = None;
        } else if self.last_page == Some(page.page_index) && self.last_selected != current_selected
        {
            if let (Some(prev), Some(layout)) = (self.last_selected, previous_layout.as_ref()) {
                if let Some(item) = layout.item(prev) {
                    self.highlight_from = Some(item.rect);
                    self.highlight_start = Some(now);
                }
            }
        }
        if current_selected.is_none() {
            self.highlight_from = None;
            self.highlight_start = None;
        }
        let highlight_t = self.highlight_progress(now);

        // 出现淡入：只在"从不可见变为可见"时启动一次；输入过程中更新内容不重播。
        if self.appear_start.is_none() && !self.popup_visible && self.motion_on() {
            self.appear_start = Some(now);
        }
        let opacity = self.appear_opacity(now);

        let snap = ime_ui::Snapshot {
            preedit: &preedit,
            committed: &committed,
            caret_bytes: preedit.len(),
            mode: self.machine.mode(),
            page,
            show_comment: self.config.theme.ui.show_comment,
            hovered: self.hovered,
        };
        let layout = self.renderer.layout(&snap, &self.theme, self.scale);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let (w, h) = (
            layout.width.ceil().max(1.0) as u32,
            layout.height.ceil().max(1.0) as u32,
        );
        let needs_new = self
            .canvas
            .as_ref()
            .is_none_or(|c| !c.fits(w, h) || !surface.is_alive());
        if needs_new {
            self.canvas = None;
            self.last_frame = None;
            match ShmCanvas::new(&shm, &qh, w, h) {
                Ok(canvas) => self.canvas = Some(canvas),
                Err(e) => {
                    eprintln!("共享内存建不出来，候选窗这次不画: {e}");
                    return;
                }
            }
        }
        let Some(mut pix) = tiny_skia::Pixmap::new(w, h) else {
            return;
        };
        // 物理缓冲区按 scale 画；viewport 把它缩回逻辑尺寸（buffer_scale 必须保持 1）。
        if let Some(viewport) = &self.viewport {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let logical = (
                (layout.width / self.scale).round().max(1.0) as i32,
                (layout.height / self.scale).round().max(1.0) as i32,
            );
            viewport.set_destination(logical.0, logical.1);
            surface.set_buffer_scale(1);
        } else {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let integer = self.scale.round().max(1.0) as i32;
            surface.set_buffer_scale(integer);
        }
        let motion = ime_ui::render::MotionFrame {
            opacity,
            highlight_from: self.highlight_from,
            highlight_t,
        };
        self.renderer
            .draw_with_motion(&snap, &self.theme, &layout, &mut pix, motion);
        let damage = match row_damage(self.last_frame.as_ref(), &pix) {
            Some(d) => d,
            None => {
                // 内容没变就不提交：这是"不闪"的落点。
                self.last_frame_us = 0;
                self.last_layout = Some(layout);
                self.last_selected = current_selected;
                self.last_page = Some(page.page_index);
                return;
            }
        };
        let painted = self
            .canvas
            .as_mut()
            .is_some_and(|c| c.paint(&surface, &pix, damage));
        if painted {
            self.last_frame = Some(pix);
            self.popup_visible = true;
            self.last_layout = Some(layout);
            self.last_selected = current_selected;
            self.last_page = Some(page.page_index);
        }
        self.last_frame_us = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX);
        self.note_frame_cost();
        if ime_config::perf_stats_enabled() {
            eprintln!(
                "frame {}×{} {}µs damage={}x{} opacity={:.2}",
                w, h, self.last_frame_us, damage.w, damage.h, opacity
            );
        }
        if self.animation_active() {
            self.dirty = true;
        }
    }

    fn motion_on(&self) -> bool {
        self.theme.motion.animations && !self.motion_disabled
    }

    fn highlight_progress(&mut self, now: Instant) -> f32 {
        let Some(start) = self.highlight_start else {
            return 1.0;
        };
        let ms = u64::from(self.theme.motion.highlight_ms.min(120));
        if ms == 0 {
            self.highlight_from = None;
            self.highlight_start = None;
            return 1.0;
        }
        let t = now.duration_since(start).as_secs_f32() / (ms as f32 / 1000.0);
        if t >= 1.0 {
            self.highlight_from = None;
            self.highlight_start = None;
            1.0
        } else {
            let inv = 1.0 - t;
            1.0 - inv * inv * inv
        }
    }

    fn appear_opacity(&mut self, now: Instant) -> f32 {
        let Some(start) = self.appear_start else {
            return 1.0;
        };
        let ms = u64::from(self.theme.motion.appear_ms.min(100));
        if ms == 0 {
            self.appear_start = None;
            return 1.0;
        }
        let t = now.duration_since(start).as_secs_f32() / (ms as f32 / 1000.0);
        if t >= 1.0 {
            self.appear_start = None;
            1.0
        } else {
            t
        }
    }

    fn animation_active(&self) -> bool {
        self.fade_out.is_some() || self.appear_start.is_some() || self.highlight_start.is_some()
    }

    fn note_frame_cost(&mut self) {
        if !self.motion_on() {
            return;
        }
        if self.last_frame_us > 16_000 {
            self.slow_frames = self.slow_frames.saturating_add(1);
            if self.slow_frames >= 3 {
                self.motion_disabled = true;
                self.appear_start = None;
                self.highlight_from = None;
                self.highlight_start = None;
                eprintln!("连续 3 帧超过 16ms，已自动关闭候选窗动效");
            }
        } else {
            self.slow_frames = 0;
        }
    }

    fn unmap_popup(&mut self, surface: &WlSurface) {
        if ime_config::perf_stats_enabled() {
            eprintln!("popup unmap");
        }
        surface.attach(None, 0, 0);
        surface.commit();
        self.popup_visible = false;
        self.last_frame = None;
        self.fade_out = None;
        self.appear_start = None;
        self.highlight_from = None;
        self.highlight_start = None;
        self.last_selected = None;
        self.last_layout = None;
    }

    /// 淡出帧：贴一张按时间衰减的最后画面；结束时才 unmap。
    fn paint_fade_frame(&mut self, surface: &WlSurface, shm: &WlShm, qh: &QueueHandle<Self>) {
        let Some((base, started)) = &self.fade_out else {
            return;
        };
        let ms = u64::from(self.theme.motion.appear_ms.min(100));
        let t = if ms == 0 {
            1.0
        } else {
            started.elapsed().as_secs_f32() / (ms as f32 / 1000.0)
        };
        if t >= 1.0 {
            self.unmap_popup(surface);
            return;
        }
        let (w, h) = (base.width(), base.height());
        let needs_new = self
            .canvas
            .as_ref()
            .is_none_or(|c| !c.fits(w, h) || !surface.is_alive());
        if needs_new {
            self.canvas = None;
            match ShmCanvas::new(shm, qh, w, h) {
                Ok(canvas) => self.canvas = Some(canvas),
                Err(_) => {
                    self.unmap_popup(surface);
                    return;
                }
            }
        }
        let mut faded = base.clone();
        ime_ui::render::apply_alpha(&mut faded, 1.0 - t);
        if let Some(canvas) = self.canvas.as_mut() {
            if canvas.paint(surface, &faded, crate::shm::Damage::whole(w, h)) {
                self.popup_visible = true;
            }
        }
        self.last_frame = None;
        self.dirty = true;
    }
}

/// `wl_shm` 的 `format` 事件：本画布只用 `argb8888`，别的格式忽略即可
/// （合成器必然支持它 —— `wl_shm` 规范里 `argb8888` 是唯一必须支持的格式）。
impl Dispatch<WlShm, ()> for Frontend {
    fn event(
        _state: &mut Self,
        _proxy: &WlShm,
        _event: <WlShm as Proxy>::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

/// `wl_buffer.release`：合成器用完这一格了，标回可写。
/// udata 就是建缓冲时传进去的格号。
impl Dispatch<WlBuffer, u32> for Frontend {
    fn event(
        state: &mut Self,
        _proxy: &WlBuffer,
        event: <WlBuffer as Proxy>::Event,
        data: &u32,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        if matches!(event, wayland_client::protocol::wl_buffer::Event::Release) {
            state.on_buffer_release(*data);
        }
    }
}

/// 词库与前缀集合：`'static` 是刻意的，**整个进程只 `open` 一次**。
///
/// `EventLoop<'static, Data>` 要求状态是 `'static`，所以这里 `Box::leak` 一份映射。
/// 重连**不能**再走一遍 `open`：那会每重连一次就多漏一份 38 MB 量级的 mmap，
/// 所以 `Dicts` 由 `main` 拿着，`run` 每次拿 `&Dicts` 现建引擎。
#[derive(Clone, Copy)]
pub struct Dicts {
    dict: &'static Dict,
    prefixes: &'static KeyPrefixes,
}

impl Dicts {
    /// 打开词库并建好前缀集合（只在进程启动时调用一次）。
    pub fn open(dict_path: &Path) -> Result<Self, StartError> {
        let dict = Dict::open(dict_path).map_err(|e| StartError::Dict(e.to_string()))?;
        let prefixes = KeyPrefixes::from_dict(&dict)
            .ok_or_else(|| StartError::Dict("前缀集合建不出来（词库结构不对）".to_string()))?;
        Ok(Self {
            dict: Box::leak(Box::new(dict)),
            prefixes: Box::leak(Box::new(prefixes)),
        })
    }

    /// 每次连接（或配置改变）新建一个引擎：断线重连之后不该带着上一轮没打完的组合串。
    ///
    /// `start_english` 由调用方给：启动时取配置，热重载时取**当前模式**，
    /// 避免改个模糊音开关就把正在用英文的人踢回中文。
    #[must_use = "查询结果需要被使用"]
    pub fn engine(
        &self,
        config: &Config,
        start_english: bool,
        fuzzy: Option<&'static FuzzyTable>,
    ) -> Engine {
        let cfg = ime_core::engine_impl::EngineConfig {
            page_size: config.page_size(),
            punctuation_commits_candidate: config.theme.ui.punctuation_commits_candidate,
            start_english,
            halfwidth_punctuation: config.halfwidth_punctuation(),
            ..ime_core::engine_impl::EngineConfig::default()
        };
        let mut engine = PinyinEngine::with_config(self.dict, self.prefixes, cfg);
        // 产品默认档（决策 D24）：简拼开着，与 `ime-cli` 那行一致。
        engine.attach_initials(true);
        engine.attach_fuzzy(fuzzy);
        engine
    }
}

/// 按配置展开一张模糊音表。
///
/// 表面向 `'static` 引擎借用，而配置热重载时旧表仍可能被上一轮引擎引用（旧引擎在
/// `replace_engine` 里被立刻 drop，但类型层面没有更短的生存期可用）。这里 `leak`
/// 一张只读小表（约 10 KB）并在配置变化时重建：设置改动是低频人工动作，
/// 比把 `FuzzyTable` 改成 `Arc` 再改核心的生命周期简单得多。全关时不建表。
fn make_fuzzy_table(config: &Config) -> Option<&'static FuzzyTable> {
    if !config.fuzzy.any_enabled() {
        return None;
    }
    let table = FuzzyTable::new_with_toggles(&config.fuzzy_config(), config.fuzzy_toggles());
    Some(Box::leak(Box::new(table)))
}

/// 这条错误值不值得重连。
///
/// 分界是"**再试一次会不会变成不一样**"：
/// * 连上过之后断掉（`Backend`/`Dispatch`/`Loop`/`Io`）⇒ 试；
/// * **等不到 keymap**（`NoKeymap`）⇒ 也试。实测嵌套 sway 的键盘是晚到的
///   （宿主窗口被聚焦、或有客户端建虚拟键盘时 seat 上才出现键盘），
///   键盘热插本来就是常态，直接退出等于"输入法比合成器起得早就永远起不来"；
/// * 会话不支持这个协议（`NoInputMethodManager`/`NoSeat`）、词库坏了 ⇒ 不试，
///   重试到明天也不会变成支持，而且会把 §9 的 S4 判据（一句明确报错 + 非 0 退出）
///   淹成一分钟的重连噪声。
#[must_use = "查询结果需要被使用"]
pub fn is_transient(err: &StartError) -> bool {
    matches!(
        err,
        StartError::Backend(_)
            | StartError::Dispatch(_)
            | StartError::Loop(_)
            | StartError::Io(_)
            | StartError::NoKeymap
    )
}

/// 重连退避：返回 `None` 表示放弃。
///
/// 0.5s 起、每次翻倍、封顶 5s；**连续** 12 次失败就退出，而不是变成长驻的僵尸循环 ——
/// 半分钟内合成器都没回来的话，基本是会话真没了，那时候该让 systemd 的 `Restart=`
/// 或者人来决定，不该由一个输入法进程自己无限转。
#[must_use = "查询结果需要被使用"]
pub fn retry_delay(consecutive_failures: u32) -> Option<Duration> {
    const MAX_ATTEMPTS: u32 = 12;
    const STEP_MS: u64 = 500;
    const CAP_MS: u64 = 5_000;
    if consecutive_failures >= MAX_ATTEMPTS {
        return None;
    }
    let shifted = STEP_MS
        .checked_shl(consecutive_failures.min(4))
        .unwrap_or(u64::MAX);
    Some(Duration::from_millis(shifted.min(CAP_MS)))
}

/// 随包图标目录：用户覆盖 → 安装路径 → 开发树。
fn icons_dir() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("RUSTIME_ICONS") {
        let path = PathBuf::from(path);
        if path.is_dir() {
            return Some(path);
        }
    }
    let installed = PathBuf::from("/usr/share/rustime/icons");
    if installed.is_dir() {
        return Some(installed);
    }
    let dev = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/icons"));
    dev.is_dir().then_some(dev)
}

/// 随包中文字体目录：用户覆盖 → 安装路径 → 开发树。
fn cjk_font_dir() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("RUSTIME_CJK_FONTS") {
        let path = PathBuf::from(path);
        if path.is_dir() {
            return Some(path);
        }
    }
    let installed = PathBuf::from("/usr/share/rustime/fonts/cjk");
    if installed.is_dir() {
        return Some(installed);
    }
    if let Some(share) = ime_config::install_share("fonts/cjk") {
        return Some(share);
    }
    let dev = PathBuf::from(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../assets/fonts/cjk"
    ));
    dev.is_dir().then_some(dev)
}

/// 随包拉丁字体目录：用户覆盖 → 安装路径 → 开发树。
fn latin_font_dir() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("RUSTIME_LATIN_FONTS") {
        let path = PathBuf::from(path);
        if path.is_dir() {
            return Some(path);
        }
    }
    let installed = PathBuf::from("/usr/share/rustime/fonts/jetbrains");
    if installed.is_dir() {
        return Some(installed);
    }
    if let Some(share) = ime_config::install_share("fonts/jetbrains") {
        return Some(share);
    }
    let dev = PathBuf::from(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../assets/fonts/JetBrainsMono-2.304/fonts/ttf"
    ));
    dev.is_dir().then_some(dev)
}

/// 起输入法主循环。返回只可能是**退出原因**；正常运行不会返回。
pub fn run(dicts: &Dicts, config: Config, scheme: SystemScheme) -> Result<(), StartError> {
    let conn = Connection::connect_to_env().map_err(StartError::Connect)?;
    let mut el: EventLoop<'static, Frontend> =
        EventLoop::try_new().map_err(|e| StartError::Io(io::Error::other(e.to_string())))?;
    let handle = el.handle();
    let mut queue: EventQueue<Frontend> = conn.new_event_queue();
    let qh = queue.handle();
    let registry = conn.display().get_registry(&qh, ());
    // 主题决定一页显示几条（引擎与界面必须是同一个数，否则数字选词会错位）。
    let fuzzy = make_fuzzy_table(&config);
    let mut data = Frontend::new(registry, *dicts, fuzzy, config, scheme, &qh);

    // 1) 收一轮 global，然后**先判定能不能接管**，再碰键盘。
    queue.roundtrip(&mut data).map_err(dispatch_err)?;
    if data.seat.is_none() {
        return Err(StartError::NoSeat);
    }
    let (Some(manager), Some(seat)) = (data.manager.clone(), data.seat.clone()) else {
        return Err(StartError::NoInputMethodManager);
    };

    // 2) 输入法本体 + 键盘抓取；vkbd 是"不接的键"的出口，没有它就不该接管键盘。
    let im = manager.get_input_method(&seat, &qh, ());
    let grab = im.grab_keyboard(&qh, ());
    if let Some(vkbd_manager) = data.vkbd_manager.clone() {
        data.vkbd = Some(vkbd_manager.create_virtual_keyboard(&seat, &qh, ()));
    } else {
        // 没有 virtual-keyboard 出口 ⇒ 我们转不出去，那就一个键都不接（0.2 第一条）。
        grab.release();
        return Err(StartError::NoInputMethodManager);
    }
    data.im = Some(im);
    data.grab = Some(grab);

    // 3) keymap 是 `key` 之前到的；roundtrip 把它收进来。合成器把虚拟键盘的 keymap
    //    落进 seat 与 input-method grab 的建立之间有竞态（阶段 4 在 headless sway 复现：
    //    同步等两轮会偶发落空，落到 NoKeymap 就整轮重连，起不来）。这里是启动期，
    //    给 2 秒宽限，每 100ms 一轮 roundtrip；宽限内到了就正常起，过了才交给
    //    外层重连（重连会重建 grab，见 retry_delay）。
    queue.roundtrip(&mut data).map_err(dispatch_err)?;
    for _ in 0..20 {
        if data.keyboard.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
        queue.roundtrip(&mut data).map_err(dispatch_err)?;
    }
    let Some(_) = data.keyboard.as_ref() else {
        data.release_grab();
        return Err(StartError::NoKeymap);
    };
    push_keymap_to_virtual_keyboard(&mut data);

    // 4) socket 唤醒源（回调不做任何事，读事件由下面的守来做）。
    handle
        .insert_source(
            Generic::new(conn.clone(), Interest::READ, Mode::Level),
            |_readiness, _meta, _data| Ok(PostAction::Continue),
        )
        .map_err(|e| StartError::Io(io::Error::other(e.to_string())))?;

    // 5) 主循环。
    loop {
        conn.flush().map_err(StartError::Backend)?;
        queue.dispatch_pending(&mut data).map_err(dispatch_err)?;
        data.tick();
        // 一轮里所有事件处理完再画：同一帧里的多次状态变化合并成一次提交。
        data.paint();
        let guard = queue.prepare_read();
        el.dispatch(data.poll_timeout(), &mut data)
            .map_err(StartError::Loop)?;
        if let Some(guard) = guard {
            // 被重复定时器叫醒的这一轮没有可读事件，`read()` 返回 WouldBlock，忽略。
            let _ = guard.read();
        }
        queue.dispatch_pending(&mut data).map_err(dispatch_err)?;
        data.paint();
        data.track_repeat();
    }
}

fn dispatch_err(e: DispatchError) -> StartError {
    StartError::Dispatch(e)
}

impl Frontend {
    /// 合成器归还某一格缓冲：那一格重新可写。
    pub fn on_buffer_release(&mut self, idx: u32) {
        if let Some(canvas) = self.canvas.as_mut() {
            canvas.released(idx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 退避曲线本身要可测：重连逻辑跑不跑得到，取决于有没有合成器，但"什么时候放弃"
    /// 是一个纯函数，没有理由留在未验证状态。
    #[test]
    fn backoff_doubles_then_caps_and_eventually_gives_up() {
        assert_eq!(retry_delay(0), Some(Duration::from_millis(500)));
        assert_eq!(retry_delay(1), Some(Duration::from_millis(1_000)));
        assert_eq!(retry_delay(3), Some(Duration::from_millis(4_000)));
        assert_eq!(
            retry_delay(4),
            Some(Duration::from_millis(5_000)),
            "封顶 5 秒"
        );
        assert_eq!(retry_delay(11), Some(Duration::from_millis(5_000)));
        assert_eq!(retry_delay(12), None, "连续 12 次不起就撒手");
    }

    /// 判据那条"明确退出"靠这个谓词守住：不支持协议/没 seat/词库坏了，都不是重试能治的。
    #[test]
    fn only_something_that_could_change_is_worth_retrying() {
        assert!(
            is_transient(&StartError::Io(io::Error::other("循环初始化失败"))),
            "断了就重连"
        );
        // 真机看到的：嵌套 sway 的键盘晚到，第一波拿不到 keymap，第二波就有了。
        assert!(
            is_transient(&StartError::NoKeymap),
            "键盘可能是热插的，等下一轮"
        );
        for fatal in [StartError::NoInputMethodManager, StartError::NoSeat] {
            assert!(
                !is_transient(&fatal),
                "这一类重试到明天也不会变成支持：{fatal}"
            );
        }
    }

    #[test]
    fn screen_width_cap_is_eighty_percent() {
        assert_eq!(screen_capped_max_w(900.0, 220.0, 1920, 1.0), 900.0);
        assert_eq!(
            screen_capped_max_w(900.0, 220.0, 1000, 1.0),
            800.0,
            "1000 逻辑宽的 80%"
        );
        assert_eq!(
            screen_capped_max_w(900.0, 220.0, 1600, 2.0),
            640.0,
            "200% 下 1600 物理 = 800 逻辑"
        );
        assert_eq!(
            screen_capped_max_w(900.0, 220.0, 0, 1.0),
            900.0,
            "还没收到 mode 时不要乱夹"
        );
    }
}
