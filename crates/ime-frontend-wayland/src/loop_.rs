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
use std::path::Path;
use std::time::{Duration, Instant};

use calloop::generic::Generic;
use calloop::{Error as LoopError, EventLoop, Interest, Mode, PostAction};
use ime_core::dict::Dict;
use ime_core::engine_impl::PinyinEngine;
use ime_core::prefix::KeyPrefixes;
use wayland_client::backend::WaylandError;
use wayland_client::protocol::wl_buffer::WlBuffer;
use wayland_client::protocol::wl_compositor::WlCompositor;
use wayland_client::protocol::wl_keyboard::{KeyState, KeymapFormat};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_seat::WlSeat;
use wayland_client::protocol::wl_shm::WlShm;
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{
    ConnectError, Connection, Dispatch, DispatchError, EventQueue, Proxy, QueueHandle, WEnum,
};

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
            Self::Connect(e) => write!(f, "连不上 Wayland 合成器: {e}"),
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
    /// 字体系统与字形缓存：跨帧活着，命中率才有效果。
    render_ctx: ime_ui::render::RenderCtx,
    /// keymap 原文的 fd + 长度：`virtual-keyboard` 明写"发 `key` 之前必须先 `keymap`"，
    /// 而那个 fd 已经被我们读成字符串了，所以留一份 `File`（`as_fd()` 可借）+ size。
    keymap_file: Option<(File, u32)>,
    clock: Clock,
    /// 下一次自管重复的合成器时刻（`None` = 现在没有按住要重复的键）。
    repeat_at: Option<u32>,
}

impl Frontend {
    fn new(registry: WlRegistry, engine: Engine, qh: &QueueHandle<Self>) -> Self {
        Self {
            machine: ImState::new(engine),
            keyboard: None,
            registry,
            qh: qh.clone(),
            render_ctx: {
                // 随包的拉丁字体（数字/拼音注释/翻页箭头用它，中文走系统里的思源同源字形）。
                let mut ctx = ime_ui::render::RenderCtx::new();
                ctx.load_bundled_latin(std::path::Path::new(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../../assets/fonts/JetBrainsMono-2.304/fonts/ttf"
                )));
                ctx
            },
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
        let qh = self.qh.clone();
        self.redraw(&qh);
    }

    /// 合成器事件 → 状态机 → 协议请求。
    fn feed(&mut self, ev: CompositorEvent) {
        let reqs = self.machine.on_compositor(ev);
        self.send(&reqs);
        self.track_repeat();
    }

    /// 按键进来：翻译层先出面，状态机做决定，请求写回协议。
    fn on_key(&mut self, time: u32, raw: u32, pressed: bool) {
        self.clock.observe(time);
        let Some(keyboard) = &mut self.keyboard else {
            // 没 keymap 就翻译不出来。grab 已经放开（见 `load_keymap`），正常路径走不到这里。
            return;
        };
        let input: KeyInput = keyboard.apply_key(raw, pressed, time);
        let reqs = self.machine.on_key(input);
        self.send(&reqs);
        self.track_repeat();
    }

    /// 状态机说"下一次重复在该时刻"，循环把它变成 poll 超时。
    fn track_repeat(&mut self) {
        self.repeat_at = self.machine.next_repeat_at_ms();
    }

    /// 到点就重放一次按住着的键。
    fn tick(&mut self) {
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

    /// 循环该睡多久：有重复待办就等到那个点，否则一直等下一个事件。
    fn poll_timeout(&self) -> Option<Duration> {
        self.repeat_at.map(|next| self.clock.wait_for(next))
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
            E::Deactivate => state.feed(CompositorEvent::Deactivate),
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
            } => state.popup_rect = (x, y, width, height),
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
    WlSeat,
    WlCompositor,
    WlSurface,
    ZwpInputMethodManagerV2,
    ZwpVirtualKeyboardManagerV1,
    ZwpVirtualKeyboardV1
);

impl Frontend {
    /// 用 `wl_compositor` 造 surface 并包成 input popup（候选窗的落点）。
    fn ensure_popup(&mut self, qh: &QueueHandle<Self>) {
        let (Some(compositor), Some(im)) = (self.compositor.clone(), self.im.clone()) else {
            return;
        };
        let surface = compositor.create_surface(qh, ());
        self.popup = Some(im.get_input_popup_surface(&surface, qh, ()));
        self.surface = Some(surface);
    }

    /// 重画候选窗：状态机 → `ime_ui` 渲染 → `wl_shm` → `attach`/`damage`/`commit`。
    ///
    /// 一次按键只走到这里一次（`send` 的末尾），且**帧内容没变就不提交** ——
    /// 这就是 Spec"不闪"与"一次按键只提交一次 surface"两条的落点。
    ///
    /// 没有 popup / 没有 shm / 没有 surface 时直接返回：候选窗画不出来不影响打字
    /// （preedit 走的是 text-input 那条路），所以这里绝不 panic 也不退出。
    pub fn redraw(&mut self, qh: &QueueHandle<Self>) {
        // popup 用 "attach(None) + commit" 收起/展开同一个 surface，**不销毁**对象：
        // 销毁之后要等下一次 `activate` 才会重建，而用户连续打字期间不会再来 activate
        // —— 这就是"能输入但永远看不见候选窗"的根因。
        if self.popup.is_none() {
            self.ensure_popup(qh);
        }
        let (Some(_popup), Some(shm), Some(surface)) =
            (self.popup.clone(), self.shm.clone(), self.surface.clone())
        else {
            return;
        };
        let page = self.machine.candidates();
        let preedit = self.machine.preedit().to_string();
        // 空组合时收起（unmap），但对象留着，下一次有内容时直接再 attach 上来。
        if preedit.is_empty() && page.len == 0 {
            if self.last_frame.take().is_some() {
                surface.attach(None, 0, 0);
                surface.commit();
            }
            return;
        }
        let req = ime_ui::LayoutRequest {
            page,
            preedit: &preedit,
            show_comment: true,
        };
        let style = ime_ui::theme::Style::DARK;
        let (w, h) = style.canvas(u32::from(page.len));
        let needs_new = self
            .canvas
            .as_ref()
            .is_none_or(|c| !c.fits(w, h) || !surface.is_alive());
        if needs_new {
            self.canvas = None;
            self.last_frame = None;
            match ShmCanvas::new(&shm, qh, w, h) {
                Ok(canvas) => self.canvas = Some(canvas),
                Err(e) => {
                    eprintln!("共享内存建不出来，候选窗这次不画: {e}");
                    return;
                }
            }
        }
        let mut pix = match tiny_skia::Pixmap::new(w, h) {
            Some(pix) => pix,
            None => return,
        };
        ime_ui::render::render_popup(&mut self.render_ctx, &req, &style, &mut pix);
        let damage = match row_damage(self.last_frame.as_ref(), &pix) {
            Some(d) => d,
            None => return,
        };
        let painted = self
            .canvas
            .as_mut()
            .is_some_and(|c| c.paint(&surface, &pix, damage));
        if painted {
            self.last_frame = Some(pix);
        }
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

    /// 每次连接新建一个引擎：断线重连之后不该带着上一轮没打完的组合串。
    #[must_use = "查询结果需要被使用"]
    pub fn engine(&self) -> Engine {
        let mut engine = PinyinEngine::new(self.dict, self.prefixes);
        // 产品默认档（决策 D24）：简拼开着，与 `ime-cli` 那行一致。
        engine.attach_initials(true);
        engine
    }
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

/// 起输入法主循环。返回只可能是**退出原因**；正常运行不会返回。
pub fn run(dicts: &Dicts) -> Result<(), StartError> {
    let conn = Connection::connect_to_env().map_err(StartError::Connect)?;
    let mut el: EventLoop<'static, Frontend> =
        EventLoop::try_new().map_err(|e| StartError::Io(io::Error::other(e.to_string())))?;
    let handle = el.handle();
    let mut queue: EventQueue<Frontend> = conn.new_event_queue();
    let qh = queue.handle();
    let registry = conn.display().get_registry(&qh, ());
    let mut data = Frontend::new(registry, dicts.engine(), &qh);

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

    // 3) keymap 是 `key` 之前到的；roundtrip 把它收进来（收不到就多给一轮机会）。
    queue.roundtrip(&mut data).map_err(dispatch_err)?;
    if data.keyboard.is_none() {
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
        let guard = queue.prepare_read();
        el.dispatch(data.poll_timeout(), &mut data)
            .map_err(StartError::Loop)?;
        if let Some(guard) = guard {
            // 被重复定时器叫醒的这一轮没有可读事件，`read()` 返回 WouldBlock，忽略。
            let _ = guard.read();
        }
        queue.dispatch_pending(&mut data).map_err(dispatch_err)?;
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
}
