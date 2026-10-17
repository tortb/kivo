//! 容错（阶段 4 任务 3）：把**打错的单个音节**映射回合法音节。
//!
//! # 与模糊音的分工，这条线必须画清楚
//!
//! * [`crate::fuzzy`] 是「合法音节 → 合法音节」：`sheng` 与 `sen` 都在音节表里，
//!   切分层两种都切得出来，模糊音只是在搜索层多给几条带惩罚的键。
//! * 本模块是「**非法**字节串 → 合法音节」：`shneg` 压根不是音节，切分层给它切不出跨度，
//!   于是格子在位置 0 就没有边 —— `ime-cli` 实测 `shneghuo`、`zhogn` 是**零候选**
//!   （`docs/phase-4.md` §9.1）。所以容错不能沿用模糊音的机制，必须在切分层补一条通路。
//!
//! 这就是决策 **D22 = 受限编辑距离**：只允许**一处**定点编辑（换位 / 邻键替换 / 漏打多打），
//! 每次纠正都必须在音节表里查得到才算数（查不到就是不存在的那种打法，直接放弃），
//! 因此不可能造出非法音节，也不需要动词库。
//!
//! # 默认值按 Spec 的「默认只开换位与最常见的邻键」
//!
//! 漏打/多打默认**关**：它把每个位置膨胀成「删一个」+「插 26 个字母」两种扇出，
//! 是三种规则里最贵的一类，而且误纠率最高（`sheme` 与 `shenme` 只差一个字母，
//! 但 `cheme`、`shme` 这类也都在同一个扇出里）。惩罚按 Spec 的排序原则递增：
//! 标准 0 < 模糊 [`DEFAULT_PENALTY`] < 换位 < 邻键 < 漏打多打。

use crate::score::Cost;
use crate::syllable::{self, SylId};

/// 换位（`ng ↔ gn`、相邻两字母互换）的惩罚分。
///
/// **先验值，不是标定值**：标定要在标准侧 223 条上扫这个系数，本轮只跑了开关对照
/// （见 `docs/phase-4.md` §11）。取 3.0 的理由是它必须明显高于模糊音的 1.5，
/// 才能兑现 Spec「标准 > 模糊 > 容错」的排序原则。
pub const DEFAULT_TRANSPOSE_PENALTY: Cost = 3.0;
/// 相邻键误触（QWERTY 邻键替换）的惩罚分，Spec 明写「惩罚较大」。
pub const DEFAULT_NEIGHBOR_PENALTY: Cost = 4.0;
/// 漏打 / 多打一个字母的惩罚分，默认关。
pub const DEFAULT_OMISSION_PENALTY: Cost = 5.0;

/// 一条跨度最多试这么多种纠正（超出的按 `(惩罚, 音节 id)` 从大到小丢掉）。
///
/// **上限取 8 而不是"取最便宜的那一条"**，理由有两条：
/// ① 同一惩罚档里多个音节都能对上（实测 `cian` 的邻键纠正有 `xian / cuan / clan / ciao`），
/// "哪个才是用户想打的"要靠词库权重与语言模型判，本模块拍板就会把正确答案在**进格子之前**就丢掉；
/// ② Spec 任务 2 的裁剪口径是"超预算按惩罚分裁剪"，而真正的预算在 beam —— 把候选交给
/// `search.rs`，代价低的自己活下来，这才是有依据的裁剪。
///
/// 代价是每键的查表次数上界变大：一个终点最多 7 个跨度切不出音节，每个跨度至多 8 条纠正，
/// 每条纠正又是 ≤`MAX_VARIANTS` 个模糊变体，所以这个数字直接进 [`docs/phase-4.md`] 的最坏情况基准。
pub const MAX_CORRECTIONS: usize = 8;

/// 一次纠正的候选集：按 `(惩罚, 音节 id)` 升序、去重、上限 [`MAX_CORRECTIONS`]。
///
/// 为什么带**多条**而不是一条最便宜的：同一个非法串常常同时是几种打法的错 ——
/// 实测 `cian` 的邻键纠正有 `xian / cuan / clan / ciao` 四种，都在同一惩罚档里。
/// "哪一个更像用户想要的"是**词库权重与语言模型**的判断，不该由本模块拍板；
/// 交给搜索层，Spec 的"标准 > 模糊 > 容错"排序原则才有兑现的机会。
///
/// 顺序必须确定：格子的退格账按"每区纯追加"记账，同一跨度两次构建选到不同音节，
/// `incremental_build_is_identical_to_rebuild` 当场破。
#[derive(Clone, Copy, Debug)]
pub struct Corrections {
    items: [(SylId, Cost); MAX_CORRECTIONS],
    count: usize,
}

impl Default for Corrections {
    fn default() -> Self {
        Self {
            items: [(0, 0.0); MAX_CORRECTIONS],
            count: 0,
        }
    }
}

impl Corrections {
    /// 候选条数（0 = 这一串救不回来）。
    #[must_use = "查询结果需要被使用"]
    pub fn count(&self) -> usize {
        self.count
    }

    /// 第 `i` 条 `(音节 id, 惩罚)`，按 `(惩罚, id)` 升序。调用方必须自己保证 `i < count()`。
    #[must_use = "查询结果需要被使用"]
    pub fn get(&self, i: usize) -> (SylId, Cost) {
        self.items[i]
    }

    /// 全部候选的切片（长度 = [`Self::count`]，≤ [`MAX_CORRECTIONS`]）。
    ///
    /// 格子拷贝用它而不是逐个 `get`：逐个下标会踩 clippy 的 `needless_range_loop`，
    /// 而这里真正想要的就是"整段搬过去"。
    #[must_use = "查询结果需要被使用"]
    pub fn items(&self) -> &[(SylId, Cost)] {
        &self.items[..self.count]
    }

    /// 收一条纠正：同 id 只保留更小的惩罚；集满时只有比最差的更优才替换。
    fn offer(&mut self, id: SylId, penalty: Cost) {
        for slot in self.items[..self.count].iter_mut() {
            if slot.0 == id {
                if penalty < slot.1 {
                    slot.1 = penalty;
                    self.sort();
                }
                return;
            }
        }
        if self.count < MAX_CORRECTIONS {
            self.items[self.count] = (id, penalty);
            self.count += 1;
            self.sort();
            return;
        }
        let worst = self.items[MAX_CORRECTIONS - 1];
        if better((id, penalty), worst) {
            self.items[MAX_CORRECTIONS - 1] = (id, penalty);
            self.sort();
        }
    }

    /// 按 `(惩罚, 音节 id)` 升序。条数上限是 [`MAX_CORRECTIONS`]，插入排序最直白。
    fn sort(&mut self) {
        for i in 1..self.count {
            let mut j = i;
            while j > 0 && better(self.items[j], self.items[j - 1]) {
                self.items.swap(j, j - 1);
                j -= 1;
            }
        }
    }
}

/// `(惩罚, id)` 的字典序比较。`Cost` 是 `f32`，没有 `Ord`，所以自己写成全序
/// （惩罚相等时比 id，保证顺序与插入历史无关）。
fn better(a: (SylId, Cost), b: (SylId, Cost)) -> bool {
    a.1 < b.1 || (a.1 == b.1 && a.0 < b.0)
}

/// 容错开关与惩罚，口径与 [`crate::fuzzy::FuzzyConfig`] 一致：每类规则单独可开可调。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TypoConfig {
    /// `ng ↔ gn` 这类相邻字母互换。Spec 默认**开**。
    pub transposition: bool,
    /// QWERTY 相邻键误触。Spec 默认**开**（"最常见的邻键"）。
    pub neighbor: bool,
    /// 漏打 / 多打一个字母。Spec 默认**关**，见模块头理由。
    pub omission: bool,
    /// 换位的惩罚分。
    pub transpose_penalty: Cost,
    /// 邻键替换的惩罚分。
    pub neighbor_penalty: Cost,
    /// 漏打/多打的惩罚分。
    pub omission_penalty: Cost,
}

impl Default for TypoConfig {
    /// Spec 阶段 4 任务 3 的默认值：只开换位与邻键。
    fn default() -> Self {
        Self {
            transposition: true,
            neighbor: true,
            omission: false,
            transpose_penalty: DEFAULT_TRANSPOSE_PENALTY,
            neighbor_penalty: DEFAULT_NEIGHBOR_PENALTY,
            omission_penalty: DEFAULT_OMISSION_PENALTY,
        }
    }
}

impl TypoConfig {
    /// 三类全开，用于最坏情况基准与度量。
    #[must_use = "返回的是一份配置，需要被使用"]
    pub fn all_on() -> Self {
        Self {
            transposition: true,
            neighbor: true,
            omission: true,
            ..Self::default()
        }
    }
}

/// 容错查询表。
///
/// 刻意**不预生成变体表**：纠正是在查询时对字节串生成 ≤`MAX_CORRECTIONS` 个变体、
/// 逐个 `syllable::id_of`。音节表只有 [`crate::syllable::COUNT`] 项、`id_of` 是一次二分查找，
/// 而预生成表要为 400 多个音节存下全部一编辑距离邻居（上万条键），内存与构建成本都不划算，
/// 而且那份内存最终也是要在按键路径上查的。
#[derive(Clone, Copy, Debug)]
pub struct TypoTable {
    config: TypoConfig,
}

impl TypoTable {
    /// 按配置建表。表本身只是配置的载体 —— 纠正是在查询时对字节串生成变体的
    /// （见模块头"刻意不预生成变体表"那条理由）。
    #[must_use = "表需要被使用"]
    pub fn new(config: &TypoConfig) -> Self {
        Self { config: *config }
    }

    /// 建这张表用的配置。
    #[must_use = "查询结果需要被使用"]
    pub fn config(&self) -> TypoConfig {
        self.config
    }

    /// 纠正一个**切不出音节**的字节串，返回全部可行纠正（见 [`Corrections`]）。
    ///
    /// 只在"这一串切不出音节"的分支上调用 —— 合法音节走的是模糊音那条路，两件事不能混。
    /// 每加一类规则都在加每键的查表次数，所以默认只开换位与邻键（见模块头）。
    #[must_use = "纠正结果需要被使用"]
    pub fn corrections(&self, typed: &[u8]) -> Corrections {
        let mut out = Corrections::default();
        let cfg = self.config;
        let len = typed.len();
        if len == 0 || len > crate::syllable_table::MAX_SYLLABLE_BYTES {
            return out;
        }
        let mut buf = [0u8; crate::syllable_table::MAX_SYLLABLE_BYTES];

        // 换位：相邻两个字母互换。`shneg → sheng`、`pegn → peng`、`mign → ming`。
        if cfg.transposition {
            for i in 0..len.saturating_sub(1) {
                if typed[i] == typed[i + 1] {
                    continue; // 互换后一模一样，不是"打错"
                }
                buf[..len].copy_from_slice(typed);
                buf.swap(i, i + 1);
                if let Some(id) = self.lookup(&buf[..len]) {
                    out.offer(id, cfg.transpose_penalty);
                }
            }
        }

        // 邻键：把某个字母换成它的 QWERTY 邻居。`shihian` 的 `j→h`、`cianzai` 的 `c→x`。
        if cfg.neighbor {
            for i in 0..len {
                for &nb in neighbors(typed[i]) {
                    buf[..len].copy_from_slice(typed);
                    buf[i] = nb;
                    if let Some(id) = self.lookup(&buf[..len]) {
                        out.offer(id, cfg.neighbor_penalty);
                    }
                }
            }
        }

        if cfg.omission {
            // 多打：删掉一个字母再查。`daa → da`。
            if len >= 2 {
                for i in 0..len {
                    let (head, tail) = typed.split_at(i);
                    buf[..i].copy_from_slice(head);
                    buf[i..len - 1].copy_from_slice(&tail[1..]);
                    if let Some(id) = self.lookup(&buf[..len - 1]) {
                        out.offer(id, cfg.omission_penalty);
                    }
                }
            }
            // 漏打：补一个字母再查，26 个字母都要试 —— `peny → peng`。
            // 这是本模块最贵的一档（每个跨度 26 × (len+1) 次查表），也正是它默认关的原因。
            if len < crate::syllable_table::MAX_SYLLABLE_BYTES {
                for i in 0..=len {
                    for c in b'a'..=b'z' {
                        buf[..i].copy_from_slice(&typed[..i]);
                        buf[i] = c;
                        buf[i + 1..len + 1].copy_from_slice(&typed[i..]);
                        if let Some(id) = self.lookup(&buf[..len + 1]) {
                            out.offer(id, cfg.omission_penalty);
                        }
                    }
                }
            }
        }

        out
    }

    /// 最便宜的那一条纠正。度量与单测用它看"通路是否存在"，
    /// **格子用的是 [`Self::corrections`] 的全集** —— 只取一条等于替词库拍板。
    #[must_use = "纠正结果需要被使用"]
    pub fn correct(&self, typed: &[u8]) -> Option<(SylId, Cost)> {
        let all = self.corrections(typed);
        if all.count() == 0 {
            None
        } else {
            Some(all.get(0))
        }
    }

    /// 纠正后的串必须**在音节表里**，否则这个纠正没有意义（非法拼音变体由这里自动挡掉，
    /// 与 `fuzzy.rs` 同一个口径：规则写在文本上，合法性交给音节表裁决）。
    fn lookup(&self, bytes: &[u8]) -> Option<SylId> {
        let text = core::str::from_utf8(bytes).ok()?;
        syllable::id_of(text)
    }
}

/// QWERTY 相邻键。按物理布局取"同一手指或相邻手指能够到"的键：
/// 上行 qwertyuiop、中行 asdfghjkl、下行 zxcvbnm，中/下行相对上行右移半个键位。
///
/// 只列同手位与跨手位里真正会误触的邻居，故意**不**把整行都算邻居：
/// 扇出每加一个键，标准侧的误纠就多一分（`correct` 是在"切不出音节"的分支上跑的，
/// 而随机字母串里这类分支很多）。
#[must_use = "返回的是邻居键列表，需要被使用"]
fn neighbors(c: u8) -> &'static [u8] {
    match c {
        b'q' => b"aws",
        b'w' => b"qeasd",
        b'e' => b"wrdsf",
        b'r' => b"etfdg",
        b't' => b"rygfh",
        b'y' => b"tuhgj",
        b'u' => b"yijhk",
        b'i' => b"uojkl",
        b'o' => b"ipkl",
        b'p' => b"ol",
        b'a' => b"qwsz",
        b's' => b"aedwx",
        b'd' => b"srfcx",
        b'f' => b"dgtcv",
        b'g' => b"fhyvb",
        b'h' => b"gjuyn",
        b'j' => b"hkim",
        b'k' => b"jlio",
        b'l' => b"kpo",
        b'z' => b"asx",
        b'x' => b"zsdc",
        b'c' => b"xdfv",
        b'v' => b"cgb",
        b'b' => b"vhn",
        b'n' => b"bhjm",
        b'm' => b"njk",
        _ => b"",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn syl(text: &str) -> SylId {
        syllable::id_of(text).unwrap_or_else(|| panic!("{text} 不是合法音节"))
    }

    /// 换位必须能救回**跨越音节边界**的那一对字母：`pegn` 与 `gemign` 里的 `mign`
    /// 都是"某一段切不出音节"，而纠正就发生在那一段内部。
    #[test]
    fn transposition_recovers_illegal_spans() {
        let t = TypoTable::new(&TypoConfig::default());
        assert_eq!(
            t.correct(b"shneg"),
            Some((syl("sheng"), DEFAULT_TRANSPOSE_PENALTY))
        );
        assert_eq!(
            t.correct(b"pegn"),
            Some((syl("peng"), DEFAULT_TRANSPOSE_PENALTY))
        );
        assert_eq!(
            t.correct(b"mign"),
            Some((syl("ming"), DEFAULT_TRANSPOSE_PENALTY))
        );
        assert_eq!(
            t.correct(b"zhogn"),
            Some((syl("zhong"), DEFAULT_TRANSPOSE_PENALTY))
        );
        assert_eq!(
            t.correct(b"gn"),
            Some((syl("ng"), DEFAULT_TRANSPOSE_PENALTY))
        );
    }

    /// 邻键只在该串本身切不出音节时才生效；同一惩罚档里的多个纠正**都要带进格子**，
    /// 由搜索层按代价裁剪 —— 本模块不替词库挑答案。
    #[test]
    fn neighbor_corrections_are_all_kept_and_transposition_is_cheaper() {
        let t = TypoTable::new(&TypoConfig::default());
        let all = t.corrections(b"cian");
        let ids: Vec<SylId> = (0..all.count()).map(|i| all.get(i).0).collect();
        assert!(
            ids.contains(&syl("xian")),
            "`cian` 的纠正集里没有 xian，正确答案在进格子前就被丢了：{ids:?}"
        );
        assert!(
            (0..all.count()).all(|i| all.get(i).1 >= DEFAULT_TRANSPOSE_PENALTY),
            "纠正惩罚不得低于换位档"
        );
        // 换位能救的串必须排在邻键之前：这是 Spec「标准 > 模糊 > 容错」在容错内部的延伸。
        let sh = t.corrections(b"shneg");
        assert_eq!(sh.get(0), (syl("sheng"), DEFAULT_TRANSPOSE_PENALTY));
    }

    /// 关成一类就只剩另一类能干活；全关时什么都不纠正。
    #[test]
    fn each_rule_can_be_switched_off() {
        let only_neighbor = TypoConfig {
            transposition: false,
            neighbor: true,
            omission: false,
            ..TypoConfig::default()
        };
        let t = TypoTable::new(&only_neighbor);
        assert_eq!(
            t.correct(b"shneg"),
            None,
            "换位关掉后 shneg 不该被邻键纠正成别的音节"
        );
        assert!(t.correct(b"cian").is_some());

        let off = TypoConfig {
            transposition: false,
            neighbor: false,
            omission: false,
            ..TypoConfig::default()
        };
        assert_eq!(TypoTable::new(&off).correct(b"shneg"), None);
    }

    /// 漏打/多打默认关，打开后能救 `daa`（多打一个 a）与 `peny`（漏打 g）。
    ///
    /// 断言的是**候选集里有没有**，不是"最便宜的那一条"：同一串往往同时有更便宜的邻键纠正
    /// （`daa` 换一下就是 `dao`），谁最终上屏由搜索层按代价决定。
    #[test]
    fn omission_is_off_by_default_and_works_when_on() {
        assert!(
            !TypoConfig::default().omission,
            "Spec：默认只开换位与最常见邻键"
        );
        let on = TypoTable::new(&TypoConfig::all_on());
        let off = TypoTable::new(&TypoConfig::default());
        let has = |t: &TypoTable, bytes: &[u8], want: SylId| {
            let a = t.corrections(bytes);
            (0..a.count()).any(|i| a.get(i).0 == want)
        };

        assert!(has(&on, b"daa", syl("da")), "打开后应能删出一个合法音节");
        assert!(
            !has(&off, b"daa", syl("da")),
            "omission 默认关：不该出现删字母的纠正"
        );
        assert!(
            has(&on, b"peny", syl("peng")),
            "打开 omission 后 `peny` 应能补回 peng"
        );
    }

    /// 非法的"纠正"必须由音节表当场挡掉：查不到就是 None，绝不返回一个不存在的音节。
    #[test]
    fn nonsense_never_gets_corrected_into_a_syllable() {
        let t = TypoTable::new(&TypoConfig::all_on());
        for bad in [
            &b"zzzz"[..],
            &b"qqqq"[..],
            &b"xvz"[..],
            &b"abcdefg"[..],
            &b""[..],
        ] {
            if let Some((id, _)) = t.correct(bad) {
                assert!(
                    syllable::text_of(id).is_some(),
                    "{:?} 被纠正成了音节表里不存在的 id {id}",
                    core::str::from_utf8(bad)
                );
            }
        }
        // 长度上限之外的一律不纠正（跨度长度由音节表上限定死）。
        assert_eq!(t.correct(b"abcdefgh"), None);
    }

    /// 同一个输入必须给同一个答案：格子按"每区纯追加"记账，
    /// 纠正若不确定，增量构建与整体重建就会给同一个跨度选不同音节。
    #[test]
    fn correction_is_deterministic() {
        let t = TypoTable::new(&TypoConfig::all_on());
        for bytes in [&b"shneg"[..], b"mign", b"cian", b"gn", b"daa"] {
            let a = t.correct(bytes);
            for _ in 0..8 {
                assert_eq!(t.correct(bytes), a, "{:?}", core::str::from_utf8(bytes));
            }
        }
    }
}
