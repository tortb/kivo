//! E2E 测试用：一个**常驻**的虚拟键盘（`zwp_virtual_keyboard_v1`）。
//!
//! headless sway 没有物理键盘，输入法 grab 等不到 keymap；`wtype` 又是"建键盘→发键→退出"，
//! 输入法在它退出后才拿到 keymap，测试时序不可控。这个例子先建键盘、发一次 keymap，
//! 然后从 stdin 读命令，让测试脚本能在输入法 grab 生效后再送键。
//!
//! 用法（由 `scripts/e2e-sway.sh` 驱动）：
//!
//! ```text
//! vkbd
//! ready                 # stdout：可以送命令了
//! type nihao            # stdin：按 US 布局发送字母/数字
//! key 2                 # stdin：发送 evdev keycode 2（数字 1）
//! quit
//! ```
//!
//! 只用于测试：不转发物理键盘，不读 /dev/input。

use std::io::{BufRead, Write};
use std::os::fd::AsFd;

use wayland_client::globals::{registry_queue_init, GlobalListContents};
use wayland_client::protocol::wl_keyboard::KeymapFormat;
use wayland_client::protocol::wl_registry::WlRegistry;
use wayland_client::protocol::wl_seat::WlSeat;
use wayland_client::{Connection, Dispatch, QueueHandle};

use ime_frontend_wayland::proto::virtual_keyboard::client::zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1;
use ime_frontend_wayland::proto::virtual_keyboard::client::zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1;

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

impl Dispatch<ZwpVirtualKeyboardManagerV1, ()> for State {
    fn event(
        _: &mut Self,
        _: &ZwpVirtualKeyboardManagerV1,
        _: <ZwpVirtualKeyboardManagerV1 as wayland_client::Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwpVirtualKeyboardV1, ()> for State {
    fn event(
        _: &mut Self,
        _: &ZwpVirtualKeyboardV1,
        _: <ZwpVirtualKeyboardV1 as wayland_client::Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

fn keycode(ch: char) -> Option<u32> {
    Some(match ch {
        '1'..='9' => 2 + u32::from(ch as u8 - b'1'),
        '0' => 11,
        'a' => 30,
        'b' => 48,
        'c' => 46,
        'd' => 32,
        'e' => 18,
        'f' => 33,
        'g' => 34,
        'h' => 35,
        'i' => 23,
        'j' => 36,
        'k' => 37,
        'l' => 38,
        'm' => 50,
        'n' => 49,
        'o' => 24,
        'p' => 25,
        'q' => 16,
        'r' => 19,
        's' => 31,
        't' => 20,
        'u' => 22,
        'v' => 47,
        'w' => 17,
        'x' => 45,
        'y' => 21,
        'z' => 44,
        ' ' => 57,
        _ => return None,
    })
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let conn = Connection::connect_to_env()?;
    let (globals, mut queue) = registry_queue_init::<State>(&conn)?;
    let qh = queue.handle();
    let seat: WlSeat = globals.bind(&qh, 1..=7, ())?;
    let manager: ZwpVirtualKeyboardManagerV1 = globals.bind(&qh, 1..=1, ())?;
    let vkbd = manager.create_virtual_keyboard(&seat, &qh, ());
    let mut state = State;

    // 一份 US 布局的 keymap：输入法 grab 的 keymap 事件就从这个键盘来。
    let keymap = {
        use xkbcommon::xkb;
        let context = xkb::Context::new(0);
        let map = xkb::Keymap::new_from_names(&context, "", "", "us", "", None, 0)
            .ok_or("建不出 US keymap")?;
        map.get_as_string(xkb::KEYMAP_FORMAT_TEXT_V1)
    };
    let path = std::env::temp_dir().join(format!("rustime-vkbd-{}.xkb", std::process::id()));
    std::fs::write(&path, keymap.as_bytes())?;
    let file = std::fs::File::open(&path)?;
    let size = u32::try_from(keymap.len())?;
    vkbd.keymap(KeymapFormat::XkbV1, file.as_fd(), size);
    conn.flush()?;
    queue.roundtrip(&mut state)?;

    println!("ready");
    std::io::stdout().flush()?;
    let mut time = 1u32;
    for line in std::io::stdin().lock().lines() {
        let line = line?;
        let mut parts = line.split_whitespace();
        match parts.next() {
            Some("type") => {
                let text = parts.collect::<Vec<_>>().join(" ");
                for ch in text.chars() {
                    let Some(code) = keycode(ch) else { continue };
                    vkbd.key(time, code, 1);
                    vkbd.key(time + 1, code, 0);
                    time += 2;
                    conn.flush()?;
                    std::thread::sleep(std::time::Duration::from_millis(12));
                }
            }
            Some("key") => {
                let code: u32 = parts.next().ok_or("key 后面要 keycode")?.parse()?;
                vkbd.key(time, code, 1);
                vkbd.key(time + 1, code, 0);
                time += 2;
                conn.flush()?;
            }
            Some("quit") => break,
            Some(other) => eprintln!("vkbd: 不认识 {other:?}"),
            None => {}
        }
        let _ = std::io::stdout().flush();
    }
    let _ = std::fs::remove_file(path);
    Ok(())
}
