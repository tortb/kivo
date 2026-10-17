//! 主题与几何：全部数值来自 `docs/phase-6.md` §3 对三张参考 PNG 的**实测**，不是目测。
//!
//! 两套东西分开放是有原因的：几何决定"像不像"（可断言），配色决定"对不对"（也可断言），
//! 而渲染逻辑不该关心任何一个的具体值。

use tiny_skia::ColorU8;

/// 一套主题用到的全部颜色（Spec 阶段 7 任务 4："一个配置结构描述全部样式"）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Colors {
    /// preedit 胶囊底色。
    pub preedit_bg: ColorU8,
    /// 候选条底色。
    pub candidate_bg: ColorU8,
    /// 高亮块底色（序号 + 词反白在上面）。
    pub highlight: ColorU8,
    /// 正文色。
    pub text: ColorU8,
    /// 弱化色（序号、拼音注释）。
    pub text_dim: ColorU8,
}

/// 逻辑像素下的布局尺寸（§3 表里"逻辑 px"那一列，÷2 折算后的值）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Geometry {
    /// preedit 条高。
    pub preedit_h: u32,
    /// 候选条高。
    pub candidate_h: u32,
    /// 两条之间的纵向间距。
    pub gap: u32,
    /// 条内左边距（高亮块起点）。
    pub pad_left: u32,
    /// 候选项间距（序号 + 词 + 余量）。
    pub item_pitch: u32,
    /// 高亮块宽度。
    pub highlight_w: u32,
    /// 首页条数（参考图一排 8 项）。
    pub items_per_row: u32,
    /// 右端语言按钮宽度（**暂定**：参考图有这个胶囊，但它的宽度没有逐像素量过）。
    pub button_w: u32,
}

/// 投影：参考图两条各自有一层柔和暗边，这里用"偏移一点点的半透明胶囊"近似。
///
/// 偏移与透明度都是**暂定值**（图上量得出"有阴影"，量不出模糊半径），
/// 所以不写进"实测"那一列。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shadow {
    /// 纵向偏移（逻辑 px）。
    pub dy: u32,
    /// 不透明度（0..=255）。
    pub alpha: u8,
}

/// §3 实测的逻辑像素。`radius` 不单独存：全圆角胶囊的半径恒等于条高的一半。
pub const MEASURED: Geometry = Geometry {
    preedit_h: 35,
    candidate_h: 37,
    gap: 10,
    pad_left: 9,
    item_pitch: 66,
    highlight_w: 66,
    items_per_row: 8,
    button_w: 56,
};

/// 阴影参数（暂定，见 [`Shadow`]）。
pub const SOFT_SHADOW: Shadow = Shadow { dy: 2, alpha: 110 };

impl Geometry {
    /// 整张 popup 需要多大的画布：宽度按"首页有几条"算，不留右边距（参考图就是贴到图标）。
    #[must_use = "查询结果需要被使用"]
    pub fn canvas(&self, items: u32) -> (u32, u32) {
        let items = items.max(1);
        let width = self.pad_left * 2 + self.item_pitch * items;
        (width, self.preedit_h + self.gap + self.candidate_h)
    }

    /// preedit 胶囊的矩形。
    #[must_use = "查询结果需要被使用"]
    pub fn preedit_rect(&self, width: u32) -> (u32, u32, u32, u32) {
        (0, 0, width, self.preedit_h)
    }

    /// 候选条的矩形（在 preedit 下方，隔一个 `gap`）。
    #[must_use = "查询结果需要被使用"]
    pub fn candidate_rect(&self, width: u32) -> (u32, u32, u32, u32) {
        (0, self.preedit_h + self.gap, width, self.candidate_h)
    }

    /// 第 `i` 项高亮块的位置（只有被选中的那一项会画）。
    #[must_use = "查询结果需要被使用"]
    pub fn item_rect(&self, i: u32, y0: u32) -> (u32, u32, u32, u32) {
        (
            self.pad_left + self.item_pitch * i,
            y0,
            self.highlight_w,
            self.candidate_h,
        )
    }
}

/// 深蓝（参考图 310016DF）：暗色主题，也是没有 portal 时的默认值（用户裁定）。
pub const DARK: Colors = Colors {
    preedit_bg: rgb(0x25, 0x2D, 0x42),
    candidate_bg: rgb(0x1B, 0x22, 0x31),
    highlight: rgb(0x24, 0x4B, 0xB8),
    text: rgb(0xD2, 0xD4, 0xDE),
    text_dim: rgb(0x8A, 0x90, 0xA6),
};

/// 粉（参考图 3709C7DB）。
pub const PINK: Colors = Colors {
    preedit_bg: rgb(0xF7, 0xE7, 0xEF),
    candidate_bg: rgb(0xF9, 0xEA, 0xF3),
    highlight: rgb(0xF2, 0x66, 0x95),
    text: rgb(0x2A, 0x22, 0x26),
    text_dim: rgb(0x9B, 0x7A, 0x88),
};

/// 蓝灰（参考图 FA9DF5AD）= 亮色主题。
pub const LIGHT: Colors = Colors {
    preedit_bg: rgb(0xE4, 0xE9, 0xF0),
    candidate_bg: rgb(0xEB, 0xEF, 0xF6),
    highlight: rgb(0x7E, 0x97, 0xCF),
    text: rgb(0x23, 0x28, 0x30),
    text_dim: rgb(0x6E, 0x78, 0x8C),
};

const fn rgb(r: u8, g: u8, b: u8) -> ColorU8 {
    ColorU8::from_rgba(r, g, b, 255)
}

/// 一整套样式：Spec 阶段 7 任务 4 说的"一个配置结构描述全部样式"。
///
/// **哪些是实测的**：`colors` 的三套底色/高亮、`geometry` 的全部条宽间距（§3 的像素读数）。
/// **哪些不是**：两个字号 —— 参考图里量不出字号（只能量字身框），所以这里是**暂定值**，
/// 等真机上看清观感再定，别把没测过的数字写成实测。
/// 阴影（Spec 任务 4 列的一项）本轮**未实现**：`capsule` 只画了底色，没有投影。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Style {
    /// 配色。
    pub colors: Colors,
    /// 几何。
    pub geometry: Geometry,
    /// preedit 字号（逻辑 px，暂定）。
    pub preedit_px: u32,
    /// 候选项字号（逻辑 px，暂定）。
    pub item_px: u32,
    /// 拼音注释字号（逻辑 px，暂定）。
    pub comment_px: u32,
    /// 投影（暂定，见 [`Shadow`]）。
    pub shadow: Shadow,
    /// 缩放倍率（1 = 不打折；`wp_fractional_scale_v1` 给的值换算到这里）。
    pub scale: u32,
}

impl Style {
    /// 暗色（无 portal 时的默认，用户裁定）。
    pub const DARK: Self = Self {
        colors: DARK,
        geometry: MEASURED,
        preedit_px: 20,
        item_px: 18,
        comment_px: 10,
        shadow: SOFT_SHADOW,
        scale: 1,
    };

    /// 亮色。
    pub const LIGHT: Self = Self {
        colors: LIGHT,
        ..Self::DARK
    };

    /// 粉色（参考图那一套）。
    pub const PINK: Self = Self {
        colors: PINK,
        ..Self::DARK
    };

    /// 画布尺寸（已经乘过缩放倍率）。
    #[must_use = "查询结果需要被使用"]
    pub fn canvas(&self, items: u32) -> (u32, u32) {
        let (w, h) = self.geometry.canvas(items);
        (w * self.scale, h * self.scale)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 几何必须与 §3 的实测列逐项对得上：这张表就是"高度还原"的判据来源。
    #[test]
    fn geometry_matches_the_measured_reference_png() {
        assert_eq!(MEASURED.preedit_h, 35);
        assert_eq!(MEASURED.candidate_h, 37);
        assert_eq!(MEASURED.gap, 10);
        assert_eq!(MEASURED.pad_left, 9);
        assert_eq!(MEASURED.item_pitch, 66);
        assert_eq!(MEASURED.items_per_row, 8);
    }

    #[test]
    fn canvas_grows_with_the_item_count() {
        // 8 项一排：9×2 + 66×8 = 546；高 35 + 10 + 37 = 82。
        assert_eq!(MEASURED.canvas(8), (546, 82));
        assert_eq!(
            MEASURED.canvas(0),
            MEASURED.canvas(1),
            "空页也要有可画的尺寸"
        );
        let (w, _) = MEASURED.canvas(3);
        assert_eq!(
            MEASURED.item_rect(2, 45).0,
            9 + 66 * 2,
            "第 3 项的起点按 pitch 递推"
        );
        assert_eq!(w, 9 * 2 + 66 * 3);
    }

    /// 三套配色的**底与高亮**取自图上的实际取样值；文字/弱化色是按对比度定的，
    /// 所以这里只钉住能钉的三条，不把没实测过的值伪装成实测。
    #[test]
    fn palettes_keep_the_sampled_backgrounds() {
        assert_eq!(DARK.preedit_bg, rgb(0x25, 0x2D, 0x42));
        assert_eq!(DARK.candidate_bg, rgb(0x1B, 0x22, 0x31));
        assert_eq!(DARK.highlight, rgb(0x24, 0x4B, 0xB8));
        assert_eq!(PINK.highlight, rgb(0xF2, 0x66, 0x95));
        assert_eq!(LIGHT.highlight, rgb(0x7E, 0x97, 0xCF));
        assert_ne!(DARK.text, DARK.text_dim, "正文与弱化必须分得开");
        assert_ne!(LIGHT.text, LIGHT.text_dim);
    }
}
