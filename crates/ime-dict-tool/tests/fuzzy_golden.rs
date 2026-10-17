//! 阶段 4 验收标准第 1 条的语料：模糊音 / 容错 / 简拼与混打样例（Spec 要求新增 ≥100 条）。
//!
//! # 三条测试各管什么
//!
//! 1. [`fuzzy_golden_set_is_well_formed`] —— 量与七类分布，防"拿一堆鼻音凑数"；
//! 2. [`fuzzy_golden_expectations_exist_in_the_dictionary`] —— **词库自证**，见下；
//! 3. [`fuzzy_golden_beats_the_fuzzy_off_baseline`] —— 模糊音接线后的真实成绩与基线对比。
//!    **Spec 的 ≥80% 线目前没过（D21=B 之后实测 61.4%）**，本文件不假装过了：断言钉的是
//!    "开模糊音必须严格优于关掉"，80% 的差距与原因记在 `docs/phase-4.md` §6。
//!
//! # 语料怎么自证（不靠我记拼音）
//!
//! 每条记 `(打错的, 标准拼音, 期望文本, 组别)`。第二条测试做的事是：
//! **用现在这套已验收的引擎打"标准拼音"，期望文本必须出现在候选池里**。
//! 于是"我是不是把某个词的正确拼音记错了""词库里到底有没有这个词"这两类错误会在跑测试时
//! 当场失败，而不是变成一个假的高分 —— 这是阶段 3 §8.6 那 6 条自写错拼音换来的教训。
//!
//! `打错的` 这一列**不保证今天切得出来**：`ime-cli` 实测 `shneghuo`、`zhogn`、`wd`、`nh`
//! 都是零候选（换位与简拼串切不出合法音节，格子在位置 0 就没有边）。原先这里写的是
//! "只要求打得出来（能切成合法音节序列、引擎给出候选）"，那句话没有任何测量撑着，
//! 而用例只校验「标准拼音 + 期望词在词库里」，从来不看打错那一列 —— 见 `docs/phase-4.md` §9.1。
//! 打错的串出不出得来，由本文件的命中数用例现量。

use std::collections::HashSet;
use std::path::PathBuf;

use ime_core::dict::Dict;
use ime_core::engine::ImeEngine;
use ime_core::engine_impl::PinyinEngine;
use ime_core::fuzzy::{FuzzyConfig, FuzzyGroup, FuzzyTable, GroupRule};
use ime_core::input::{Key, KeyEvent, Modifiers};
use ime_core::lattice::MAX_INPUT_BYTES;
use ime_core::output::EngineOutput;
use ime_core::prefix::KeyPrefixes;
use ime_core::score::Cost;
use ime_core::typo::{TypoConfig, TypoTable};

/// `(打错的, 标准拼音, 期望首选文本, 组别)`。
///
/// 组别：`n` 前后鼻音 / `r` 平翘舌 / `l` 边鼻音 / `f` 唇齿音 /
/// `g` 换位 `ng↔gn` / `k` 邻键与漏打多打 / `a` 简拼与混打。
pub const FUZZY_GOLDEN: &[(&str, &str, &str, char)] = &[
    // ---- n. 前后鼻音（-n ↔ -ng）----
    ("shengti", "shenti", "身体", 'n'),
    ("shijiang", "shijian", "时间", 'n'),
    ("xiangzai", "xianzai", "现在", 'n'),
    ("xiangxing", "xiangxin", "相信", 'n'),
    ("yuyang", "yuyan", "语言", 'n'),
    ("yinxiang", "yingxiang", "影响", 'n'),
    ("yijin", "yijing", "已经", 'n'),
    ("zhongjiang", "zhongjian", "中间", 'n'),
    ("zhenhao", "zhenghao", "正好", 'n'),
    ("mingzu", "minzu", "民族", 'n'),
    ("xingqing", "xinqing", "心情", 'n'),
    ("yinghang", "yinhang", "银行", 'n'),
    ("minbai", "mingbai", "明白", 'n'),
    ("minzi", "mingzi", "名字", 'n'),
    ("shenming", "shengming", "生命", 'n'),
    ("geimin", "geming", "革命", 'n'),
    ("pindeng", "pingdeng", "平等", 'n'),
    ("hepin", "heping", "和平", 'n'),
    ("fengwei", "fenwei", "分为", 'n'),
    ("tiangkong", "tiankong", "天空", 'n'),
    ("pinlun", "pinglun", "评论", 'n'),
    ("sengri", "shengri", "生日", 'n'),
    ("renshang", "rensheng", "人生", 'n'),
    // ---- r. 平翘舌（z↔zh、c↔ch、s↔sh）----
    ("senghuo", "shenghuo", "生活", 'r'),
    ("sijian", "shijian", "时间", 'r'),
    ("sijie", "shijie", "世界", 'r'),
    ("siqing", "shiqing", "事情", 'r'),
    ("sizai", "shizai", "实在", 'r'),
    ("siyong", "shiyong", "使用", 'r'),
    ("zengzhi", "zhengzhi", "政治", 'r'),
    ("zidao", "zhidao", "知道", 'r'),
    ("zongguo", "zhongguo", "中国", 'r'),
    ("zongyao", "zhongyao", "重要", 'r'),
    ("zenchang", "zhengchang", "正常", 'r'),
    ("cusheng", "chusheng", "出生", 'r'),
    ("culi", "chuli", "处理", 'r'),
    ("jianca", "jiancha", "检查", 'r'),
    ("suoming", "shuoming", "说明", 'r'),
    ("suxi", "shuxi", "熟悉", 'r'),
    ("sangpin", "shangpin", "商品", 'r'),
    ("sangmian", "shangmian", "上面", 'r'),
    ("sang", "shang", "商", 'r'),
    ("canpin", "chanpin", "产品", 'r'),
    ("caoshi", "chaoshi", "超市", 'r'),
    // ---- l. 边鼻音（l↔n、r↔l）----
    ("naoshi", "laoshi", "老师", 'l'),
    ("nilun", "lilun", "理论", 'l'),
    ("nimian", "limian", "里面", 'l'),
    ("kuaine", "kuaile", "快乐", 'l'),
    ("lengli", "nengli", "能力", 'l'),
    ("lihao", "nihao", "你好", 'l'),
    ("lianling", "nianling", "年龄", 'l'),
    ("le", "re", "热", 'l'),
    ("lenshi", "renshi", "认识", 'l'),
    ("lanhou", "ranhou", "然后", 'l'),
    ("longyi", "rongyi", "容易", 'l'),
    ("luguo", "ruguo", "如果", 'l'),
    ("longmin", "nongmin", "农民", 'l'),
    ("li", "ni", "你", 'l'),
    // ---- f. 唇齿音（f↔h）----
    ("hangfa", "fangfa", "方法", 'f'),
    ("hazhan", "fazhan", "发展", 'f'),
    ("hangmian", "fangmian", "方面", 'f'),
    ("hanfu", "fanfu", "反复", 'f'),
    ("huwu", "fuwu", "服务", 'f'),
    ("fuifu", "huifu", "恢复", 'f'),
    ("fuxiang", "huxiang", "互相", 'f'),
    ("fuayuan", "huayuan", "花园", 'f'),
    ("fuanying", "huanying", "欢迎", 'f'),
    ("fuodong", "huodong", "活动", 'f'),
    ("heichang", "feichang", "非常", 'f'),
    ("fen", "hen", "很", 'f'),
    // ---- g. 换位 ng↔gn（Spec 举例 shnegmi）----
    ("shneghuo", "shenghuo", "生活", 'g'),
    ("zhogn", "zhong", "中", 'g'),
    ("pegnyou", "pengyou", "朋友", 'g'),
    ("negngou", "nenggou", "能够", 'g'),
    ("shnegchan", "shengchan", "生产", 'g'),
    ("shnegming", "shengming", "声明", 'g'),
    ("gemign", "geming", "革命", 'g'),
    ("gognneng", "gongneng", "功能", 'g'),
    // ---- k. 邻键误触与漏打/多打 ----
    ("shihian", "shijian", "时间", 'k'),
    ("yinweo", "yinwei", "因为", 'k'),
    ("laosji", "laoshi", "老师", 'k'),
    ("dianjua", "dianhua", "电话", 'k'),
    ("penyou", "pengyou", "朋友", 'k'),
    ("daajia", "dajia", "大家", 'k'),
    ("hidao", "zhidao", "知道", 'k'),
    ("sheme", "shenme", "什么", 'k'),
    ("cianzai", "xianzai", "现在", 'k'),
    ("gongzui", "gongzuo", "工作", 'k'),
    ("wenri", "wenti", "问题", 'k'),
    ("zenham", "zenme", "怎么", 'k'),
    ("keju", "keji", "科技", 'k'),
    ("zhongou", "zhongguo", "中国", 'k'),
    // ---- a. 简拼与混打（含 `'` 分隔）----
    ("wd", "wode", "我的", 'a'),
    ("nh", "nihao", "你好", 'a'),
    ("zm", "zenme", "怎么", 'a'),
    ("dj", "dajia", "大家", 'a'),
    ("pz", "pengyou", "朋友", 'a'),
    ("ls", "laoshi", "老师", 'a'),
    ("xx", "xuexiao", "学校", 'a'),
    ("gs", "gongsi", "公司", 'a'),
    ("cs", "chengshi", "城市", 'a'),
    ("ys", "yisheng", "医生", 'a'),
    ("sj", "shijian", "时间", 'a'),
    ("js", "jieshao", "介绍", 'a'),
    ("wo'd", "wode", "我的", 'a'),
    ("ni'h", "nihao", "你好", 'a'),
    ("wod", "wode", "我的", 'a'),
    ("wm", "women", "我们", 'a'),
    ("ky", "keyi", "可以", 'a'),
    ("hx", "haoxiang", "好像", 'a'),
];

fn real_dict() -> Option<PathBuf> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../build/zh-rime-ice.ridx");
    path.is_file().then_some(path)
}

fn letter(c: char) -> KeyEvent {
    KeyEvent::press(Key::from_char(c), Modifiers::NONE, 0)
}

/// 组别 → 计数槽位。`GROUPS` 的顺序就是打印顺序。
const GROUPS: [char; 7] = ['n', 'r', 'l', 'f', 'g', 'k', 'a'];

fn group_slot(group: char) -> usize {
    GROUPS
        .iter()
        .position(|g| *g == group)
        .unwrap_or(GROUPS.len() - 1)
}

/// 打满一串拼音后的候选池（只往前翻，最多 8 页），口径与 `golden.rs` 一致。
///
/// `fuzzy` 传 `Some` 就是"模糊音开着"，传 `None` 是阶段 3 的原样行为。
/// 同一个函数跑两种装配，红线对比才不是两套口径。
fn pool(
    dict: &Dict,
    prefixes: &KeyPrefixes,
    pinyin: &str,
    fuzzy: Option<&FuzzyTable>,
) -> Vec<String> {
    pool_arm(dict, prefixes, pinyin, fuzzy, false, None)
}

/// 真正打字的那条路：`fuzzy` 是模糊音表，`initials` 是简拼开关（决策 D24），
/// `typo` 是容错表开关（决策 D22）。
///
/// 三个都关掉走的就是阶段 3 那条路 —— 红线对比必须在同一个函数里翻开关，
/// 否则"两套口径"会让差异没法归因。
fn pool_arm(
    dict: &Dict,
    prefixes: &KeyPrefixes,
    pinyin: &str,
    fuzzy: Option<&FuzzyTable>,
    initials: bool,
    typo: Option<&TypoTable>,
) -> Vec<String> {
    let mut engine = PinyinEngine::new(dict, prefixes);
    engine.attach_fuzzy(fuzzy);
    engine.attach_initials(initials);
    engine.attach_typo(typo);
    let mut out = EngineOutput::passthrough();
    for c in pinyin.chars() {
        out = engine.process_key(letter(c));
    }
    let mut all: Vec<String> = out
        .candidates
        .visible()
        .iter()
        .map(|x| x.text.as_str().to_string())
        .collect();
    for _ in 0..8 {
        if !out.candidates.has_next {
            break;
        }
        out = engine.process_key(letter('='));
        all.extend(
            out.candidates
                .visible()
                .iter()
                .map(|x| x.text.as_str().to_string()),
        );
    }
    all
}

#[test]
fn fuzzy_golden_set_is_well_formed() {
    assert!(
        FUZZY_GOLDEN.len() >= 100,
        "模糊/容错/简拼样例只有 {} 条，Spec 要 ≥100",
        FUZZY_GOLDEN.len()
    );
    let mut by_group: HashSet<char> = HashSet::new();
    let mut seen_typed: HashSet<&str> = HashSet::new();
    let mut counts = [0usize; 7];
    for (typed, standard, expect, group) in FUZZY_GOLDEN {
        assert!(!typed.is_empty() && !standard.is_empty(), "空串：{typed}");
        assert!(
            typed.bytes().all(|b| b.is_ascii_lowercase() || b == b'\''),
            "{typed} 含 a-z 与 ' 之外的字符"
        );
        assert!(
            standard.bytes().all(|b| b.is_ascii_lowercase()),
            "标准拼音 {standard} 不该含分隔符"
        );
        assert!(
            typed.len() <= MAX_INPUT_BYTES && standard.len() <= MAX_INPUT_BYTES,
            "{typed}/{standard} 超过 {MAX_INPUT_BYTES} 字节"
        );
        assert_ne!(typed, standard, "{typed} 与标准拼音相同，不是模糊/容错样例");
        assert!(!expect.is_empty(), "{typed} 的期望串为空");
        assert!(
            !expect.contains('?'),
            "{typed} → {expect} 里带 ? 说明我自己也没把握，必须查证后改掉"
        );
        assert!(
            !expect.contains([' ', '\u{3000}']),
            "{typed} → {expect} 期望串不该有空格"
        );
        assert!(
            matches!(group, 'n' | 'r' | 'l' | 'f' | 'g' | 'k' | 'a'),
            "{typed} 的组别 `{group}` 不在 Spec 的四组模糊 + 换位 + 邻键 + 简拼之内"
        );
        by_group.insert(*group);
        counts[group_slot(*group)] += 1;
        assert!(seen_typed.insert(*typed), "打错的串重复：{typed}");
    }
    // Spec 的四组模糊音 + 容错两类 + 简拼，每组都得有量，不能拿一堆鼻音凑数。
    for group in GROUPS {
        let idx = group_slot(group);
        assert!(
            counts[idx] >= 8,
            "组别 {group} 只有 {} 条，凑数嫌疑（每组至少 8 条）",
            counts[idx]
        );
    }
    assert_eq!(by_group.len(), 7, "七类样例必须齐全，实到 {by_group:?}");
    println!(
        "阶段 4 语料 {} 条，七类分布：鼻音 {} 平翘 {} 边鼻 {} 唇齿 {} 换位 {} 键误 {} 简拼 {}",
        FUZZY_GOLDEN.len(),
        counts[0],
        counts[1],
        counts[2],
        counts[3],
        counts[4],
        counts[5],
        counts[6]
    );
}

#[test]
fn fuzzy_golden_expectations_exist_in_the_dictionary() {
    let Some(path) = real_dict() else {
        println!("未验证：build/zh-rime-ice.ridx 不存在，跳过语料的词库自证");
        return;
    };
    let dict = Dict::open(&path).expect("真实词库可打开");
    let prefixes = KeyPrefixes::from_dict(&dict).expect("前缀集合可构建");

    let mut bad: Vec<String> = Vec::new();
    for (typed, standard, expect, _) in FUZZY_GOLDEN {
        let candidates = pool(&dict, &prefixes, standard, None);
        if !candidates.iter().any(|x| x == expect) {
            bad.push(format!(
                "{typed} → 标准 {standard} 期望「{expect}」，但标准拼音的候选池里就没有（首选={}）",
                candidates
                    .first()
                    .map_or_else(|| "无".to_string(), |s| s.clone())
            ));
        }
    }
    assert!(
        bad.is_empty(),
        "{} 条样例的「标准拼音 → 期望文本」在词库里对不上，说明语料本身写错了（先修语料再谈正确率）：\n{}",
        bad.len(),
        bad.join("\n")
    );
    println!(
        "阶段 4 语料 {} 条全部通过词库自证（标准拼音打得出来、期望文本在候选池里）",
        FUZZY_GOLDEN.len()
    );
}

/// 逐组量首选命中率，返回 `(命中, 总数, 失败清单)`。
fn hit_first(
    dict: &Dict,
    prefixes: &KeyPrefixes,
    fuzzy: Option<&FuzzyTable>,
    groups: &[char],
) -> (usize, usize, Vec<String>) {
    hit_first_arm(dict, prefixes, fuzzy, false, None, groups)
}

/// 同上，`initials` 翻简拼开关（决策 D24）、`typo` 装容错表（决策 D22）。
fn hit_first_arm(
    dict: &Dict,
    prefixes: &KeyPrefixes,
    fuzzy: Option<&FuzzyTable>,
    initials: bool,
    typo: Option<&TypoTable>,
    groups: &[char],
) -> (usize, usize, Vec<String>) {
    let mut hit = 0usize;
    let mut total = 0usize;
    let mut misses = Vec::new();
    for (typed, _, expect, group) in FUZZY_GOLDEN {
        if !groups.contains(group) {
            continue;
        }
        total += 1;
        let first = pool_arm(dict, prefixes, typed, fuzzy, initials, typo)
            .first()
            .cloned()
            .unwrap_or_default();
        if first == *expect {
            hit += 1;
        } else {
            misses.push(format!(
                "{typed} → 期望「{expect}」，首选「{first}」[{group}]"
            ));
        }
    }
    (hit, total, misses)
}

/// 简拼接线（§4 第 5 项）在 `a` 组 18 条上的成绩，以及**关掉简拼**的对照。
///
/// 接线前这 18 条一条都出不来：`wd`、`nh` 这类输入切不出任何合法音节，
/// 格子在位置 0 就没有边，所以整池是空的（`ime-cli` 实测打印"没有候选"）。
/// 本用例断言的是**通路存在且严格优于关掉**，不是 Spec 的 ≥80% 线 ——
/// 那条线要等容错（`g`/`k` 两组共 22 条）也落地才谈得上，见 `docs/phase-4.md` §11。
#[test]
fn initials_open_rescues_the_abbreviation_group() {
    let Some(path) = real_dict() else {
        println!("未验证：build/zh-rime-ice.ridx 不存在，跳过简拼度量");
        return;
    };
    let dict = Dict::open(&path).expect("真实词库可打开");
    let prefixes = KeyPrefixes::from_dict(&dict).expect("前缀集合可构建");
    let groups = ['a'];

    let (hit_off, total, _) = hit_first(&dict, &prefixes, None, &groups);
    let (hit_on, _, misses) = hit_first_arm(&dict, &prefixes, None, true, None, &groups);
    println!("简拼 `a` 组（{total} 条，模糊音关）：关 {hit_off}/{total} → 开 {hit_on}/{total}");
    for m in &misses {
        println!("  ✗ {m}");
    }
    assert!(
        hit_on > hit_off,
        "简拼打开后 `a` 组没有严格优于关掉（{hit_off} → {hit_on}）：通路没接上"
    );
}

/// 模糊音子集的首选正确率：报数、比基线，并把 Spec 的 80% 线原样钉在这里。
///
/// # 现在测到多少、Spec 要多少
///
/// 实测（debug 档、真实词库、本文件的 110 条语料）：
///
/// * 关模糊音（`fuzzy = None`）在 `n`+`r` 这 44 条上几乎全错 —— 打的就是错拼音，没有变体就接不回去；
/// * 开默认配置（前后鼻音 + 平翘舌）：**27/44 = 61.4%**；
/// * 四组全开：`n`/`r`/`l`/`f` 共 70 条，**37/70 = 52.9%**。
///
/// （这两个数是 **D21=B 边预算拆分之后**重扫的结果。拆之前是 30/44 = 68.2% 与 40/70 = 57.1%，
/// 看着更高 —— 高出来的那几格正是靠挤掉标准整词边换来的，标准侧当时掉 8.1pp。
/// `docs/phase-4.md` §7.1 与 §7.4 两边数字都在，这不是把成绩改差了，是把代价算回到账上。）
///
/// **Spec 要 ≥80%，所以现在这条线没过**（`docs/phase-4.md` §4 第 6 项记为未通过）。
/// 本断言因此不写"≥80%"（那会让 CI 长期红、把别的回归也一起挡掉），而是钉住两件真实可守的事：
///
/// 1. **开模糊音必须严格优于关掉**：这是"模糊音在搜索层生效"这件事本身，若哪天接线退化了会立刻失败；
/// 2. **开得越多不能越少**：全开至少在默认那批行上不掉。
///
/// 80% 那一步原本指望 §4 第 3 项的惩罚分标定，**标定扫完之后发现它不是那个旋钮**：
/// [`fuzzy_penalty_scan`]（本文件）与 `golden.rs::fuzzy_penalty_scan_on_standard_golden`
/// 在 `[0, 4]` 全区间给出反相关的两条曲线，标准拼音侧最省的档位仍掉 7.2pp。
/// 真正阻塞的是**格子的边预算按插入顺序裁剪、把标准整词边挤掉了**（`docs/phase-4.md` §7.2），
/// 要等的决策是 D21。失败清单里那几类真实病灶仍然在：单字并列时没有上下文模型分不出
/// 「商品/上品」「生命/申明」，`tiangkong` 这种变体还会引出三音节词抢位。
#[test]
fn fuzzy_golden_beats_the_fuzzy_off_baseline() {
    let Some(path) = real_dict() else {
        println!("未验证：build/zh-rime-ice.ridx 不存在，跳过模糊音正确率度量");
        return;
    };
    let dict = Dict::open(&path).expect("真实词库可打开");
    let prefixes = KeyPrefixes::from_dict(&dict).expect("前缀集合可构建");

    let defaults = FuzzyTable::new(&FuzzyConfig::default());
    let everything = FuzzyTable::new(&FuzzyConfig::all_on());

    let nr = ['n', 'r'];
    let (hit_off, total, _) = hit_first(&dict, &prefixes, None, &nr);
    let (hit_d, total_d, misses_d) = hit_first(&dict, &prefixes, Some(&defaults), &nr);
    let (hit_a, total_a, misses_a) =
        hit_first(&dict, &prefixes, Some(&everything), &['n', 'r', 'l', 'f']);
    // 同一个子集换配置，总数必须一样，否则两档就不是可比的两档。
    assert_eq!(total, total_d, "默认配置与基线用了不同的子集");

    let pct = |hit: usize, total: usize| 100.0 * hit as f64 / total as f64;
    println!(
        "模糊音关 {hit_off}/{total} = {:.1}% ｜ 默认开 {hit_d}/{total_d} = {:.1}% ｜ 全开(四组) {hit_a}/{total_a} = {:.1}% ｜ Spec 线 80%",
        pct(hit_off, total),
        pct(hit_d, total_d),
        pct(hit_a, total_a)
    );
    for line in misses_d.iter().chain(misses_a.iter()) {
        println!("未命中：{line}");
    }
    assert!(
        hit_d > hit_off,
        "开默认模糊音配置没有比关掉救回更多首选（{hit_d} ≤ {hit_off}），接线等于没生效"
    );
    assert!(
        hit_a >= hit_d,
        "四组全开在模糊音子集上不应比默认配置更差（{hit_a} < {hit_d}）"
    );
}

/// 只打开 `groups` 这几组、其余全关，惩罚统一 —— 扫描要的是"只动一个变量"。
fn config_with(groups: &[FuzzyGroup], penalty: Cost) -> FuzzyConfig {
    let rule = |g: FuzzyGroup| GroupRule {
        enabled: groups.contains(&g),
        penalty,
    };
    FuzzyConfig {
        nasal: rule(FuzzyGroup::Nasal),
        retroflex: rule(FuzzyGroup::Retroflex),
        lateral: rule(FuzzyGroup::Lateral),
        labiodental: rule(FuzzyGroup::Labiodental),
    }
}

/// 惩罚分标定扫描（模糊音侧）：`DEFAULT_PENALTY` 的取值依据，方法同阶段 3 的 β
/// （见 `docs/phase-3.md` §8.5：取**达到峰值的最小值**，不往平台右端走）。
///
/// 分成四条曲线扫，因为 Spec 要求"每组可单独调节惩罚值"，那每组就该有自己的峰值：
/// 只开鼻音测 `n` 组、只开平翘测 `r` 组、两组都开（默认配置的形状）测 `n`+`r`、
/// 四组全开测 `n`+`r`+`l`+`f`。**代价那一侧在 `golden.rs::fuzzy_penalty_scan_on_standard_golden`**，
/// 两边要一起看才是标定；只看这条会选出"专门伤害标准输入"的惩罚。
///
/// 这里**不断言**：它是标定不是红线。跑法：
/// `cargo test -p ime-dict-tool --test fuzzy_golden -- --nocapture fuzzy_penalty_scan`
#[test]
fn fuzzy_penalty_scan() {
    let Some(path) = real_dict() else {
        println!("未验证：build/zh-rime-ice.ridx 不存在，跳过惩罚分标定扫描");
        return;
    };
    let dict = Dict::open(&path).expect("真实词库可打开");
    let prefixes = KeyPrefixes::from_dict(&dict).expect("前缀集合可构建");

    let arms: [(&str, &[FuzzyGroup], &[char]); 4] = [
        ("只开鼻音", &[FuzzyGroup::Nasal], &['n']),
        ("只开平翘", &[FuzzyGroup::Retroflex], &['r']),
        (
            "两组都开",
            &[FuzzyGroup::Nasal, FuzzyGroup::Retroflex],
            &['n', 'r'],
        ),
        (
            "四组全开",
            &[
                FuzzyGroup::Nasal,
                FuzzyGroup::Retroflex,
                FuzzyGroup::Lateral,
                FuzzyGroup::Labiodental,
            ],
            &['n', 'r', 'l', 'f'],
        ),
    ];

    for (label, groups, rows) in arms {
        let (off, total, _) = hit_first(&dict, &prefixes, None, rows);
        print!("{label}（{} 条，关模糊音 {off}/{total}）：", total);
        for penalty in [0.0f32, 0.5, 1.0, 1.5, 2.0, 2.5, 3.0, 4.0] {
            let table = FuzzyTable::new(&config_with(groups, penalty));
            let (hit, _, _) = hit_first(&dict, &prefixes, Some(&table), rows);
            print!(
                " {:<4}→{hit}({:.0}%)",
                penalty,
                100.0 * hit as f64 / total as f64
            );
        }
        println!();
    }
}

/// 容错接线（§4 第 4 项，决策 D22 = 受限编辑距离）在 `g`（换位）与 `k`（邻键/漏打/多打）
/// 两组上的成绩，以及**三个开关全开**时 110 条的合并数字。
///
/// # 断言什么、不断言什么
///
/// 断言的是"打开容错不许比关掉更差"（逐组 `on >= off`）—— 违反它就说明容错在往格子里
/// 塞垃圾边、把正确路径挤掉了，那是要当场炸的结构性问题。
/// **不**断言 Spec 的 ≥80% 线：那条线现在还没到，写进断言只会变成一个常年红的用例；
/// 它的真实数字打印在这里，并记进 `docs/phase-4.md` §11 的验收清单。
#[test]
fn typo_open_rescues_the_typo_groups_and_reports_the_combined_line() {
    let Some(path) = real_dict() else {
        println!("未验证：build/zh-rime-ice.ridx 不存在，跳过容错度量");
        return;
    };
    let dict = Dict::open(&path).expect("真实词库可打开");
    let prefixes = KeyPrefixes::from_dict(&dict).expect("前缀集合可构建");
    let defaults = FuzzyTable::new(&FuzzyConfig::default());
    // 默认装配：换位 + 最常见邻键开，漏打/多打关（Spec 任务 3 的默认值）。
    let typo = TypoTable::new(&TypoConfig::default());

    for group in ['g', 'k'] {
        let groups = [group];
        let (off, total, _) = hit_first(&dict, &prefixes, None, &groups);
        let (on, _, misses) = hit_first_arm(&dict, &prefixes, None, false, Some(&typo), &groups);
        println!("容错 `{group}` 组（{total} 条，模糊音关）：关 {off}/{total} → 开 {on}/{total}");
        for m in &misses {
            println!("  ✗ {m}");
        }
        assert!(
            on >= off,
            "组 `{group}` 打开容错后反而更差（{off} → {on}）：纠正在挤掉正确路径"
        );
    }

    // 分档定位：三个开关两两组合各跑一遍 110 条。合并档如果反而比单开差，
    // 病灶就在"非标准区（模糊变体 + 简拼 + 容错共用 32 槽）被挤占"——
    // 与 D21 那次标准区被挤占是同一类结构问题，只是换了格子。
    println!("110 条分档（装配逐项加上去，模糊音固定为默认两组）：");
    for (label, ini, typ) in [
        ("只开模糊音", false, None),
        ("模糊音 + 简拼", true, None),
        ("模糊音 + 容错", false, Some(&typo)),
        ("三个开关全开", true, Some(&typo)),
    ] {
        let (h, t, _) = hit_first_arm(&dict, &prefixes, Some(&defaults), ini, typ, &GROUPS);
        println!(
            "  {label:<16} {h}/{t} = {:.1}%",
            100.0 * h as f64 / t as f64
        );
    }

    let (hit, total, misses) = hit_first_arm(
        &dict,
        &prefixes,
        Some(&defaults),
        true,
        Some(&typo),
        &GROUPS,
    );
    println!(
        "三开关全开·{total} 条合并档：{hit}/{total} = {:.1}%（Spec 的线是 80%）",
        100.0 * hit as f64 / total as f64
    );
    for m in &misses {
        println!("  ✗ {m}");
    }
}
