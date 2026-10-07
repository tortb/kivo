//! rime-ice `*.dict.yaml` 的**离线**解析层。
//!
//! 只处理词库文件实际用到的 YAML 子集：`---` 与 `...` 之间的扁平 `key: value` 头部，
//! 加上正文的 `词<TAB>拼音<TAB>权重`。头部里出现嵌套、列表或缩进时**直接报错**，
//! 不猜语义 —— 静默误读头部比失败更糟（会改变 `sort` 之类的行为）。

use std::fmt;
use std::path::Path;

/// 头部解析错误。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParseError {
    /// 读文件失败。
    Io(String),
    /// 头部起始处缺少 `---`。
    MissingDocStart,
    /// 头部出现缩进续行（YAML 嵌套结构）。
    NestedLine(String),
    /// 头部某行不是 `key: value` 标量。
    BadHeaderLine(String),
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "读取词库失败: {e}"),
            Self::MissingDocStart => write!(f, "文件开头不是 `---`，不像 rime 词库"),
            Self::NestedLine(l) => write!(f, "头部出现嵌套行（不支持）: {l}"),
            Self::BadHeaderLine(l) => write!(f, "头部行不是 `key: value`: {l}"),
        }
    }
}

impl std::error::Error for ParseError {}

impl From<std::io::Error> for ParseError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e.to_string())
    }
}

/// YAML 头部里我们关心的字段。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Head {
    /// `name:`，同时用作源文件编号的依据。
    pub name: String,
    /// `version:`。
    pub version: String,
    /// `sort:`，rime-ice 的词库都是 `by_weight`。
    pub sort: String,
    /// 其余键，原样保留以便写进报告（不解释语义）。
    pub other: Vec<String>,
}

/// 一行正文。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RawLine<'a> {
    /// 词语文本。
    pub text: &'a str,
    /// 拼音串（空格分隔的音节）。
    pub pinyin: &'a str,
    /// 第 3 列权重；缺列或空串为 `None`。
    pub weight: Option<&'a str>,
    /// 第 4 列及以后是否存在（存在则记入 `EXTRA_COLUMNS` 统计，内容忽略）。
    pub has_extra_columns: bool,
}

/// 跳过的正文行。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Skip {
    /// 空行或仅空白。
    Blank,
    /// `#` 注释行。
    Comment,
    /// 没有 TAB，即只有词、没有拼音。
    NoPinyin,
}

/// 一个已读入内存的词库源文件。
pub struct DictSource {
    /// 文件路径的最后一个组件名。
    pub file_name: String,
    /// YAML 头部。
    pub head: Head,
    /// 正文起始的字节偏移。
    body_start: usize,
    text: String,
}

impl DictSource {
    /// 读文件并解析头部。
    pub fn load(path: &Path) -> Result<Self, ParseError> {
        let text = std::fs::read_to_string(path)?;
        let file_name = path
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        Self::from_text(file_name, text)
    }

    /// 从字符串解析（测试用，避免落盘）。
    ///
    /// rime-ice 的实际文件在 `---` 之前还有若干 `# Rime dictionary` 之类的注释行，
    /// 所以这里先跳过空行与 `#` 注释，再要求文档起始标记。
    pub fn from_text(file_name: String, text: String) -> Result<Self, ParseError> {
        let mut head = Head::default();
        let mut body_start: Option<usize> = None;
        let mut consumed = 0usize;
        let mut started = false;
        for line in text.split('\n') {
            let next = consumed + line.len() + 1;
            if !started {
                if line.trim().is_empty() || line.trim_start().starts_with('#') {
                    consumed = next;
                    continue;
                }
                if line.trim_end() != "---" {
                    return Err(ParseError::MissingDocStart);
                }
                started = true;
                consumed = next;
                continue;
            }
            if line.trim_end() == "..." {
                body_start = Some(next);
                break;
            }
            consumed = next;
            if line.is_empty() {
                continue;
            }
            if line.starts_with([' ', '\t', '-']) {
                return Err(ParseError::NestedLine(line.to_string()));
            }
            let Some((key, value)) = line.split_once(':') else {
                return Err(ParseError::BadHeaderLine(line.to_string()));
            };
            let key = key.trim();
            let value = value.trim().trim_matches('"');
            if key.is_empty() {
                return Err(ParseError::BadHeaderLine(line.to_string()));
            }
            match key {
                "name" => head.name = value.to_string(),
                "version" => head.version = value.to_string(),
                "sort" => head.sort = value.to_string(),
                other => head.other.push(other.to_string()),
            }
        }
        let body_start = body_start.ok_or(ParseError::BadHeaderLine(
            "头部没有 `...` 结束标记".to_string(),
        ))?;
        Ok(Self {
            file_name,
            head,
            body_start,
            text,
        })
    }

    /// 正文迭代器：`Ok` 是词条行，`Err` 是跳过原因。
    pub fn lines(&self) -> impl Iterator<Item = Result<RawLine<'_>, Skip>> + '_ {
        self.text[self.body_start..].lines().map(|line| {
            if line.trim().is_empty() {
                return Err(Skip::Blank);
            }
            if line.starts_with('#') {
                return Err(Skip::Comment);
            }
            let mut parts = line.split('\t');
            let text = parts.next().unwrap_or("");
            let Some(pinyin) = parts.next() else {
                return Err(Skip::NoPinyin);
            };
            let weight = parts.next().filter(|w| !w.trim().is_empty());
            let has_extra_columns = parts.next().is_some();
            Ok(RawLine {
                text,
                pinyin,
                weight,
                has_extra_columns,
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn src(body: &str) -> DictSource {
        DictSource::from_text(
            "t.dict.yaml".to_string(),
            format!("---\nname: t\nversion: \"1.0\"\nsort: by_weight\nuse_preset_vocabulary: true\n...\n{body}"),
        )
        .expect("可解析")
    }

    #[test]
    fn parses_flat_header_and_keeps_unknown_keys() {
        let s = src("你好\tni hao\t100\n");
        assert_eq!(s.head.name, "t");
        assert_eq!(s.head.version, "1.0");
        assert_eq!(s.head.sort, "by_weight");
        assert_eq!(s.head.other, vec!["use_preset_vocabulary"]);
    }

    #[test]
    fn rejects_nested_header_and_missing_markers() {
        let e = DictSource::from_text(
            "x".to_string(),
            "---\nname: x\n import: nested\n...\n".to_string(),
        )
        .err();
        assert!(matches!(e, Some(ParseError::NestedLine(_))));
        let e = DictSource::from_text("x".to_string(), "词\tpin\t1\n".to_string()).err();
        assert_eq!(e, Some(ParseError::MissingDocStart));
        let e =
            DictSource::from_text("x".to_string(), "---\nname: x\n词\tpin\t1\n".to_string()).err();
        assert!(matches!(e, Some(ParseError::BadHeaderLine(_))));
    }

    #[test]
    fn accepts_comment_lines_before_doc_start() {
        // rime-ice 的 cn_dicts 文件真实开头是这样的注释块，必须能解析
        let s = DictSource::from_text(
            "base.dict.yaml".to_string(),
            "# Rime dictionary\n# encoding: utf-8\n#\n# https://github.com/iDvel/rime-ice\n---\nname: base\nversion: \"1.0\"\nsort: by_weight\n...\n中\tzhong\t4\n".to_string(),
        )
        .expect("可解析");
        assert_eq!(s.head.name, "base");
        assert_eq!(s.head.version, "1.0");
        assert_eq!(s.head.sort, "by_weight");
        let got: Vec<_> = s.lines().collect();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].as_ref().expect("中").text, "中");
    }

    #[test]
    fn classifies_body_lines() {
        let s = src("\n  \n# 注释\n中\tzhong\t4\n好\thao\t\n你\t\n无拼音行\n词\tpin\t9\t备注\n");
        let raw: Vec<_> = s.lines().collect();
        let got: Vec<String> = raw
            .iter()
            .map(|r| match r {
                Ok(l) => format!("entry:{}", l.text),
                Err(Skip::Blank) => "blank".to_string(),
                Err(Skip::Comment) => "comment".to_string(),
                Err(Skip::NoPinyin) => "nopinyin".to_string(),
            })
            .collect();
        // 一次收集多个，断言顺序与分类
        assert_eq!(
            got,
            vec![
                "blank".to_string(), // 空行
                "blank".to_string(), // 仅空白
                "comment".to_string(),
                "entry:中".to_string(),
                "entry:好".to_string(), // 权重空串 => None
                "entry:你".to_string(), // 只有词+拼音，仍算 entry（拼音非空）
                "nopinyin".to_string(),
                "entry:词".to_string(),
            ]
        );
        let weightless = raw[4].as_ref().expect("好");
        assert_eq!(weightless.weight, None);
        let extra = raw[7].as_ref().expect("词");
        assert!(extra.has_extra_columns);
    }
}
