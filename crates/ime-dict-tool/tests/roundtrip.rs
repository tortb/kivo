//! 阶段 2 验收项 5：随机抽样 1000 个词条，往返（YAML→二进制→查询）一致性 100%。
//!
//! 用合成语料而不是真实 rime-ice 数据，是为了让测试**不依赖外部文件**就能进 CI；
//! 真实数据的等价检查由 `ime-dict-tool verify` 离线全量扫描 937,467 条记录完成
//! （见 `docs/phase-2.md` §5）。

use std::path::PathBuf;

use ime_core::dict::Dict;
use ime_core::syllable::id_of;
use ime_dict_tool::{assemble, DictSource};

/// 参与合成的音节：都是音节表里的合法项，覆盖 1~4 音节。
const POOL: [&str; 20] = [
    "ni", "hao", "zhong", "guo", "chang", "yin", "hang", "shi", "de", "ren", "da", "xue", "sheng",
    "guang", "dian", "ying", "xi", "tong", "hua", "wen",
];

/// 36 个互不相同的汉字，按 36 进制位编码出唯一词文本，保证不会被 C9 合并掉。
const GLYPHS: [char; 36] = [
    '一', '乙', '二', '十', '丁', '厂', '甲', '申', '囗', '门', '金', '燕', '爻', '辛', '辰', '卅',
    '戊', '巳', '可', '呆', '员', '物', '要', '才', '百', '眼', '存', '第', '容', '化', '自', '与',
    '进', '故', '象', '家',
];

/// 确定性伪随机（LCG）：不引入 rand 依赖，同时保证失败可复现。
struct Rng(u64);

impl Rng {
    fn next(&mut self, bound: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 33) as usize) % bound
    }
}

fn code_word(i: usize) -> String {
    let a = i / 1296;
    let b = (i / 36) % 36;
    let c = i % 36;
    format!("{}{}{}", GLYPHS[a], GLYPHS[b], GLYPHS[c])
}

struct Expected {
    syls: Vec<u16>,
    text: String,
    weight: u32,
}

fn corpus(n: usize) -> (String, Vec<Expected>) {
    let mut rng = Rng(0x5EED_1234_ABCD_0001);
    let mut body = String::new();
    let mut exp = Vec::with_capacity(n);
    for i in 0..n {
        let nsyl = 1 + rng.next(4);
        let mut names = Vec::with_capacity(nsyl);
        let mut ids = Vec::with_capacity(nsyl);
        for _ in 0..nsyl {
            let name = POOL[rng.next(POOL.len())];
            ids.push(id_of(name).unwrap_or_else(|| panic!("{name} 应在音节表里")));
            names.push(name);
        }
        let weight = u32::try_from(1 + rng.next(100_000_000)).expect("合成权重落在 u32 内");
        let text = code_word(i);
        body.push_str(&format!("{text}\t{}\t{weight}\n", names.join(" ")));
        exp.push(Expected {
            syls: ids,
            text,
            weight,
        });
    }
    (body, exp)
}

fn temp_ridx() -> PathBuf {
    std::env::temp_dir().join(format!("ime-dict-roundtrip-{}.ridx", std::process::id()))
}

#[test]
fn roundtrip_1000_sampled_entries_are_identical() {
    const N: usize = 1200;
    let (body, exp) = corpus(N);
    let src = DictSource::from_text(
        "synthetic.dict.yaml".to_string(),
        format!("---\nname: synthetic\nversion: \"1.0\"\nsort: by_weight\n...\n{body}"),
    )
    .expect("合成词库可解析");

    let built = assemble(vec![src], "roundtrip-test").expect("合成词库可构建");
    assert_eq!(built.entries, N, "全部词条都应被收录，本用例不触发清洗规则");

    let path = temp_ridx();
    std::fs::write(&path, &built.bytes).expect("临时词库可写");
    let dict = Dict::open(&path).expect("词库可打开");
    assert_eq!(
        dict.header().entry_count as usize,
        N,
        "header 里的词条数应与实际收录数一致"
    );

    // 步长 719 与 N=1200 互质 ⇒ 取出的下标两两不同，正好 1000 个样本
    let mut checked = 0usize;
    for k in 0..1000usize {
        let idx = (k * 719) % N;
        let want = &exp[idx];
        let block = dict
            .block(&want.syls)
            .unwrap_or_else(|| panic!("第 {idx} 条键查询无命中：{}", want.text));
        let mut prev = None::<u32>;
        let mut hit = None;
        for entry in block.iter() {
            if let Some(p) = prev {
                assert!(
                    entry.weight <= p,
                    "块内权重必须降序：{} 排在 {p} 之后",
                    entry.weight
                );
            }
            prev = Some(entry.weight);
            if entry.text == want.text {
                hit = Some(entry);
            }
        }
        let found = hit.unwrap_or_else(|| panic!("第 {idx} 条 {} 不在自己的块里", want.text));
        assert_eq!(found.weight, want.weight, "{} 权重往返不一致", want.text);
        assert_eq!(
            found.syllable_count(),
            want.syls.len(),
            "{} 音节数往返不一致",
            want.text
        );
        for (i, syl) in want.syls.iter().enumerate() {
            assert_eq!(
                found.syllable(i),
                Some(*syl),
                "{} 第 {i} 个音节往返不一致",
                want.text
            );
        }
        checked += 1;
    }
    assert_eq!(checked, 1000, "样本数必须是 Spec 要求的 1000");
    assert!(dict.verify_crc().is_ok(), "读回来的文件 CRC 必须自洽");
    drop(dict);
    std::fs::remove_file(&path).expect("临时词库可删");
}
