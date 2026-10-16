//! 阶段 3 任务 3（bigram）：训练器、`.bgram` 格式与运行时查表的证据。
//!
//! 口径：
//!
//! * **合成小词库**那几条是逻辑用例（见证、回退、跳过、键序、坐标上限），不依赖外部文件。
//! * **真实词库**那几条要 `build/zh-rime-ice.ridx`（与 `scripts/ci.sh` 同一个产物）；
//!   缺文件时打印「未验证」并跳过，不把 SKIP 报成 PASS —— 和 `golden.rs`、`lattice.rs` 一致。
//! * 数字一律现算：pair 数、体积、覆盖率都取训练器返回的值，不手写。

use std::path::PathBuf;

use fst::Streamer;
use ime_core::bigram::{pair_from_key, Bigram, BigramError, FORMAT_VERSION, HEADER_LEN, KEY_LEN};
use ime_core::dict::Dict;
use ime_core::score::{Transition, WordRef, DEFAULT_BIGRAM_CAP};
use ime_core::syllable::id_of;
use ime_dict_tool::bigram::{collect, train, Row, Trained};
use ime_dict_tool::{assemble, BuildFail, Built, DictSource};

/// 真实词库路径（与 `golden.rs` 的 `real_dict()` 同一条）。
fn real_dict() -> Option<PathBuf> {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../build/zh-rime-ice.ridx");
    p.exists().then_some(p)
}

fn temp_path(name: &str, ext: &str) -> PathBuf {
    std::env::temp_dir().join(format!("ime-{name}-{}.{}", std::process::id(), ext))
}

/// 合成语料：`火/车/票/站/车站/火车/车票/火车站/火车票` 三层齐全，
/// 才能同时验到 `(火车→票)`、`(火→车票)`、`(火→车)`、`(火车→站)`、`(车→站)` 这些边，
/// 并且让 `火车站` 的两半分别是 `(火→车站)` 与 `(火车→站)` —— 切错一个字符就不是那条边。
///
/// 最后两条是故意写的坏数据：`好人卡` 三个字符配两个音节、`票` 一个字符配两个音节 ——
/// 按方案必须**整条跳过**（切分点会落在字符中间），而不是 panic 或造出半个见证。
const SYNTH: &str = concat!(
    "火\thuo\t100000\n",
    "车站\tche zhan\t60000\n",
    "车\tche\t200000\n",
    "票\tpiao\t150000\n",
    "火车\thuo che\t300000\n",
    "车票\tche piao\t250000\n",
    "火车站\thuo che zhan\t90000\n",
    "站\tzhan\t80000\n",
    "火车票\thuo che piao\t120000\n",
    "好人卡\thao ren\t88\n",
    "票\tpiao piao\t99\n",
);

/// 用合成语料跑一遍 `assemble`（= 真实 `build` 的同一条代码路径，含坐标接线）。
fn synth_built() -> Built {
    let src = DictSource::from_text(
        "synth.dict.yaml".to_string(),
        format!("---\nname: synth\nversion: \"1.0\"\nsort: by_weight\n...\n{SYNTH}"),
    )
    .expect("合成词库可解析");
    assemble(vec![src], "bigram-synth").expect("合成词库可构建")
}

/// 把合成词库落盘并 mmap 回来（坐标必须是**文件里**的那套，才和运行时一致）。
fn open_dict(built: &Built, name: &str) -> (PathBuf, Dict) {
    let path = temp_path(name, "ridx");
    std::fs::write(&path, &built.bytes).expect("临时词库可写");
    let dict = Dict::open(&path).expect("临时词库可打开");
    (path, dict)
}

/// 把训练产物落盘并**用正确的词库 CRC** 打开。
fn write_and_open(trained: &Trained, dict_crc: u32, name: &str) -> (PathBuf, Bigram) {
    let path = temp_path(name, "bgram");
    std::fs::write(&path, &trained.bytes).expect("临时 bigram 可写");
    let bg = Bigram::open(&path, dict_crc).expect("训练产物必须能被打开");
    (path, bg)
}

fn syls(names: &[&str]) -> Vec<u16> {
    names
        .iter()
        .map(|n| id_of(n).unwrap_or_else(|| panic!("{n} 应在音节表里")))
        .collect()
}

/// 某读音下某条文本的坐标（= [`WordRef`]）。查不到返回 `None`（词库里没有这个词）。
fn coord_of(dict: &Dict, text: &str, syls: &[u16]) -> Option<WordRef> {
    let block = dict.block(syls)?;
    for (index, entry) in block.iter().enumerate() {
        if entry.text == text {
            return Some(WordRef {
                base: block.base(),
                index: u8::try_from(index).ok()?,
            });
        }
    }
    None
}

fn weight_of(dict: &Dict, text: &str, names: &[&str]) -> u32 {
    let w = coord_of(dict, text, &syls(names)).unwrap_or_else(|| panic!("{text} 不在词库里"));
    dict.entry_in_block(w.base, w.index)
        .unwrap_or_else(|| panic!("{text} 的坐标查不回词条"))
        .weight
}

/// 量化上限（文件里存的是 `bonus × 1000`，所以上限也要按同一个刻度比）。
const CAP_QUANT: u64 = (DEFAULT_BIGRAM_CAP * 1000.0) as u64;

/// 语料里的权重和（训练器的 `SUM` 口径：全部词条，不做任何过滤）。
fn synth_weight_sum() -> u64 {
    SYNTH
        .lines()
        .map(|l| {
            l.rsplit('\t')
                .next()
                .and_then(|w| w.parse::<u64>().ok())
                .expect("每条都有权重列")
        })
        .sum()
}

/// 独立重算方案定义的那一行公式。**写在测试里是故意的** —— 它是规格，不是实现的镜像。
fn expected_bonus(cnt: u64, total_left: u64, weight_right: u32, sum: u64) -> f64 {
    let p_cond = cnt as f64 / total_left as f64;
    let p_prior = (f64::from(weight_right) + 1.0) / (sum as f64 + 1.0);
    (p_cond / p_prior)
        .ln()
        .clamp(0.0, f64::from(DEFAULT_BIGRAM_CAP))
}

/// (a) 「火车票」确实见证 `(火车→票)`，且存的值等于方案的公式；同一条还见证 `(火→车票)`。
#[test]
fn synthetic_train_records_the_obvious_witness() {
    let built = synth_built();
    assert_eq!(built.entries, 11, "合成语料该全被收录");
    let (ridx_path, dict) = open_dict(&built, "synth-a");
    let (bgram_path, bg) = write_and_open(&built.bigram, dict.header().body_crc32, "synth-a");

    let huo_che = coord_of(&dict, "火车", &syls(&["huo", "che"])).expect("火车");
    let piao = coord_of(&dict, "票", &syls(&["piao"])).expect("票");
    let sum = synth_weight_sum();
    // `total(火车)` 不是只有「火车票」：火车站 也贡献一次 (火车→站)。
    // 这一条同时钉住"归一化分母 = 该左词全部出边之和"的口径。
    let want = expected_bonus(120_000, 210_000, weight_of(&dict, "票", &["piao"]), sum);
    let got = bg
        .quantized_bonus(huo_che, piao)
        .expect("(火车→票) 必须被见证并落盘");
    assert!(
        (f64::from(got) / 1000.0 - want).abs() < 0.001_1,
        "(火车→票) 存了 {got}/1000，按方案应是 {want:.6}（SUM={sum}）"
    );
    let cost = bg.transition_cost(Some(huo_che), piao);
    assert!(cost < 0.0, "被见证的转移必须是奖励（负代价），拿到 {cost}");
    assert!(
        cost >= -DEFAULT_BIGRAM_CAP,
        "奖励不许越过上限 {DEFAULT_BIGRAM_CAP}，拿到 {cost}"
    );

    // 同一句的另一半切分：(火→车票)。
    let huo = coord_of(&dict, "火", &syls(&["huo"])).expect("火");
    let che_piao = coord_of(&dict, "车票", &syls(&["che", "piao"])).expect("车票");
    assert!(
        bg.quantized_bonus(huo, che_piao).is_some(),
        "(火→车票) 也该被「火车票」见证"
    );
    // (火→车) 来自「火车」，(火车→站) 来自「火车站」。
    assert!(bg
        .quantized_bonus(huo, coord_of(&dict, "车", &syls(&["che"])).expect("车"))
        .is_some());
    assert!(bg
        .quantized_bonus(
            huo_che,
            coord_of(&dict, "站", &syls(&["zhan"])).expect("站")
        )
        .is_some());
    assert_eq!(weight_of(&dict, "票", &["piao"]), 150_000);
    // 七次见证：火车→(火,车)、车→(站)、车票→(车,票)、火车站→(火,车站)+(火车,站)、
    // 火车票→(火,车票)+(火车,票)。两条坏数据一次都不算。
    assert_eq!(built.bigram.witnesses, 7, "见证次数必须正好 7");
    assert_eq!(
        built.bigram.pairs, 7,
        "七个 pair 互不相同，一个都不该被合并掉"
    );
    assert_eq!(
        built.bigram.left_words, 3,
        "只有 火 / 车 / 火车 三个左词有出边"
    );
    assert_eq!(built.bigram.single_syllable, 4);
    assert_eq!(built.bigram.char_mismatch, 2);

    drop(bg);
    std::fs::remove_file(&bgram_path).expect("临时文件可删");
    std::fs::remove_file(&ridx_path).expect("临时文件可删");
}

/// (b) 没被见证的 pair 必须回退成"零影响"：不加奖励也不设惩罚。
#[test]
fn synthetic_unseen_pairs_fall_back_to_zero() {
    let built = synth_built();
    let (ridx_path, dict) = open_dict(&built, "synth-b");
    let (bgram_path, bg) = write_and_open(&built.bigram, dict.header().body_crc32, "synth-b");

    let piao = coord_of(&dict, "票", &syls(&["piao"])).expect("票");
    let huo_che = coord_of(&dict, "火车", &syls(&["huo", "che"])).expect("火车");
    // 反方向的 (票→火车) 没有任何词条见证过。
    assert_eq!(
        bg.transition_cost(Some(piao), huo_che),
        0.0,
        "未见证的 pair 必须一分不加、一分不减"
    );
    assert_eq!(bg.quantized_bonus(piao, huo_che), None);
    // 句首没有前驱 ⇒ 0。
    assert_eq!(bg.transition_cost(None, huo_che), 0.0);
    // 自己接自己：没见证过就是 0，不许有"重复词奖励"。
    assert_eq!(bg.transition_cost(Some(piao), piao), 0.0);
    // 同一个左词、换一个没见过的右词：精确匹配，不做前缀回退。
    let zhan = coord_of(&dict, "站", &syls(&["zhan"])).expect("站");
    assert_eq!(bg.transition_cost(Some(zhan), piao), 0.0);

    drop(bg);
    std::fs::remove_file(&bgram_path).expect("临时文件可删");
    std::fs::remove_file(&ridx_path).expect("临时文件可删");
}

/// (c) 字符数 ≠ 音节数的词条被跳过，且不 panic。
#[test]
fn synthetic_char_syllable_mismatch_is_skipped_not_panic() {
    let built = synth_built();
    // 语料里两条：`好人卡`(3 字 / 2 音节)、`票`(1 字 / 2 音节)。
    assert_eq!(
        built.bigram.char_mismatch, 2,
        "两条坏数据都必须计进 char_mismatch"
    );
    assert_eq!(built.bigram.witnesses, 7, "跳过坏数据不该牵连好数据的见证");
    // 坏数据自己也没变成 pair：它的两条切分都没进表。
    let (ridx_path, dict) = open_dict(&built, "synth-c");
    let (bgram_path, bg) = write_and_open(&built.bigram, dict.header().body_crc32, "synth-c");
    let ren = coord_of(&dict, "车", &syls(&["che"])).expect("车");
    assert!(bg.quantized_bonus(ren, ren).is_none(), "(车→车) 没人见证过");
    drop(bg);
    std::fs::remove_file(&bgram_path).expect("临时文件可删");
    std::fs::remove_file(&ridx_path).expect("临时文件可删");
}

/// 同一个 pair 被多条词条见证时，软计数**相加**（不是取 max、也不是各存一条）。
///
/// 重复源是词库里真实存在的一种脏数据：清洗规则 C9 只并"排序后相邻"的 `(键, 文本)` 重复，
/// 而排序是 `(键 asc, 权重 desc, 文本 asc)` —— 所以组里夹了一条别的文本时，
/// 同键同文本的两行就**不相邻**、也就没被并掉（本用例的 `火车票啊` 就是那根夹进来的刺）。
/// 真实词库里有 72 对 pair 正是被这种重复行见证了两次的，本用例把聚合口径钉住。
#[test]
fn the_same_pair_witnessed_twice_adds_the_weights() {
    const CORPUS: &str = concat!(
        "火\thuo\t100000\n",
        "车\tche\t200000\n",
        "票\tpiao\t150000\n",
        "火车\thuo che\t300000\n",
        "车票\tche piao\t250000\n",
        "火车票\thuo che piao\t120000\n",
        "火车票啊\thuo che piao\t500\n",
        "火车票\thuo che piao\t110\n",
    );
    let src = DictSource::from_text(
        "dupe.dict.yaml".to_string(),
        format!("---\nname: dupe\nversion: \"1.0\"\nsort: by_weight\n...\n{CORPUS}"),
    )
    .expect("可解析");
    let built = assemble(vec![src], "bigram-dupe").expect("可构建");
    assert_eq!(
        built.entries, 8,
        "同键同文本但不相邻的两行都留下了（C9 的口径就是如此）"
    );
    assert_eq!(
        built.bigram.char_mismatch, 1,
        "火车票啊 4 字 3 音节，必须被跳过"
    );
    // 6 次见证塌成 4 个 pair：(火→车)、(车→票)、(火→车票)×2、(火车→票)×2。
    assert_eq!(built.bigram.witnesses, 6);
    assert_eq!(built.bigram.pairs, 4);

    let (ridx_path, dict) = open_dict(&built, "dupe");
    let (bgram_path, bg) = write_and_open(&built.bigram, dict.header().body_crc32, "dupe");
    let huo_che = coord_of(&dict, "火车", &syls(&["huo", "che"])).expect("火车");
    // total(火车) = cnt(火车→票) = 120000 + 110（火车只有一个右词，条件概率必须是 1）。
    let cnt = 120_000 + 110;
    let sum: u64 = CORPUS
        .lines()
        .map(|l| {
            l.rsplit('\t')
                .next()
                .and_then(|w| w.parse::<u64>().ok())
                .expect("权重")
        })
        .sum();
    let want = expected_bonus(cnt, cnt, weight_of(&dict, "票", &["piao"]), sum);
    let got = bg
        .quantized_bonus(
            huo_che,
            coord_of(&dict, "票", &syls(&["piao"])).expect("票"),
        )
        .expect("(火车→票) 在");
    assert!(
        (f64::from(got) / 1000.0 - want).abs() < 0.001_1,
        "存了 {got}/1000，按软计数相加应是 {want:.6}（SUM={sum}）"
    );
    drop(bg);
    std::fs::remove_file(&bgram_path).expect("临时文件可删");
    std::fs::remove_file(&ridx_path).expect("临时文件可删");
}

/// (d) 落盘的键严格递增且不重复 —— fst 的硬要求，也是运行时查得到的前提。
#[test]
fn synthetic_keys_are_strictly_increasing_and_unique() {
    let built = synth_built();
    assert!(built.bigram.pairs > 0);
    let body = built.bigram.bytes.get(HEADER_LEN..).expect("有 body");
    let map = fst::Map::new(body).expect("body 是合法 fst::Map");
    let mut stream = map.stream();
    let mut prev: Option<[u8; KEY_LEN]> = None;
    let mut n = 0usize;
    while let Some((key, value)) = stream.next() {
        assert_eq!(key.len(), KEY_LEN, "键必须是 10 字节，实际 {}", key.len());
        assert!(value > 0, "量化增益必须为正（≤0 的不该落盘）");
        assert!(
            value <= CAP_QUANT,
            "量化增益 {value} 超过上限 {}",
            DEFAULT_BIGRAM_CAP * 1000.0
        );
        let mut buf = [0u8; KEY_LEN];
        buf.copy_from_slice(key);
        if let Some(p) = prev {
            assert!(p < buf, "键必须严格递增：{p:?} 之后又出现 {buf:?}");
        }
        prev = Some(buf);
        n += 1;
    }
    assert_eq!(n, built.bigram.pairs, "流出的条数要和 header 记的一致");
}

/// `build` 里的坐标接线，和"从落盘词库重新收集语料再训"必须给出**同一份字节**。
///
/// 真实词库那两条测试走 [`collect`]，产品走 `build`；这条把它们钉在一起。
#[test]
fn collect_from_the_written_dict_reproduces_the_build_output() {
    let built = synth_built();
    let (ridx_path, dict) = open_dict(&built, "synth-equiv");
    let corpus = collect(&dict).expect("从落盘词库收集语料");
    assert_eq!(corpus.len(), built.entries, "词条数必须等于词库词条数");
    let again = train(corpus.pool(), corpus.rows(), dict.header().body_crc32).expect("可训练");
    assert_eq!(
        again.bytes, built.bigram.bytes,
        "同一份词库，两条路径训出的 .bgram 必须逐字节相同"
    );
    assert_eq!(again.pairs, built.bigram.pairs);
    assert_eq!(again.witnesses, built.bigram.witnesses);
    std::fs::remove_file(&ridx_path).expect("临时文件可删");
}

/// CRC 闸门：词库换了、bigram 没重训 ⇒ 必须拒绝；版本不对、body 被改也要拒绝。
#[test]
fn open_rejects_the_wrong_dict_and_damaged_files() {
    let built = synth_built();
    let (ridx_path, dict) = open_dict(&built, "synth-crc");
    let right = dict.header().body_crc32;
    let path = temp_path("synth-crc-bgram", "bgram");
    std::fs::write(&path, &built.bigram.bytes).expect("可写");
    assert!(Bigram::open(&path, right).is_ok());

    let wrong = right ^ 0xFF;
    assert!(
        matches!(
            Bigram::open(&path, wrong),
            Err(BigramError::DictMismatch { expected, .. }) if expected == wrong
        ),
        "换了词库还硬接 bigram，坐标就是张冠李戴"
    );

    // 版本号不是 1：`parse` 在 CRC 之前就查版本，所以这里能直接拿到 UnsupportedVersion
    // （字段被改却没重算 header CRC 的情况由 ime-core 的 `header_roundtrip_…` 钉）。
    let mut bumped = built.bigram.bytes.clone();
    bumped[4..8].copy_from_slice(&(FORMAT_VERSION + 1).to_le_bytes());
    assert!(
        matches!(
            open_bytes(&bumped, right),
            Err(BigramError::UnsupportedVersion { .. })
        ),
        "版本不符不能打开"
    );

    // body 被改一个字节：body CRC 拦住。
    let mut damaged = built.bigram.bytes.clone();
    let last = damaged.len() - 1;
    damaged[last] ^= 0x01;
    assert!(matches!(
        open_bytes(&damaged, right),
        Err(BigramError::BodyCrcMismatch { .. })
    ));

    std::fs::remove_file(&path).expect("临时文件可删");
    std::fs::remove_file(&ridx_path).expect("临时文件可删");
}

/// 落盘再打开（临时文件），走的是产品那条 `Bigram::open`。
fn open_bytes(bytes: &[u8], expect: u32) -> Result<Bigram, BigramError> {
    let path = temp_path("scratch-bgram", "bgram");
    std::fs::write(&path, bytes).expect("可写");
    let r = Bigram::open(&path, expect);
    let _ = std::fs::remove_file(&path);
    r
}

/// 真实词库：训练规模、体积、覆盖率，外加"CRC 拒绝错词库"。
#[test]
fn real_dict_trains_a_nonempty_bigram_and_rejects_a_mismatched_dict() {
    let Some(path) = real_dict() else {
        println!("未验证：build/zh-rime-ice.ridx 不存在，跳过真实词库训练度量");
        return;
    };
    let dict = Dict::open(&path).expect("真实词库可打开");
    let crc = dict.header().body_crc32;
    let corpus = collect(&dict).expect("真实词库可收集语料");
    let trained = train(corpus.pool(), corpus.rows(), crc).expect("真实词库可训练");

    println!("真实词库 bigram 训练（{}）:", path.display());
    println!("  词条          : {}", corpus.len());
    println!("  见证次数      : {}", trained.witnesses);
    println!("  落盘转移条数  : {}", trained.pairs);
    println!("  有出边的左词数: {}", trained.left_words);
    println!(
        "  跳过          : {} 单音节 / {} 字符数≠音节数 / {} 块内序号>255",
        trained.single_syllable, trained.char_mismatch, trained.beyond_index_cap
    );
    println!("  增益≤0 未落盘 : {}", trained.zero_gain);
    println!(
        "  文件体积      : {} 字节（{:.2} MiB）",
        trained.file_bytes,
        trained.file_bytes as f64 / 1048576.0
    );
    println!("  训练耗时      : {} ms", trained.elapsed_ms);
    println!(
        "  左词覆盖率    : {:.2}%",
        100.0 * trained.left_words as f64 / corpus.len() as f64
    );

    assert!(trained.pairs > 0, "真实词库训不出 pair 就是没接上");
    assert!(
        trained.witnesses >= trained.pairs,
        "落盘的每条都必须来自某次见证"
    );
    assert!(
        trained.file_bytes > HEADER_LEN,
        "文件至少要有 header + 一个最小 fst"
    );
    assert!(
        trained.left_words > 0 && trained.left_words <= trained.pairs,
        "左词数 {} 不可能落在 ({} , {}) 之外",
        trained.left_words,
        0,
        trained.pairs
    );

    let (bgram_path, bg) = write_and_open(&trained, crc, "real-bgram");
    assert_eq!(bg.pairs(), trained.pairs as u64);
    assert_eq!(bg.dict_crc32(), crc);
    assert!(
        matches!(
            Bigram::open(&bgram_path, crc ^ 7),
            Err(BigramError::DictMismatch { .. })
        ),
        "错词库必须被 CRC 闸门拒绝"
    );
    drop(bg);
    std::fs::remove_file(&bgram_path).expect("临时文件可删");
}

/// 往返：写盘 → `Bigram::open` → 抽 200 个已知 pair 查回同一个 bonus。
///
/// 抽样口径照 `roundtrip.rs`：等差步长 + 与总数互质的乘数，下标两两不同。
#[test]
fn real_dict_roundtrip_returns_the_same_bonus() {
    let Some(path) = real_dict() else {
        println!("未验证：build/zh-rime-ice.ridx 不存在，跳过往返抽样");
        return;
    };
    let dict = Dict::open(&path).expect("真实词库可打开");
    let crc = dict.header().body_crc32;
    let corpus = collect(&dict).expect("语料可收集");
    let trained = train(corpus.pool(), corpus.rows(), crc).expect("可训练");
    let (bgram_path, bg) = write_and_open(&trained, crc, "roundtrip-bgram");

    // 已知 pair 从训练产物里枚举（离线用 `stream`，运行时路径不这么干）。
    let map = fst::Map::new(trained.bytes.get(HEADER_LEN..).expect("有 body")).expect("合法 fst");
    let mut keys: Vec<([u8; KEY_LEN], u64)> = Vec::with_capacity(trained.pairs);
    let mut stream = map.stream();
    while let Some((k, v)) = stream.next() {
        let mut buf = [0u8; KEY_LEN];
        if k.len() == KEY_LEN {
            buf.copy_from_slice(k);
            keys.push((buf, v));
        }
    }
    assert_eq!(
        keys.len(),
        trained.pairs,
        "枚举出的键数要等于 header 的 pair_count"
    );
    // 键有序 ⇒ 抽样前不需要再排（`stream` 就是字典序）。
    for w in keys.windows(2) {
        assert!(w[0].0 < w[1].0, "键必须严格递增");
    }

    let n = keys.len();
    let take = n.min(200);
    let mut checked = 0usize;
    for i in 0..take {
        let at = (i * 7_193_017) % n;
        let (key, value) = keys[at];
        let (left, right) = pair_from_key(&key).expect("10 字节键可解");
        let want = u32::try_from(value).expect("量化值在 u32 内");
        assert_eq!(
            bg.quantized_bonus(left, right),
            Some(want),
            "第 {at} 条 pair 往返不一致"
        );
        // `Transition` 的符号与刻度必须是 `-bonus/1000`。
        assert_eq!(
            bg.transition_cost(Some(left), right),
            -(f64::from(want) / 1000.0) as f32
        );
        // 坐标必须真指回词库里的词条：查得到文本才说明键没写歪。
        assert!(dict.entry_in_block(left.base, left.index).is_some());
        assert!(dict.entry_in_block(right.base, right.index).is_some());
        checked += 1;
    }
    assert_eq!(checked, take, "样本数必须真的取满");
    let at_cap = keys.iter().filter(|(_, v)| *v >= CAP_QUANT).count();
    println!(
        "往返抽查：{checked} 对全部查回同一个 bonus（共 {n} 对，{:.2} MiB）；\
         饱和在上限 {DEFAULT_BIGRAM_CAP} 的有 {at_cap} 对 = {:.1}%",
        trained.file_bytes as f64 / 1048576.0,
        100.0 * at_cap as f64 / n as f64
    );

    drop(bg);
    std::fs::remove_file(&bgram_path).expect("临时文件可删");
}

/// 单键延迟：bigram OFF vs ON。**打印不断言**（它是量纲证据，不是红线）。
///
/// `engine_key` 门禁场景量的是**没装** bigram 的那条路（与阶段 3 已签字的基线同口径），
/// 所以"接上 bigram 之后按键慢了多少"必须由这里补上，不能让门禁的绿替它背书。
/// 句子与 `crates/ime-bench/src/enginebench.rs` 的 `SENTENCES` 同一批；不跨 crate 加依赖，
/// 照本仓库惯例在测试文件里自带一份。跑法：
/// `cargo test -p ime-dict-tool --test bigram -- --nocapture key_latency`
#[test]
fn key_latency_with_and_without_bigram() {
    let Some(path) = real_dict() else {
        println!("未验证：build/zh-rime-ice.ridx 不存在，跳过延迟对照");
        return;
    };
    const SENTENCES: &[&str] = &[
        "zhongguorenmin",
        "jintianqibucuo",
        "woxihuanchifan",
        "chongqinghangbanka",
        "keyibangwochakan",
        "woxiangqushanghaikanbing",
        "zhegejianshenmeqingkuang",
        "womenxuyaozaijingjishang",
        "jintianxiawomenyiqiqucantingchifan",
        "xiwangninengbangwochakanxiazhouriqideanpai",
    ];
    let dict = Dict::open(&path).expect("真实词库可打开");
    let prefixes = ime_core::prefix::KeyPrefixes::from_dict(&dict).expect("前缀集合可构建");
    let crc = dict.header().body_crc32;
    let corpus = collect(&dict).expect("语料可收集");
    let trained = train(corpus.pool(), corpus.rows(), crc).expect("可训练");
    let (bgram_path, bg) = write_and_open(&trained, crc, "latency-bgram");

    use ime_core::engine::ImeEngine;
    use ime_core::engine_impl::PinyinEngine;
    use ime_core::input::{Key, KeyEvent, Modifiers};

    /// 一轮：每句逐字母打满再逐字退干净（退格走 LIFO 账本那条不同的路径）。
    fn round(
        with: Option<&Bigram>,
        dict: &Dict,
        prefixes: &ime_core::prefix::KeyPrefixes,
    ) -> Vec<u64> {
        let mut engine = PinyinEngine::new(dict, prefixes);
        engine.attach_bigram(with);
        let mut out = Vec::new();
        for sentence in SENTENCES {
            for c in sentence.chars() {
                let t0 = std::time::Instant::now();
                let ev = engine.process_key(KeyEvent::press(Key::from_char(c), Modifiers::NONE, 0));
                out.push(t0.elapsed().as_nanos() as u64);
                std::hint::black_box(&ev);
            }
            for _ in 0..sentence.chars().count() {
                let t0 = std::time::Instant::now();
                let ev = engine.process_key(KeyEvent::press(Key::Backspace, Modifiers::NONE, 0));
                out.push(t0.elapsed().as_nanos() as u64);
                std::hint::black_box(&ev);
            }
        }
        engine.reset();
        out
    }

    fn percentiles(tag: &str, samples: &[u64]) {
        let mut s = samples.to_vec();
        s.sort_unstable();
        let at = |q: f64| s[((s.len() as f64 - 1.0) * q).round() as usize] as f64 / 1000.0;
        println!(
            "  {tag:<5} n={:<6} P50={:.1}µs P90={:.1}µs P99={:.1}µs P999={:.1}µs max={:.1}µs",
            s.len(),
            at(0.50),
            at(0.90),
            at(0.99),
            at(0.999),
            s.last().copied().unwrap_or(0) as f64 / 1000.0
        );
    }

    println!(
        "单键延迟对照（词库 {}，debug 档，负载 {} 句 / bigram {} 对）",
        path.display(),
        SENTENCES.len(),
        trained.pairs
    );
    // 先跑两轮预热：页缓存（bigram 是 mmap 的，冷页会把第一轮打成筛子）。
    for _ in 0..2 {
        percentiles("warm", &round(None, &dict, &prefixes));
        percentiles("warm", &round(Some(&bg), &dict, &prefixes));
    }
    let off = round(None, &dict, &prefixes);
    let on = round(Some(&bg), &dict, &prefixes);
    percentiles("OFF", &off);
    percentiles("ON", &on);
    assert_eq!(off.len(), on.len(), "两条路必须量同一批按键");
    assert!(!off.is_empty(), "一轮都没跑出来，对照无从谈起");

    std::fs::remove_file(&bgram_path).expect("临时文件可删");
}

/// 全单音节的语料切不出任何 pair：不产出文件、不 panic。
#[test]
fn training_an_unsplittable_corpus_yields_no_file() {
    let src = DictSource::from_text(
        "flat.dict.yaml".to_string(),
        "---\nname: flat\nversion: \"1.0\"\n...\n中\tzhong\t100\n国\tguo\t200\n".to_string(),
    )
    .expect("可解析");
    let built = assemble(vec![src], "bigram-flat").expect("可构建");
    assert_eq!(built.bigram.pairs, 0, "全是单音节，切不出任何 pair");
    assert!(built.bigram.bytes.is_empty(), "0 条 pair 不产出文件");
    assert_eq!(built.bigram.single_syllable, 2);
    assert_eq!(built.bigram.witnesses, 0);
    // 没文件可开：`open` 对不存在的路径返回 IO 错误。
    let missing = temp_path("flat-bgram", "bgram");
    assert!(
        matches!(Bigram::open(&missing, 1), Err(BigramError::Io(_))),
        "缺文件要报 IO 错误而不是 panic"
    );
}

/// 坐标上限：块内序号 > 255 的词条不参与训练（`WordRef::index` 是 `u8`）。
#[test]
fn entries_beyond_the_index_cap_are_left_out() {
    // 300 个同键（`ni`）单字，权重全相同 ⇒ 块内序号就是字形顺序；
    // 再拿两个双音节词条把「头一对」和「第 281/282 对」各切一次。
    let glyphs: Vec<String> = (0x4E00u32..0x4E00 + 300)
        .filter_map(char::from_u32)
        .map(|c| c.to_string())
        .collect();
    assert_eq!(glyphs.len(), 300, "合成字形不足 300 个");
    let mut body = String::new();
    for g in &glyphs {
        body.push_str(&format!("{g}\tni\t100\n"));
    }
    body.push_str(&format!("{}{}\tni ni\t50\n", glyphs[0], glyphs[1]));
    body.push_str(&format!("{}{}\tni ni\t51\n", glyphs[280], glyphs[281]));
    let src = DictSource::from_text(
        "deep.dict.yaml".to_string(),
        format!("---\nname: deep\nversion: \"1.0\"\n...\n{body}"),
    )
    .expect("可解析");
    let built = assemble(vec![src], "bigram-deep").expect("可构建");
    assert!(
        built.bigram.beyond_index_cap >= 44,
        "300 条同键词条里 256 名之后的那些必须计进 beyond_index_cap，实际 {}",
        built.bigram.beyond_index_cap
    );
    // 只有头那一对切得出坐标；280/281 的左半编不进 `u8`，这次见证直接不存在。
    assert_eq!(built.bigram.witnesses, 1, "只该有一次见证");
    assert_eq!(built.bigram.pairs, 1, "只该落一对转移");

    let (ridx_path, dict) = open_dict(&built, "deep");
    let (bgram_path, bg) = write_and_open(&built.bigram, dict.header().body_crc32, "deep");
    let left = coord_of(&dict, &glyphs[0], &syls(&["ni"])).expect("第 0 个字");
    let right = coord_of(&dict, &glyphs[1], &syls(&["ni"])).expect("第 1 个字");
    assert!(bg.quantized_bonus(left, right).is_some());
    // 深序号的字形连坐标都给不出来（`coord_of` 在 index 溢出时返回 None）。
    assert!(coord_of(&dict, &glyphs[280], &syls(&["ni"])).is_none());
    drop(bg);
    std::fs::remove_file(&bgram_path).expect("临时文件可删");
    std::fs::remove_file(&ridx_path).expect("临时文件可删");
}

/// 语料键序不对必须报错：静默建一张查不中的表比失败更坏。
#[test]
fn unsorted_corpus_is_refused_not_silently_mishandled() {
    // 两行，第一行的键 (0,2) 大于第二行的 (0,1)：正常路径不可能出现，这里手搓。
    let pool = vec![0u8, 2, 0, 1];
    let rows = vec![
        Row {
            key_off: 0,
            key_len: 2,
            text_off: 0,
            text_len: 0,
            weight: 1,
            base: 0,
            index: 0,
        },
        Row {
            key_off: 2,
            key_len: 2,
            text_off: 0,
            text_len: 0,
            weight: 1,
            base: 8,
            index: 0,
        },
    ];
    let err = train(&pool, &rows, 0).expect_err("乱序语料必须被拒绝");
    assert!(matches!(err, BuildFail::Record(_)), "错误类型不对: {err}");
    // 反过来：同一批行按升序排好就能训（这里没 pair 可切，但建表不能失败）。
    let mut sorted = rows.clone();
    sorted.reverse();
    assert!(train(&pool, &sorted, 0).is_ok());
}
