//! # ime-config —— 配置、主题加载与热重载
//!
//! 三层职责，都**不在按键热路径上**：
//!
//! 1. [`Config`]：`theme.toml` 的完整 schema（两套主题 + 方向/透明度 + 键位）。
//! 2. [`load`]：按 XDG 顺序找文件，非法配置回退内置并给出可打印的原因。
//! 3. [`Watcher`] / [`SystemScheme`]：配置文件 mtime 轮询与 portal `color-scheme` 订阅。
//!
//! 主题 token 的**权威定义在 `ime-ui`**（`ThemeFile`）；这里只加"怎么选、何时换"。

#![forbid(unsafe_code)]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use ime_core::fuzzy::{FuzzyConfig, FuzzyToggles, GroupRule, DEFAULT_PENALTY};
use ime_core::{Arrow, BareModifier, Key};
use ime_ui::theme::{Direction, Theme, ThemeFile};
use serde::{Deserialize, Serialize};

/// 进程级的「记录逐帧耗时」开关。
///
/// 配置里的 `[advanced].perf_stats` 与旧的 `KIVO_TRACE=1` 都落到这里；
/// 前端各处只查这一个原子，避免每次打日志都读配置字符串。
static PERF_STATS: AtomicBool = AtomicBool::new(false);

/// 设置性能统计开关（启动与热重载时调用）。
pub fn set_perf_stats(on: bool) {
    PERF_STATS.store(on, Ordering::Relaxed);
}

/// 是否记录逐帧耗时等性能日志。
#[must_use]
pub fn perf_stats_enabled() -> bool {
    PERF_STATS.load(Ordering::Relaxed)
}

/// 环境变量是否强制打开性能日志（保留给排障）。
#[must_use]
pub fn perf_stats_from_env() -> bool {
    std::env::var_os("KIVO_TRACE").is_some()
}

/// 配置文件的当前版本号。
pub const CONFIG_VERSION: u32 = 2;

/// `[input].default_mode`：启动时的输入模式。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DefaultMode {
    /// 中文（拼音组合）。
    #[default]
    Chinese,
    /// 英文（按键直通）。
    English,
}

impl DefaultMode {
    /// 是否以英文启动。
    #[must_use]
    pub fn is_english(self) -> bool {
        matches!(self, Self::English)
    }
}

/// `[input].punctuation`：中文模式下的标点风格。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PunctuationStyle {
    /// 全角（中文逗号句号，引号配对）。
    #[default]
    Fullwidth,
    /// 半角（ASCII 原样）。
    Halfwidth,
}

impl PunctuationStyle {
    /// 是否半角。
    #[must_use]
    pub fn is_halfwidth(self) -> bool {
        matches!(self, Self::Halfwidth)
    }
}

/// `[input]` 段：按键语义之外的输入偏好。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct InputSettings {
    /// 每页候选数（1..=9）。`None` = 用主题几何里的值（默认 8）。
    pub page_size: Option<u8>,
    /// 启动时的输入模式。
    pub default_mode: DefaultMode,
    /// 中文标点风格。
    pub punctuation: PunctuationStyle,
}

impl Default for InputSettings {
    fn default() -> Self {
        Self {
            page_size: None,
            default_mode: DefaultMode::Chinese,
            punctuation: PunctuationStyle::Fullwidth,
        }
    }
}

/// `[fuzzy]` 段：逐条模糊音开关。
///
/// `n_ng` 是前后鼻音总开关；关掉它之后 an/ang、en/eng、in/ing 才各自生效。
/// z/zh、c/ch、s/sh 与 l/n、f/h 各自独立。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FuzzySettings {
    /// 全部 -n ↔ -ng（总开关）。
    pub n_ng: bool,
    /// an ↔ ang。
    pub an_ang: bool,
    /// en ↔ eng。
    pub en_eng: bool,
    /// in ↔ ing。
    pub in_ing: bool,
    /// l ↔ n（边鼻音）。
    pub l_n: bool,
    /// z ↔ zh。
    pub z_zh: bool,
    /// c ↔ ch。
    pub c_ch: bool,
    /// s ↔ sh。
    pub s_sh: bool,
    /// f ↔ h（唇齿音）。
    pub f_h: bool,
    /// 模糊候选的惩罚分（自然对数域）；越大越靠后。
    pub penalty: f32,
}

impl Default for FuzzySettings {
    fn default() -> Self {
        Self {
            n_ng: true,
            an_ang: true,
            en_eng: true,
            in_ing: true,
            l_n: false,
            z_zh: true,
            c_ch: true,
            s_sh: true,
            f_h: false,
            penalty: DEFAULT_PENALTY,
        }
    }
}

impl FuzzySettings {
    /// 是否至少开了一组；全关时前端根本不建 `FuzzyTable`。
    #[must_use]
    pub fn any_enabled(&self) -> bool {
        self.n_ng
            || self.an_ang
            || self.en_eng
            || self.in_ing
            || self.l_n
            || self.z_zh
            || self.c_ch
            || self.s_sh
            || self.f_h
    }

    /// 交给核心的逐条开关。
    #[must_use]
    pub fn toggles(&self) -> FuzzyToggles {
        FuzzyToggles {
            n_ng: self.n_ng,
            an_ang: self.an_ang,
            en_eng: self.en_eng,
            in_ing: self.in_ing,
            l_n: self.l_n,
            z_zh: self.z_zh,
            c_ch: self.c_ch,
            s_sh: self.s_sh,
            f_h: self.f_h,
        }
    }

    /// 交给核心的组级配置：组里只要有一项勾着就展开该组，具体变体再由 [`Self::toggles`] 过滤。
    #[must_use]
    pub fn to_config(&self) -> FuzzyConfig {
        let penalty = self.penalty.max(0.0);
        let rule = |enabled: bool| GroupRule {
            enabled,
            penalty: if enabled { penalty } else { 0.0 },
        };
        FuzzyConfig {
            nasal: rule(self.n_ng || self.an_ang || self.en_eng || self.in_ing),
            retroflex: rule(self.z_zh || self.c_ch || self.s_sh),
            lateral: rule(self.l_n),
            labiodental: rule(self.f_h),
        }
    }
}

/// 进程级日志级别。默认 Info（保留现有的一次性启动/重载日志）。
static LOG_LEVEL: AtomicU8 = AtomicU8::new(2);

/// 设置日志级别（启动与热重载时调用）。
pub fn set_log_level(level: LogLevel) {
    let byte = match level {
        LogLevel::Error => 0,
        LogLevel::Warn => 1,
        LogLevel::Info => 2,
        LogLevel::Debug => 3,
    };
    LOG_LEVEL.store(byte, Ordering::Relaxed);
}

/// 该级别的日志要不要打。`Error` 永远打（错误不能因为配置被静音）。
#[must_use]
pub fn log_enabled(level: LogLevel) -> bool {
    if matches!(level, LogLevel::Error) {
        return true;
    }
    let want = match level {
        LogLevel::Error => 0,
        LogLevel::Warn => 1,
        LogLevel::Info => 2,
        LogLevel::Debug => 3,
    };
    want <= LOG_LEVEL.load(Ordering::Relaxed)
}

/// 日志级别（前端只用来决定信息类日志打不打）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LogLevel {
    /// 只打错误。
    Error,
    /// 错误 + 警告。
    Warn,
    /// 再加配置重载、模式切换等一次性信息。
    #[default]
    Info,
    /// 再加逐帧耗时等调试信息。
    Debug,
}

/// `[advanced]` 段。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AdvancedSettings {
    /// 日志级别。
    pub log_level: LogLevel,
    /// 是否记录逐帧耗时（等价于旧的 `KIVO_TRACE=1`）。
    pub perf_stats: bool,
}

impl Default for AdvancedSettings {
    fn default() -> Self {
        Self {
            log_level: LogLevel::Info,
            perf_stats: false,
        }
    }
}

/// 安装后的系统级默认配置。
pub const SYSTEM_CONFIG: &str = "/usr/share/kivo/theme.toml";
/// 包管理器放置的站点级配置（管理员可改）。
pub const ETC_CONFIG: &str = "/etc/kivo/theme.toml";
/// 应用名（XDG 目录、systemd unit、环境变量前缀都用它）。
pub const APP_DIR: &str = "kivo";
/// 更名前的应用目录；只用于一次性迁移旧用户数据。
const LEGACY_APP_DIR: &str = "rustime";

/// 一次配置加载的来源。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    /// 读到了这个文件。
    File(PathBuf),
    /// 没有任何文件，使用内置默认值。
    Builtin,
}

impl Source {
    /// 给日志用的一行说明。
    #[must_use]
    pub fn describe(&self) -> String {
        match self {
            Self::File(path) => path.display().to_string(),
            Self::Builtin => "内置默认".to_string(),
        }
    }
}

/// 键位可以映射成的动作。只覆盖"前端替引擎翻译"的这一小组；
/// 字母、数字、空格、退格等语义键仍由引擎直接处理。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// 下一页。
    NextPage,
    /// 上一页。
    PrevPage,
    /// 选本页第 n 个（1 起；n = 2/3 由可选快捷键触发）。
    Select(u8),
}

/// `[keys]` 段。名字是不区分大小写的按键名（`minus`、`PageDown`、`right`…）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Keys {
    /// 下一页。
    pub next_page: Vec<String>,
    /// 上一页。
    pub prev_page: Vec<String>,
    /// 选第二个候选（默认关闭，`;` 是空出来的）。
    pub select_second: Option<String>,
    /// 选第三个候选（默认关闭）。
    pub select_third: Option<String>,
    /// 中英切换用的裸修饰键。目前引擎只认 `Shift`；写别的值会给出警告。
    pub toggle_mode: Vec<String>,
}

impl Default for Keys {
    fn default() -> Self {
        Self {
            next_page: strings(&["equal", "period", "PageDown", "Right"]),
            prev_page: strings(&["minus", "comma", "PageUp", "Left"]),
            select_second: None,
            select_third: None,
            toggle_mode: strings(&["Shift"]),
        }
    }
}

fn strings(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| (*s).to_string()).collect()
}

/// 按键名是否指的就是这个键。
fn name_matches(name: &str, key: Key) -> bool {
    let n = name.trim().to_ascii_lowercase();
    match key {
        Key::Symbol(c) => match n.as_str() {
            "minus" | "-" => c == '-',
            "equal" | "equals" | "=" => c == '=',
            "comma" | "," => c == ',',
            "period" | "dot" | "." => c == '.',
            "semicolon" | ";" => c == ';',
            "apostrophe" | "quote" | "'" => c == '\'',
            _ => false,
        },
        Key::PageDown => n == "pagedown" || n == "next",
        Key::PageUp => n == "pageup" || n == "prior",
        Key::Tab => n == "tab",
        Key::Arrow(Arrow::Left) => n == "left",
        Key::Arrow(Arrow::Right) => n == "right",
        Key::Arrow(Arrow::Up) => n == "up",
        Key::Arrow(Arrow::Down) => n == "down",
        Key::BareModifier(m) => matches!(
            (n.as_str(), m),
            ("shift", BareModifier::Shift)
                | ("control" | "ctrl", BareModifier::Control)
                | ("alt", BareModifier::Alt)
                | ("super" | "meta" | "win", BareModifier::Super)
        ),
        _ => false,
    }
}

impl Keys {
    /// 组合中按下的键是否应被翻译成翻页/选词动作。
    ///
    /// 组合之外一律返回 `None`：`-`、`,` 这些字符在没打字时必须原样进应用。
    #[must_use]
    pub fn action(&self, key: Key, composing: bool) -> Option<Action> {
        if !composing {
            return None;
        }
        if self.next_page.iter().any(|n| name_matches(n, key)) {
            return Some(Action::NextPage);
        }
        if self.prev_page.iter().any(|n| name_matches(n, key)) {
            return Some(Action::PrevPage);
        }
        if self
            .select_second
            .as_deref()
            .is_some_and(|n| name_matches(n, key))
        {
            return Some(Action::Select(2));
        }
        if self
            .select_third
            .as_deref()
            .is_some_and(|n| name_matches(n, key))
        {
            return Some(Action::Select(3));
        }
        None
    }

    /// 是否把 Shift 作为中英切换键（当前引擎只支持 Shift）。
    #[must_use]
    pub fn shifts_mode(&self) -> bool {
        self.toggle_mode
            .iter()
            .any(|n| name_matches(n, Key::BareModifier(BareModifier::Shift)))
    }

    /// 配置里能看出来但当前实现不支持的项（启动日志用）。
    #[must_use]
    pub fn warnings(&self) -> Vec<String> {
        let mut out = Vec::new();
        if !self.shifts_mode() {
            out.push("keys.toggle_mode 目前只支持 Shift；已忽略其他值".to_string());
        }
        let known = |n: &str| {
            [
                "minus",
                "equal",
                "equals",
                "comma",
                "period",
                "dot",
                "semicolon",
                "apostrophe",
                "quote",
                "pageup",
                "pagedown",
                "next",
                "prior",
                "tab",
                "left",
                "right",
                "up",
                "down",
                "shift",
                "control",
                "ctrl",
                "alt",
                "super",
                "meta",
                "win",
                "-",
                "=",
                ",",
                ".",
                ";",
                "'",
            ]
            .iter()
            .any(|k| n.trim().eq_ignore_ascii_case(k))
        };
        for name in self
            .next_page
            .iter()
            .chain(&self.prev_page)
            .chain(self.select_second.iter())
            .chain(self.select_third.iter())
        {
            if !known(name) {
                out.push(format!("keys 里的 {name:?} 不是已知按键名，已忽略"));
            }
        }
        out
    }
}

/// `theme.toml` 的完整内容：主题两套 + 键位 + 输入/模糊音/高级 + 版本。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// schema 版本（迁移用）。
    pub version: u32,
    /// 键位。
    pub keys: Keys,
    /// 输入偏好（页容量、默认模式、标点风格）。
    pub input: InputSettings,
    /// 模糊音逐条开关。
    pub fuzzy: FuzzySettings,
    /// 日志与性能统计。
    pub advanced: AdvancedSettings,
    /// 主题与 UI 偏好（`ui` / `dark` / `light` 三段）。
    #[serde(flatten)]
    pub theme: ThemeFile,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            version: CONFIG_VERSION,
            keys: Keys::default(),
            input: InputSettings::default(),
            fuzzy: FuzzySettings::default(),
            advanced: AdvancedSettings::default(),
            theme: ThemeFile::builtin(),
        }
    }
}

impl Config {
    /// 把 TOML 文本解析成配置。错误信息带行号，能直接打印给用户。
    ///
    /// # Errors
    ///
    /// TOML 语法或类型不对时返回 `toml` 的说明。
    pub fn parse(text: &str) -> Result<Self, String> {
        toml::from_str(text).map_err(|e| format!("配置解析失败: {e}"))
    }

    /// 按 `ui.color_scheme` 选一套主题并应用透明度。
    ///
    /// `system_dark = None` 表示读不到系统偏好；`auto` 时按 Spec 回退到浅色。
    #[must_use]
    pub fn resolve_theme(&self, system_dark: Option<bool>) -> Theme {
        let pref = std::env::var("KIVO_COLOR_SCHEME")
            .unwrap_or_else(|_| self.theme.ui.color_scheme.clone());
        match pref.trim().to_ascii_lowercase().as_str() {
            "dark" => self.theme_for(true),
            "light" => self.theme_for(false),
            "auto" | "" => self.theme_for(system_dark.unwrap_or(false)),
            _ => self.theme_for(false),
        }
    }

    /// 直接取深/浅主题（预览与测试用；不受环境变量与系统偏好影响）。
    #[must_use]
    pub fn theme_for(&self, dark: bool) -> Theme {
        let mut theme = self.theme.pick(dark).clone();
        // 引擎的页容量在启动时固定；两套主题必须画同一页，否则数字选词会错位。
        theme.geometry.items_per_page = self.page_size() as u8;
        theme.with_window_opacity(self.theme.ui.opacity)
    }

    /// 引擎与界面共用的每页候选数（`[input].page_size` 优先，落回深色主题的几何值）。
    ///
    /// 夹到 1..=9：数字键 1..9 直接选词，页容量大于 9 时多出来的项没有按键能直达。
    #[must_use]
    pub fn page_size(&self) -> usize {
        self.input
            .page_size
            .map_or_else(|| self.theme.dark.geometry.page_size(), usize::from)
            .clamp(1, 9)
    }

    /// 启动时是否英文模式。
    #[must_use]
    pub fn start_english(&self) -> bool {
        self.input.default_mode.is_english()
    }

    /// 中文标点是否保持半角。
    #[must_use]
    pub fn halfwidth_punctuation(&self) -> bool {
        self.input.punctuation.is_halfwidth()
    }

    /// 逐条模糊音开关。
    #[must_use]
    pub fn fuzzy_toggles(&self) -> FuzzyToggles {
        self.fuzzy.toggles()
    }

    /// 核心侧模糊音组配置。
    #[must_use]
    pub fn fuzzy_config(&self) -> FuzzyConfig {
        self.fuzzy.to_config()
    }

    /// 引擎装配相关的字段是否变了（热重载时决定要不要重建引擎）。
    #[must_use]
    pub fn engine_settings_differ(&self, other: &Self) -> bool {
        self.page_size() != other.page_size()
            || self.start_english() != other.start_english()
            || self.halfwidth_punctuation() != other.halfwidth_punctuation()
            || self.theme.ui.punctuation_commits_candidate
                != other.theme.ui.punctuation_commits_candidate
            || self.fuzzy != other.fuzzy
    }

    /// 像素密度无关的候选窗最大宽度上限：屏幕逻辑宽度 × 0.8（由前端填入）。
    ///
    /// 这里只给出比例；具体像素值要等前端拿到输出尺寸后计算。
    pub const MAX_WIDTH_SCREEN_RATIO: f32 = 0.8;

    /// 启动时能看出来的配置问题。
    #[must_use]
    pub fn warnings(&self) -> Vec<String> {
        let mut out = self.keys.warnings();
        if self.version > CONFIG_VERSION {
            out.push(format!(
                "配置版本 {} 比程序支持的 {CONFIG_VERSION} 新；未知字段会被忽略",
                self.version
            ));
        }
        if self.theme.ui.direction == Direction::Vertical {
            out.push("ui.direction = vertical 尚未实现，本次按 horizontal 绘制".to_string());
        }
        if !(0.2..=1.0).contains(&self.theme.ui.opacity) {
            out.push(format!(
                "ui.opacity = {} 超出 0.2..=1.0，已夹到边界",
                self.theme.ui.opacity
            ));
        }
        if !self.theme.ui.show_committed {
            out.push(
                "ui.show_committed = false 会让部分上屏只剩拼音；当前版本仍显示已上屏片段"
                    .to_string(),
            );
        }
        if let Some(n) = self.input.page_size {
            if !(1..=9).contains(&n) {
                out.push(format!("input.page_size = {n} 超出 1..=9，已夹到边界"));
            }
        }
        if !(0.0..=10.0).contains(&self.fuzzy.penalty) {
            out.push(format!(
                "fuzzy.penalty = {} 超出 0..=10，已按 0 处理",
                self.fuzzy.penalty
            ));
        }
        if self.input.page_size.is_none()
            && self.theme.dark.geometry.items_per_page != self.theme.light.geometry.items_per_page
        {
            out.push(
                "dark/light 的 items_per_page 不一致：引擎只认深色那份，浅色主题已同步".to_string(),
            );
        }
        out
    }
}

/// 加载结果。
#[derive(Clone, Debug, PartialEq)]
pub struct Loaded {
    /// 解析后的配置。
    pub config: Config,
    /// 从哪来的。
    pub source: Source,
    /// 非致命问题（未知键名、未实现的方向等）。
    pub warnings: Vec<String>,
}

/// 按优先级返回候选配置路径（不检查存在性）。
///
/// 顺序：`KIVO_CONFIG` → `$XDG_CONFIG_HOME/kivo/theme.toml` →
/// `~/.config/kivo/theme.toml` → `/etc/kivo/theme.toml` →
/// `/usr/share/kivo/theme.toml` → 开发树 `assets/themes/theme.toml`。
#[must_use]
pub fn candidate_paths() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(path) = std::env::var_os("KIVO_CONFIG") {
        out.push(PathBuf::from(path));
    }
    if let Some(base) = config_home() {
        out.push(base.join(APP_DIR).join("theme.toml"));
    }
    // 随可执行文件走的安装前缀（~/.local/bin → ~/.local/share/kivo，/usr/bin → /usr/share/kivo）。
    if let Some(share) = install_share("theme.toml") {
        out.push(share);
    }
    out.push(PathBuf::from(ETC_CONFIG));
    out.push(PathBuf::from(SYSTEM_CONFIG));
    // 开发期直接从仓库里读，装到系统里之后这个路径不存在，不构成依赖。
    out.push(PathBuf::from(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../assets/themes/theme.toml"
    )));
    out
}

/// 用户配置目录（`$XDG_CONFIG_HOME`，缺省 `~/.config`）。
fn config_home() -> Option<PathBuf> {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
}

/// 用户配置路径（热重载主要盯它；不存在时也允许被创建）。
#[must_use]
pub fn user_config_path() -> PathBuf {
    if let Some(path) = std::env::var_os("KIVO_CONFIG") {
        return PathBuf::from(path);
    }
    config_home()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(APP_DIR)
        .join("theme.toml")
}

/// 一次性迁移旧 RustIME 的用户配置（`<config>/rustime/theme.toml`）。
///
/// 只在未显式设置 `KIVO_CONFIG` 且 Kivo 用户配置不存在时复制；
/// 失败静默——旧文件原样保留，按默认配置启动。
fn migrate_legacy_user_config() {
    if std::env::var_os("KIVO_CONFIG").is_some() {
        return;
    }
    if let Some(home) = config_home() {
        let _ = migrate_legacy_config_in(&home);
    }
}

/// 目标缺失才复制；返回是否真的复制了（`Err` 是复制失败，调用方忽略）。
fn migrate_legacy_config_in(home: &Path) -> std::io::Result<bool> {
    let dest = home.join(APP_DIR).join("theme.toml");
    if dest.is_file() {
        return Ok(false);
    }
    let legacy = home.join(LEGACY_APP_DIR).join("theme.toml");
    if !legacy.is_file() {
        return Ok(false);
    }
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::copy(&legacy, &dest)?;
    Ok(true)
}

/// 确保用户配置文件存在（不存在就用内置默认写一份），返回它的路径。
///
/// # Errors
///
/// 目录建不出来或写文件失败。
pub fn ensure_user_config() -> Result<PathBuf, String> {
    migrate_legacy_user_config();
    let path = user_config_path();
    if path.is_file() {
        return Ok(path);
    }
    let parent = path
        .parent()
        .ok_or_else(|| format!("配置路径没有父目录: {}", path.display()))?;
    std::fs::create_dir_all(parent)
        .map_err(|e| format!("建不了配置目录 {}: {e}", parent.display()))?;
    let text = toml::to_string_pretty(&Config::default())
        .map_err(|e| format!("默认配置序列化失败: {e}"))?;
    std::fs::write(&path, text).map_err(|e| format!("写不了 {}: {e}", path.display()))?;
    Ok(path)
}

/// 按可执行文件推导 `<prefix>/share/kivo/<name>`（存在才返回）。
#[must_use]
pub fn install_share(name: &str) -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let prefix = exe.parent()?.parent()?;
    let path = prefix.join("share").join(APP_DIR).join(name);
    path.exists().then_some(path)
}

/// 加载第一个存在的配置文件；都不存在时用内置默认。
///
/// 文件存在但解析失败时**不回退到内置**：那会让用户的错误配置静默失效。
/// 调用方拿到 `Err` 后可以选择继续用上一份配置（热重载）或内置（启动）。
///
/// # Errors
///
/// 读文件失败或 TOML 非法。
pub fn load() -> Result<Loaded, String> {
    migrate_legacy_user_config();
    for path in candidate_paths() {
        if path.is_file() {
            return load_path(&path);
        }
    }
    Ok(Loaded {
        config: Config::default(),
        source: Source::Builtin,
        warnings: Vec::new(),
    })
}

/// 从指定路径加载并校验。
///
/// # Errors
///
/// 读文件失败或 TOML 非法。
pub fn load_path(path: &Path) -> Result<Loaded, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("读不了配置文件 {}: {e}", path.display()))?;
    let config = Config::parse(&text)?;
    let warnings = config.warnings();
    Ok(Loaded {
        config,
        source: Source::File(path.to_path_buf()),
        warnings,
    })
}

/// 配置热重载：每秒至多检查一次 mtime。
///
/// 没有额外线程/ inotify 依赖，空闲时只有一次 `stat`；配置文件改动后下一次
/// 事件循环 tick 就会换主题。
#[derive(Debug)]
pub struct Watcher {
    paths: Vec<PathBuf>,
    stamps: Vec<Option<(SystemTime, u64)>>,
    last_check: Instant,
}

impl Watcher {
    /// 盯住默认搜索路径。
    #[must_use]
    pub fn new() -> Self {
        let paths = candidate_paths();
        let stamps = paths.iter().map(|p| stamp(p)).collect();
        Self {
            paths,
            stamps,
            last_check: Instant::now(),
        }
    }

    /// 轮询。返回 `Some(Ok(...))` 表示有变化且解析成功；
    /// 解析失败返回 `Some(Err(...))`，调用方应保留旧配置并打日志。
    pub fn poll(&mut self) -> Option<Result<Loaded, String>> {
        if self.last_check.elapsed() < Duration::from_secs(1) {
            return None;
        }
        self.last_check = Instant::now();
        let mut changed = false;
        for (path, old) in self.paths.iter().zip(&mut self.stamps) {
            let now = stamp(path);
            if *old != now {
                *old = now;
                changed = true;
            }
        }
        if !changed {
            return None;
        }
        Some(load())
    }

    /// 被盯住的路径（诊断用）。
    #[must_use]
    pub fn paths(&self) -> &[PathBuf] {
        &self.paths
    }
}

impl Default for Watcher {
    fn default() -> Self {
        Self::new()
    }
}

fn stamp(path: &Path) -> Option<(SystemTime, u64)> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

// ---------------------------------------------------------------------------
// xdg-desktop-portal color-scheme
// ---------------------------------------------------------------------------

const SCHEME_UNKNOWN: u8 = 0;
const SCHEME_DARK: u8 = 1;
const SCHEME_LIGHT: u8 = 2;

fn scheme_byte(value: u32) -> u8 {
    match value {
        1 => SCHEME_DARK,
        2 => SCHEME_LIGHT,
        _ => SCHEME_UNKNOWN,
    }
}

fn read_portal() -> Option<u32> {
    use dbus::blocking::Connection;
    let conn = Connection::new_session().ok()?;
    let proxy = conn.with_proxy(
        "org.freedesktop.portal.Desktop",
        "/org/freedesktop/portal/desktop",
        Duration::from_millis(1500),
    );
    let (variant,): (dbus::arg::Variant<u32>,) = proxy
        .method_call(
            "org.freedesktop.portal.Settings",
            "Read",
            ("org.freedesktop.appearance", "color-scheme"),
        )
        .ok()?;
    Some(variant.0)
}

/// 系统配色偏好。`prefers_dark()` 读的是缓存值，永不阻塞。
///
/// 启动时同步读一次；之后在后台线程订阅 portal 的 `SettingChanged`。
/// 没有 portal（sway/Hyprland 常见）时保持"未知"，由配置回退到浅色。
#[derive(Clone, Debug)]
pub struct SystemScheme {
    latest: Arc<AtomicU8>,
}

impl SystemScheme {
    /// 启动读取 + 订阅。读不到也返回一个"未知"的实例。
    #[must_use]
    pub fn start() -> Self {
        let initial = read_portal().map_or(SCHEME_UNKNOWN, scheme_byte);
        let latest = Arc::new(AtomicU8::new(initial));
        let shared = Arc::clone(&latest);
        // 订阅线程只做阻塞读与一次原子写；连接断了就退出，不重连（主题不是关键路径）。
        let _ = std::thread::Builder::new()
            .name("portal-color-scheme".to_string())
            .spawn(move || watch_portal(shared));
        Self { latest }
    }

    /// 是否偏好深色；`None` = 没读到。
    #[must_use]
    pub fn prefers_dark(&self) -> Option<bool> {
        match self.latest.load(Ordering::Relaxed) {
            SCHEME_DARK => Some(true),
            SCHEME_LIGHT => Some(false),
            _ => None,
        }
    }
}

fn watch_portal(state: Arc<AtomicU8>) {
    use dbus::blocking::Connection;
    use dbus::message::MatchRule;
    let Ok(conn) = Connection::new_session() else {
        return;
    };
    let rule = MatchRule::new_signal("org.freedesktop.portal.Settings", "SettingChanged");
    let installed = conn.add_match::<(String, String, dbus::arg::Variant<u32>), _>(
        rule,
        move |(namespace, key, value), _, _| {
            if namespace == "org.freedesktop.appearance" && key == "color-scheme" {
                state.store(scheme_byte(value.0), Ordering::Relaxed);
            }
            true
        },
    );
    if installed.is_err() {
        return;
    }
    // process() 只在有消息/超时时返回；空闲时这里阻塞，不占 CPU。
    while conn.process(Duration::from_secs(1)).is_ok() {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_roundtrips_through_toml() {
        let config = Config::default();
        let text = toml::to_string_pretty(&config).expect("序列化");
        let back = Config::parse(&text).expect("反序列化");
        assert_eq!(back, config);
        assert!(text.contains("[dark]"), "两套主题都要写出来");
        assert!(text.contains("[keys]"));
        assert!(text.contains("[input]"));
        assert!(text.contains("[fuzzy]"));
        assert!(text.contains("[advanced]"));
        assert!(text.contains("items_per_page = 8"));
    }

    #[test]
    fn a_file_with_only_a_version_gets_every_default() {
        let config = Config::parse("version = 2\n").expect("缺字段必须能启动");
        assert_eq!(config, Config::default());
    }

    #[test]
    fn page_size_override_wins_and_is_clamped() {
        let mut config = Config::default();
        config.input.page_size = Some(5);
        assert_eq!(config.page_size(), 5);
        assert_eq!(config.theme_for(true).geometry.items_per_page, 5);
        assert_eq!(config.theme_for(false).geometry.items_per_page, 5);

        config.input.page_size = Some(99);
        assert_eq!(config.page_size(), 9, "数字键 1..9 之外没有直达按键");
        assert!(config.warnings().iter().any(|w| w.contains("page_size")));

        config.input.page_size = Some(0);
        assert_eq!(config.page_size(), 1);
        config.input.page_size = None;
        assert_eq!(config.page_size(), 8, "不写时沿用主题几何");
    }

    #[test]
    fn fuzzy_defaults_match_the_core_defaults() {
        let config = Config::default();
        assert!(config.fuzzy.any_enabled());
        let groups = config.fuzzy_config();
        assert!(groups.nasal.enabled, "前后鼻音默认开");
        assert!(groups.retroflex.enabled, "平翘舌默认开");
        assert!(!groups.lateral.enabled, "边鼻音默认关");
        assert!(!groups.labiodental.enabled, "唇齿音默认关");
        let toggles = config.fuzzy_toggles();
        assert!(toggles.n_ng && toggles.z_zh && toggles.c_ch && toggles.s_sh);
        assert!(!toggles.l_n && !toggles.f_h);
    }

    #[test]
    fn disabling_every_fuzzy_switch_disables_all_groups() {
        let config = Config {
            fuzzy: FuzzySettings {
                n_ng: false,
                an_ang: false,
                en_eng: false,
                in_ing: false,
                l_n: false,
                z_zh: false,
                c_ch: false,
                s_sh: false,
                f_h: false,
                penalty: DEFAULT_PENALTY,
            },
            ..Config::default()
        };
        assert!(!config.fuzzy.any_enabled());
        let groups = config.fuzzy_config();
        assert!(!groups.nasal.enabled);
        assert!(!groups.retroflex.enabled);
        assert!(!groups.lateral.enabled);
        assert!(!groups.labiodental.enabled);
    }

    #[test]
    fn engine_settings_change_is_detected_but_theme_change_is_not() {
        let base = Config::default();
        let mut changed = base.clone();
        changed.input.page_size = Some(5);
        changed.input.default_mode = DefaultMode::English;
        changed.input.punctuation = PunctuationStyle::Halfwidth;
        changed.fuzzy.l_n = true;
        assert!(base.engine_settings_differ(&changed));

        let mut theme_only = base.clone();
        theme_only.theme.ui.color_scheme = "dark".to_string();
        assert!(!base.engine_settings_differ(&theme_only));
    }

    #[test]
    fn auto_scheme_falls_back_to_light_when_the_system_does_not_answer() {
        let config = Config::default();
        assert_eq!(config.resolve_theme(Some(true)).name, "dark");
        assert_eq!(config.resolve_theme(Some(false)).name, "light");
        assert_eq!(
            config.resolve_theme(None).name,
            "light",
            "Spec：读不到系统偏好时默认浅色"
        );
    }

    #[test]
    fn explicit_scheme_wins_over_the_system() {
        let mut config = Config::default();
        config.theme.ui.color_scheme = "dark".to_string();
        assert_eq!(config.resolve_theme(Some(false)).name, "dark");
        config.theme.ui.color_scheme = "light".to_string();
        assert_eq!(config.resolve_theme(Some(true)).name, "light");
    }

    #[test]
    fn opacity_is_applied_but_text_stays_opaque() {
        let mut config = Config::default();
        config.theme.ui.opacity = 0.5;
        let theme = config.resolve_theme(Some(true));
        let base = Theme::dark();
        assert!(theme.colors.preedit_bg.a < base.colors.preedit_bg.a);
        assert_eq!(theme.colors.text.a, base.colors.text.a, "文字不该跟着变淡");
        config.theme.ui.opacity = 0.0;
        assert_eq!(
            config.resolve_theme(Some(true)).colors.preedit_bg.a,
            (f32::from(base.colors.preedit_bg.a) * 0.2).round() as u8,
            "透明度夹到 0.2 下限"
        );
    }

    #[test]
    fn key_actions_only_fire_while_composing() {
        let keys = Keys::default();
        assert_eq!(keys.action(Key::Symbol('='), true), Some(Action::NextPage));
        assert_eq!(keys.action(Key::Symbol('='), false), None);
        assert_eq!(keys.action(Key::PageUp, true), Some(Action::PrevPage));
        assert_eq!(keys.action(Key::Letter('x'), true), None);
    }

    #[test]
    fn optional_second_and_third_shortcuts_are_opt_in() {
        let mut keys = Keys::default();
        assert_eq!(keys.action(Key::Symbol(';'), true), None);
        keys.select_second = Some("semicolon".to_string());
        keys.select_third = Some("'".to_string());
        assert_eq!(keys.action(Key::Symbol(';'), true), Some(Action::Select(2)));
        assert_eq!(
            keys.action(Key::Symbol('\''), true),
            Some(Action::Select(3))
        );
    }

    #[test]
    fn unknown_key_names_are_reported_not_fatal() {
        let mut keys = Keys::default();
        keys.next_page.push("f13".to_string());
        assert!(keys.warnings().iter().any(|w| w.contains("f13")));
    }

    #[test]
    fn parse_errors_are_readable() {
        let err = Config::parse("version = [").expect_err("必须报错");
        assert!(err.contains("配置解析失败"));
    }

    #[test]
    fn watcher_sees_a_created_file_once_then_quiets_down() {
        let dir = std::env::temp_dir().join(format!("kivo-watch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("theme.toml");
        let mut watcher = Watcher::new();
        // 直接构造只盯临时文件的 watcher：生产代码走候选路径，这里验证轮询逻辑本身。
        watcher.paths = vec![path.clone()];
        watcher.stamps = vec![stamp(&path)];
        watcher.last_check = Instant::now() - Duration::from_secs(2);
        assert!(watcher.poll().is_none(), "文件没出现时不该报变化");
        std::fs::write(&path, "version = 1\n").unwrap();
        watcher.last_check = Instant::now() - Duration::from_secs(2);
        // 变化会被看到；但 load() 走的是候选路径，可能读不到这个临时文件——只验证"有变化"。
        assert!(watcher.poll().is_some());
        watcher.last_check = Instant::now() - Duration::from_secs(2);
        assert!(watcher.poll().is_none(), "同一个 mtime 只报一次");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_rustime_config_is_copied_once_without_overwrite() {
        let dir = std::env::temp_dir().join(format!("kivo-migrate-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("rustime")).unwrap();
        std::fs::write(
            dir.join("rustime/theme.toml"),
            "version = 2\ninput = { page_size = 5 }\n",
        )
        .unwrap();

        assert!(migrate_legacy_config_in(&dir).unwrap(), "首次应复制");
        let dest = dir.join("kivo/theme.toml");
        assert_eq!(
            std::fs::read_to_string(&dest).unwrap(),
            "version = 2\ninput = { page_size = 5 }\n"
        );

        std::fs::write(dir.join("rustime/theme.toml"), "version = 2\n").unwrap();
        assert!(
            !migrate_legacy_config_in(&dir).unwrap(),
            "已有 Kivo 配置时不再迁移"
        );
        assert!(
            std::fs::read_to_string(&dest)
                .unwrap()
                .contains("page_size"),
            "目标文件不能被旧文件覆盖"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn no_legacy_config_means_no_new_file() {
        let dir = std::env::temp_dir().join(format!("kivo-migrate-none-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert!(!migrate_legacy_config_in(&dir).unwrap());
        assert!(!dir.join("kivo").exists(), "没有旧配置时不该创建目录");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
