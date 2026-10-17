//! 阶段 3 任务 2：音节格的增量构建必须与全量重建逐边一致，且不重算整串。
//!
//! 词库是合成的（进 CI，不依赖 `third_party/`）。
//! 断言用的是格子的**外部可见形状**（每列的边），不是内部状态，
//! 所以"增量 vs 重建"这条对比真的在比较结果而不是实现细节。

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use ime_core::dict::Dict;
use ime_core::fuzzy::{FuzzyConfig, FuzzyTable};
use ime_core::lattice::{Lattice, MAX_EDGES_PER_POS, MAX_STATES_PER_POS};
use ime_core::prefix::KeyPrefixes;

/// 每键查表次数的理论上限：末尾 MAX_SYLLABLE_BYTES(≤7) 个窗口位置 × (状态数 + 空状态 1)。
/// 括号里以前手写"状态 8"，常量早就改到 16 了 —— 推导式本身用的是常量，只有注释过期。
const LOOKUP_BOUND: usize = 7 * (MAX_STATES_PER_POS + 1);

/// 用例并发跑在同一进程里，临时词库必须各用各的路径，否则先跑完的会把别人的文件删掉。
static SEQ: AtomicUsize = AtomicUsize::new(0);

const CORPUS: &str = concat!(
    "你\tni\t500000\n",
    "好\thao\t400000\n",
    "你好\tni hao\t900000\n",
    "中\tzhong\t800000\n",
    "国\tguo\t700000\n",
    "中国\tzhong guo\t600000\n",
    "好人\thao ren\t100\n",
    "人\tren\t200000\n",
);

fn head() -> String {
    "---\nname: lattice\nversion: \"1.0\"\nsort: by_weight\n...\n".to_string()
}

fn fixture() -> (PathBuf, Dict, KeyPrefixes) {
    let src =
        ime_dict_tool::DictSource::from_text("lattice.dict.yaml".to_string(), head() + CORPUS)
            .expect("合成词库可解析");
    let built = ime_dict_tool::assemble(vec![src], "lattice-test").expect("合成词库可构建");
    let path = std::env::temp_dir().join(format!(
        "ime-lattice-{}-{}.ridx",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::write(&path, &built.bytes).expect("临时词库可写");
    let dict = Dict::open(&path).expect("词库可打开");
    let prefixes = KeyPrefixes::from_dict(&dict).expect("前缀集合可构建");
    (path, dict, prefixes)
}

/// 一条边的外部可见形状：(终点, 块偏移, 序号, 权重, 音节数)。
type EdgeShape = (u8, u32, u8, u32, u8);

/// 同上但**带上惩罚分**：两格预算分开之后，"标准边没被挤掉"这句话必须能区分
/// 惩罚 0 与惩罚非 0 的两批边，否则形状比较退化成了只比标准区。
type AllEdgeShape = (u8, u32, u8, u32, u8, ime_core::score::Cost);

/// 只比对外部形状：每列的边。
fn shape(l: &Lattice) -> Vec<Vec<EdgeShape>> {
    (0..l.tail())
        .map(|p| {
            l.edges_from(p)
                .iter()
                .map(|e| (e.to, e.base, e.index, e.weight, e.syllables))
                .collect()
        })
        .collect()
}

/// 同上，但走 `all_edges_from`：两格预算一起比。
///
/// 为什么单开一个而不是给 `shape` 加参数：阶段 3 那批断言的口径就是"标准桶"，
/// 把它改成"两桶合一"会让那些已签字的比较失去对象。
fn all_shape(l: &Lattice) -> Vec<Vec<AllEdgeShape>> {
    (0..l.tail())
        .map(|p| {
            l.all_edges_from(p)
                .map(|e| (e.to, e.base, e.index, e.weight, e.syllables, e.penalty))
                .collect()
        })
        .collect()
}

#[test]
fn edges_cover_word_and_single_char_spans() {
    let (path, dict, prefixes) = fixture();
    let mut lat = Box::new(Lattice::new());
    lat.rebuild(&dict, &prefixes, b"nihao", None, None);

    // 你好：整条 0→5；你：0→2；好：2→5（"hao" 从第 2 字节起，不是分隔符后的 3）
    let at0 = lat.edges_from(0);
    assert!(
        at0.iter().any(|e| e.to == 5 && e.syllables == 2),
        "应有覆盖 nihao 整串的词组边，实得 {at0:?}"
    );
    assert!(
        at0.iter().any(|e| e.to == 2 && e.syllables == 1),
        "应有 0→2 的单字边「你」，实得 {at0:?}"
    );
    assert!(
        lat.edges_from(2)
            .iter()
            .any(|e| e.to == 5 && e.syllables == 1),
        "应有 2→5 的单字边「好」，实得 {:?}",
        lat.edges_from(2)
    );
    assert_eq!(lat.tail(), 5);
    drop(dict);
    std::fs::remove_file(&path).expect("临时词库可删");
}

#[test]
fn incremental_build_is_identical_to_rebuild() {
    let (path, dict, prefixes) = fixture();
    let input = b"nihaozhongguo";

    let mut fresh = Box::new(Lattice::new());
    fresh.rebuild(&dict, &prefixes, input, None, None);

    // 逐字节推进 = 每次按键只喂一个字符，这正是引擎将走的路径。
    let mut step = Box::new(Lattice::new());
    for i in 1..=input.len() {
        step.extend(&dict, &prefixes, &input[..i], None, None);
    }
    assert_eq!(
        shape(&step),
        shape(&fresh),
        "增量构建与全量重建的边必须逐条相同，否则按键路径与首帧会给出不同候选"
    );

    // 退格再打回来：位置 p 的内容只依赖 buf[..p]，所以应当完全复原。
    for i in (0..input.len()).rev() {
        step.extend(&dict, &prefixes, &input[..i], None, None);
    }
    assert_eq!(step.tail(), 0);
    assert!(step.edges_from(0).is_empty(), "清空后不该留边");
    for i in 1..=input.len() {
        step.extend(&dict, &prefixes, &input[..i], None, None);
    }
    assert_eq!(
        shape(&step),
        shape(&fresh),
        "退格后重打同串必须得到同一份格子"
    );
    drop(dict);
    std::fs::remove_file(&path).expect("临时词库可删");
}

/// D21 = B 的钉子：模糊变体**一个标准槽都不许占**。
///
/// 为什么挑 `haoreng`：词库里有标准双音节词 `好人 hao ren`，而 `ren` 与 `reng` 同时是
/// 合法音节、默认表的 `-n ↔ -ng` 正把它们连起来。构建循环按**终点升序**走，
/// 于是起点 0 这一列上先后出现两条整词边：终点 6 的标准边（打对了）与终点 7 的
/// 模糊边（打错了）。这正是 `docs/phase-4.md` §7.2 那张取证表（`shangban/shangwu/chengshi`）
/// 的合成版 —— 两区共用一个桶时，最后到达的长跨度边最先被挤掉，标准侧的症状是
/// "整个候选池里都没有"，惩罚分修不了它，所以必须由布局本身来保证。
#[test]
fn fuzzy_edges_do_not_evict_standard_edges() {
    let (path, dict, prefixes) = fixture();
    let table = FuzzyTable::new(&FuzzyConfig::default());
    let input = b"haoreng";

    // 关掉模糊音的那一份是**对照物**：阶段 3 签字的标准区形状就是它，
    // 只比"边还在"比不出"槽位顺序也没被推后"这一层。
    let mut off = Box::new(Lattice::new());
    off.rebuild(&dict, &prefixes, input, None, None);
    let mut lat = Box::new(Lattice::new());
    lat.rebuild(&dict, &prefixes, input, Some(&table), None);

    // (a) 标准整词边还在 `edges_from(0)`。这个访问器只描述标准区，
    //     所以这两句说的就是"变体没往这儿写"：边还在，而且这一格里全是惩罚 0 的边。
    let at0 = lat.edges_from(0);
    assert!(
        at0.iter().any(|e| e.to == 6 && e.syllables == 2),
        "开模糊音后应仍有 0→6 的标准整词边「好人」，实得 {at0:?}"
    );
    assert!(
        at0.iter().all(|e| e.penalty == 0.0),
        "标准区里不该出现惩罚非零的边，实得 {at0:?}"
    );
    // (a+) 比 (a) 更严的一句：标准区**逐槽**与关掉模糊音时一致 —— 两格预算分开之后，
    //      开不开模糊音读到的标准边必须一模一样，阶段 3 的 96.0% 就是钉在这个形状上的。
    //      共享桶的老布局过不了这一条，因为变体边会直接混进 `shape` 里。
    assert_eq!(
        shape(&lat),
        shape(&off),
        "开模糊音改变了标准区桶的内容或顺序，D21 = B 的\"标准预算与阶段 3 逐槽一致\"就破了"
    );
    // (b) 模糊区确实被用上了：没有竞争者的话 (a) 就是空话，共享桶也不会漏任何东西。
    let fz0 = lat.fuzzy_edges_from(0);
    assert!(
        lat.all_edges_from(0).any(|e| e.penalty > 0.0),
        "起点 0 应至少有一条惩罚非零的模糊边，否则本用例没在比较任何竞争，实得 {fz0:?}"
    );
    assert!(
        fz0.iter().any(|e| e.to == 7 && e.syllables == 2),
        "0→7 的模糊整词边应落在模糊专用区里，实得 {fz0:?}"
    );

    // (c) 这套布局必须守住那条已签字的属性：逐键 `extend` 与一次性 `rebuild` 给出
    //     同一批边。比较用的是 `all_edges_from` —— 分区之后只看标准区等于没测模糊区，
    //     而两区各自的到达顺序都是终点升序，所以桶满时两边丢掉的应当是同一批。
    let mut step = Box::new(Lattice::new());
    for i in 1..=input.len() {
        step.extend(&dict, &prefixes, &input[..i], Some(&table), None);
    }
    assert_eq!(
        all_shape(&step),
        all_shape(&lat),
        "接上模糊音之后，增量构建与全量重建的边（含模糊区）必须逐条相同"
    );

    drop(dict);
    std::fs::remove_file(&path).expect("临时词库可删");
}

#[test]
fn apostrophe_blocks_edges_from_crossing_it() {
    let (path, dict, prefixes) = fixture();
    let mut lat = Box::new(Lattice::new());
    lat.rebuild(&dict, &prefixes, b"ni'hao", None, None);
    assert!(lat.edges_from(0).iter().any(|e| e.to == 2));
    assert!(lat.edges_from(3).iter().any(|e| e.to == 6));
    assert!(
        !lat.edges_from(0).iter().any(|e| e.to > 2),
        "有分隔符时不得出现跨界的边，实得 {:?}",
        lat.edges_from(0)
    );
    drop(dict);
    std::fs::remove_file(&path).expect("临时词库可删");
}

#[test]
fn unsegmentable_input_yields_an_empty_lattice_without_panicking() {
    let (path, dict, prefixes) = fixture();
    let mut lat = Box::new(Lattice::new());
    let stats = lat.rebuild(&dict, &prefixes, b"qqqq", None, None);
    assert_eq!(lat.edges_from(0).len(), 0);
    assert_eq!(
        stats.lookups, 0,
        "连前缀都过不了就不该查表，这是省下来的预算"
    );
    drop(dict);
    std::fs::remove_file(&path).expect("临时词库可删");
}

#[test]
fn per_key_lookups_stay_inside_the_derived_bound() {
    let (path, dict, prefixes) = fixture();
    let mut lat = Box::new(Lattice::new());
    let input = b"nihaozhongguorenhaoren";
    for i in 1..=input.len() {
        let stats = lat.extend(&dict, &prefixes, &input[..i], None, None);
        assert!(
            stats.lookups <= LOOKUP_BOUND,
            "第 {i} 键查了 {} 次表，超出按窗口推导出的上界 {LOOKUP_BOUND}",
            stats.lookups
        );
        for col in 0..lat.tail() {
            assert!(
                lat.edges_from(col).len() <= MAX_EDGES_PER_POS,
                "第 {col} 列溢出固定容量"
            );
        }
    }
    drop(dict);
    std::fs::remove_file(&path).expect("临时词库可删");
}

/// 真实词库上的格子度量：增量 == 重建（真数据、真句子），并打印每键查表与裁剪规模。
/// 这里**不测延迟**（附录 A 要求注明负载，嘈杂机器上的数字没有意义），只测形状与工作量。
#[test]
fn real_dict_lattice_matches_rebuild_and_stays_inside_budget() {
    let Some(path) = real_dict() else {
        println!("未验证：build/zh-rime-ice.ridx 不存在，跳过真实词库格子度量");
        return;
    };
    let dict = Dict::open(&path).expect("真实词库可打开");
    let prefixes = KeyPrefixes::from_dict(&dict).expect("真实词库应有拼音 fst 段");

    let cases: [&[u8]; 8] = [
        b"woxiangqushanghaikanbing",
        b"jintianqibucuo",
        b"zhongguorenmin",
        b"xian",
        b"xi'an",
        b"nihao",
        b"chongqinghangbanka",
        b"wodeshoujizainale",
    ];
    println!(
        "真实词库格子度量（beam 之前的工作量），Lattice 实例大小 {} KB：",
        size_of::<Lattice>() / 1024
    );
    for input in cases {
        let mut fresh = Box::new(Lattice::new());
        let rebuilt = fresh.rebuild(&dict, &prefixes, input, None, None);
        assert!(rebuilt.rebuilt, "rebuild 必须自报重建");

        let mut step = Box::new(Lattice::new());
        let mut max_lookups = 0usize;
        let mut total_lookups = 0usize;
        let mut dropped_states = 0usize;
        let mut prefix_rejects = 0usize;
        let mut dropped_edges = 0usize;
        for i in 1..=input.len() {
            let stats = step.extend(&dict, &prefixes, &input[..i], None, None);
            max_lookups = max_lookups.max(stats.lookups);
            total_lookups += stats.lookups;
            dropped_states += stats.dropped_states;
            prefix_rejects += stats.prefix_rejects;
            dropped_edges += stats.dropped_edges;
            assert!(
                stats.lookups <= LOOKUP_BOUND,
                "{}/{i} 查了 {} 次表，超出上界 {LOOKUP_BOUND}",
                String::from_utf8_lossy(input),
                stats.lookups,
            );
        }
        assert_eq!(
            shape(&step),
            shape(&fresh),
            "{} 增量构建与全量重建不一致",
            String::from_utf8_lossy(input)
        );

        let edges: usize = (0..fresh.tail()).map(|p| fresh.edges_from(p).len()).sum();
        let widest = (0..fresh.tail())
            .map(|p| fresh.edges_from(p).len())
            .max()
            .unwrap_or(0);
        assert!(widest <= MAX_EDGES_PER_POS, "每列出边上限被打破");
        println!(
            "  {:<24} 长度 {:>3} 边 {:>5} 最宽列 {:>3} 查表合计 {:>5} 每键峰值 {:>3} 容量丢状态 {:>4} 前缀集省查表 {:>6} 丢边 {:>5}",
            String::from_utf8_lossy(input),
            input.len(),
            edges,
            widest,
            total_lookups,
            max_lookups,
            dropped_states,
            prefix_rejects,
            dropped_edges,
        );
    }
    drop(dict);
}

fn real_dict() -> Option<PathBuf> {
    // 目录里的 `..` 由内核解析，这里不需要额外的路径规范化代码。
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../build/zh-rime-ice.ridx");
    p.exists().then_some(p)
}
