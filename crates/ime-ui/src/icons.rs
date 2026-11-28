//! 图标资源：SVG 文件 → 按主题着色的小位图，带缓存。
//!
//! 资源本身就是 `assets/icons/*.svg`（随包安装到 `/usr/share/rust-ime/icons/`），
//! 所以换一套图标不需要改代码；编译期用 `include_str!` 把默认那一套嵌进二进制，
//! 装不上资源目录时也能画，不至于空白。

use std::collections::HashMap;
use std::path::Path;

use tiny_skia::{Mask, Pixmap, PremultipliedColorU8, Transform};

use crate::svg::{self, Icon};
use crate::theme::Rgba;

/// 内置图标的名字 → SVG 原文。顺序即 `assets/icons/` 的清单。
const BUILTIN: &[(&str, &str)] = &[
    (
        "brand-dark",
        include_str!("../../../assets/icons/brand-dark.svg"),
    ),
    (
        "brand-light",
        include_str!("../../../assets/icons/brand-light.svg"),
    ),
    (
        "keyboard",
        include_str!("../../../assets/icons/keyboard.svg"),
    ),
    (
        "settings",
        include_str!("../../../assets/icons/settings.svg"),
    ),
    (
        "chevron-left",
        include_str!("../../../assets/icons/chevron-left.svg"),
    ),
    (
        "chevron-right",
        include_str!("../../../assets/icons/chevron-right.svg"),
    ),
    (
        "chevron-down",
        include_str!("../../../assets/icons/chevron-down.svg"),
    ),
];

/// 一套已解析的图标。
pub struct IconSet {
    icons: HashMap<String, Icon>,
    /// 加载期间遇到的问题，交给前端打日志（不 panic：少一个图标不该让输入法起不来）。
    pub errors: Vec<String>,
}

impl IconSet {
    /// 内置的一套（编译期嵌入）。
    #[must_use]
    pub fn builtin() -> Self {
        let mut icons = HashMap::new();
        let mut errors = Vec::new();
        for (name, src) in BUILTIN {
            match svg::parse(src) {
                Ok(icon) => {
                    icons.insert((*name).to_string(), icon);
                }
                Err(e) => errors.push(format!("内置图标 {name} 解析失败: {e}")),
            }
        }
        Self { icons, errors }
    }

    /// 用目录里的同名 `.svg` 覆盖内置图标（目录不存在就保持内置）。
    ///
    /// 返回被替换的文件名清单，便于启动日志说清"到底用了哪套"。
    pub fn override_from_dir(&mut self, dir: &Path) -> Vec<String> {
        let mut replaced = Vec::new();
        let Ok(entries) = std::fs::read_dir(dir) else {
            return replaced;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("svg") {
                continue;
            }
            let Some(name) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            match std::fs::read_to_string(&path)
                .map_err(|e| e.to_string())
                .and_then(|s| svg::parse(&s))
            {
                Ok(icon) => {
                    self.icons.insert(name.to_string(), icon);
                    replaced.push(name.to_string());
                }
                Err(e) => self
                    .errors
                    .push(format!("{} 读不出来: {e}", path.display())),
            }
        }
        replaced.sort();
        replaced
    }

    /// 取一个图标。
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&Icon> {
        self.icons.get(name)
    }
}

impl Default for IconSet {
    fn default() -> Self {
        Self::builtin()
    }
}

/// 已着色、已缩放的图标位图缓存。
#[derive(Default)]
pub struct IconCache {
    cache: HashMap<(String, u32, Rgba), Pixmap>,
}

impl IconCache {
    /// 空缓存。
    #[must_use]
    pub fn new() -> Self {
        Self {
            cache: HashMap::new(),
        }
    }

    /// 取（必要时生成）某个图标在 `px` 像素、`color` 颜色下的位图。
    ///
    /// 返回 `None` 表示图标不存在或尺寸为 0 —— 调用方跳过即可。
    pub fn get(&mut self, set: &IconSet, name: &str, px: u32, color: Rgba) -> Option<&Pixmap> {
        if px == 0 {
            return None;
        }
        let key = (name.to_string(), px, color);
        if !self.cache.contains_key(&key) {
            let icon = set.get(name)?;
            let tex = rasterize(icon, px, color)?;
            self.cache.insert(key.clone(), tex);
        }
        self.cache.get(&key)
    }

    /// 缓存条目数（日志/测试用）。
    #[must_use]
    pub fn len(&self) -> usize {
        self.cache.len()
    }

    /// 是否为空。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.cache.is_empty()
    }
}

/// 把一个图标栅格化成 `px × px` 的着色位图（预乘 RGBA）。
fn rasterize(icon: &Icon, px: u32, color: Rgba) -> Option<Pixmap> {
    let mut mask = Mask::new(px, px)?;
    let scale = px as f32 / icon.size;
    mask.fill_path(
        &icon.path,
        icon.fill_rule,
        true,
        Transform::from_scale(scale, scale),
    );
    let mut pix = Pixmap::new(px, px)?;
    for y in 0..px {
        for x in 0..px {
            let cov = mask.data()[(y * px + x) as usize];
            if cov == 0 {
                continue;
            }
            let a = (u32::from(color.a) * u32::from(cov) / 255) as u8;
            let premul = |c: u8| (u32::from(c) * u32::from(a) / 255) as u8;
            let idx = (y * px + x) as usize;
            if let Some(p) = PremultipliedColorU8::from_rgba(
                premul(color.r),
                premul(color.g),
                premul(color.b),
                a,
            ) {
                pix.pixels_mut()[idx] = p;
            }
        }
    }
    Some(pix)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{DARK_COLORS, LIGHT_COLORS};

    #[test]
    fn every_builtin_icon_parses() {
        let set = IconSet::builtin();
        assert!(set.errors.is_empty(), "内置图标解析出错: {:?}", set.errors);
        for (name, _) in BUILTIN {
            assert!(set.get(name).is_some(), "缺图标 {name}");
        }
    }

    #[test]
    fn rasterized_icon_is_tinted_and_has_coverage() {
        let set = IconSet::builtin();
        let mut cache = IconCache::new();
        let pix = cache
            .get(&set, "settings", 18, DARK_COLORS.icon)
            .expect("齿轮要能画出来");
        assert_eq!((pix.width(), pix.height()), (18, 18));
        let lit = pix.pixels().iter().filter(|p| p.alpha() > 32).count();
        assert!(lit > 40, "齿轮应该有一片实心像素，实际只有 {lit}");
        let any = pix.pixels().iter().find(|p| p.alpha() > 200).copied();
        assert!(any.is_some(), "至少要有不透明的像素");
    }

    #[test]
    fn cache_is_keyed_by_color_and_size() {
        let set = IconSet::builtin();
        let mut cache = IconCache::new();
        cache.get(&set, "brand-dark", 24, DARK_COLORS.brand);
        cache.get(&set, "brand-dark", 24, DARK_COLORS.brand);
        assert_eq!(cache.len(), 1, "同参数只栅格化一次");
        cache.get(&set, "brand-dark", 24, LIGHT_COLORS.brand);
        assert_eq!(cache.len(), 2, "换颜色要重新生成");
        cache.get(&set, "brand-dark", 32, LIGHT_COLORS.brand);
        assert_eq!(cache.len(), 3, "换尺寸要重新生成");
    }

    #[test]
    fn brand_mark_is_a_crescent_not_a_ring() {
        // 深色主题的品牌标记是「外圆减内偏圆」的月牙：左边实、右边被咬掉。
        let set = IconSet::builtin();
        let mut cache = IconCache::new();
        let pix = cache
            .get(&set, "brand-dark", 32, DARK_COLORS.brand)
            .expect("月牙要能画出来");
        let alpha = |x: u32, y: u32| pix.pixels()[(y * 32 + x) as usize].alpha();
        let left = alpha(6, 16);
        let right = alpha(26, 16);
        assert!(left > 180, "月牙的左边应当实心（{left}）");
        assert!(right < 60, "右边应当被咬掉（{right}）");
    }

    #[test]
    fn missing_icon_is_none_and_never_panics() {
        let set = IconSet::builtin();
        let mut cache = IconCache::new();
        assert!(cache
            .get(&set, "no-such-icon", 16, DARK_COLORS.icon)
            .is_none());
        assert!(cache.get(&set, "settings", 0, DARK_COLORS.icon).is_none());
    }
}
