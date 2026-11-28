//! E2E 测试用：一个**常驻**的 wlr 虚拟指针（`zwlr_virtual_pointer_v1`）。
//!
//! headless sway 用 `WLR_LIBINPUT_NO_DEVICES=1` 启动时没有指针设备，seat 不会向
//! 客户端宣告 `WL_SEAT_CAPABILITY_POINTER`，输入法因此永远绑不上 `wl_pointer`
//! （`swaymsg seat - cursor ...` 只移动合成器光标，补不上这个能力）。
//! 这个例子建一个虚拟指针设备挂到 seat 上，然后从 stdin 读命令注入绝对移动/按键/滚轮，
//! 让 `scripts/e2e-mouse.sh` 能真正走到悬停、点击、滚轮三条路径。
//!
//! 用法（由 `scripts/e2e-mouse.sh` 驱动）：
//!
//! ```text
//! vptr 1280 800          # 参数是 output 布局的宽高（绝对坐标的分母）
//! ready                  # stdout：可以送命令了
//! move 200 300           # stdin：绝对移动到布局坐标 (200, 300)
//! press                  # 左键按下
//! release                # 左键抬起
//! wheel 10               # 垂直滚轮，正数向下（输入法据此翻下一页）
//! quit
//! ```
//!
//! 只用于测试：只实现 wlr-virtual-pointer 的移动/按键/滚轮请求，不碰真实设备。
//! 滚轮必须走 v2 的 `axis` + `axis_source` + `frame`：wlroots 0.19 的 v1 `axis`
//! 只把事件暂存进 `axis_valid[]`，收到 `frame` 才真正派发给 seat。

use std::io::{BufRead, Write};

use wayland_client::globals::{registry_queue_init, GlobalListContents};
use wayland_client::protocol::wl_pointer::{Axis, AxisSource, ButtonState};
use wayland_client::protocol::wl_registry::WlRegistry;
use wayland_client::protocol::wl_seat::WlSeat;
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle};

mod proto {
    pub mod virtual_pointer {
        pub mod client {
            #![allow(dead_code, non_camel_case_types, unused_unsafe, unused_variables)]
            #![allow(non_upper_case_globals, non_snake_case, unused_imports)]
            #![allow(missing_docs, clippy::all)]

            use wayland_client;
            use wayland_client::backend as wayland_backend;
            use wayland_client::protocol::*;

            pub mod __interfaces {
                use wayland_client::backend as wayland_backend;
                use wayland_client::protocol::__interfaces::*;
                wayland_scanner::generate_interfaces!(
                    "protocol/wlr-virtual-pointer-unstable-v1.xml"
                );
            }
            use self::__interfaces::*;

            wayland_scanner::generate_client_code!("protocol/wlr-virtual-pointer-unstable-v1.xml");
        }
    }
}

use proto::virtual_pointer::client::zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1;
use proto::virtual_pointer::client::zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1;

const BTN_LEFT: u32 = 0x110;

struct State;

impl Dispatch<WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: <WlRegistry as wayland_client::Proxy>::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlSeat, ()> for State {
    fn event(
        _: &mut Self,
        _: &WlSeat,
        _: <WlSeat as wayland_client::Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwlrVirtualPointerManagerV1, ()> for State {
    fn event(
        _: &mut Self,
        _: &ZwlrVirtualPointerManagerV1,
        _: <ZwlrVirtualPointerManagerV1 as wayland_client::Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwlrVirtualPointerV1, ()> for State {
    fn event(
        _: &mut Self,
        _: &ZwlrVirtualPointerV1,
        _: <ZwlrVirtualPointerV1 as wayland_client::Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let x_extent: u32 = match args.next() {
        Some(v) => v.parse()?,
        None => 1280,
    };
    let y_extent: u32 = match args.next() {
        Some(v) => v.parse()?,
        None => 800,
    };

    let conn = Connection::connect_to_env()?;
    let (globals, mut queue) = registry_queue_init::<State>(&conn)?;
    let qh = queue.handle();
    let seat: WlSeat = globals.bind(&qh, 1..=7, ())?;
    let manager: ZwlrVirtualPointerManagerV1 = globals.bind(&qh, 1..=2, ())?;
    if manager.version() < 2 {
        return Err(format!(
            "虚拟指针管理器只到 v{}，滚轮需要 v2 的 frame 请求",
            manager.version()
        )
        .into());
    }
    let pointer = manager.create_virtual_pointer(Some(&seat), &qh, ());
    let mut state = State;
    conn.flush()?;
    queue.roundtrip(&mut state)?;

    println!("ready manager_v{}", manager.version());
    std::io::stdout().flush()?;

    let mut time = 1u32;
    for line in std::io::stdin().lock().lines() {
        let line = line?;
        let mut parts = line.split_whitespace();
        match parts.next() {
            Some("move") => {
                let x: u32 = parts.next().ok_or("move 后面要 x")?.parse()?;
                let y: u32 = parts.next().ok_or("move 后面要 y")?.parse()?;
                pointer.motion_absolute(time, x, y, x_extent, y_extent);
                time += 1;
                conn.flush()?;
            }
            Some("press") => {
                pointer.button(time, BTN_LEFT, ButtonState::Pressed);
                time += 1;
                conn.flush()?;
            }
            Some("release") => {
                pointer.button(time, BTN_LEFT, ButtonState::Released);
                time += 1;
                conn.flush()?;
            }
            Some("wheel") => {
                let value: f64 = parts.next().ok_or("wheel 后面要数值")?.parse()?;
                // wlroots 0.19 把 axis 暂存到 frame 才派发；axis_source 必须跟在
                // axis 之后（它写的是"当前 axis 事件"的 source 字段）。
                pointer.axis(time, Axis::VerticalScroll, value);
                pointer.axis_source(AxisSource::Wheel);
                pointer.frame();
                time += 1;
                conn.flush()?;
            }
            Some("quit") => break,
            Some(other) => eprintln!("vptr: 不认识 {other:?}"),
            None => {}
        }
    }
    Ok(())
}
