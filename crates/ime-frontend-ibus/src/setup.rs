//! 引擎装配：词库只开一次、按配置现建引擎。
//!
//! 这段逻辑与 `ime-frontend-wayland/src/loop_.rs` 的 `Dicts` / `make_fuzzy_table`
//! 是同一套产品参数（简拼开、模糊音按配置、页容量/标点/默认模式）。
//! 两个前端共享引擎实现（`ime-core`），装配也不允许漂移：
//! `tests/consistency.rs` 用真实词库对同一按键序列做逐字节比对。
//!
//! `'static` 是刻意的：引擎类型 `PinyinEngine<'d>` 借用词库与模糊表，
//! 而 D-Bus 接口对象要求 `'static`。整个进程只 `open` 一次 38 MB 量级的映射。

use std::fmt;
use std::path::Path;

use ime_config::Config;
use ime_core::dict::Dict;
use ime_core::engine_impl::{EngineConfig, PinyinEngine};
use ime_core::fuzzy::FuzzyTable;
use ime_core::prefix::KeyPrefixes;
use ime_core::ImeEngine;

/// 装配失败：词库打不开/结构不对。
#[derive(Debug)]
pub struct SetupError(String);

impl fmt::Display for SetupError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for SetupError {}

/// 词库与前缀集合：`'static`，进程内只建一次。
#[derive(Clone, Copy)]
pub struct Dicts {
    dict: &'static Dict,
    prefixes: &'static KeyPrefixes,
}

impl Dicts {
    /// 打开词库并建好前缀集合（只在进程启动时调用一次）。
    ///
    /// # Errors
    ///
    /// 词库文件不可读、校验失败或前缀集合建不出来时返回 [`SetupError`]。
    pub fn open(dict_path: &Path) -> Result<Self, SetupError> {
        let dict = Dict::open(dict_path).map_err(|e| SetupError(e.to_string()))?;
        let prefixes = KeyPrefixes::from_dict(&dict)
            .ok_or_else(|| SetupError("前缀集合建不出来（词库结构不对）".to_string()))?;
        Ok(Self {
            dict: Box::leak(Box::new(dict)),
            prefixes: Box::leak(Box::new(prefixes)),
        })
    }

    /// 按配置新建一个引擎。
    ///
    /// `start_english` 由调用方给：启动取配置，热重载取**当前模式**
    /// （改模糊音开关不该把正在用英文的人踢回中文）。
    #[must_use]
    pub fn engine(
        &self,
        config: &Config,
        start_english: bool,
        fuzzy: Option<&'static FuzzyTable>,
    ) -> PinyinEngine<'static> {
        let cfg = EngineConfig {
            page_size: config.page_size(),
            punctuation_commits_candidate: config.theme.ui.punctuation_commits_candidate,
            start_english,
            halfwidth_punctuation: config.halfwidth_punctuation(),
            ..EngineConfig::default()
        };
        let mut engine = PinyinEngine::with_config(self.dict, self.prefixes, cfg);
        // 产品默认档（决策 D24）：简拼开着。
        engine.attach_initials(true);
        engine.attach_fuzzy(fuzzy);
        engine
    }
}

/// 按配置展开一张模糊音表；全关时不建表。
///
/// 表 `leak` 成 `'static`：热重载时旧引擎可能仍持有上一张只读小表（约 10 KB），
/// 设置改动是低频人工动作，比把 `FuzzyTable` 改成 `Arc` 穿透核心生命周期简单得多。
#[must_use]
pub fn make_fuzzy_table(config: &Config) -> Option<&'static FuzzyTable> {
    if !config.fuzzy.any_enabled() {
        return None;
    }
    let table = FuzzyTable::new_with_toggles(&config.fuzzy_config(), config.fuzzy_toggles());
    Some(Box::leak(Box::new(table)))
}

/// 按配置装好一个可直接交给 [`crate::session::Session`] 的引擎。
#[must_use]
pub fn build_engine(
    dicts: &Dicts,
    config: &Config,
    start_english: bool,
) -> Box<dyn ImeEngine + Send> {
    let fuzzy = make_fuzzy_table(config);
    Box::new(dicts.engine(config, start_english, fuzzy))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fuzzy_table_follows_the_switches() {
        let mut config = Config {
            fuzzy: ime_config::FuzzySettings {
                n_ng: false,
                an_ang: false,
                en_eng: false,
                in_ing: false,
                l_n: false,
                z_zh: false,
                c_ch: false,
                s_sh: false,
                f_h: false,
                ..ime_config::FuzzySettings::default()
            },
            ..Config::default()
        };
        assert!(make_fuzzy_table(&config).is_none(), "全关不建表");
        config.fuzzy.z_zh = true;
        assert!(make_fuzzy_table(&config).is_some(), "开任意一组就该建表");
    }
}
