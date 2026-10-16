//! 构建统计报告的固定文本格式（写进 `docs/phase-2.md` 与 CI 产物）。

use std::fmt::Write as _;

use crate::build::{Built, Discard};

/// 所有清洗规则，含计数为 0 的，报告里必须逐条出现（总 Spec 阶段 2：
/// 「清洗规则需在报告中显式列出」）。
pub const ALL_DISCARDS: [Discard; 10] = [
    Discard::SourceHasNoPinyin,
    Discard::MissingPinyinColumn,
    Discard::EmptyPinyin,
    Discard::UnknownSyllable,
    Discard::TooManySyllables,
    Discard::BadText,
    Discard::BadWeight,
    Discard::WeightDefaulted,
    Discard::DuplicateMerged,
    Discard::InitialsTrimmed,
];

fn kib(bytes: usize) -> String {
    format!("{:.1} KiB", bytes as f64 / 1024.0)
}

fn mib(bytes: usize) -> String {
    format!("{:.1} MiB", bytes as f64 / 1024.0 / 1024.0)
}

/// 渲染报告。
#[must_use = "报告文本需要被输出"]
pub fn render(b: &Built) -> String {
    let mut s = String::new();
    let _ = writeln!(s, "词库构建报告");
    let _ = writeln!(s, "==============");
    let _ = writeln!(s, "耗时          : {} ms", b.elapsed_ms);
    let _ = writeln!(
        s,
        "产物体积      : {} ({} 字节)",
        mib(b.file_bytes),
        b.file_bytes
    );
    let _ = writeln!(s, "词条总数      : {}", b.entries);
    let _ = writeln!(s, "唯一拼音键    : {}", b.keys);
    let _ = writeln!(s, "简拼键        : {}", b.initial_keys);
    let _ = writeln!(s, "单字读音对    : {}", b.char_pairs);
    let _ = writeln!(s, "空行/注释跳过 : {}", b.skipped_lines);
    let avg = if b.entries > 0 {
        b.file_bytes as f64 / b.entries as f64
    } else {
        0.0
    };
    let _ = writeln!(s, "平均每条      : {avg:.2} 字节");

    let _ = writeln!(s);
    let _ = writeln!(s, "清洗规则计数（C1–C10，逐条列出，0 也保留）");
    let _ = writeln!(s, "------------------------------------------");
    let mut total_lost = 0usize;
    for d in ALL_DISCARDS {
        let n = *b.discarded.get(&d).unwrap_or(&0);
        if matches!(d, Discard::WeightDefaulted) {
            let _ = writeln!(s, "{d:<32} {n:>10}  （未丢弃）");
        } else {
            total_lost += n;
            let _ = writeln!(s, "{d:<32} {n:>10}");
        }
    }
    let _ = writeln!(s, "累计丢弃      : {total_lost}");

    let _ = writeln!(s);
    let _ = writeln!(
        s,
        "源文件                        name      version                 正文行    收录    缺权重  多余列"
    );
    for f in &b.files {
        let _ = writeln!(
            s,
            "{:<28} {:<8} {:<22} {:>9} {:>9} {:>8} {:>7}",
            f.file, f.name, f.version, f.body_lines, f.kept, f.weight_defaulted, f.extra_columns
        );
    }

    let _ = writeln!(s);
    let _ = writeln!(s, "段布局");
    let _ = writeln!(s, "------");
    for (id, sec) in b.sections.iter().enumerate() {
        let _ = writeln!(
            s,
            "{:<12} offset=0x{offset:X} len={} ({})",
            Built::section_name(id),
            sec.len,
            kib(sec.len as usize),
            offset = sec.offset
        );
    }

    // bigram：同一次 build 顺手训出来的 `.bgram`（阶段 3 任务 3）。数字全部来自训练器现算。
    let _ = writeln!(s);
    let _ = writeln!(
        s,
        "bigram（语料=词库自身：多音节词条按音节/字符边界切成两个已收录的词）"
    );
    let _ = writeln!(
        s,
        "----------------------------------------------------------------------"
    );
    let _ = writeln!(s, "落盘转移条数  : {}", b.bigram.pairs);
    let _ = writeln!(s, "见证次数      : {}", b.bigram.witnesses);
    let _ = writeln!(s, "有出边的左词数: {}", b.bigram.left_words);
    let _ = writeln!(s, "增益≤0 未落盘 : {}", b.bigram.zero_gain);
    let _ = writeln!(
        s,
        "跳过          : {} 条单音节、{} 条字符数≠音节数、{} 条块内序号>255",
        b.bigram.single_syllable, b.bigram.char_mismatch, b.bigram.beyond_index_cap
    );
    let _ = writeln!(
        s,
        "量化上限      : ln {}",
        ime_core::score::DEFAULT_BIGRAM_CAP
    );
    let _ = writeln!(s, "训练耗时      : {} ms", b.bigram.elapsed_ms);
    let _ = writeln!(
        s,
        "产物体积      : {} ({} 字节)",
        mib(b.bigram.file_bytes),
        b.bigram.file_bytes
    );
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::build::FileStat;
    use ime_core::dict::Section;

    fn sample() -> Built {
        let mut discarded = std::collections::BTreeMap::new();
        discarded.insert(Discard::SourceHasNoPinyin, 981_543);
        discarded.insert(Discard::WeightDefaulted, 41_448);
        Built {
            bytes: Vec::new(),
            files: vec![FileStat {
                file: "base.dict.yaml".to_string(),
                name: "base".to_string(),
                version: "2024-06-17".to_string(),
                body_lines: 100,
                kept: 99,
                weight_defaulted: 1,
                extra_columns: 0,
            }],
            discarded,
            skipped_lines: 7,
            entries: 99,
            keys: 90,
            initial_keys: 12,
            char_pairs: 30,
            sections: [Section::default(); 6],
            elapsed_ms: 1234,
            file_bytes: 2048,
            bigram: crate::bigram::Trained {
                pairs: 42,
                witnesses: 77,
                left_words: 30,
                ..crate::bigram::Trained::default()
            },
        }
    }

    #[test]
    fn report_lists_every_cleaning_rule_even_when_zero() {
        let text = render(&sample());
        for d in ALL_DISCARDS {
            assert!(text.contains(&d.to_string()), "报告缺少规则 {d}");
        }
        assert!(text.contains("981543") || text.contains("981,543"));
        assert!(text.contains("累计丢弃"));
    }

    #[test]
    fn report_shows_sizes_and_sections() {
        let text = render(&sample());
        assert!(text.contains("2.0 KiB (2048 字节)") || text.contains("0.0 MiB (2048 字节)"));
        assert!(text.contains("词条块区"));
        assert!(text.contains("12.34") || text.contains("1234 ms"));
    }

    /// bigram 的数字必须进报告：验收要看的就是"到底训出了多少对"。
    #[test]
    fn report_shows_bigram_counters() {
        let text = render(&sample());
        assert!(text.contains("落盘转移条数  : 42"), "{text}");
        assert!(text.contains("见证次数      : 77"));
        assert!(text.contains("有出边的左词数: 30"));
    }
}
