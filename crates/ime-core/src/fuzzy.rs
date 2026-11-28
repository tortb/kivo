//! 模糊音：把"打错的拼音"接回词库里那个正确的键，**只在搜索层生效，词库一个字节不改**
//! （总 Spec 阶段 4 第 1 条）。
//!
//! # 为什么放在这一层
//!
//! 音节格里的边本来就是「音节序列 → 词条」的查表结果。模糊音要做的只是让同一个输入跨度
//! 多试几个**音节 id**，所以它天然是建格时的一次展开，而不是词库的另一份索引：
//! 复制词库会让阶段 2 的体积、校验和与 `inspect` 全部失真，也会让
//! "关掉模糊音必须逐条等于阶段 3 的结果"这条 Spec 回归红线无从验证。
//!
//! # 规则写在文本上，落地在 id 上
//!
//! 规则表用拼音文本描述（`an↔ang`、`zh↔z`……），因为那才是 Spec 写的东西；但文本只在
//! [`FuzzyTable::new`] 里经 [`syllable::id_of`] 解析成 id。两个好处：
//!
//! 1. **无效变体自动消失**：`ong→on`、`un→ung` 之类都不是合法音节，`id_of` 返回 `None`
//!    就被丢掉 —— 音节表是唯一事实来源，我不另外维护"哪些替换合法"的清单。
//! 2. **不依赖 id 的排列顺序**：`SylId` 是 [`syllable::ALL`] 的下标，把 id 写死进规则表的话，
//!    将来音节表加一个音节就会静默错位。
//!
//! # 热路径
//!
//! 建表发生在引擎构造期（允许分配）；按键路径上只有 [`FuzzyTable::variants`] 的一次数组读，
//! 零分配。惩罚分是 [`Cost`]（自然对数域），与代价模型同域相加。

use crate::score::Cost;
use crate::syllable::{self, SylId};

/// 一个音节最多展开成几条（含"原样"这条本身）。
///
/// Spec 的"每音节备选上限（默认≤6）"是**上界**不是目标值；这里取 4，因为一个音节至多
/// 同时命中「原样 + 前后鼻音 + 平翘舌 + 边鼻音/唇齿音」中的少数几条，而组与组之间不做笛卡尔积
/// （叠乘会产生 `z→c→ch` 这类没有意义的链，纯吃预算不换候选）。超出的按插入顺序截断，
/// 而插入顺序就是 [`FuzzyTable::new`] 里的组顺序，即惩罚从小到大的顺序。
pub const MAX_VARIANTS: usize = 4;

/// 四组规则，与 Spec 的表格一一对应。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FuzzyGroup {
    /// 前后鼻音：`an/ang`、`en/eng`、`in/ing`、`ian/iang`、`uan/uang`。
    Nasal,
    /// 平翘舌：`z/zh`、`c/ch`、`s/sh`。
    Retroflex,
    /// 边鼻音：`l/n`、`r/l`。
    Lateral,
    /// 唇齿音：`f/h`。
    Labiodental,
}

/// 全部四组，按"惩罚从小到大"的顺序排 —— 超出 [`MAX_VARIANTS`] 时先被截断的是靠后的组。
const ALL_GROUPS: [FuzzyGroup; 4] = [
    FuzzyGroup::Nasal,
    FuzzyGroup::Retroflex,
    FuzzyGroup::Lateral,
    FuzzyGroup::Labiodental,
];

impl FuzzyGroup {
    /// 这一组对 `text` 给出的替代拼音文本。
    ///
    /// 可能包含非法音节（如 `ong`→`on`），由调用方经音节表过滤 —— 这是有意的：
    /// 合法性判定的唯一出处是音节表，规则表只管"人会把哪个音打混"。
    fn alternatives(&self, text: &str) -> Vec<String> {
        let mut out = Vec::new();
        match self {
            // -n ↔ -ng。`ng` 结尾时不会同时命中 `-n` 分支，所以两个 if-else 就够，
            // 且 `iang`/`uang` 这类由同一条规则覆盖（Spec 列的五个对不需要逐个写死）。
            FuzzyGroup::Nasal => {
                if let Some(base) = text.strip_suffix("ng") {
                    out.push(format!("{base}n"));
                } else if let Some(base) = text.strip_suffix('n') {
                    out.push(format!("{base}ng"));
                }
            }
            // 声母 z↔zh、c↔ch、s↔sh。两条方向都要显式列出：
            // 对 `zhi` 来说 `zh→z` 给 `zi`，而 `z→zh` 剥掉 `z` 得到 `hi` 再拼回 `zhi`，
            // 等于自身，调用方按 id 相同丢掉。
            FuzzyGroup::Retroflex => {
                for (from, to) in [
                    ("zh", "z"),
                    ("z", "zh"),
                    ("ch", "c"),
                    ("c", "ch"),
                    ("sh", "s"),
                    ("s", "sh"),
                ] {
                    if let Some(rest) = text.strip_prefix(from) {
                        out.push(format!("{to}{rest}"));
                    }
                }
            }
            // 边鼻音：l↔n 与 r↔l。**没有** n↔r —— 那是把两组关系传递闭包了，Spec 没要。
            FuzzyGroup::Lateral => {
                for (from, to) in [("l", "n"), ("n", "l"), ("l", "r"), ("r", "l")] {
                    if let Some(rest) = text.strip_prefix(from) {
                        out.push(format!("{to}{rest}"));
                    }
                }
            }
            FuzzyGroup::Labiodental => {
                for (from, to) in [("f", "h"), ("h", "f")] {
                    if let Some(rest) = text.strip_prefix(from) {
                        out.push(format!("{to}{rest}"));
                    }
                }
            }
        }
        out
    }
}

/// 一组的开关与惩罚。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GroupRule {
    /// 关掉即"这一组一条变体都不产生"。Spec 的回归红线（关掉必须逐条等于阶段 3）就是靠它验的。
    pub enabled: bool,
    /// 该组产生的每条边加收的代价（自然对数域）。0 = 不设先验。
    pub penalty: Cost,
}

impl GroupRule {
    const OFF: Self = Self {
        enabled: false,
        penalty: 0.0,
    };

    const fn on(penalty: Cost) -> Self {
        Self {
            enabled: true,
            penalty,
        }
    }
}

/// 默认惩罚（自然对数域）。**现在它有数字了。**
///
/// 标定方法是两侧各一条黄金集扫描（`docs/phase-4.md` §7.1 与 §7.4）：模糊侧取"收益峰值"，
/// 标准侧取 Spec 红线"掉幅 ≤1pp"。D21=B（边预算拆成标准 64 + 模糊 32 两格）之后重扫，
/// 结论是**红线先于峰值绑住**：`0.5` 与 `1.0` 档模糊侧更高（30/44）但标准侧掉 1.3pp，**越线**；
/// `1.5` 是**满足 ≤1pp 的最小值**（标准侧 −0.4pp = 213/223，模糊侧 27/44 = 61.4%），
/// 2.0–3.0 与 1.5 同分而 4.0 只是回到关掉模糊音的效果。所以取 1.5。
///
/// 一个已知的粗化：四组现在是同一个值。分组扫描显示它们不该同分 ——
/// 惩罚 1.5 时只开鼻音只有 12/23 = 52%，而只开平翘舌有 18/21 = 86%
/// （鼻音的变体撞进真词的概率更高，代价更大）。Spec 要求"每组可单独调节惩罚值"，
/// 但**分组惩罚的标定还得先补一条"只开一组"的标准侧扫描**（现在的标准侧扫描只有
/// "两组"和"四组"两档），否则就是拿没有代价数据的一侧定权。这是 `docs/phase-4.md` §4
/// 第 3 项留下的最后一块，不是已完成的结论。
pub const DEFAULT_PENALTY: Cost = 1.5;

/// 四组配置。默认按 Spec：只开前后鼻音与平翘舌。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FuzzyConfig {
    /// 前后鼻音组（`-n ↔ -ng`）。Spec 要求默认开。
    pub nasal: GroupRule,
    /// 平翘舌组（`z↔zh`、`c↔ch`、`s↔sh`）。Spec 要求默认开。
    pub retroflex: GroupRule,
    /// 边鼻音组（`l↔n`、`l↔r`）。Spec 要求默认关。
    pub lateral: GroupRule,
    /// 唇齿音组（`f↔h`）。Spec 要求默认关。
    pub labiodental: GroupRule,
}

impl Default for FuzzyConfig {
    fn default() -> Self {
        Self {
            nasal: GroupRule::on(DEFAULT_PENALTY),
            retroflex: GroupRule::on(DEFAULT_PENALTY),
            lateral: GroupRule::OFF,
            labiodental: GroupRule::OFF,
        }
    }
}

impl FuzzyConfig {
    /// 四组全开：最坏情况延迟基准用这份。
    #[must_use = "返回的是一份新配置"]
    pub const fn all_on() -> Self {
        Self {
            nasal: GroupRule::on(DEFAULT_PENALTY),
            retroflex: GroupRule::on(DEFAULT_PENALTY),
            lateral: GroupRule::on(DEFAULT_PENALTY),
            labiodental: GroupRule::on(DEFAULT_PENALTY),
        }
    }

    /// 取某组的规则。
    #[must_use = "调用方要的是这条规则"]
    pub const fn rule(&self, group: FuzzyGroup) -> GroupRule {
        match group {
            FuzzyGroup::Nasal => self.nasal,
            FuzzyGroup::Retroflex => self.retroflex,
            FuzzyGroup::Lateral => self.lateral,
            FuzzyGroup::Labiodental => self.labiodental,
        }
    }
}

/// 一个音节的展开结果：`ids[0..count()]`，第 0 条永远是它自己、代价 0。
///
/// 定长数组 + 计数，让格子在热路径上不碰堆、也不出现 `Vec`。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Variants {
    ids: [SylId; MAX_VARIANTS],
    penalties: [Cost; MAX_VARIANTS],
    n: u8,
}

impl Variants {
    /// 只有"原样"一条。
    ///
    /// 对 crate 内可见：格子在**没有接模糊表**（= 模糊音关闭）时用它，
    /// 这样"一条边都不额外试"这件事由类型保证，不靠调用方记得跳过循环。
    pub(crate) fn identity(id: SylId) -> Self {
        Self {
            ids: [id; MAX_VARIANTS],
            penalties: [0.0; MAX_VARIANTS],
            n: 1,
        }
    }

    /// 含自身的条数，恒 ≥1。
    ///
    /// 叫 `count` 不叫 `len`：这个类型永远至少有"原样"一条，`is_empty` 是没有意义的，
    /// 而 clippy 的 `len_without_is_empty` 就是要逼你要么补一个假方法要么改名 —— 改名是对的。
    #[must_use = "调用方要用它界定循环上界"]
    #[inline]
    pub fn count(&self) -> usize {
        usize::from(self.n)
    }

    /// 第 `i` 条（`i < count()`）：音节 id 与要加收的代价。
    #[must_use = "两个值都是要用的"]
    #[inline]
    pub fn get(&self, i: usize) -> (SylId, Cost) {
        (self.ids[i], self.penalties[i])
    }

    fn push(&mut self, id: SylId, penalty: Cost) {
        let i = usize::from(self.n);
        if i >= MAX_VARIANTS {
            return;
        }
        self.ids[i] = id;
        self.penalties[i] = penalty;
        self.n += 1;
    }
}

/// 逐条开关。四组规则内部再细分到具体混淆对，供设置界面逐项勾选。
///
/// `n_ng` 是前后鼻音的**总开关**：它开着时 an/ang、en/eng、in/ing 三项不再起细分作用
/// （等价于旧的四组表里的 `nasal`）。关掉它之后，下面三项才会各自生效 —— 这样既保留
/// 「一键关掉前后鼻音」的习惯，也能只留某一对。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FuzzyToggles {
    /// 全部 -n ↔ -ng（总开关）。
    pub n_ng: bool,
    /// an ↔ ang（含 ian/uan 这类带 an 的音节）。
    pub an_ang: bool,
    /// en ↔ eng。
    pub en_eng: bool,
    /// in ↔ ing。
    pub in_ing: bool,
    /// l ↔ n（边鼻音；连同 r ↔ l）。
    pub l_n: bool,
    /// z ↔ zh。
    pub z_zh: bool,
    /// c ↔ ch。
    pub c_ch: bool,
    /// s ↔ sh。
    pub s_sh: bool,
    /// f ↔ h（唇齿音，Spec 的「等」）。
    pub f_h: bool,
}

impl Default for FuzzyToggles {
    fn default() -> Self {
        Self {
            n_ng: true,
            an_ang: true,
            en_eng: true,
            in_ing: true,
            l_n: false,
            z_zh: true,
            c_ch: true,
            s_sh: true,
            f_h: false,
        }
    }
}

impl FuzzyToggles {
    /// 全部允许：`FuzzyTable::new` 用它保持旧行为（只看 `FuzzyConfig` 的组开关）。
    #[must_use]
    pub const fn all() -> Self {
        Self {
            n_ng: true,
            an_ang: true,
            en_eng: true,
            in_ing: true,
            l_n: true,
            z_zh: true,
            c_ch: true,
            s_sh: true,
            f_h: true,
        }
    }

    /// 这个音节变体是否被逐条开关放行。
    ///
    /// 归类只看**原音节文本**（拼音串），不看病变的 id —— 规则表本身也是按文本后缀/前缀
    /// 生成的，两边用同一套判据，不会出现「表里生成了、开关按另一套分类」的错位。
    fn allows(&self, group: FuzzyGroup, original: &str, alternative: &str) -> bool {
        match group {
            FuzzyGroup::Nasal => {
                if self.n_ng {
                    return true;
                }
                // 归到具体韵母对；认不出的（如 ong→on 这类本来就会被音节表挡掉）不放行。
                if ends_with(original, "ang") || ends_with(original, "an") {
                    self.an_ang
                } else if ends_with(original, "eng") || ends_with(original, "en") {
                    self.en_eng
                } else if ends_with(original, "ing") || ends_with(original, "in") {
                    self.in_ing
                } else {
                    false
                }
            }
            FuzzyGroup::Retroflex => {
                let _ = alternative;
                if starts_with(original, "zh") || starts_with(original, "z") {
                    self.z_zh
                } else if starts_with(original, "ch") || starts_with(original, "c") {
                    self.c_ch
                } else if starts_with(original, "sh") || starts_with(original, "s") {
                    self.s_sh
                } else {
                    false
                }
            }
            FuzzyGroup::Lateral => self.l_n,
            FuzzyGroup::Labiodental => self.f_h,
        }
    }
}

fn ends_with(text: &str, suffix: &str) -> bool {
    text.as_bytes().ends_with(suffix.as_bytes())
}

fn starts_with(text: &str, prefix: &str) -> bool {
    text.as_bytes().starts_with(prefix.as_bytes())
}

/// 预展开好的表，下标即 `SylId`。构造一次，按键路径只读。
#[derive(Clone, Debug)]
pub struct FuzzyTable {
    rows: Vec<Variants>,
    config: FuzzyConfig,
    toggles: FuzzyToggles,
}

impl FuzzyTable {
    /// 按配置把全部音节展开一遍。**只在引擎构造期调用**，允许分配。
    ///
    /// 等价于所有逐条开关都打开：旧调用方的行为不变。
    #[must_use = "返回的是要交给格子的表"]
    pub fn new(config: &FuzzyConfig) -> Self {
        Self::new_with_toggles(config, FuzzyToggles::all())
    }

    /// 同上，再按逐条开关过滤。设置界面改的是这一层。
    #[must_use = "返回的是要交给格子的表"]
    pub fn new_with_toggles(config: &FuzzyConfig, toggles: FuzzyToggles) -> Self {
        let rows = (0..syllable::COUNT as SylId)
            .map(|id| {
                let mut var = Variants::identity(id);
                let Some(text) = syllable::text_of(id) else {
                    return var;
                };
                for group in ALL_GROUPS {
                    let rule = config.rule(group);
                    if !rule.enabled {
                        continue;
                    }
                    for alt in group.alternatives(text) {
                        if !toggles.allows(group, text, &alt) {
                            continue;
                        }
                        if let Some(alt_id) = syllable::id_of(&alt) {
                            if alt_id != id {
                                var.push(alt_id, rule.penalty);
                            }
                        }
                    }
                }
                var
            })
            .collect();
        Self {
            rows,
            config: *config,
            toggles,
        }
    }

    /// 按键路径上的唯一入口：这个音节要试哪几条。
    #[must_use = "返回的就是要展开的变体"]
    #[inline]
    pub fn variants(&self, id: SylId) -> &Variants {
        // 越界只可能来自上游 bug；宁可不模糊，也不要读到别人的行。
        self.rows.get(usize::from(id)).unwrap_or(&self.rows[0])
    }

    /// 建表时的配置。
    #[must_use = "调用方要的是这份配置"]
    pub fn config(&self) -> FuzzyConfig {
        self.config
    }

    /// 建表时用的逐条开关。
    #[must_use = "调用方要的是这份开关"]
    pub fn toggles(&self) -> FuzzyToggles {
        self.toggles
    }

    /// 至少产生过一条变体的音节数。可观测性数字：
    /// 全关时它必须是 0，全开时为 0 则说明规则一个音节都没命中、配置等于白给。
    #[must_use = "这是可观测性数字"]
    pub fn expanded_syllables(&self) -> usize {
        self.rows.iter().filter(|v| v.count() > 1).count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(s: &str) -> SylId {
        syllable::id_of(s).unwrap_or_else(|| panic!("{s} 不是合法音节"))
    }

    /// 不含第 0 条（自身）。
    fn alt_ids(v: &Variants) -> Vec<SylId> {
        (1..v.count()).map(|i| v.get(i).0).collect()
    }

    fn default_table() -> FuzzyTable {
        FuzzyTable::new(&FuzzyConfig::default())
    }

    #[test]
    fn first_entry_is_the_syllable_itself_at_zero_cost() {
        let table = FuzzyTable::new(&FuzzyConfig::all_on());
        let v = table.variants(id("zhong"));
        assert!(v.count() >= 1, "至少要有自己这一条");
        assert_eq!(v.get(0), (id("zhong"), 0.0), "第 0 条必须是原样且不加代价");
    }

    #[test]
    fn retroflex_maps_both_directions() {
        let table = default_table();
        assert!(alt_ids(table.variants(id("zhong"))).contains(&id("zong")));
        assert!(alt_ids(table.variants(id("zong"))).contains(&id("zhong")));
        assert!(
            table.variants(id("zong")).get(1).1 > 0.0,
            "变体必须带上该组的惩罚分"
        );
    }

    #[test]
    fn nasal_covers_the_five_spec_pairs() {
        let table = default_table();
        // Spec 那张表写的是**韵母**（an/ang、en/eng、in/ing、ian/iang、uan/uang），
        // 而音节表里只有**完整音节**：裸的 `in`/`ing`/`iang`/`uang` 不是合法键
        // （正规写法是 `yin`/`ying`/`yang`/`wang`）。照 Spec 字面把韵母当键去查，
        // 会得到一批永远命中不了的死规则 —— 所以这里用真实完整音节覆盖同五个韵母对。
        for (n, ng) in [
            ("an", "ang"),
            ("en", "eng"),
            ("yin", "ying"),
            ("jian", "jiang"),
            ("guan", "guang"),
        ] {
            assert!(
                alt_ids(table.variants(id(n))).contains(&id(ng)),
                "{n} 应展开出 {ng}"
            );
            assert!(
                alt_ids(table.variants(id(ng))).contains(&id(n)),
                "{ng} 应展开出 {n}"
            );
        }
        // 反向也要挡住：`pian` 按 -n→-ng 生成 `piang`，它不是合法音节，必须被丢掉。
        // 注意不能写 `id("piang")` —— 那个辅助函数对非法音节是直接 panic 的。
        let v = table.variants(id("pian"));
        let alts: Vec<&str> = (1..v.count())
            .map(|i| syllable::text_of(v.get(i).0).unwrap_or("<非法>"))
            .collect();
        assert!(
            !alts.contains(&"piang"),
            "非法变体必须被音节表挡掉，实际展开 {alts:?}"
        );
    }

    #[test]
    fn every_variant_is_a_real_syllable_and_never_the_input_itself() {
        // 非法替换（ong→on、un→ung 之类）必须被音节表挡掉；自身也不能作为"变体"重复占槽。
        let table = FuzzyTable::new(&FuzzyConfig::all_on());
        for raw in 0..syllable::COUNT as SylId {
            let v = table.variants(raw);
            let mut texts = vec![syllable::text_of(raw).unwrap()];
            for i in 1..v.count() {
                let (alt_id, penalty) = v.get(i);
                let text = syllable::text_of(alt_id)
                    .unwrap_or_else(|| panic!("变体 {alt_id} 不是合法音节，规则表绕过了音节表"));
                assert!(penalty > 0.0, "变体 {text} 没带惩罚分");
                assert!(
                    !texts.contains(&text),
                    "同一音节展开出 {text} 两次，白占预算"
                );
                texts.push(text);
            }
        }
    }

    #[test]
    fn disabled_config_expands_nothing() {
        // Spec 回归红线的这一半：关掉模糊音，格子看到的必须只有原样一条。
        let table = FuzzyTable::new(&FuzzyConfig {
            nasal: GroupRule::OFF,
            retroflex: GroupRule::OFF,
            lateral: GroupRule::OFF,
            labiodental: GroupRule::OFF,
        });
        assert_eq!(table.expanded_syllables(), 0, "全关时不该有任何音节被展开");
        for raw in 0..syllable::COUNT as SylId {
            assert_eq!(
                table.variants(raw).count(),
                1,
                "音节 {raw} 在全关时应只有原样一条"
            );
        }
    }

    #[test]
    fn lateral_and_labiodental_are_off_by_default() {
        let table = default_table();
        assert!(
            !alt_ids(table.variants(id("lu"))).contains(&id("nu")),
            "边鼻音默认关"
        );
        assert!(
            !alt_ids(table.variants(id("fu"))).contains(&id("hu")),
            "唇齿音默认关"
        );
        let all = FuzzyTable::new(&FuzzyConfig::all_on());
        assert!(alt_ids(all.variants(id("lu"))).contains(&id("nu")));
        assert!(alt_ids(all.variants(id("fu"))).contains(&id("hu")));
        // l→n 与 l→r 都在，但不该有 n→r（那是把两组关系传递闭包了）
        assert!(!alt_ids(all.variants(id("ni"))).contains(&id("ri")));
    }

    #[test]
    fn expansion_respects_the_variant_cap_and_is_nonempty() {
        let table = FuzzyTable::new(&FuzzyConfig::all_on());
        for raw in 0..syllable::COUNT as SylId {
            assert!(
                table.variants(raw).count() <= MAX_VARIANTS,
                "音节 {raw} 展开超出上限"
            );
        }
        assert!(
            table.expanded_syllables() > 0,
            "一条都没展开说明规则没命中任何音节，配置等于白给"
        );
    }

    #[test]
    fn all_toggles_reproduce_the_old_table() {
        let old = FuzzyTable::new(&FuzzyConfig::all_on());
        let new = FuzzyTable::new_with_toggles(&FuzzyConfig::all_on(), FuzzyToggles::all());
        assert_eq!(old.toggles(), new.toggles());
        for raw in 0..syllable::COUNT as SylId {
            assert_eq!(alt_ids(old.variants(raw)), alt_ids(new.variants(raw)));
        }
    }

    #[test]
    fn nasal_master_off_leaves_only_the_selected_final_pair() {
        let toggles = FuzzyToggles {
            n_ng: false,
            an_ang: true,
            en_eng: false,
            in_ing: false,
            ..FuzzyToggles::default()
        };
        let table = FuzzyTable::new_with_toggles(&FuzzyConfig::default(), toggles);
        assert!(alt_ids(table.variants(id("an"))).contains(&id("ang")));
        assert!(!alt_ids(table.variants(id("en"))).contains(&id("eng")));
        assert!(!alt_ids(table.variants(id("yin"))).contains(&id("ying")));
    }

    #[test]
    fn retroflex_letters_are_switchable_one_by_one() {
        let toggles = FuzzyToggles {
            z_zh: true,
            c_ch: false,
            s_sh: false,
            ..FuzzyToggles::default()
        };
        let table = FuzzyTable::new_with_toggles(&FuzzyConfig::default(), toggles);
        assert!(alt_ids(table.variants(id("zhong"))).contains(&id("zong")));
        assert!(!alt_ids(table.variants(id("chi"))).contains(&id("ci")));
        assert!(!alt_ids(table.variants(id("shi"))).contains(&id("si")));
    }

    #[test]
    fn lateral_and_labiodental_follow_their_own_switches() {
        let toggles = FuzzyToggles {
            l_n: false,
            f_h: true,
            ..FuzzyToggles::default()
        };
        let table = FuzzyTable::new_with_toggles(&FuzzyConfig::all_on(), toggles);
        assert!(!alt_ids(table.variants(id("lu"))).contains(&id("nu")));
        assert!(alt_ids(table.variants(id("fu"))).contains(&id("hu")));
    }

    #[test]
    fn every_toggle_off_expands_nothing_even_when_groups_are_on() {
        let toggles = FuzzyToggles {
            n_ng: false,
            an_ang: false,
            en_eng: false,
            in_ing: false,
            l_n: false,
            z_zh: false,
            c_ch: false,
            s_sh: false,
            f_h: false,
        };
        let table = FuzzyTable::new_with_toggles(&FuzzyConfig::all_on(), toggles);
        assert_eq!(table.expanded_syllables(), 0);
    }
}
