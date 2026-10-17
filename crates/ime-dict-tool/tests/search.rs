//! 阶段 3 任务 4：Viterbi + beam 搜索。词库是合成的，所以这条测试进 CI、不依赖 `third_party/`。
//!
//! 断言只盯两件事：**选出来的是不是期望的词**，以及**剪枝不能改变最优解**
//! （在只有 unigram 的现在，逐位置取最优就是精确 Viterbi）。
//! 真实整句首选正确率是 §5 D2（黄金测试集）的议题，不在这里冒充。

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use ime_core::buffer::InlineStr;
use ime_core::candidate::MAX_CANDIDATE_BYTES;
use ime_core::dict::Dict;
use ime_core::lattice::Lattice;
use ime_core::prefix::KeyPrefixes;
use ime_core::score::{NoContext, Score};
use ime_core::search::{BestPath, Search, SearchParams};

const CORPUS: &str = concat!(
    "你\tni\t500000\n",
    "好\thao\t400000\n",
    "你好\tni hao\t900000\n",
    "西\txi\t1000\n",
    "安\tan\t1000\n",
    "西安\txi an\t800000\n",
    "先\txian\t700000\n",
    "中\tzhong\t800000\n",
    "国\tguo\t700000\n",
    "中国\tzhong guo\t600000\n",
    "人\tren\t200000\n",
    "民\tmin\t3000\n",
    "人民\tren min\t500000\n",
);

static SEQ: AtomicUsize = AtomicUsize::new(0);

fn head() -> String {
    "---\nname: search\nversion: \"1.0\"\nsort: by_weight\n...\n".to_string()
}

struct Fixture {
    path: PathBuf,
    dict: Dict,
    prefixes: KeyPrefixes,
    score: Score,
}

fn fixture() -> Fixture {
    let src = ime_dict_tool::DictSource::from_text("search.dict.yaml".to_string(), head() + CORPUS)
        .expect("合成词库可解析");
    let built = ime_dict_tool::assemble(vec![src], "search-test").expect("合成词库可构建");
    let path = std::env::temp_dir().join(format!(
        "ime-search-{}-{}.ridx",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::write(&path, &built.bytes).expect("临时词库可写");
    let dict = Dict::open(&path).expect("词库可打开");
    let prefixes = KeyPrefixes::from_dict(&dict).expect("前缀集合可构建");
    Fixture {
        path,
        dict,
        prefixes,
        score: Score::default(),
    }
}

/// 跑一遍搜索并取回整句文本。`None` = 接不到末尾。
fn sentence(fx: &Fixture, input: &[u8], params: &SearchParams) -> Option<(String, usize)> {
    let mut lat = Box::new(Lattice::new());
    lat.rebuild(&fx.dict, &fx.prefixes, input, None, None);
    let mut search = Box::new(Search::new());
    search.run(&lat, input, &fx.score, &NoContext, params);
    let mut path = BestPath::default();
    search.best_path(&lat, &mut path)?;
    let mut buf: InlineStr<MAX_CANDIDATE_BYTES> = InlineStr::EMPTY;
    assert!(
        path.text_into(&fx.dict, &mut buf),
        "合成词库的短句不该撞到候选长度上限"
    );
    Some((buf.as_str().to_string(), path.steps().len()))
}

#[test]
fn phrase_wins_over_its_single_char_parts() {
    let fx = fixture();
    let p = SearchParams::default();
    // 你好(900000) 一条边 vs 你(500000)+好(400000) 两条边
    assert_eq!(
        sentence(&fx, b"nihao", &p)
            .as_ref()
            .map(|(t, _)| t.as_str()),
        Some("你好"),
        "整句最优必须是词组，Spec 要求词组优先于单字"
    );
    let _ = std::fs::remove_file(&fx.path);
}

#[test]
fn apostrophe_reaches_the_two_syllable_word_but_not_the_glued_one() {
    let fx = fixture();
    let p = SearchParams::default();
    // 不带引号：西安 与 先 都合法，模型按权重取 西安（800000 > 700000）。
    let (t, steps) = sentence(&fx, b"xian", &p).expect("xian 应可整句切分");
    assert_eq!((t.as_str(), steps), ("西安", 1), "实测到的选择：{t}");
    // 带引号：`先` 需要一段覆盖 "xi'an" 的音节，格子里不存在这种边；
    // 而 `西安` 靠 `'` 的 ε 转移接得上 —— 这正是用户打引号的意义。
    assert_eq!(
        sentence(&fx, b"xi'an", &p)
            .as_ref()
            .map(|(t, _)| t.as_str()),
        Some("西安"),
        "引号必须挡住「先」而放过「西安」"
    );
    let _ = std::fs::remove_file(&fx.path);
}

#[test]
fn longest_words_cover_the_whole_sentence() {
    let fx = fixture();
    let p = SearchParams::default();
    // 中国人民：两块词，而不是 中+国+人+民 四个字（民只有 3000，更不可能赢）。
    let (t, steps) = sentence(&fx, b"zhongguorenmin", &p).expect("应可整句切分");
    assert_eq!(
        (t.as_str(), steps),
        ("中国人民", 2),
        "实得 {t} / {steps} 步"
    );
    let _ = std::fs::remove_file(&fx.path);
}

#[test]
fn unsegmentable_input_yields_no_path_instead_of_a_forced_one() {
    let fx = fixture();
    let p = SearchParams::default();
    assert_eq!(sentence(&fx, b"qqqq", &p), None);
    // 尾部接不上也算接不到整句：`nihaoq` 里 `q` 开头没有键。
    assert_eq!(sentence(&fx, b"nihaoq", &p), None);
    let _ = std::fs::remove_file(&fx.path);
}

#[test]
fn pruning_does_not_change_the_optimum_under_a_context_free_cost() {
    // 现在代价只挂在边上（unigram，`NoContext`），所以逐位置取最优 = 精确 Viterbi，
    // beam=1 / alternatives=1 也必然给出同一个最优解。
    // bigram 落地后这条会**失效**（前驱不再只看位置），届时改成"窄 beam 的代价 ≥ 宽 beam"。
    let fx = fixture();
    for input in [
        b"nihao".as_slice(),
        b"xian",
        b"xi'an",
        b"zhongguorenmin",
        b"renmin",
    ] {
        let wide = sentence(&fx, input, &SearchParams::default());
        let thin = sentence(
            &fx,
            input,
            &SearchParams {
                beam: 1,
                alternatives: 1,
            },
        );
        assert_eq!(
            wide,
            thin,
            "{} 上剪枝改变了结果，说明 DP 不是逐位置最优的",
            String::from_utf8_lossy(input)
        );
    }
    let _ = std::fs::remove_file(&fx.path);
}

#[test]
fn out_of_range_params_are_clamped_not_rejected() {
    let fx = fixture();
    let wild = sentence(
        &fx,
        b"nihao",
        &SearchParams {
            beam: 4_000,
            alternatives: 99,
        },
    );
    assert_eq!(
        wild,
        sentence(&fx, b"nihao", &SearchParams::default()),
        "越界参数应被夹到上限后照常工作"
    );
    let zero = sentence(
        &fx,
        b"nihao",
        &SearchParams {
            beam: 0,
            alternatives: 0,
        },
    );
    assert_eq!(zero, sentence(&fx, b"nihao", &SearchParams::default()));
    let _ = std::fs::remove_file(&fx.path);
}

/// 真实词库上的整句转换：只验证"有路径、剪枝不改变最优、宽度换代价的单调性"，
/// **不测延迟**（附录 A 要注明负载），首选对不对要等 §5 D2 的黄金测试集。
#[test]
fn real_dict_sentences_convert_and_pruning_is_monotone() {
    let Some(path) = real_dict() else {
        println!("未验证：build/zh-rime-ice.ridx 不存在，跳过真实词库搜索度量");
        return;
    };
    let dict = Dict::open(&path).expect("真实词库可打开");
    let prefixes = KeyPrefixes::from_dict(&dict).expect("前缀集合可构建");
    let score = Score::default();

    let cases: [&[u8]; 6] = [
        b"woxiangqushanghaikanbing",
        b"jintianqibucuo",
        b"zhongguorenmin",
        b"woxihuanchifan",
        b"chongqinghangbanka",
        b"wodeshoujizainale",
    ];
    println!("真实词库整句搜索度量（unigram only，无 bigram）：");
    for input in cases {
        let mut lat = Box::new(Lattice::new());
        lat.rebuild(&dict, &prefixes, input, None, None);
        let mut search = Box::new(Search::new());
        let wide = search.run(&lat, input, &score, &NoContext, &SearchParams::default());
        let mut best = BestPath::default();
        let wide_cost = search
            .best_path(&lat, &mut best)
            .unwrap_or_else(|| panic!("{} 接不出整句", String::from_utf8_lossy(input)));
        let mut buf: InlineStr<MAX_CANDIDATE_BYTES> = InlineStr::EMPTY;
        let fitted = best.text_into(&dict, &mut buf);
        let wide_steps = best.len();
        let wide_text = buf.as_str().to_string();
        let thin = search.run(
            &lat,
            input,
            &score,
            &NoContext,
            &SearchParams {
                beam: 1,
                alternatives: 1,
            },
        );
        let thin_cost = search
            .best_path(&lat, &mut best)
            .expect("窄 beam 也该能接出同一句");
        // unigram-only 下逐位置最优就是全局最优，所以这里等号成立；
        // bigram 之后必须放宽成 ≥，否则就是模型变了而断言没跟上。
        assert!(
            thin_cost >= wide_cost - 1e-6,
            "窄 beam 反而更优，说明裁剪逻辑错了"
        );
        println!(
            "  {:<24} 代价 {:>7.3} 步数 {:>2} 文本 {:<12} 边 {:>4} 裁掉 {:>4} 窄beam边 {:>4}",
            String::from_utf8_lossy(input),
            wide_cost,
            wide_steps,
            if fitted {
                wide_text.as_str()
            } else {
                "(截断)"
            },
            wide.visits,
            wide.pruned,
            thin.visits,
        );
    }
}

fn real_dict() -> Option<PathBuf> {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../build/zh-rime-ice.ridx");
    p.exists().then_some(p)
}
