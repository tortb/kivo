#!/usr/bin/env python3
"""生成 `crates/ime-core/src/syllable_table.rs`：带调拼音音节 id → 文本 的常量表。

数据来源（可复现）：
  third_party/rime-ice  commit da1fbe602e38f26db846fa10120ee64c2b0324c0
  的 cn_dicts/{base,ext,41448,8105,others}.dict.yaml 中出现过的全部纯 a-z 音节，
  再并上数据里没有、但需要支持的边缘音节（见 EXTRA）。

用法：python3 scripts/gen_syllable_table.py
"""

from __future__ import annotations

import pathlib
import re
import sys

COMMIT = "da1fbe602e38f26db846fa10120ee64c2b0324c0"
DICT_DIR = pathlib.Path(__file__).resolve().parent.parent / "third_party/rime-ice/cn_dicts"
OUT = pathlib.Path(__file__).resolve().parent.parent / "crates/ime-core/src/syllable_table.rs"

# tencent.dict.yaml 不参与：它整本没有拼音列（见 docs/phase-2.md 清洗规则 C1）。
SOURCES = ["base.dict.yaml", "ext.dict.yaml", "41448.dict.yaml", "8105.dict.yaml", "others.dict.yaml"]

# Spec 点名的边缘情况 + 数据里只出现在注释行（rime-ice 把它们挪进了 custom_phrase.txt）
# 的独立音节。证据：8105.dict.yaml 正文被注释掉的 `# 嗯 ng` / `# 呣 m` / `# 噷 hm` 等行。
# 不加进表的话，阶段 3 切分就接不住这些合法输入，用户自定义词典也写不进去。
EXTRA = ["ng", "n", "m", "hm", "hng", "ê"]

SYL_RE = re.compile(r"^[a-z]+$")
MAX_BYTES = 7


def collect() -> list[str]:
    syllables: set[str] = set()
    for name in SOURCES:
        path = DICT_DIR / name
        if not path.is_file():
            sys.exit(f"缺少输入 {path}；先运行 scripts/fetch-rime-ice.sh")
        in_body = False
        for line in path.read_text(encoding="utf-8").splitlines():
            if not in_body:
                in_body = line == "..."
                continue
            if not line.strip() or line.startswith("#"):
                continue
            parts = line.split("\t")
            if len(parts) < 2:
                continue
            for token in parts[1].split(" "):
                token = token.strip()
                if token and SYL_RE.match(token) and len(token.encode()) <= MAX_BYTES:
                    syllables.add(token)
    return sorted(syllables | set(EXTRA))


def render(syllables: list[str]) -> str:
    longest = max(syllables, key=len)
    lines = []
    for i in range(0, len(syllables), 6):
        rows = " ".join(f'"{s}",' for s in syllables[i : i + 6])
        lines.append(f"    {rows}")
    body = "\n".join(lines)
    return f"""//! 拼音音节表（自动生成，**不要手改**）。
//!
//! 生成脚本：`scripts/gen_syllable_table.py`
//! 数据来源：rime-ice commit `{COMMIT}` 的 `cn_dicts/*`（不含无注音的 tencent），
//! 并上脚本 `EXTRA` 里补的边缘音节 `{", ".join(EXTRA)}`。
//!
//! 修改后请重新运行脚本，并保持 id 单调稳定：id 会被写进二进制词库，
//! 换表必须重新构建词库文件（`ime-dict-tool build` 会校验音节数量）。

#![allow(clippy::redundant_static_lifetimes)]

/// 最长音节的字节数（当前是 `{longest}`）。
pub const MAX_SYLLABLE_BYTES: usize = {MAX_BYTES};

/// 全部合法音节，按字典序排列，下标即音节 id。
pub static SYLLABLES: &[&str; {len(syllables)}] = &[
{body}
];
"""


def main() -> None:
    syllables = collect()
    OUT.write_text(render(syllables), encoding="utf-8")
    print(f"写入 {OUT}: {len(syllables)} 个音节")


if __name__ == "__main__":
    main()
