//! # ime-settings —— 设置界面与托盘
//!
//! 本 crate 分两层：
//!
//! * [`SettingsModel`]：纯配置读写（保存是「临时文件 + rename」的原子替换），可在无窗口环境测试。
//! * 用户词典文件：`~/.local/share/kivo/user.dict.tsv`，一行 `词<TAB>拼音<TAB>权重`。
//!   本进程只做查看/增删/导入导出；排序学习在阶段 5 接进引擎。
//!
//! 硬约束：本进程**不链接引擎热路径**，只读写配置与词典文件；输入法主进程靠 mtime 热重载。

#![forbid(unsafe_code)]

use std::path::{Path, PathBuf};

use ime_config::{Config, CONFIG_VERSION};

/// 设置进程写入的配置文件名（位于 `$XDG_CONFIG_HOME/kivo/`）。
pub const CONFIG_FILE_NAME: &str = "theme.toml";

/// 用户词典文件名（位于 `$XDG_DATA_HOME/kivo/`）。
pub const USER_DICT_FILE_NAME: &str = "user.dict.tsv";

/// 更名前的应用目录；只用于一次性迁移旧用户词典。
const LEGACY_APP_DIR: &str = "rustime";

/// 一次配置加载的结果；失败时 `config` 是内置默认，`error` 给界面显示。
#[derive(Clone, Debug)]
pub struct SettingsModel {
    /// 实际读写的文件路径。
    pub path: PathBuf,
    /// 当前编辑中的配置。
    pub config: Config,
    /// 上次加载失败的原因（界面顶部横幅用）。
    pub load_error: Option<String>,
    /// 上次加载的非致命提示。
    pub warnings: Vec<String>,
}

impl SettingsModel {
    /// 打开用户配置。不存在就写一份默认；存在但损坏时**不覆盖**，先拿默认值启动并报错。
    #[must_use]
    pub fn load() -> Self {
        let path = match ime_config::ensure_user_config() {
            Ok(path) => path,
            Err(e) => {
                return Self {
                    path: ime_config::user_config_path(),
                    config: Config::default(),
                    load_error: Some(e),
                    warnings: Vec::new(),
                };
            }
        };
        Self::load_path(path)
    }

    /// 从指定路径加载（测试与「重新加载」按钮共用）。
    #[must_use]
    pub fn load_path(path: PathBuf) -> Self {
        if !path.exists() {
            return Self {
                path,
                config: Config::default(),
                load_error: None,
                warnings: Vec::new(),
            };
        }
        match ime_config::load_path(&path) {
            Ok(loaded) => Self {
                path,
                config: loaded.config,
                load_error: None,
                warnings: loaded.warnings,
            },
            Err(e) => Self {
                path,
                config: Config::default(),
                load_error: Some(e),
                warnings: Vec::new(),
            },
        }
    }

    /// 重新读取磁盘上的文件；失败时保留当前编辑内容（只更新错误信息）。
    pub fn reload(&mut self) {
        match ime_config::load_path(&self.path) {
            Ok(loaded) => {
                self.config = loaded.config;
                self.load_error = None;
                self.warnings = loaded.warnings;
            }
            Err(e) => self.load_error = Some(e),
        }
    }

    /// 恢复全部默认值（还没写盘，等 `save`）。
    pub fn reset(&mut self) {
        self.config = Config::default();
        self.config.version = CONFIG_VERSION;
    }

    /// 原子保存：先序列化并自检一遍，再写临时文件 + rename。
    ///
    /// # Errors
    ///
    /// 序列化、写文件或自检失败时返回可显示的错误。
    pub fn save(&self) -> Result<(), String> {
        let mut config = self.config.clone();
        config.version = CONFIG_VERSION;
        let text = toml::to_string_pretty(&config).map_err(|e| format!("配置序列化失败: {e}"))?;
        Config::parse(&text).map_err(|e| format!("保存前的自检失败（这不该发生）: {e}"))?;
        let parent = self
            .path
            .parent()
            .ok_or_else(|| format!("配置路径没有父目录: {}", self.path.display()))?;
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("建不了配置目录 {}: {e}", parent.display()))?;
        let tmp = self.path.with_extension("toml.tmp");
        std::fs::write(&tmp, text).map_err(|e| format!("写不了临时文件 {}: {e}", tmp.display()))?;
        std::fs::rename(&tmp, &self.path).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            format!("替换配置 {} 失败: {e}", self.path.display())
        })
    }
}

/// 内置词库的展示信息（只读；源标记来自 `.ridx` 文件头）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DictInfo {
    /// 词库文件路径。
    pub path: PathBuf,
    /// 构建时写进文件头的来源标记（如 `rime-ice base=2026-09-20`）。
    pub source: String,
    /// 词条数。
    pub entries: u32,
    /// 文件字节数。
    pub bytes: u64,
}

/// 找内置词库：`KIVO_DICT` → 安装前缀 → 开发树。
#[must_use]
pub fn builtin_dict_path() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("KIVO_DICT") {
        let path = PathBuf::from(path);
        if path.is_file() {
            return Some(path);
        }
    }
    if let Some(share) = ime_config::install_share("zh-rime-ice.ridx") {
        return Some(share);
    }
    for candidate in [
        "/usr/share/kivo/zh-rime-ice.ridx",
        concat!(env!("CARGO_MANIFEST_DIR"), "/../../build/zh-rime-ice.ridx"),
    ] {
        let path = PathBuf::from(candidate);
        if path.is_file() {
            return Some(path);
        }
    }
    None
}

/// 读词库头（mmap，O(1)；不做全量校验）。
#[must_use]
pub fn builtin_dict_info() -> Option<DictInfo> {
    let path = builtin_dict_path()?;
    let dict = ime_core::Dict::open(&path).ok()?;
    Some(DictInfo {
        path,
        source: dict.header().source_tag().to_string(),
        entries: dict.header().entry_count,
        bytes: dict.file_len() as u64,
    })
}

/// 用户数据目录（`$XDG_DATA_HOME`，缺省 `~/.local/share`）。
fn data_home() -> PathBuf {
    std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .unwrap_or_else(|| PathBuf::from("."))
}

/// 用户词典路径（`$XDG_DATA_HOME/kivo/user.dict.tsv`）。
#[must_use]
pub fn user_dict_path() -> PathBuf {
    data_home().join("kivo").join(USER_DICT_FILE_NAME)
}

/// 一次性迁移旧 RustIME 的用户词典（`<data>/rustime/user.dict.tsv`）。
///
/// Kivo 词典已存在时不覆盖；失败静默——旧文件原样保留。
pub fn migrate_legacy_user_dict() {
    let _ = migrate_legacy_user_dict_in(&data_home());
}

/// 目标缺失才复制；返回是否真的复制了。
fn migrate_legacy_user_dict_in(home: &Path) -> std::io::Result<bool> {
    let dest = home.join("kivo").join(USER_DICT_FILE_NAME);
    if dest.is_file() {
        return Ok(false);
    }
    let legacy = home.join(LEGACY_APP_DIR).join(USER_DICT_FILE_NAME);
    if !legacy.is_file() {
        return Ok(false);
    }
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::copy(&legacy, &dest)?;
    Ok(true)
}

/// 用户词典的一条。`pinyin` 可以带空格（多音节）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UserWord {
    /// 词条文本。
    pub text: String,
    /// 拼音（字母与空格/单引号）。
    pub pinyin: String,
    /// 排序权重（越大越靠前）。
    pub weight: u32,
}

impl UserWord {
    /// 从一行 TSV 解析；格式不对返回 `None`。
    #[must_use]
    pub fn parse(line: &str) -> Option<Self> {
        let line = line.trim_end_matches(['\r', '\n']);
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            return None;
        }
        let mut parts = line.split('\t');
        let text = parts.next()?.trim();
        let pinyin = parts.next()?.trim();
        let weight = parts.next().unwrap_or("1").trim().parse().unwrap_or(1);
        if text.is_empty() || pinyin.is_empty() || text.contains('\t') {
            return None;
        }
        if !pinyin
            .chars()
            .all(|c| c.is_ascii_alphabetic() || c == ' ' || c == '\'')
        {
            return None;
        }
        Some(Self {
            text: text.to_string(),
            pinyin: pinyin.to_string(),
            weight,
        })
    }

    /// 写成一行 TSV（`text` 里若有制表符会被替换成空格）。
    #[must_use]
    pub fn to_line(&self) -> String {
        format!(
            "{}\t{}\t{}\n",
            self.text.replace(['\t', '\n'], " "),
            self.pinyin,
            self.weight
        )
    }
}

/// 解析用户词典文本；坏行跳过并返回提示（不阻断界面）。
#[must_use]
pub fn parse_user_dict(text: &str) -> (Vec<UserWord>, Vec<String>) {
    let mut words = Vec::new();
    let mut warnings = Vec::new();
    for (i, line) in text.lines().enumerate() {
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        match UserWord::parse(line) {
            Some(word) => words.push(word),
            None => warnings.push(format!("第 {} 行格式不对，已跳过", i + 1)),
        }
    }
    (words, warnings)
}

/// 读取用户词典；文件不存在 = 空词典。读失败返回错误（界面显示，不崩）。
///
/// # Errors
///
/// 文件存在但读不了时返回原因。
pub fn load_user_dict(path: &Path) -> Result<(Vec<UserWord>, Vec<String>), String> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(parse_user_dict(&text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok((Vec::new(), Vec::new())),
        Err(e) => Err(format!("读不了用户词典 {}: {e}", path.display())),
    }
}

/// 原子写入用户词典。
///
/// # Errors
///
/// 建目录或写文件失败。
pub fn save_user_dict(path: &Path, words: &[UserWord]) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or_else(|| format!("词典路径没有父目录: {}", path.display()))?;
    std::fs::create_dir_all(parent)
        .map_err(|e| format!("建不了词典目录 {}: {e}", parent.display()))?;
    let mut text = String::from("# Kivo 用户词典：词<TAB>拼音<TAB>权重\n");
    for word in words {
        text.push_str(&word.to_line());
    }
    let tmp = path.with_extension("tsv.tmp");
    std::fs::write(&tmp, text).map_err(|e| format!("写不了临时词典 {}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("替换用户词典 {} 失败: {e}", path.display()))
}

/// 校验界面新增的一条；错误信息直接给用户看。
///
/// # Errors
///
/// 文本为空、拼音含非法字符或权重为 0 时返回原因。
pub fn validate_user_word(word: &UserWord) -> Result<(), String> {
    if word.text.trim().is_empty() {
        return Err("词条不能为空".to_string());
    }
    if word.text.contains(['\t', '\n']) {
        return Err("词条里不能有制表符或换行".to_string());
    }
    if word.pinyin.trim().is_empty()
        || !word
            .pinyin
            .chars()
            .all(|c| c.is_ascii_alphabetic() || c == ' ' || c == '\'')
    {
        return Err("拼音只能包含字母、空格和单引号".to_string());
    }
    if word.weight == 0 {
        return Err("权重至少为 1".to_string());
    }
    Ok(())
}

/// 内置词库的来源与致谢文本。
///
/// 随程序发布：「关于」页与 `ime-cli doctor` 都打印它，
/// 不依赖任何外部文件是否被一起安装。
pub const ACKNOWLEDGEMENTS: &str = r#"词库
本输入法的拼音词库来自 rime-ice（https://github.com/iDvel/rime-ice，GPL-3.0），
感谢 iDvel 及全体贡献者维护这套开放、高质量的中文输入方案与词库。

本项目的词库格式与整句转换思路受益于 RIME（中州韵，佛振设计）及其
octagram / librime 生态，谨此致谢。

许可证
本项目整体以 GPL-3.0-only 发布；内置词库为 rime-ice 的衍生数据，同样以 GPL-3.0 分发。
详见仓库根目录 LICENSE 与 LICENSE_DECISION.md。
"#;

/// 供界面展示的配置格式版本。
pub fn displayed_config_version() -> u32 {
    CONFIG_VERSION
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_file_name_is_toml() {
        assert!(CONFIG_FILE_NAME.ends_with(".toml"));
        assert_eq!(displayed_config_version(), CONFIG_VERSION);
    }

    #[test]
    fn acknowledgements_credit_rime_ice_and_license() {
        for needle in ["rime-ice", "iDvel", "GPL-3.0", "RIME"] {
            assert!(
                ACKNOWLEDGEMENTS.contains(needle),
                "致谢文本缺少 {needle}：\n{ACKNOWLEDGEMENTS}"
            );
        }
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("kivo-settings-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn save_then_load_roundtrips_the_whole_config() {
        let dir = temp_dir("roundtrip");
        let path = dir.join("theme.toml");
        let mut model = SettingsModel::load_path(path.clone());
        assert!(model.load_error.is_none());
        model.config.input.page_size = Some(5);
        model.config.input.default_mode = ime_config::DefaultMode::English;
        model.config.fuzzy.l_n = true;
        model.config.advanced.log_level = ime_config::LogLevel::Debug;
        model.save().expect("保存");

        let loaded = SettingsModel::load_path(path.clone());
        assert!(loaded.load_error.is_none());
        assert_eq!(loaded.config.input.page_size, Some(5));
        assert!(loaded.config.start_english());
        assert!(loaded.config.fuzzy.l_n);
        assert_eq!(
            loaded.config.advanced.log_level,
            ime_config::LogLevel::Debug
        );
        assert_eq!(loaded.config.page_size(), 5);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_corrupt_config_does_not_stop_the_settings_app() {
        let dir = temp_dir("corrupt");
        let path = dir.join("theme.toml");
        std::fs::write(&path, "version = [\n").unwrap();
        let model = SettingsModel::load_path(path.clone());
        assert!(model.load_error.is_some(), "损坏要显示出来");
        assert_eq!(model.config, Config::default(), "界面先拿默认值起来");
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "version = [\n",
            "加载失败不能把用户文件覆盖掉"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reset_writes_all_defaults() {
        let dir = temp_dir("reset");
        let path = dir.join("theme.toml");
        let mut model = SettingsModel::load_path(path.clone());
        model.config.fuzzy.n_ng = false;
        model.reset();
        model.save().expect("保存");
        let loaded = SettingsModel::load_path(path);
        assert_eq!(loaded.config, Config::default());
        assert!(loaded.config.fuzzy.n_ng);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn user_dict_roundtrips_and_skips_bad_lines() {
        let text = "# 注释\n你好\tni hao\t100\n坏行没有制表符\nfoo\tbar\t2\n";
        let (words, warnings) = parse_user_dict(text);
        assert_eq!(words.len(), 2);
        assert_eq!(words[0].text, "你好");
        assert_eq!(words[1].pinyin, "bar");
        assert_eq!(warnings.len(), 1);

        let dir = temp_dir("userdict");
        let path = dir.join("user.dict.tsv");
        save_user_dict(&path, &words).expect("写词典");
        let (back, warnings) = load_user_dict(&path).expect("读词典");
        assert_eq!(back, words);
        assert!(warnings.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn user_word_validation_rejects_unsafe_input() {
        let ok = UserWord {
            text: "你好".into(),
            pinyin: "ni hao".into(),
            weight: 10,
        };
        assert!(validate_user_word(&ok).is_ok());
        let bad_pinyin = UserWord {
            pinyin: "ni-hao".into(),
            ..ok.clone()
        };
        assert!(validate_user_word(&bad_pinyin).is_err());
        let empty = UserWord {
            text: "  ".into(),
            ..ok
        };
        assert!(validate_user_word(&empty).is_err());
    }

    #[test]
    fn legacy_rustime_user_dict_is_copied_once_without_overwrite() {
        let dir = temp_dir("migrate-dict");
        std::fs::create_dir_all(dir.join("rustime")).unwrap();
        std::fs::write(dir.join("rustime/user.dict.tsv"), "你好\tni hao\t100\n").unwrap();

        assert!(migrate_legacy_user_dict_in(&dir).unwrap(), "首次应复制");
        let dest = dir.join("kivo/user.dict.tsv");
        assert_eq!(
            std::fs::read_to_string(&dest).unwrap(),
            "你好\tni hao\t100\n"
        );

        std::fs::write(dir.join("rustime/user.dict.tsv"), "覆盖\tfu gai\t1\n").unwrap();
        assert!(
            !migrate_legacy_user_dict_in(&dir).unwrap(),
            "Kivo 词典已存在时不再迁移"
        );
        assert!(
            std::fs::read_to_string(&dest).unwrap().contains("你好"),
            "目标词典不能被旧文件覆盖"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
