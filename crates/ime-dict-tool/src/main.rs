//! `ime-dict-tool` CLI：`build` / `verify` / `inspect` / `header`。
//!
//! 参数解析手写，不引入 `clap`：本工具只有四个子命令、几个开关，
//! 而 clap 会带来一串传递依赖（理由与许可证见 `docs/phase-2.md` §4）。

use std::path::PathBuf;
use std::process::ExitCode;

use ime_core::dict::{Dict, FLAG_NO_EXPLICIT_WEIGHT, FLAG_SINGLE_CHAR};
use ime_core::syllable;

use ime_dict_tool::build::Discard;
use ime_dict_tool::parse::DictSource;
use ime_dict_tool::{build, report, verify, write_out, DEFAULT_DICT_DIR, DEFAULT_SOURCES};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(cmd) = args.first() else {
        usage();
        return ExitCode::from(2);
    };
    let rest = &args[1..];
    let code = match cmd.as_str() {
        "build" => cmd_build(rest),
        "verify" => cmd_verify(rest),
        "inspect" => cmd_inspect(rest),
        "header" => cmd_header(rest),
        "-h" | "--help" | "help" => {
            usage();
            Ok(())
        }
        other => {
            eprintln!("未知子命令 {other}");
            usage();
            Err(2)
        }
    };
    match code {
        Ok(()) => ExitCode::SUCCESS,
        Err(code) => ExitCode::from(code),
    }
}

fn usage() {
    eprintln!(
        "用法:
  ime-dict-tool build [-o <out.ridx>] [--bigram <out.bgram>] [--no-bigram] [--tag <来源标记>]
                      [--report <文本文件>] [<*.dict.yaml>...]
                      不给文件时默认 {DEFAULT_DICT_DIR}/{{{DEFAULT_SOURCES:?}}}
                      bigram 默认写到 -o 的同名 .bgram；--no-bigram 跳过训练（只出词库）
  ime-dict-tool verify <file.ridx>
  ime-dict-tool inspect <file.ridx> <拼音音节...> [--initials] [--char] [-n <条数>]
  ime-dict-tool header <file.ridx>"
    );
}

struct Flags {
    out: PathBuf,
    /// bigram 输出路径；`None` = 用 `-o` 同名换后缀 `.bgram`。
    bigram: Option<PathBuf>,
    /// `--no-bigram`：跳过训练（build 计时对照、或只想要词库时用）。
    no_bigram: bool,
    tag: String,
    report: Option<PathBuf>,
    inputs: Vec<PathBuf>,
}

fn parse_build_args(args: &[String]) -> Result<Flags, String> {
    let mut out = PathBuf::from("build/zh-rime-ice.ridx");
    let mut bigram = None;
    let mut no_bigram = false;
    let mut tag = String::new();
    let mut report = None;
    let mut inputs = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-o" | "--out" => {
                i += 1;
                let v = args.get(i).ok_or("-o 需要参数")?;
                out = PathBuf::from(v);
            }
            "--bigram" => {
                i += 1;
                let v = args.get(i).ok_or("--bigram 需要参数")?;
                bigram = Some(PathBuf::from(v));
            }
            "--no-bigram" => no_bigram = true,
            "--tag" => {
                i += 1;
                tag = args.get(i).ok_or("--tag 需要参数")?.clone();
            }
            "--report" => {
                i += 1;
                report = Some(PathBuf::from(args.get(i).ok_or("--report 需要参数")?));
            }
            other if other.starts_with('-') => return Err(format!("未知开关 {other}")),
            other => inputs.push(PathBuf::from(other)),
        }
        i += 1;
    }
    if inputs.is_empty() {
        let dir = PathBuf::from(DEFAULT_DICT_DIR);
        if !dir.is_dir() {
            return Err(format!(
                "{DEFAULT_DICT_DIR} 不存在；先运行 scripts/fetch-rime-ice.sh"
            ));
        }
        inputs = DEFAULT_SOURCES
            .iter()
            .map(|f| dir.join(f))
            .collect::<Vec<_>>();
        for p in &inputs {
            if !p.is_file() {
                return Err(format!("缺少输入 {}", p.display()));
            }
        }
    }
    if tag.is_empty() {
        tag = format!("rime-ice {}", dict_versions(&inputs));
    }
    Ok(Flags {
        out,
        bigram,
        no_bigram,
        tag,
        report,
        inputs,
    })
}

fn dict_versions(paths: &[PathBuf]) -> String {
    let mut v = Vec::new();
    for p in paths {
        if let Ok(s) = DictSource::load(p) {
            let name = if s.head.name.is_empty() {
                s.file_name.clone()
            } else {
                s.head.name.clone()
            };
            v.push(format!("{name}={}", s.head.version));
        }
    }
    if v.is_empty() {
        "unknown".to_string()
    } else {
        v.join(",")
    }
}

fn cmd_build(args: &[String]) -> Result<(), u8> {
    let f = parse_build_args(args).map_err(|e| {
        eprintln!("{e}");
        2
    })?;
    let built = build(&f.inputs, &f.tag).map_err(print_err)?;
    write_out(&f.out, &built.bytes).map_err(print_err)?;
    let text = report::render(&built);
    println!("{text}");
    println!("已写入 {}", f.out.display());
    if f.no_bigram {
        println!("已跳过 bigram 训练（--no-bigram）");
    } else if built.bigram.pairs == 0 {
        // 一个 pair 都没训出来（语料太小或全是单音节）：写个查不出东西的文件比不写更坑。
        println!(
            "未写 bigram：0 对转移（{} 次见证、{} 条字符数≠音节数被跳过）",
            built.bigram.witnesses, built.bigram.char_mismatch
        );
    } else {
        let path = f.bigram.unwrap_or_else(|| f.out.with_extension("bgram"));
        write_out(&path, &built.bigram.bytes).map_err(print_err)?;
        println!(
            "已写入 {}（{} 对转移 / {} 次见证 / {} 字节）",
            path.display(),
            built.bigram.pairs,
            built.bigram.witnesses,
            built.bigram.file_bytes
        );
    }
    if let Some(path) = f.report {
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir).map_err(print_err)?;
        }
        std::fs::write(&path, text).map_err(print_err)?;
        println!("报告已写入 {}", path.display());
    }
    let lost: usize = built
        .discarded
        .iter()
        .filter(|(d, _)| !matches!(d, Discard::WeightDefaulted))
        .map(|(_, n)| n)
        .sum();
    if built.entries == 0 {
        eprintln!("没有收录任何词条（丢弃 {lost} 条），检查输入");
        return Err(1);
    }
    Ok(())
}

fn cmd_verify(args: &[String]) -> Result<(), u8> {
    let path = args.first().ok_or(2u8)?;
    let bytes = std::fs::read(path).map_err(|e| {
        eprintln!("读取失败: {e}");
        1
    })?;
    match verify(&bytes) {
        Ok(msg) => {
            println!("{msg}");
            Ok(())
        }
        Err(e) => {
            eprintln!("校验失败: {e}");
            Err(1)
        }
    }
}

fn print_err<E: std::fmt::Display>(e: E) -> u8 {
    eprintln!("{e}");
    1
}

fn cmd_header(args: &[String]) -> Result<(), u8> {
    let Some(path) = args.first() else {
        usage();
        return Err(2);
    };
    let dict = Dict::open(&PathBuf::from(path)).map_err(print_err)?;
    let h = dict.header();
    println!("魔数/版本 : RIDX v{}", h.format_version);
    println!("flags     : {:#010x}", h.flags);
    println!("音节表    : {} 条", h.syllable_count);
    println!("词条      : {}", h.entry_count);
    println!("拼音键    : {}", h.key_count);
    println!("简拼键    : {}", h.initial_key_count);
    println!("单字对    : {}", h.char_pair_count);
    println!("生成时刻  : {}", h.generated_at_unix);
    println!("来源      : {}", h.source_tag());
    println!("body CRC  : {:#010x}", h.body_crc32);
    println!("文件大小  : {} 字节", dict.file_len());
    for (id, s) in h.sections.iter().enumerate() {
        println!(
            "  {:<10} offset=0x{:X} len={}",
            ime_dict_tool::build::Built::section_name(id),
            s.offset,
            s.len
        );
    }
    Ok(())
}

fn cmd_inspect(args: &[String]) -> Result<(), u8> {
    let Some(path) = args.first() else {
        usage();
        return Err(2);
    };
    let dict = Dict::open(&PathBuf::from(path)).map_err(print_err)?;
    let mut mode = Mode::Pinyin;
    let mut limit = 20usize;
    let mut query: Vec<String> = Vec::new();
    let rest = &args[1..];
    let mut i = 0;
    while i < rest.len() {
        match rest[i].as_str() {
            "--initials" => mode = Mode::Initials,
            "--char" => mode = Mode::Char,
            "-n" => {
                i += 1;
                let v = rest.get(i).ok_or(2u8)?;
                limit = v.parse().map_err(|_| 2u8)?;
            }
            other => query.push(other.to_string()),
        }
        i += 1;
    }
    if query.is_empty() {
        eprintln!("inspect 需要查询串");
        return Err(2);
    }
    match mode {
        Mode::Pinyin => {
            let joined = query.join(" ");
            let mut syls = Vec::new();
            let mut buf = [0u8; syllable::MAX_BYTES];
            for token in joined.split_whitespace() {
                let Some(n) = syllable::normalize(token, &mut buf) else {
                    eprintln!("无法规范化音节 {token}");
                    return Err(1);
                };
                let Ok(norm) = core::str::from_utf8(&buf[..n]) else {
                    return Err(1);
                };
                let Some(id) = syllable::id_of(norm) else {
                    eprintln!("{norm} 不在音节表");
                    return Err(1);
                };
                syls.push(id);
            }
            let Some(block) = dict.block(&syls) else {
                println!("{} → 无命中", joined);
                return Ok(());
            };
            println!(
                "{} → {} 条（权重降序，最多显示 {limit}）",
                joined,
                block.len()
            );
            for (i, e) in block.iter().take(limit).enumerate() {
                show(i + 1, e);
            }
        }
        Mode::Initials => {
            let key = query.concat();
            let Some(entries) = dict.initials_entries(key.as_bytes()) else {
                println!("{key} → 无命中（简拼）");
                return Ok(());
            };
            println!("{key} → 简拼命中（最多显示 {limit}）");
            for (i, e) in entries.take(limit).enumerate() {
                show(i + 1, e);
            }
        }
        Mode::Char => {
            let text = query.concat();
            let mut it = text.chars();
            let (Some(c), None) = (it.next(), it.next()) else {
                eprintln!("--char 只接受单个汉字");
                return Err(2);
            };
            let Some(entries) = dict.char_entries(c) else {
                println!("{c} → 单字索引无命中");
                return Ok(());
            };
            println!("{c} → 全部读音（同一字内权重降序，最多显示 {limit}）");
            for (i, e) in entries.take(limit).enumerate() {
                let py: Vec<String> = (0..e.syllable_count())
                    .filter_map(|k| e.syllable(k))
                    .filter_map(syllable::text_of)
                    .map(String::from)
                    .collect();
                show(i + 1, e);
                println!("        拼音: {}", py.join(" "));
            }
        }
    }
    Ok(())
}

enum Mode {
    Pinyin,
    Initials,
    Char,
}

fn show(idx: usize, e: ime_core::dict::Entry<'_>) {
    let mut marks = String::new();
    if e.flags & FLAG_SINGLE_CHAR != 0 {
        marks.push_str("[字]");
    }
    if e.flags & FLAG_NO_EXPLICIT_WEIGHT != 0 {
        marks.push_str("[缺权重]");
    }
    println!(
        "{idx:>3}. {} {:>10} src={} {}",
        e.text,
        e.weight,
        e.source,
        marks.trim_end()
    );
}
