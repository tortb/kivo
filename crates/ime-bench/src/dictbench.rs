//! 阶段 2 验收项：mmap 加载冷启动时间与首次查询延迟（预热前/后各一份）。
//!
//! 三个场景（都登记在 [`crate::gate::SCENARIOS`]）：
//!
//! * `dict_mmap_open`：`ime_core::Dict::open`（open + mmap + header 解析 + 音节表核对）的延迟；
//! * `dict_query_cold`：**新映射**下第一轮扫过 `samples` 个互不相同、且真实命中的键；
//! * `dict_query_warm`：同一批键在已摸过一遍页的映射上的第二轮，对应稳态按键里的词库查询。
//!
//! 关于"冷"的诚实边界：真正的磁盘冷读需要 root 掉页缓存（`/proc/sys/vm/drop_caches`），
//! CI 里做不到也不该做。这里的冷 = **页缓存热、进程页表冷**：先用一个探路 `Dict` 挑出命中的键，
//! 丢弃它、另开一个全新映射来测量，因此每个样本都要为未映射的页付一次 minor fault。
//! 这是磁盘冷的下界（乐观值），限制记录在 `docs/phase-2.md` §7。

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use ime_core::dict::Dict;
use ime_core::syllable::ALL;

use crate::collector::{LatencyCollector, Timer};
use crate::report::LatencyStats;

/// 词库路径：`IME_BENCH_DICT` 覆盖，默认仓库里的构建产物。
#[must_use = "返回的是要使用的路径"]
pub fn dict_path() -> PathBuf {
    std::env::var_os("IME_BENCH_DICT")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("build/zh-rime-ice.ridx"))
}

/// 词库是否就绪；CI 在缺文件时把这三个场景标为未验证，而不是伪造通过。
#[must_use = "调用方需要据此决定是否跳过场景"]
pub fn dict_ready() -> bool {
    Path::new(&dict_path()).is_file()
}

/// `Dict::open` 的延迟分布。
pub fn measure_open(samples: usize) -> Option<LatencyStats> {
    let path = dict_path();
    let mut collector = LatencyCollector::new(samples);
    for _ in 0..samples {
        let timer = Timer::start();
        let dict = Dict::open(&path).ok()?;
        // 别让 open 的工作被优化掉
        std::hint::black_box(dict.header().entry_count);
        collector.record_elapsed(&timer);
        drop(dict);
    }
    collector.stats()
}

/// 取 `want` 个**在词库里真实存在**的键（音节 id 序列），顺序打乱。
fn sample_keys(dict: &Dict, want: usize) -> Vec<Vec<u16>> {
    let count = u16::try_from(ALL.len()).expect("音节表在 u16 范围内");
    let mut state = 0x9E37_79B9_7F4A_7C15u64;
    let mut rnd = move || {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (state >> 33) as usize
    };
    let mut out: Vec<Vec<u16>> = Vec::with_capacity(want);
    let mut seen: HashSet<Vec<u16>> = HashSet::with_capacity(want * 2);
    // 键长 1~4，覆盖单字到四字词；不命中的键只用于探测，不计入样本
    let mut probes = 0usize;
    while out.len() < want && probes < want * 400 {
        probes += 1;
        let len = 1 + rnd() % 4;
        let key: Vec<u16> = (0..len)
            .map(|_| u16::try_from(rnd() % usize::from(count)).expect("id 在 u16 内"))
            .collect();
        if seen.insert(key.clone()) && dict.block(&key).is_some() {
            out.push(key);
        }
    }
    // Fisher–Yates：让相邻样本落在文件的不同位置，第一轮才真的踩到冷页
    for i in (1..out.len()).rev() {
        let j = rnd() % (i + 1);
        out.swap(i, j);
    }
    out
}

/// 查询的预热阶段。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pass {
    /// 新映射后的第一轮（含缺页）。
    Cold,
    /// 同一批键的第二轮（页已驻留）。
    Warm,
}

/// 冷/热查询延迟，各 `samples` 个样本。
pub fn measure_query(samples: usize, pass: Pass) -> Option<LatencyStats> {
    let path = dict_path();
    // 探路映射只用来挑键，挑完就丢，保证被测映射是全新的
    let scout = Dict::open(&path).ok()?;
    let keys = sample_keys(&scout, samples);
    drop(scout);
    if keys.len() < samples {
        return None;
    }
    let dict = Dict::open(&path).ok()?;
    if matches!(pass, Pass::Warm) {
        for k in &keys {
            std::hint::black_box(dict.block(k));
        }
    }
    let mut collector = LatencyCollector::new(samples);
    for k in &keys {
        let timer = Timer::start();
        let block = dict.block(k);
        // 只查 fst 不够：把块里第一条真正解出来，覆盖词条区那次随机访问
        std::hint::black_box(block.and_then(|b| b.iter().next()));
        collector.record_elapsed(&timer);
    }
    collector.stats()
}
