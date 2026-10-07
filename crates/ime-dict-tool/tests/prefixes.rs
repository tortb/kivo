//! 阶段 3：音节格剪枝用的**键前缀集合**必须与词库真实键集合一致。
//!
//! 合成词库走 CI（不依赖 `third_party/`）；真实词库只在本机存在时做量级与耗时度量，
//! 缺失时打印 `未验证` 而不是假通过 —— 与 `scripts/ci.sh` 对 dict_* 场景的处理一致。

use std::path::PathBuf;
use std::time::Instant;

use ime_core::dict::Dict;
use ime_core::prefix::KeyPrefixes;
use ime_core::syllable::id_of;
use ime_dict_tool::{assemble, DictSource};

fn head(name: &str) -> String {
    format!("---\nname: {name}\nversion: \"1.0\"\nsort: by_weight\n...\n")
}

fn syls(words: &[&str]) -> Vec<u16> {
    words
        .iter()
        .map(|w| id_of(w).unwrap_or_else(|| panic!("{w} 应在音节表里")))
        .collect()
}

#[test]
fn prefix_sets_match_a_known_small_corpus() {
    let body = concat!(
        "你好\tni hao\t1000\n",
        "你好吗\tni hao ma\t900\n",
        "中国\tzhong guo\t800\n",
        "人\tren\t700\n",
    );
    let src = DictSource::from_text("prefixes.dict.yaml".to_string(), head("prefixes") + body)
        .expect("合成词库可解析");
    let built = assemble(vec![src], "prefixes-test").expect("合成词库可构建");

    let path = std::env::temp_dir().join(format!("ime-prefixes-{}.ridx", std::process::id()));
    std::fs::write(&path, &built.bytes).expect("临时词库可写");
    let dict = Dict::open(&path).expect("词库可打开");
    let p = KeyPrefixes::from_dict(&dict).expect("拼音 fst 段应能读出前缀集合");

    assert_eq!(p.key_count(), 4, "四个不同的拼音键");
    assert_eq!(
        p.pair_count(),
        2,
        "只有 [ni,hao] 与 [zhong,guo] 两种二元前缀"
    );
    for w in ["ni", "zhong", "ren"] {
        assert!(p.has_single(id_of(w).unwrap()), "应有以 {w} 开头的键");
    }
    assert!(
        !p.has_single(id_of("hao").unwrap()),
        "hao 只出现在第二位，不该被判成首音节"
    );
    assert!(p.has_pair(id_of("ni").unwrap(), id_of("hao").unwrap()));
    assert!(
        !p.has_pair(id_of("hao").unwrap(), id_of("ni").unwrap()),
        "前缀是有序的，反序不该命中"
    );
    assert!(
        !p.has_pair(id_of("ren").unwrap(), id_of("hao").unwrap()),
        "单音节键不该产生二元前缀"
    );
    // 必要条件必须与精确查表一致：凡是块里有的键，前缀一定说"可扩展"
    for k in [
        syls(&["ni", "hao"]),
        syls(&["zhong", "guo"]),
        syls(&["ren"]),
    ] {
        assert!(
            dict.block(&k).is_some() && p.extendable(&k),
            "精确命中 {k:?} 却判成不可扩展，剪枝会漏词"
        );
    }
    drop(dict);
    std::fs::remove_file(&path).expect("临时词库可删");
}

/// 真实词库的量级与启动耗时。只在文件存在时跑，用来决定二元前缀表够不够小、构建够不够快。
#[test]
fn measure_prefix_build_on_the_real_dict_when_available() {
    let Some(path) = real_dict() else {
        println!("未验证：build/zh-rime-ice.ridx 不存在，跳过前缀集合度量");
        return;
    };
    let dict = Dict::open(&path).expect("真实词库可打开");
    let started = Instant::now();
    let p = KeyPrefixes::from_dict(&dict).expect("真实词库应有拼音 fst 段");
    let took = started.elapsed();
    println!(
        "前缀集合：键 {} 个（header 记 {}），二元前缀 {} 条，构建耗时 {took:.1?}",
        p.key_count(),
        dict.header().key_count,
        p.pair_count(),
    );
    assert_eq!(
        p.key_count(),
        usize::try_from(dict.header().key_count).expect("header 键数落在 usize 内"),
        "遍历到的键数必须与 header 一致，否则说明流式遍历漏了键"
    );
}

fn real_dict() -> Option<PathBuf> {
    // 目录里的 `..` 由内核解析，这里不需要额外的路径规范化代码。
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../build/zh-rime-ice.ridx");
    p.exists().then_some(p)
}
