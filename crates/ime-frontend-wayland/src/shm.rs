//! `wl_shm` 双缓冲画布：把 [`tiny_skia::Pixmap`] 送到 popup surface 上。
//!
//! 三件事分开写，是因为只有第三件需要合成器：
//!
//! 1. **damage 矩形怎么算**（纯函数，有单测）：Spec 任务 2 要"只提交 damage 区域"，
//!    这里取的是**按行扫描**得到的最小覆盖矩形 —— 组合串没变时只有候选行进 damage，
//!    这是"不整窗重绘"的可验证形式，不是嘴上说说；
//! 2. **缓冲槽位轮换**（纯函数，有单测）：双缓冲的意义就是"上一帧还在合成器手里时
//!    不许覆写"，`release` 事件回来才把那一格标成可写；
//! 3. **协议调用**（`attach`/`damage`/`commit`/`create_pool`）：这一段本轮**没有**
//!    无合成器的证据，只有编译与 clippy，真机上看得到效果才算过（`docs/phase-7.md` §10）。
//!
//! 共享内存用 `/dev/shm` 里建文件再立刻 `unlink` 的做法：fd 有效、页面还在，但目录项
//! 没了，进程崩了也不会留下垃圾文件。全程安全 API（`File` + `as_fd()`），
//! 不需要 `memfd_create`，也就用不上 `unsafe`（本 crate 是 `#![forbid(unsafe_code)]`）。

use std::io::{self, Seek, SeekFrom, Write};
use std::os::fd::AsFd;
use std::process;

use tiny_skia::Pixmap;
use wayland_client::protocol::wl_buffer::WlBuffer;
use wayland_client::protocol::wl_shm::{self, WlShm};
use wayland_client::protocol::wl_shm_pool::WlShmPool;
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::QueueHandle;

use crate::loop_::Frontend;

/// 每像素字节数：`wl_shm` 的 `argb8888` 在小端机器上的内存布局就是 R G B A 反序，
/// tiny-skia 的 `PremultipliedColorU8` 走的正是这个字节序（`BYTES_PER_PIXEL == 4`）。
pub const BYTES_PER_PIXEL: usize = 4;

/// 一帧要重绘的矩形（surface 坐标，单位像素）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Damage {
    /// 左上角 x。
    pub x: i32,
    /// 左上角 y。
    pub y: i32,
    /// 宽。
    pub w: i32,
    /// 高。
    pub h: i32,
}

impl Damage {
    /// 整窗 damage（第一帧、尺寸变化、合成器丢失内容时用）。
    #[must_use = "查询结果需要被使用"]
    pub fn whole(w: u32, h: u32) -> Self {
        Self {
            x: 0,
            y: 0,
            w: i32::try_from(w).unwrap_or(i32::MAX),
            h: i32::try_from(h).unwrap_or(i32::MAX),
        }
    }

    /// 两个矩形的并（外接盒）。
    #[must_use = "查询结果需要被使用"]
    pub fn union(self, other: Self) -> Self {
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        let right = (self.x + self.w).max(other.x + other.w);
        let bottom = (self.y + self.h).max(other.y + other.h);
        Self {
            x,
            y,
            w: right - x,
            h: bottom - y,
        }
    }
}

/// 两帧之间**按行**比较，得到最小覆盖矩形；完全相同则 `None`（不提交，也就不闪）。
///
/// 按行而不是按像素：候选窗的变化天然是整行（换一页候选、preedit 多一个字），
/// 逐像素求外接盒只会更贵不会更小。
#[must_use = "查询结果需要被使用"]
pub fn row_damage(prev: Option<&Pixmap>, next: &Pixmap) -> Option<Damage> {
    let Some(prev) = prev else {
        return Some(Damage::whole(next.width(), next.height()));
    };
    if prev.width() != next.width() || prev.height() != next.height() {
        return Some(Damage::whole(next.width(), next.height()));
    }
    let w = usize::try_from(next.width()).ok()?;
    let stride = w * BYTES_PER_PIXEL;
    let a = prev.data();
    let b = next.data();
    let mut first: Option<usize> = None;
    let mut last = 0usize;
    for row in 0..usize::try_from(next.height()).ok()? {
        let range = row * stride..(row + 1) * stride;
        if a.get(range.clone())? == b.get(range)? {
            continue;
        }
        first = Some(first.unwrap_or(row));
        last = row;
    }
    let top = first?;
    Some(Damage {
        x: 0,
        y: i32::try_from(top).unwrap_or(i32::MAX),
        w: i32::try_from(next.width()).unwrap_or(i32::MAX),
        h: i32::try_from(last - top + 1).unwrap_or(i32::MAX),
    })
}

/// 槽位轮换：`true` = 这一格可以写（缓冲已 `release` 或从未挂出）。
#[derive(Clone, Copy, Debug)]
pub struct Slots<const N: usize> {
    free: [bool; N],
    /// 下一次优先尝试的格号，避免总去抢同一格。
    cursor: usize,
}

impl<const N: usize> Slots<N> {
    /// 初始全空闲（还没有任何缓冲挂在合成器上）。
    #[must_use = "查询结果需要被使用"]
    pub fn new() -> Self {
        Self {
            free: [true; N],
            cursor: 0,
        }
    }

    /// 取一个可写的格；全都被合成器攥着时返回 `None`（这一帧就不画，等 release）。
    #[must_use = "查询结果需要被使用"]
    pub fn acquire(&mut self) -> Option<usize> {
        for i in 0..N {
            let idx = (self.cursor + i) % N;
            if self.free[idx] {
                self.free[idx] = false;
                self.cursor = (idx + 1) % N;
                return Some(idx);
            }
        }
        None
    }

    /// 合成器归还某一格。
    pub fn release(&mut self, idx: usize) {
        if let Some(slot) = self.free.get_mut(idx) {
            *slot = true;
        }
    }

    /// 还有几格可写。
    #[must_use = "查询结果需要被使用"]
    pub fn available(&self) -> usize {
        self.free.iter().filter(|f| **f).count()
    }
}

impl<const N: usize> Default for Slots<N> {
    fn default() -> Self {
        Self::new()
    }
}

/// 双缓冲画布。
pub struct ShmCanvas {
    file: std::fs::File,
    pool: WlShmPool,
    buffers: Vec<WlBuffer>,
    slots: Slots<2>,
    w: u32,
    h: u32,
    stride: i32,
}

impl ShmCanvas {
    /// 建 `buffers` 格、`w × h` 大小的共享内存池。
    pub fn new(shm: &WlShm, qh: &QueueHandle<Frontend>, w: u32, h: u32) -> io::Result<Self> {
        let (stride, plane, pool_size) = pool_layout(w, h)?;
        let (file, pool) = shm_pool(shm, qh, pool_size)?;
        let buffers = (0..2)
            .map(|i| {
                let offset = i * plane;
                pool.create_buffer(
                    i32::try_from(offset).unwrap_or(0),
                    i32::try_from(w).unwrap_or(i32::MAX),
                    i32::try_from(h).unwrap_or(i32::MAX),
                    stride,
                    wl_shm::Format::Argb8888,
                    qh,
                    u32::try_from(i).unwrap_or(0),
                )
            })
            .collect();
        Ok(Self {
            file,
            pool,
            buffers,
            slots: Slots::new(),
            w,
            h,
            stride,
        })
    }

    /// 画一帧：写共享内存 → `attach` → `damage` → `commit`。
    ///
    /// 返回 `false` 表示两格都被合成器攥着（这一帧跳过，等 `release` 再来）。
    pub fn paint(&mut self, surface: &WlSurface, pix: &Pixmap, damage: Damage) -> bool {
        let Some(idx) = self.slots.acquire() else {
            return false;
        };
        let plane = self.stride as usize * usize::try_from(self.h).unwrap_or(0);
        let offset = idx * plane;
        // 逐行写：tiny-skia 的缓冲与 shm 的 stride 都是 w*4，但为了不让"行尾填充"
        // 这件事变成隐式假设，这里显式按行 seek。
        if self
            .file
            .seek(SeekFrom::Start(offset as u64))
            .and_then(|_| self.file.write_all(pix.data()))
            .is_err()
        {
            self.slots.release(idx);
            return false;
        }
        let Some(buffer) = self.buffers.get(idx) else {
            self.slots.release(idx);
            return false;
        };
        surface.attach(Some(buffer), 0, 0);
        surface.damage(damage.x, damage.y, damage.w, damage.h);
        surface.commit();
        true
    }

    /// 尺寸变了就要重建（`wl_shm` 的池只能长大，缓冲尺寸不能改）。
    #[must_use = "查询结果需要被使用"]
    pub fn fits(&self, w: u32, h: u32) -> bool {
        self.w == w && self.h == h
    }

    /// 合成器归还缓冲时调用。
    pub fn released(&mut self, idx: u32) {
        self.slots
            .release(usize::try_from(idx).unwrap_or(usize::MAX));
    }
}

impl Drop for ShmCanvas {
    fn drop(&mut self) {
        for buffer in &self.buffers {
            buffer.destroy();
        }
        self.pool.destroy();
    }
}

/// 建一个 `/dev/shm` 下的匿名共享内存文件并开池。
/// 两格缓冲的几何：`(stride, 每格字节数, 池总字节数)`。
///
/// 两格必须**各自**占满一个 plane，池子长度是两格之和。上一版池子只按一格分配、
/// 第二格偏移是 plane/2，合成器直接报 "Invalid width, height or stride"
/// （2026-10-24 在嵌套 sway 上抓到）。抽成纯函数是为了不让这条算术再退化。
fn pool_layout(w: u32, h: u32) -> io::Result<(i32, usize, usize)> {
    let stride = i32::try_from(w).map_err(|_| io::Error::other("宽溢出"))?
        * i32::try_from(BYTES_PER_PIXEL).unwrap_or(4);
    let plane = usize::try_from(stride).map_err(|_| io::Error::other("stride 溢出"))?
        * usize::try_from(h).map_err(|_| io::Error::other("高溢出"))?;
    let pool_size = plane
        .checked_mul(2)
        .ok_or_else(|| io::Error::other("共享内存池尺寸溢出"))?;
    Ok((stride, plane, pool_size))
}

fn shm_pool(
    shm: &WlShm,
    qh: &QueueHandle<Frontend>,
    size: usize,
) -> io::Result<(std::fs::File, WlShmPool)> {
    let path = format!("/dev/shm/rust-ime-popup-{}-{}", process::id(), size);
    // 必须可读可写：合成器要用 PROT_READ 做 mmap；File::create（O_WRONLY）会让
    // `wl_shm.create_pool` 在合成器侧报 "Failed to create memory mapping"。
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .open(&path)?;
    // 立刻 unlink：fd 还有效、页面还在，目录项已经没了。
    let _ = std::fs::remove_file(&path);
    file.set_len(u64::try_from(size).unwrap_or(0))?;
    file.seek(SeekFrom::Start(0))?;
    let pool = shm.create_pool(
        file.as_fd(),
        i32::try_from(size).unwrap_or(i32::MAX),
        qh,
        (),
    );
    Ok((file, pool))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn canvas(w: u32, h: u32) -> Pixmap {
        let mut pix = Pixmap::new(w, h).expect("测试画布");
        pix.fill(tiny_skia::Color::from_rgba8(0, 0, 0, 255));
        pix
    }

    #[test]
    fn pool_has_room_for_two_full_planes() {
        let (stride, plane, pool) = pool_layout(220, 86).expect("尺寸合法");
        assert_eq!(stride, 880);
        assert_eq!(plane, 880 * 86);
        assert_eq!(pool, plane * 2, "池子必须能装下两格");
        assert!(plane * 2 <= pool, "第二格 offset+plane 不能越过池尾");
    }

    #[test]
    fn first_frame_damages_the_whole_window() {
        let next = canvas(20, 10);
        assert_eq!(
            row_damage(None, &next),
            Some(Damage::whole(20, 10)),
            "没有上一帧时只能整窗 damage"
        );
    }

    #[test]
    fn identical_frames_damage_nothing() {
        let a = canvas(20, 10);
        let b = canvas(20, 10);
        assert_eq!(
            row_damage(Some(&a), &b),
            None,
            "一样就不提交，这就是\"不闪\""
        );
    }

    /// 只改第二行的一半高度 ⇒ damage 必须只盖住那一行，不是整窗。
    #[test]
    fn damage_is_the_smallest_row_box() {
        let mut a = canvas(20, 10);
        let mut b = canvas(20, 10);
        let paint = |pix: &mut Pixmap, row: usize| {
            pix.data_mut()[row * 20 * 4..(row + 1) * 20 * 4].fill(0xff);
        };
        paint(&mut b, 3);
        assert_eq!(
            row_damage(Some(&a), &b),
            Some(Damage {
                x: 0,
                y: 3,
                w: 20,
                h: 1
            }),
            "只改一行就只能报一行"
        );
        // 只让上一帧的第 7 行有内容：两帧之间"第 3 行与第 7 行不同"⇒ 外接盒跨 5 行。
        paint(&mut a, 7);
        assert_eq!(
            row_damage(Some(&a), &b),
            Some(Damage {
                x: 0,
                y: 3,
                w: 20,
                h: 5
            }),
            "两行不一样 ⇒ 外接盒从第 3 行到第 7 行"
        );
    }

    #[test]
    fn slots_rotate_and_refuse_when_both_are_held() {
        let mut slots = Slots::<2>::new();
        assert_eq!(slots.available(), 2);
        let a = slots.acquire().expect("第一格");
        let b = slots.acquire().expect("第二格");
        assert_ne!(a, b, "两帧不该抢同一格");
        assert_eq!(slots.acquire(), None, "两格都在合成器手里时必须跳过这一帧");
        slots.release(a);
        assert_eq!(slots.available(), 1);
        assert_eq!(slots.acquire(), Some(a));
    }

    #[test]
    fn union_covers_both_boxes() {
        let u = Damage {
            x: 5,
            y: 5,
            w: 10,
            h: 10,
        }
        .union(Damage {
            x: 20,
            y: 0,
            w: 4,
            h: 40,
        });
        assert_eq!(
            u,
            Damage {
                x: 5,
                y: 0,
                w: 19,
                h: 40
            }
        );
    }
}
