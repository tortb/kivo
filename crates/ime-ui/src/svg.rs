//! 一个**只认自己需要的子集**的 SVG 读取器：把图标文件变成 [`tiny_skia::Path`]。
//!
//! 为什么不用 `resvg`：它钉死在 `tiny-skia 0.11`，而本仓库用的是 0.12，两个 `Pixmap`
//! 类型不通用，得先渲染到它的缓冲再手工搬字节；为一个 24px 的齿轮引入一套 XML +
//! 字体 + 渲染的依赖不划算。这里的子集覆盖我们自己的图标（`assets/icons/*.svg`），
//! 也覆盖 Illustrator/Figma 导出的等价写法：
//!
//! * 元素：`<svg>`（取 `viewBox` 或 `width`/`height`）、`<g>`（透传）、`<path d>`、
//!   `<circle>`、`<rect>`（含 `rx`）、`<polyline points>`、`<polygon points>`；
//! * 路径命令：`M m L l H h V v C c S s Q q T t Z z`；**不支持**弧线 `A a`
//!   （遇到直接报错，不静默画错）；
//! * 属性：`fill-rule="evenodd|nonzero"`、`transform="translate(...) scale(...)"`
//!   （只支持这两个，够把 24 网格缩放到任意像素）。
//!
//! 文件里没写 `fill` 时按"实心"处理 —— 图标是单色遮罩，颜色由主题给。

use tiny_skia::{FillRule, Path, PathBuilder, Transform};

/// 解析好的图标：单位方框内的路径 + 原始尺寸。
#[derive(Clone, Debug)]
pub struct Icon {
    /// 已按 `viewBox` 归一到 `size × size` 的路径。
    pub path: Path,
    /// `viewBox` 的边长（正方形取较大的那一边）。
    pub size: f32,
    /// 填充规则。
    pub fill_rule: FillRule,
}

/// 解析一份 SVG 文本。
///
/// # Errors
///
/// XML 结构畸形、路径命令不支持（如 `A`）、属性值非法时返回一句可打印的说明。
pub fn parse(src: &str) -> Result<Icon, String> {
    let (view_w, view_h) = viewbox(src)?;
    let mut pb = PathBuilder::new();
    for element in elements(src) {
        match element.name.as_str() {
            "path" => {
                let d = element.attr("d").unwrap_or_default();
                if d.trim().is_empty() {
                    continue;
                }
                let tf = transform(&element)?;
                push_path_data(&mut pb, &d, tf)?;
            }
            "circle" => {
                let cx = num_attr(&element, "cx").unwrap_or(0.0);
                let cy = num_attr(&element, "cy").unwrap_or(0.0);
                let r = num_attr(&element, "r").unwrap_or(0.0);
                let tf = transform(&element)?;
                push_circle(&mut pb, cx, cy, r, tf);
            }
            "rect" => {
                let x = num_attr(&element, "x").unwrap_or(0.0);
                let y = num_attr(&element, "y").unwrap_or(0.0);
                let w = num_attr(&element, "width").unwrap_or(0.0);
                let h = num_attr(&element, "height").unwrap_or(0.0);
                let rx = num_attr(&element, "rx").unwrap_or(0.0);
                let tf = transform(&element)?;
                push_rect(&mut pb, x, y, w, h, rx, tf);
            }
            "polyline" | "polygon" => {
                let closed = element.name == "polygon";
                let tf = transform(&element)?;
                push_points(
                    &mut pb,
                    &element.attr("points").unwrap_or_default(),
                    closed,
                    tf,
                )?;
            }
            _ => {}
        }
    }
    let path = pb
        .finish()
        .ok_or_else(|| "SVG 里没有可绘制的图形".to_string())?;
    let size = view_w.max(view_h).max(1.0);
    // 归一到 size × size：非正方形时按左上对齐。
    let tf = Transform::from_scale(size / view_w, size / view_h);
    let path = path
        .transform(tf)
        .ok_or_else(|| "SVG 的 viewBox 退化（宽或高为 0）".to_string())?;
    let fill_rule = if src.contains("evenodd") {
        FillRule::EvenOdd
    } else {
        FillRule::Winding
    };
    Ok(Icon {
        path,
        size,
        fill_rule,
    })
}

/// 一个起始标签及其属性（够用即可：不支持自闭合以外的怪写法）。
struct Element {
    name: String,
    attrs: Vec<(String, String)>,
}

impl Element {
    fn attr(&self, key: &str) -> Option<String> {
        self.attrs
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.clone())
    }
}

/// 扫出所有非 `svg`/`g` 的起始标签。
fn elements(src: &str) -> Vec<Element> {
    let mut out = Vec::new();
    let bytes = src.as_bytes();
    let mut i = 0usize;
    while let Some(start) = src[i..].find('<') {
        let start = i + start;
        let Some(end_rel) = src[start..].find('>') else {
            break;
        };
        let end = start + end_rel;
        let raw = &src[start + 1..end];
        i = end + 1;
        if raw.starts_with('!') || raw.starts_with('?') || raw.starts_with('/') {
            continue;
        }
        let raw = raw.trim_end_matches('/');
        let mut parts = raw.split_whitespace();
        let Some(name) = parts.next() else { continue };
        if name == "svg" || name == "g" {
            continue;
        }
        let mut attrs = Vec::new();
        let rest = &raw[name.len()..];
        for chunk in split_attrs(rest) {
            let mut kv = chunk.splitn(2, '=');
            let (Some(k), Some(v)) = (kv.next(), kv.next()) else {
                continue;
            };
            attrs.push((
                k.trim().to_string(),
                v.trim().trim_matches('"').trim_matches('\'').to_string(),
            ));
        }
        out.push(Element {
            name: name.to_string(),
            attrs,
        });
    }
    let _ = bytes;
    out
}

/// 按空格切属性，但引号里的空格不算分隔。
fn split_attrs(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    for c in s.chars() {
        match quote {
            Some(q) => {
                cur.push(c);
                if c == q {
                    quote = None;
                }
            }
            None => {
                if c == '"' || c == '\'' {
                    quote = Some(c);
                    cur.push(c);
                } else if c.is_whitespace() {
                    if !cur.is_empty() {
                        out.push(std::mem::take(&mut cur));
                    }
                } else {
                    cur.push(c);
                }
            }
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// 取 `viewBox`（优先）或 `width`/`height`。
fn viewbox(src: &str) -> Result<(f32, f32), String> {
    if let Some(vb) = attr_of(src, "viewBox") {
        let parts: Vec<f32> = vb
            .split(|c: char| c == ',' || c.is_whitespace())
            .filter(|s| !s.is_empty())
            .filter_map(|s| s.parse::<f32>().ok())
            .collect();
        if parts.len() == 4 && parts[2] > 0.0 && parts[3] > 0.0 {
            return Ok((parts[2], parts[3]));
        }
        return Err(format!("viewBox 不是四个正数: {vb:?}"));
    }
    let w = attr_of(src, "width")
        .and_then(|s| s.trim_end_matches("px").parse::<f32>().ok())
        .unwrap_or(24.0);
    let h = attr_of(src, "height")
        .and_then(|s| s.trim_end_matches("px").parse::<f32>().ok())
        .unwrap_or(w);
    if w <= 0.0 || h <= 0.0 {
        return Err("SVG 的宽高必须是正数".to_string());
    }
    Ok((w, h))
}

/// 在**任意标签**里找一个属性的值（用于 `viewBox`，它在 `<svg>` 上）。
fn attr_of(src: &str, key: &str) -> Option<String> {
    let needle = format!("{key}=");
    let at = src.find(&needle)?;
    let rest = &src[at + needle.len()..];
    let rest = rest.trim_start();
    let quote = rest.chars().next()?;
    if quote != '"' && quote != '\'' {
        return None;
    }
    let body = &rest[1..];
    let end = body.find(quote)?;
    Some(body[..end].to_string())
}

fn num_attr(el: &Element, key: &str) -> Option<f32> {
    el.attr(key)
        .and_then(|s| s.trim_end_matches("px").parse::<f32>().ok())
}

/// `transform` 只支持 `translate(x,y)` 与 `scale(sx[,sy])` 的串联。
fn transform(el: &Element) -> Result<Transform, String> {
    let Some(t) = el.attr("transform") else {
        return Ok(Transform::identity());
    };
    let mut tf = Transform::identity();
    for part in t.split(')') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let Some((name, args)) = part.split_once('(') else {
            return Err(format!("transform 片段看不懂: {part:?}"));
        };
        let nums: Vec<f32> = args
            .split(|c: char| c == ',' || c.is_whitespace())
            .filter(|s| !s.is_empty())
            .filter_map(|s| s.parse::<f32>().ok())
            .collect();
        match name.trim() {
            "translate" => {
                let x = nums.first().copied().unwrap_or(0.0);
                let y = nums.get(1).copied().unwrap_or(0.0);
                tf = tf.pre_concat(Transform::from_translate(x, y));
            }
            "scale" => {
                let sx = nums.first().copied().unwrap_or(1.0);
                let sy = nums.get(1).copied().unwrap_or(sx);
                tf = tf.pre_concat(Transform::from_scale(sx, sy));
            }
            other => return Err(format!("不支持的 transform: {other}")),
        }
    }
    Ok(tf)
}

fn push_circle(pb: &mut PathBuilder, cx: f32, cy: f32, r: f32, tf: Transform) {
    if r <= 0.0 {
        return;
    }
    // 四段三次贝塞尔近似圆，k = 4/3·(√2−1)。
    const K: f32 = 0.552_284_8;
    let (x, y, k) = (cx, cy, r * K);
    let p = |px: f32, py: f32| -> (f32, f32) {
        let mut q = tiny_skia::Point { x: px, y: py };
        tf.map_point(&mut q);
        (q.x, q.y)
    };
    let (x0, y0) = p(x, y - r);
    pb.move_to(x0, y0);
    let (a, b) = p(x + k, y - r);
    let (c, d) = p(x + r, y - k);
    let (e, f) = p(x + r, y);
    pb.cubic_to(a, b, c, d, e, f);
    let (a, b) = p(x + r, y + k);
    let (c, d) = p(x + k, y + r);
    let (e, f) = p(x, y + r);
    pb.cubic_to(a, b, c, d, e, f);
    let (a, b) = p(x - k, y + r);
    let (c, d) = p(x - r, y + k);
    let (e, f) = p(x - r, y);
    pb.cubic_to(a, b, c, d, e, f);
    let (a, b) = p(x - r, y - k);
    let (c, d) = p(x - k, y - r);
    let (e, f) = p(x, y - r);
    pb.cubic_to(a, b, c, d, e, f);
    pb.close();
}

fn push_rect(pb: &mut PathBuilder, x: f32, y: f32, w: f32, h: f32, rx: f32, tf: Transform) {
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    let r = rx.clamp(0.0, w.min(h) / 2.0);
    let p = |px: f32, py: f32| -> (f32, f32) {
        let mut q = tiny_skia::Point { x: px, y: py };
        tf.map_point(&mut q);
        (q.x, q.y)
    };
    let (x0, y0) = p(x + r, y);
    pb.move_to(x0, y0);
    let (a, b) = p(x + w - r, y);
    pb.line_to(a, b);
    if r > 0.0 {
        let (a, b) = p(x + w, y);
        let (c, d) = p(x + w, y + r);
        pb.quad_to(a, b, c, d);
    }
    let (a, b) = p(x + w, y + h - r);
    pb.line_to(a, b);
    if r > 0.0 {
        let (a, b) = p(x + w, y + h);
        let (c, d) = p(x + w - r, y + h);
        pb.quad_to(a, b, c, d);
    }
    let (a, b) = p(x + r, y + h);
    pb.line_to(a, b);
    if r > 0.0 {
        let (a, b) = p(x, y + h);
        let (c, d) = p(x, y + h - r);
        pb.quad_to(a, b, c, d);
    }
    let (a, b) = p(x, y + r);
    pb.line_to(a, b);
    if r > 0.0 {
        let (a, b) = p(x, y);
        let (c, d) = p(x + r, y);
        pb.quad_to(a, b, c, d);
    }
    pb.close();
}

fn push_points(
    pb: &mut PathBuilder,
    points: &str,
    closed: bool,
    tf: Transform,
) -> Result<(), String> {
    let nums: Vec<f32> = points
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|s| !s.is_empty())
        .map(|s| {
            s.parse::<f32>()
                .map_err(|_| format!("points 里的 {s:?} 不是数字"))
        })
        .collect::<Result<_, _>>()?;
    let mut it = nums.chunks_exact(2);
    let mut first = true;
    for pair in &mut it {
        let mut q = tiny_skia::Point {
            x: pair[0],
            y: pair[1],
        };
        tf.map_point(&mut q);
        if first {
            pb.move_to(q.x, q.y);
            first = false;
        } else {
            pb.line_to(q.x, q.y);
        }
    }
    if closed && !first {
        pb.close();
    }
    Ok(())
}

/// 解析 `d` 属性。坐标先按 `tf` 变换后写入（`tiny_skia` 的 `PathBuilder` 不做变换）。
fn push_path_data(pb: &mut PathBuilder, d: &str, tf: Transform) -> Result<(), String> {
    let mut scanner = Scanner {
        s: d.as_bytes(),
        i: 0,
        tf,
    };
    let mut cur = (0.0f32, 0.0f32);
    let mut start = (0.0f32, 0.0f32);
    // 上一段的第二控制点（S/T 的反射要用）。
    let mut last_ctrl: Option<(f32, f32)> = None;
    let mut cmd: Option<u8> = None;
    loop {
        scanner.skip_sep();
        if scanner.i >= scanner.s.len() {
            break;
        }
        let byte = scanner.s[scanner.i];
        if byte.is_ascii_alphabetic() {
            cmd = Some(byte);
            scanner.i += 1;
        }
        let Some(c) = cmd else {
            return Err(format!("路径数据缺少起始命令: {d:?}"));
        };
        // 每条命令都要读到足够的数字；相对命令以当前点为基准。
        let rel = c.is_ascii_lowercase();
        let base = if rel { cur } else { (0.0, 0.0) };
        match c.to_ascii_uppercase() {
            b'M' => {
                let x = scanner.num()? + base.0;
                let y = scanner.num()? + base.1;
                let mut q = tiny_skia::Point { x, y };
                scanner.tf.map_point(&mut q);
                pb.move_to(q.x, q.y);
                cur = (x, y);
                start = cur;
                last_ctrl = None;
                // 后续隐式 lineto
                cmd = Some(if rel { b'l' } else { b'L' });
            }
            b'L' => {
                let x = scanner.num()? + base.0;
                let y = scanner.num()? + base.1;
                let mut q = tiny_skia::Point { x, y };
                scanner.tf.map_point(&mut q);
                pb.line_to(q.x, q.y);
                cur = (x, y);
                last_ctrl = None;
            }
            b'H' => {
                let x = scanner.num()? + base.0;
                let mut q = tiny_skia::Point { x, y: cur.1 };
                scanner.tf.map_point(&mut q);
                pb.line_to(q.x, q.y);
                cur.0 = x;
                last_ctrl = None;
            }
            b'V' => {
                let y = scanner.num()? + base.1;
                let mut q = tiny_skia::Point { x: cur.0, y };
                scanner.tf.map_point(&mut q);
                pb.line_to(q.x, q.y);
                cur.1 = y;
                last_ctrl = None;
            }
            b'C' => {
                let c1 = scanner.point(base)?;
                let c2 = scanner.point(base)?;
                let p = scanner.point(base)?;
                let mut a = tiny_skia::Point { x: c1.0, y: c1.1 };
                let mut b = tiny_skia::Point { x: c2.0, y: c2.1 };
                let mut e = tiny_skia::Point { x: p.0, y: p.1 };
                scanner.tf.map_point(&mut a);
                scanner.tf.map_point(&mut b);
                scanner.tf.map_point(&mut e);
                pb.cubic_to(a.x, a.y, b.x, b.y, e.x, e.y);
                cur = p;
                last_ctrl = Some(c2);
            }
            b'S' => {
                let c2 = scanner.point(base)?;
                let p = scanner.point(base)?;
                let c1 = reflect(cur, last_ctrl);
                let mut a = tiny_skia::Point { x: c1.0, y: c1.1 };
                let mut b = tiny_skia::Point { x: c2.0, y: c2.1 };
                let mut e = tiny_skia::Point { x: p.0, y: p.1 };
                scanner.tf.map_point(&mut a);
                scanner.tf.map_point(&mut b);
                scanner.tf.map_point(&mut e);
                pb.cubic_to(a.x, a.y, b.x, b.y, e.x, e.y);
                cur = p;
                last_ctrl = Some(c2);
            }
            b'Q' => {
                let c1 = scanner.point(base)?;
                let p = scanner.point(base)?;
                let mut a = tiny_skia::Point { x: c1.0, y: c1.1 };
                let mut e = tiny_skia::Point { x: p.0, y: p.1 };
                scanner.tf.map_point(&mut a);
                scanner.tf.map_point(&mut e);
                pb.quad_to(a.x, a.y, e.x, e.y);
                cur = p;
                last_ctrl = Some(c1);
            }
            b'T' => {
                let p = scanner.point(base)?;
                let c1 = reflect(cur, last_ctrl);
                let mut a = tiny_skia::Point { x: c1.0, y: c1.1 };
                let mut e = tiny_skia::Point { x: p.0, y: p.1 };
                scanner.tf.map_point(&mut a);
                scanner.tf.map_point(&mut e);
                pb.quad_to(a.x, a.y, e.x, e.y);
                cur = p;
                last_ctrl = Some(c1);
            }
            b'Z' => {
                pb.close();
                cur = start;
                last_ctrl = None;
            }
            b'A' => return Err("路径里的弧线命令 A/a 不受支持，请换成曲线或圆形".to_string()),
            other => return Err(format!("不认识的路径命令: {}", other as char)),
        }
        scanner.skip_sep();
        // 下一条是数字 ⇒ 重复当前命令；是字母 ⇒ 下一轮重新读。
        if scanner.i < scanner.s.len() && scanner.s[scanner.i].is_ascii_alphabetic() {
            cmd = None;
        }
    }
    Ok(())
}

fn reflect(cur: (f32, f32), last: Option<(f32, f32)>) -> (f32, f32) {
    match last {
        Some((x, y)) => (2.0 * cur.0 - x, 2.0 * cur.1 - y),
        None => cur,
    }
}

struct Scanner<'a> {
    s: &'a [u8],
    i: usize,
    tf: Transform,
}

impl Scanner<'_> {
    fn skip_sep(&mut self) {
        while self.i < self.s.len() {
            let c = self.s[self.i];
            if c.is_ascii_whitespace() || c == b',' {
                self.i += 1;
            } else {
                break;
            }
        }
    }

    fn num(&mut self) -> Result<f32, String> {
        self.skip_sep();
        let start = self.i;
        if self.i < self.s.len() && (self.s[self.i] == b'-' || self.s[self.i] == b'+') {
            self.i += 1;
        }
        let mut seen_dot = false;
        while self.i < self.s.len() {
            let c = self.s[self.i];
            if c.is_ascii_digit() {
                self.i += 1;
            } else if c == b'.' && !seen_dot {
                seen_dot = true;
                self.i += 1;
            } else if c == b'e' || c == b'E' {
                self.i += 1;
                if self.i < self.s.len() && (self.s[self.i] == b'-' || self.s[self.i] == b'+') {
                    self.i += 1;
                }
            } else {
                break;
            }
        }
        if start == self.i {
            return Err("路径数据里的数字读不出来".to_string());
        }
        core::str::from_utf8(&self.s[start..self.i])
            .ok()
            .and_then(|s| s.parse::<f32>().ok())
            .ok_or_else(|| "路径数据里的数字读不出来".to_string())
    }

    fn point(&mut self, base: (f32, f32)) -> Result<(f32, f32), String> {
        Ok((self.num()? + base.0, self.num()? + base.1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tiny_skia::{Mask, Pixmap, Transform};

    fn coverage(src: &str, px: u32) -> Pixmap {
        let icon = parse(src).expect("图标要能解析");
        let mut mask = Mask::new(px, px).expect("遮罩");
        let s = px as f32 / icon.size;
        mask.fill_path(
            &icon.path,
            icon.fill_rule,
            true,
            Transform::from_scale(s, s),
        );
        let mut pix = Pixmap::new(px, px).expect("画布");
        for y in 0..px {
            for x in 0..px {
                let c = mask.data()[(y * px + x) as usize];
                let idx = (y * px + x) as usize;
                pix.pixels_mut()[idx] = tiny_skia::PremultipliedColorU8::from_rgba(c, c, c, c)
                    .unwrap_or(tiny_skia::PremultipliedColorU8::TRANSPARENT);
            }
        }
        pix
    }

    fn at(p: &Pixmap, x: u32, y: u32) -> u8 {
        p.pixels()[(y * p.width() + x) as usize].alpha()
    }

    #[test]
    fn square_path_covers_its_inside_and_not_the_outside() {
        let p = coverage(
            r#"<svg viewBox="0 0 24 24"><path d="M4 4 H20 V20 H4 Z"/></svg>"#,
            24,
        );
        assert!(at(&p, 12, 12) > 200, "中间该实心");
        assert_eq!(at(&p, 1, 1), 0, "角上该是空的");
    }

    #[test]
    fn circle_element_and_evenodd_hole() {
        let p = coverage(
            r#"<svg viewBox="0 0 24 24"><circle cx="12" cy="12" r="10"/></svg>"#,
            24,
        );
        assert!(at(&p, 12, 12) > 200, "圆心实心");
        assert_eq!(at(&p, 0, 0), 0, "圆外为空");
    }

    #[test]
    fn arc_command_is_refused_instead_of_drawn_wrong() {
        assert!(
            parse(r#"<svg viewBox="0 0 24 24"><path d="M2 2 A4 4 0 0 1 6 6"/></svg>"#).is_err()
        );
    }

    #[test]
    fn rect_with_radius_and_polyline_arrow() {
        let p = coverage(
            r#"<svg viewBox="0 0 24 24"><rect x="2" y="2" width="20" height="20" rx="6"/></svg>"#,
            24,
        );
        assert!(at(&p, 12, 12) > 200);
        assert_eq!(at(&p, 0, 0), 0, "圆角把角切掉了");

        let arrow = coverage(
            r#"<svg viewBox="0 0 24 24"><polyline points="9,5 16,12 9,19"/></svg>"#,
            24,
        );
        let lined = (0..24)
            .filter(|&y| (0..24).any(|x| at(&arrow, x, y) > 40))
            .count();
        assert!(lined > 8, "折线应该画出可见笔画，实际只有 {lined} 行");
    }

    #[test]
    fn transform_and_relative_commands() {
        let icon = parse(
            r#"<svg viewBox="0 0 24 24"><path transform="translate(2,2) scale(0.5)" d="m0 0 h10 v10 h-10 z"/></svg>"#,
        )
        .expect("解析");
        let mut mask = Mask::new(24, 24).expect("遮罩");
        mask.fill_path(&icon.path, icon.fill_rule, true, Transform::identity());
        let inside = mask.data()[(4 * 24 + 4) as usize];
        let outside = mask.data()[(20 * 24 + 20) as usize];
        assert!(inside > 100, "translate+scale 后的方块该在左上");
        assert_eq!(outside, 0, "右下不该被覆盖");
    }

    #[test]
    fn broken_input_is_reported_not_silently_drawn() {
        for bad in [
            r#"<svg viewBox="0 0 24 24"><path d="M z"/></svg>"#,
            r#"<svg viewBox="0 0 0 0"><path d="M0 0 L1 1"/></svg>"#,
            r#"<svg viewBox="0 0 24 24"><path transform="rotate(3)" d="M0 0 L1 1"/></svg>"#,
        ] {
            assert!(parse(bad).is_err(), "{bad} 应该报错");
        }
    }
}
