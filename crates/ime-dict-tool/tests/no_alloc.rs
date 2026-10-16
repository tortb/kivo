//! 阶段 3 任务 6：证明**稳态按键不触发堆分配**。
//!
//! 做法是总 Spec 指定的那一种：自定义全局分配器计数。本文件是独立的测试二进制，
//! `#[global_allocator]` 只影响它自己，不会污染别的测试。
//!
//! 口径（与 `docs/phase-3.md` §4 一致）：测量窗口内**不含任何上屏动作** ——
//! `EngineOutput::commit` 是 Spec 阶段 1 定死的 `Option<String>`，选词那一次必然分配一次。
//! 窗口前先做一次"会分配"的反证，确保 `== 0` 不是空转。
//!
//! 这里的 `unsafe` 是实现 `GlobalAlloc` 的必要条件（Spec 0.3 允许），
//! 且只调用 `System` 的同名方法，不解释任何裸指针：契约由 `System` 保证，我们只加计数。

// Spec 阶段 3 任务 6 明确要求"用自定义全局分配器计数"，而 `GlobalAlloc` 的实现必然是
// unsafe。范围仅此一个测试文件；产品代码的 unsafe 仍只在 `ime-core/src/mmap.rs`。
#![allow(unsafe_code)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard};

use ime_core::bigram::Bigram;
use ime_core::dict::Dict;
use ime_core::engine::ImeEngine;
use ime_core::engine_impl::PinyinEngine;
use ime_core::input::{Key, KeyEvent, Modifiers};
use ime_core::prefix::KeyPrefixes;
use ime_core::score::Transition;

/// 只数"发生了几次 alloc"，不数字节数：本任务的断言是次数为 0。
static ALLOCS: AtomicUsize = AtomicUsize::new(0);

/// 计数窗口必须独占整个测试二进制。
///
/// libtest 把同一二进制里的用例分到不同线程并行跑，而全局分配器是**进程级**的：
/// 另一个用例的 setup（造词库、开 mmap、拼 String）落进我的窗口就是假红。
/// 所以每个用例一进门就持锁，把"造材料 + 测量"整段串起来。
/// 对面 panic 造成的中毒不能把我的用例也变红：这里守的不是共享不变量，只是一段计时窗口。
static SERIAL: Mutex<()> = Mutex::new(());

fn exclusive_window() -> MutexGuard<'static, ()> {
    SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

struct Counting;

// SAFETY: 四个方法都只把原样的参数转交给 `System` 的同名方法，不改变大小、对齐、
// 非零约定与所有权语义；本实现唯一新增的动作是给一个原子计数器 +1。
// `dealloc`/`realloc` 收到的 ptr 必然由本分配器（即 `System`）以同一 layout 返回，
// 因此转给 `System` 释放仍然满足 `GlobalAlloc` 的全部前置条件。
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCS.fetch_add(1, Ordering::Relaxed);
        // SAFETY: 参数原样转给 `System::alloc`，所有权语义与 std 文档一致。
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: 由调用方保证 ptr 来自本分配器的同一 layout，转给 System 即可。
        // 释放不计入 ALLOCS：断言只看分配次数。
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        ALLOCS.fetch_add(1, Ordering::Relaxed);
        // SAFETY: 同 `System::realloc` 的前置条件，由 Rust 分配器契约保证。
        unsafe { System.realloc(ptr, layout, new_size) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        ALLOCS.fetch_add(1, Ordering::Relaxed);
        // SAFETY: 转给 `System::alloc_zeroed`，语义不变。
        unsafe { System.alloc_zeroed(layout) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

const CORPUS: &str = concat!(
    "你\tni\t500000\n",
    "好\thao\t400000\n",
    "你好\tni hao\t900000\n",
    "中\tzhong\t800000\n",
    "国\tguo\t700000\n",
    "中国\tzhong guo\t600000\n",
    "人\tren\t200000\n",
    "民\tmin\t300000\n",
    "人民\tren min\t500000\n",
    "的\tde\t950000\n",
    "我\two\t900000\n",
    "是\tshi\t880000\n",
    "不\tbu\t870000\n",
    "了\tle\t860000\n",
);

/// 合成词库 + 用**同一份语料**训出来的 bigram，两个临时文件都归 `Fixture` 管。
struct Fixture {
    ridx: PathBuf,
    bgram: Option<PathBuf>,
    dict: Dict,
    prefixes: KeyPrefixes,
    bigram: Option<Bigram>,
}

impl Fixture {
    fn new() -> Fixture {
        let body = "---\nname: noalloc\nversion: \"1.0\"\nsort: by_weight\n...\n";
        let src = ime_dict_tool::DictSource::from_text(
            "noalloc.dict.yaml".to_string(),
            format!("{body}{CORPUS}"),
        )
        .expect("合成词库可解析");
        let built = ime_dict_tool::assemble(vec![src], "noalloc-test").expect("合成词库可构建");
        let pid = std::process::id();
        let ridx = std::env::temp_dir().join(format!("ime-noalloc-{pid}.ridx"));
        std::fs::write(&ridx, &built.bytes).expect("临时词库可写");
        let dict = Dict::open(&ridx).expect("词库可打开");
        let prefixes = KeyPrefixes::from_dict(&dict).expect("前缀集合可构建");
        // bigram：`build` 期的那一份产物（`built.bigram`），坐标与上面这个文件同源。
        let bgram = if built.bigram.pairs == 0 {
            None
        } else {
            let path = std::env::temp_dir().join(format!("ime-noalloc-{pid}.bgram"));
            std::fs::write(&path, &built.bigram.bytes).expect("临时 bigram 可写");
            let bg = Bigram::open(&path, dict.header().body_crc32)
                .expect("同词库训出的 bigram 必须能打开");
            Some((path, bg))
        };
        let (bgram_path, bigram) = match bgram {
            Some((p, bg)) => (Some(p), Some(bg)),
            None => (None, None),
        };
        Fixture {
            ridx,
            bgram: bgram_path,
            dict,
            prefixes,
            bigram,
        }
    }

    /// 删临时文件。mmap 与文件生命周期无关（` unlink` 之后映射仍然可读），所以可以在
    /// `Dict`/`Bigram` 还活着的时候删；调用点放在断言之后，让失败信息先出来。
    fn cleanup(&self) {
        let _ = std::fs::remove_file(&self.ridx);
        if let Some(p) = &self.bgram {
            let _ = std::fs::remove_file(p);
        }
    }
}

fn letter(c: char, t: u64) -> KeyEvent {
    KeyEvent::press(Key::Letter(c), Modifiers::NONE, t)
}

/// 一整轮"连打 12 音节 + 退格 + 翻页"，**不选词**（不选词才没有 commit 分配）。
fn steady_round(e: &mut PinyinEngine<'_>) {
    for c in "nihaozhongguorenmin".chars() {
        e.process_key(letter(c, 1));
    }
    for _ in 0..5 {
        e.process_key(KeyEvent::press(Key::Backspace, Modifiers::NONE, 2));
    }
    for _ in 0..3 {
        e.process_key(KeyEvent::press(Key::Symbol('='), Modifiers::NONE, 3));
        e.process_key(KeyEvent::press(Key::Symbol('-'), Modifiers::NONE, 4));
    }
    e.reset();
}

/// 两个阶段必须在**同一个测试函数**里：全局计数器是进程级的，而 libtest 会把同一
/// 二进制里的多个测试分到不同线程并行跑 —— 拆成两个测试，另一个自己造的 `String`
/// 就会落进这一侧的测量窗口（假阳性）。本文件另加一把锁（`SERIAL`）把用例整段串起来，
/// 因为这里现在有两个用例。
#[test]
fn steady_key_pressing_allocates_nothing() {
    let _window = exclusive_window();
    let f = Fixture::new();
    let mut e = PinyinEngine::new(&f.dict, &f.prefixes);

    // 反证：计数器必须抓得到"确实会分配"的那条路（选词上屏要造一个 String）。
    for c in "nihao".chars() {
        e.process_key(letter(c, 1));
    }
    let before_commit = ALLOCS.load(Ordering::SeqCst);
    let out = e.process_key(KeyEvent::press(Key::Space, Modifiers::NONE, 2));
    let commit_allocs = ALLOCS.load(Ordering::SeqCst) - before_commit;
    assert!(out.commit.is_some(), "空格应上屏首选");
    assert!(
        commit_allocs > 0,
        "计数分配器没抓到 commit 的分配，测量装置本身不可信"
    );

    // 预热：代码路径、分支预测、词库页缓存都进稳态之后再计数。
    for _ in 0..4 {
        steady_round(&mut e);
    }
    let before = ALLOCS.load(Ordering::SeqCst);
    for _ in 0..50 {
        steady_round(&mut e);
    }
    let delta = ALLOCS.load(Ordering::SeqCst).saturating_sub(before);
    assert_eq!(
        delta, 0,
        "50 轮连打/退格/翻页出现 {delta} 次堆分配，违反总 Spec 0.3「热路径零堆分配」"
    );
    f.cleanup();
}

/// 同上口径，但**装着 bigram**：阶段 3 任务 3 的上下文查表必须在零分配热路径上成立。
///
/// `Bigram::open` 的分配全在窗口之前（mmap + 头部校验都是一次性的装配动作）；
/// 窗口里 `transition_cost` 只做"10 字节栈键 + `fst::Map::get` 取 `Option<u64>`"，
/// 所以任何一次 alloc 都说明查表写歪了（比如偷偷 `to_vec()` 或建了 `String`）。
#[test]
fn steady_key_pressing_with_a_bigram_allocates_nothing() {
    let _window = exclusive_window();
    let f = Fixture::new();
    let bg = f
        .bigram
        .as_ref()
        .expect("这份合成语料里有「你好/中国/人民」，必然训出 pair");
    // 先自证 bigram 真的查得到东西：查不到就等于在测上一条路径，零分配就成了空话。
    let ni = {
        let block = f.dict.block(&syllables(&["ni"])).expect("ni 有块");
        let (base, index) = find_coord(&block, "你");
        ime_core::score::WordRef { base, index }
    };
    let hao = {
        let block = f.dict.block(&syllables(&["hao"])).expect("hao 有块");
        let (base, index) = find_coord(&block, "好");
        ime_core::score::WordRef { base, index }
    };
    let bonus = bg
        .quantized_bonus(ni, hao)
        .expect("「你好」这条词条见证过 (你→好)");
    assert!(
        bg.transition_cost(Some(ni), hao) < 0.0,
        "被见证的转移必须是负代价，拿到 {:?}",
        bg.transition_cost(Some(ni), hao)
    );
    assert!(bonus > 0);

    let mut e = PinyinEngine::new(&f.dict, &f.prefixes);
    e.attach_bigram(Some(bg));

    // 反证：同一台测量装置在装 bigram 之后仍然抓得到分配（commit 那一条路）。
    for c in "nihao".chars() {
        e.process_key(letter(c, 1));
    }
    let before_commit = ALLOCS.load(Ordering::SeqCst);
    let out = e.process_key(KeyEvent::press(Key::Space, Modifiers::NONE, 2));
    let commit_allocs = ALLOCS.load(Ordering::SeqCst) - before_commit;
    assert!(out.commit.is_some(), "空格应上屏首选");
    assert!(
        commit_allocs > 0,
        "计数分配器没抓到 commit 的分配，测量装置本身不可信"
    );

    for _ in 0..4 {
        steady_round(&mut e);
    }
    let before = ALLOCS.load(Ordering::SeqCst);
    for _ in 0..50 {
        steady_round(&mut e);
    }
    let delta = ALLOCS.load(Ordering::SeqCst).saturating_sub(before);
    assert_eq!(
        delta, 0,
        "50 轮连打/退格/翻页（bigram 已装配）出现 {delta} 次堆分配，\
         违反总 Spec 0.3「热路径零堆分配」"
    );
    f.cleanup();
}

fn syllables(names: &[&str]) -> Vec<u16> {
    names
        .iter()
        .map(|n| ime_core::syllable::id_of(n).unwrap_or_else(|| panic!("{n} 应在音节表里")))
        .collect()
}

/// 在块里按文本找块内序号（和 `WordRef` 的坐标定义一致）。
fn find_coord(block: &ime_core::dict::Block<'_>, text: &str) -> (u32, u8) {
    for (i, e) in block.iter().enumerate() {
        if e.text == text {
            return (
                block.base(),
                u8::try_from(i).expect("合成词库的块不会长到序号溢出"),
            );
        }
    }
    panic!("{text} 不在这个块里");
}
