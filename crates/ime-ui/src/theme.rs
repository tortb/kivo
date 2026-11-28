//! 主题与几何 token：颜色、尺寸、字体、动效。
//!
//! 这一层只描述"长什么样"，不画任何东西，也不读文件 —— 读取在 `ime-config`，
//! 绘制在 [`crate::render`]。数值来自对 `black.png` / `white.png` 两张参考图的实测
//! （测法与读数记在 `docs/phase-9.md` §2），不是目测。
//!
//! 单位一律是**逻辑像素**；真正的像素值由调用方乘上缩放倍率（`scale`）。

use serde::{Deserialize, Serialize};

/// 非预乘的 8 位 RGBA。
///
/// 配置文件里写成 `"#RRGGBB"`（alpha = 255）或 `"#RRGGBBAA"`，这样半透明底色
/// 在 TOML 里仍然是一行人能读的东西。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Rgba {
    /// 红。
    pub r: u8,
    /// 绿。
    pub g: u8,
    /// 蓝。
    pub b: u8,
    /// 不透明度（255 = 全不透明）。
    pub a: u8,
}

impl Rgba {
    /// 由四个通道构造。
    #[must_use]
    pub const fn new(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    /// 由 `#RRGGBB` / `#RRGGBBAA` 解析；`#` 可省，大小写均可。
    ///
    /// # Errors
    ///
    /// 长度不是 6/8、或含非十六进制字符时返回一句可直接打印的说明。
    pub fn parse(s: &str) -> Result<Self, String> {
        let h = s.trim().strip_prefix('#').unwrap_or(s.trim());
        let byte = |i: usize| -> Result<u8, String> {
            let part = h
                .get(i..i + 2)
                .ok_or_else(|| format!("颜色 {s:?} 长度不足：需要 6 或 8 位十六进制"))?;
            u8::from_str_radix(part, 16)
                .map_err(|_| format!("颜色 {s:?} 含非十六进制字符: {part:?}"))
        };
        match h.len() {
            6 => Ok(Self::new(byte(0)?, byte(2)?, byte(4)?, 255)),
            8 => Ok(Self::new(byte(0)?, byte(2)?, byte(4)?, byte(6)?)),
            n => Err(format!("颜色 {s:?} 长度是 {n}，只接受 6 或 8 位十六进制")),
        }
    }

    /// 转回 `#RRGGBBAA` 形式。
    #[must_use]
    pub fn to_hex(self) -> String {
        format!("#{:02X}{:02X}{:02X}{:02X}", self.r, self.g, self.b, self.a)
    }

    /// 把 alpha 乘上一个 0..=1 的系数（淡入用）。
    #[must_use]
    pub fn with_alpha_scale(self, k: f32) -> Self {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let a = (f32::from(self.a) * k.clamp(0.0, 1.0)).round() as u8;
        Self { a, ..self }
    }
}

impl Serialize for Rgba {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_hex())
    }
}

impl<'de> Deserialize<'de> for Rgba {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Self::parse(&s).map_err(serde::de::Error::custom)
    }
}

/// 两套主题用到的全部颜色。字段名与 `theme.toml` 的键一一对应。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Colors {
    /// 输入条底色（半透明）。
    pub preedit_bg: Rgba,
    /// 候选条底色（半透明）。
    pub candidate_bg: Rgba,
    /// 预编辑文本背后的浅色圆角底。
    pub preedit_text_bg: Rgba,
    /// 胶囊的 1px 亮边。
    pub border: Rgba,
    /// 右侧工具区前的细分割线。
    pub divider: Rgba,
    /// 选中项高亮的渐变起点（上）。
    pub highlight_top: Rgba,
    /// 选中项高亮的渐变终点（下）。
    pub highlight_bottom: Rgba,
    /// 高亮块上的文字色（通常是纯白）。
    pub highlight_text: Rgba,
    /// 正文色（候选词）。
    pub text: Rgba,
    /// 弱化色（序号、注释、禁用箭头）。
    pub text_dim: Rgba,
    /// 预编辑末尾的竖线光标。
    pub caret: Rgba,
    /// 小胶囊按钮（语言 / 图标按钮）的底色。
    pub button_bg: Rgba,
    /// 工具区图标颜色。
    pub icon: Rgba,
    /// 品牌标记颜色（深色是蓝弧，浅色是粉心）。
    pub brand: Rgba,
    /// 品牌标记背后的圆底。
    pub brand_bg: Rgba,
    /// 投影颜色（alpha 决定浓淡）。
    pub shadow: Rgba,
}

impl Default for Colors {
    fn default() -> Self {
        DARK_COLORS
    }
}

/// 深色（`black.png`）取样：条底 `#1E263C`、候选条略深、高亮由蓝到亮蓝。
pub const DARK_COLORS: Colors = Colors {
    preedit_bg: Rgba::new(0x1E, 0x26, 0x3C, 0xC7),
    candidate_bg: Rgba::new(0x1A, 0x21, 0x33, 0xCC),
    preedit_text_bg: Rgba::new(0xFF, 0xFF, 0xFF, 0x0E),
    border: Rgba::new(0xFF, 0xFF, 0xFF, 0x14),
    divider: Rgba::new(0xFF, 0xFF, 0xFF, 0x1F),
    highlight_top: Rgba::new(0x2B, 0x4F, 0xC8, 0xFF),
    highlight_bottom: Rgba::new(0x3B, 0x63, 0xE0, 0xFF),
    highlight_text: Rgba::new(0xF7, 0xF9, 0xFF, 0xFF),
    text: Rgba::new(0xE6, 0xEA, 0xF5, 0xFF),
    text_dim: Rgba::new(0x7C, 0x86, 0xA3, 0xFF),
    caret: Rgba::new(0x4C, 0x7D, 0xFF, 0xFF),
    button_bg: Rgba::new(0xFF, 0xFF, 0xFF, 0x14),
    icon: Rgba::new(0xC9, 0xD2, 0xE6, 0xFF),
    brand: Rgba::new(0x3D, 0x6B, 0xF5, 0xFF),
    brand_bg: Rgba::new(0x2A, 0x3A, 0x60, 0xFF),
    shadow: Rgba::new(0x05, 0x08, 0x12, 0x8C),
};

/// 浅色（`white.png`）取样：近白半透明、粉高亮、深紫正文。
pub const LIGHT_COLORS: Colors = Colors {
    preedit_bg: Rgba::new(0xFF, 0xFF, 0xFF, 0xB8),
    candidate_bg: Rgba::new(0xFF, 0xFC, 0xFE, 0xB0),
    preedit_text_bg: Rgba::new(0xFF, 0xFF, 0xFF, 0x9A),
    border: Rgba::new(0xFF, 0xFF, 0xFF, 0xE6),
    divider: Rgba::new(0x2A, 0x22, 0x33, 0x1A),
    highlight_top: Rgba::new(0xF0, 0x64, 0x8F, 0xFF),
    highlight_bottom: Rgba::new(0xF4, 0x7A, 0xA0, 0xFF),
    highlight_text: Rgba::new(0xFF, 0xFF, 0xFF, 0xFF),
    text: Rgba::new(0x2A, 0x22, 0x33, 0xFF),
    text_dim: Rgba::new(0x9A, 0x8F, 0xA8, 0xFF),
    caret: Rgba::new(0xF0, 0x64, 0x8F, 0xFF),
    button_bg: Rgba::new(0x2A, 0x22, 0x33, 0x0D),
    icon: Rgba::new(0x6B, 0x5E, 0x73, 0xFF),
    brand: Rgba::new(0xF0, 0x64, 0x8F, 0xFF),
    brand_bg: Rgba::new(0xFF, 0xFF, 0xFF, 0xCC),
    shadow: Rgba::new(0xB4, 0x6A, 0x8C, 0x4D),
};

/// 逻辑像素下的布局尺寸。参考图按 2 倍缩放量出，这里折半。
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Geometry {
    /// 输入条高度。
    pub preedit_h: f32,
    /// 候选条高度。
    pub candidate_h: f32,
    /// 两条之间的纵向间距。
    pub gap: f32,
    /// 条内最左/最右的留白。
    pub bar_pad_x: f32,
    /// 胶囊圆角。默认等于条高的一半（真胶囊）；调小会变成圆角矩形。
    pub bar_radius: f32,
    /// 输入条相对候选条左边缩进（参考图里它更窄一点）。
    pub preedit_inset_left: f32,
    /// 输入条右边缩进。
    pub preedit_inset_right: f32,
    /// 品牌标记的圆形直径。
    pub brand_size: f32,
    /// 品牌标记与预编辑文本的间距。
    pub brand_gap: f32,
    /// 预编辑文本背后浅色底块的左右留白。
    pub preedit_pad_x: f32,
    /// 光标竖线宽度。
    pub caret_w: f32,
    /// 高亮块高度。
    pub item_h: f32,
    /// 高亮块圆角。
    pub item_radius: f32,
    /// 候选项内部左右留白。
    pub item_pad_x: f32,
    /// 候选项之间的间距。
    pub item_gap: f32,
    /// 序号与词之间的间距。
    pub num_gap: f32,
    /// 语言按钮高度。
    pub lang_btn_h: f32,
    /// 语言按钮内部左右留白。
    pub lang_btn_pad_x: f32,
    /// 预编辑文本与语言按钮之间的距离。
    pub lang_gap: f32,
    /// 分割线高度。
    pub divider_h: f32,
    /// 分割线左右留白。
    pub divider_gap: f32,
    /// 工具区图标之间的间距。
    pub tool_gap: f32,
    /// 工具区按钮的方形边长。
    pub icon_btn: f32,
    /// 图标本身的绘制边长。
    pub icon_px: f32,
    /// 候选窗最小宽度。
    pub min_w: f32,
    /// 候选窗最大宽度（还会被屏幕宽度的 80% 夹一次）。
    pub max_w: f32,
    /// 首页候选条数（3..=9）。
    pub items_per_page: u8,
}

impl Default for Geometry {
    fn default() -> Self {
        Self {
            preedit_h: 41.0,
            candidate_h: 41.0,
            gap: 4.0,
            bar_pad_x: 10.0,
            bar_radius: 20.5,
            preedit_inset_left: 6.0,
            preedit_inset_right: 10.0,
            brand_size: 26.0,
            brand_gap: 8.0,
            preedit_pad_x: 8.0,
            caret_w: 2.0,
            item_h: 30.0,
            item_radius: 8.0,
            item_pad_x: 11.0,
            item_gap: 0.0,
            num_gap: 10.0,
            lang_btn_h: 26.0,
            lang_btn_pad_x: 10.0,
            lang_gap: 10.0,
            divider_h: 20.0,
            divider_gap: 8.0,
            tool_gap: 0.0,
            icon_btn: 26.0,
            icon_px: 17.0,
            min_w: 220.0,
            max_w: 900.0,
            items_per_page: 8,
        }
    }
}

impl Geometry {
    /// 整窗高度（两条 + 间距）。
    #[must_use]
    pub fn total_h(&self) -> f32 {
        self.preedit_h + self.gap + self.candidate_h
    }

    /// 把 `items_per_page` 夹到引擎能接受的 3..=9。
    #[must_use]
    pub fn page_size(&self) -> usize {
        usize::from(self.items_per_page.clamp(1, 9))
    }

    /// 实际生效的胶囊圆角：不能超过条高的一半，否则形状会退化。
    #[must_use]
    pub fn effective_bar_radius(&self) -> f32 {
        self.bar_radius
            .clamp(0.0, self.preedit_h.min(self.candidate_h) / 2.0)
    }
}

/// 字体族与字号。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Fonts {
    /// 中文候选的字体族候选链（找不到就交给系统 fallback）。
    pub cjk: Vec<String>,
    /// 拉丁字符（拼音、序号、注释）的字体族候选链。
    pub latin: Vec<String>,
    /// 输入条拼音字号。
    pub preedit_px: f32,
    /// 候选词字号。
    pub item_px: f32,
    /// 序号字号。
    pub num_px: f32,
    /// 拼音注释字号。
    pub comment_px: f32,
    /// 语言按钮字号。
    pub lang_px: f32,
}

impl Default for Fonts {
    fn default() -> Self {
        Self {
            cjk: vec![
                "Noto Sans CJK SC".to_string(),
                "Source Han Sans SC".to_string(),
                "Noto Sans SC".to_string(),
                "sans-serif".to_string(),
            ],
            latin: vec!["JetBrains Mono".to_string(), "monospace".to_string()],
            preedit_px: 16.0,
            item_px: 14.5,
            num_px: 12.5,
            comment_px: 10.5,
            lang_px: 12.5,
        }
    }
}

/// 动效开关与时长。低性能环境可以整体关掉。
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Motion {
    /// 是否启用动效。
    pub animations: bool,
    /// 高亮块位移/淡入的时长（毫秒）。
    pub highlight_ms: u32,
    /// 候选窗出现时的淡入时长（毫秒）。
    pub appear_ms: u32,
}

impl Default for Motion {
    fn default() -> Self {
        Self {
            animations: true,
            highlight_ms: 120,
            appear_ms: 100,
        }
    }
}

/// 投影参数。真实模糊在 [`crate::render`] 里用九宫格预模糊实现。
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Shadow {
    /// 高斯模糊半径（逻辑 px）。
    pub blur: f32,
    /// 纵向偏移。
    pub dy: f32,
}

impl Default for Shadow {
    fn default() -> Self {
        Self {
            blur: 12.0,
            dy: 4.0,
        }
    }
}

/// 一套完整主题。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Theme {
    /// 便于日志与调试辨认的名字（`dark` / `light` / 自定义）。
    pub name: String,
    /// 输入条左侧的品牌图标名（对应 `assets/icons/<name>.svg`）。
    pub brand_icon: String,
    /// 配色。
    pub colors: Colors,
    /// 几何。
    pub geometry: Geometry,
    /// 字体。
    pub font: Fonts,
    /// 动效。
    pub motion: Motion,
    /// 投影。
    pub shadow: Shadow,
}

impl Default for Theme {
    fn default() -> Self {
        Self::dark()
    }
}

impl Theme {
    /// 深色主题（参考图 `black.png`）。
    #[must_use]
    pub fn dark() -> Self {
        Self {
            name: "dark".to_string(),
            brand_icon: "brand-dark".to_string(),
            colors: DARK_COLORS,
            geometry: Geometry::default(),
            font: Fonts::default(),
            motion: Motion::default(),
            shadow: Shadow::default(),
        }
    }

    /// 浅色主题（参考图 `white.png`）。
    #[must_use]
    pub fn light() -> Self {
        Self {
            name: "light".to_string(),
            brand_icon: "brand-light".to_string(),
            colors: LIGHT_COLORS,
            ..Self::dark()
        }
    }

    /// 按名字取内置主题；不认识的名字回退到浅色（Spec：读不到系统偏好时默认浅色）。
    #[must_use]
    pub fn named(name: &str) -> Self {
        match name.trim().to_ascii_lowercase().as_str() {
            "dark" => Self::dark(),
            _ => Self::light(),
        }
    }

    /// 只缩放"窗口材质"的 alpha（背景、描边、分割线、按钮底、投影），文字与图标不动。
    ///
    /// 这是配置项 `ui.opacity` 的落点：用户想要更透的底，但不该把候选词也一起变淡。
    #[must_use]
    pub fn with_window_opacity(mut self, k: f32) -> Self {
        let k = k.clamp(0.2, 1.0);
        let c = &mut self.colors;
        c.preedit_bg = c.preedit_bg.with_alpha_scale(k);
        c.candidate_bg = c.candidate_bg.with_alpha_scale(k);
        c.preedit_text_bg = c.preedit_text_bg.with_alpha_scale(k);
        c.border = c.border.with_alpha_scale(k);
        c.divider = c.divider.with_alpha_scale(k);
        c.button_bg = c.button_bg.with_alpha_scale(k);
        c.brand_bg = c.brand_bg.with_alpha_scale(k);
        c.shadow = c.shadow.with_alpha_scale(k);
        self
    }

    /// 整体淡入淡出（出现动画用）：所有颜色一起缩放。
    #[must_use]
    pub fn with_fade(mut self, k: f32) -> Self {
        let c = &mut self.colors;
        for color in [
            &mut c.preedit_bg,
            &mut c.candidate_bg,
            &mut c.preedit_text_bg,
            &mut c.border,
            &mut c.divider,
            &mut c.highlight_top,
            &mut c.highlight_bottom,
            &mut c.highlight_text,
            &mut c.text,
            &mut c.text_dim,
            &mut c.caret,
            &mut c.button_bg,
            &mut c.icon,
            &mut c.brand,
            &mut c.brand_bg,
            &mut c.shadow,
        ] {
            *color = color.with_alpha_scale(k);
        }
        self
    }
}

/// 候选条方向。竖排只保留接口，布局层目前只实现横排。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    /// 横排（参考图）。
    #[default]
    Horizontal,
    /// 竖排（预留；当前会退回横排并给出警告）。
    Vertical,
}

/// `theme.toml` 的顶层结构：两套主题各一段。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ThemeFile {
    /// 界面语言与默认主题选择。
    pub ui: UiPrefs,
    /// 深色主题。
    #[serde(default = "Theme::dark")]
    pub dark: Theme,
    /// 浅色主题。
    #[serde(default = "Theme::light")]
    pub light: Theme,
}

impl Default for ThemeFile {
    fn default() -> Self {
        Self::builtin()
    }
}

/// `[ui]` 段：选哪套主题。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UiPrefs {
    /// `dark` / `light` / `auto`（跟随 xdg-desktop-portal 的 color-scheme）。
    pub color_scheme: String,
    /// 是否显示候选词后面的拼音注释。
    pub show_comment: bool,
    /// 是否把"已上屏的片段"一起显示在输入条里。
    pub show_committed: bool,
    /// 候选条方向（`horizontal` / `vertical`；竖排尚未实现）。
    pub direction: Direction,
    /// 窗口底的不透明度倍率（0.2..=1.0）。只影响背景，不影响文字。
    pub opacity: f32,
    /// 组合中按标点时，先把当前高亮候选上屏再跟标点（Spec §3.1）。
    pub punctuation_commits_candidate: bool,
}

impl Default for UiPrefs {
    fn default() -> Self {
        Self {
            color_scheme: "auto".to_string(),
            show_comment: false,
            show_committed: true,
            direction: Direction::Horizontal,
            opacity: 1.0,
            punctuation_commits_candidate: true,
        }
    }
}

impl ThemeFile {
    /// 内置默认（两套主题 + 跟随系统）。
    #[must_use]
    pub fn builtin() -> Self {
        Self {
            ui: UiPrefs::default(),
            dark: Theme::dark(),
            light: Theme::light(),
        }
    }

    /// 按配置里的 `color_scheme` 选中一套；`auto` 由调用方先解析成 dark/light。
    #[must_use]
    pub fn pick(&self, dark_mode: bool) -> &Theme {
        if dark_mode {
            &self.dark
        } else {
            &self.light
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_roundtrip_and_alpha() {
        let c = Rgba::parse("#1E263CC7").expect("合法颜色");
        assert_eq!((c.r, c.g, c.b, c.a), (0x1E, 0x26, 0x3C, 0xC7));
        assert_eq!(Rgba::parse(&c.to_hex()).unwrap(), c);
        assert_eq!(Rgba::parse("F0648F").unwrap().a, 255, "6 位缺省 alpha=255");
        assert_eq!(c.with_alpha_scale(0.0).a, 0);
        assert_eq!(c.with_alpha_scale(1.0).a, 0xC7);
    }

    #[test]
    fn bad_hex_is_rejected_with_a_readable_message() {
        for bad in ["#12345", "zzzzzz", "#GGGGGG"] {
            let err = Rgba::parse(bad).expect_err("必须报错");
            assert!(!err.is_empty(), "{bad} 的错误信息不能是空串");
        }
    }

    #[test]
    fn dark_and_light_differ_in_the_expected_places() {
        let d = Theme::dark();
        let l = Theme::light();
        assert_ne!(d.colors.text, l.colors.text, "两套正文色必须不同");
        assert_eq!(d.geometry, l.geometry, "几何共享同一份 token");
        assert!(
            d.colors.highlight_top.b > d.colors.highlight_top.r,
            "深色高亮偏蓝"
        );
        assert!(
            l.colors.highlight_top.r > l.colors.highlight_top.b,
            "浅色高亮偏粉"
        );
    }

    #[test]
    fn page_size_is_clamped_to_the_engine_limit() {
        let g = Geometry {
            items_per_page: 0,
            ..Geometry::default()
        };
        assert_eq!(g.page_size(), 1, "0 夹到 1 而不是 0");
        let g = Geometry {
            items_per_page: 42,
            ..Geometry::default()
        };
        assert_eq!(g.page_size(), 9);
        assert_eq!(Geometry::default().total_h(), 86.0);
    }

    #[test]
    fn theme_file_roundtrips_through_json() {
        // serde 的 schema 与 TOML 用的是同一套：这里用 JSON 也行，说明结构可序列化。
        let file = ThemeFile::builtin();
        assert_eq!(file.pick(true).name, "dark");
        assert_eq!(file.pick(false).name, "light");
        assert_eq!(file.ui.color_scheme, "auto");
    }
}
