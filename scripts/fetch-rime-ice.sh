#!/usr/bin/env bash
# 拉取（并锁定）rime-ice 词库到 third_party/rime-ice。
#
# 许可证路线 A（见 LICENSE_DECISION.md）允许词库随本项目分发；
# 这里仍用「固定 commit + 稀疏检出 + 不入 git」的方式，原因有两个：
#   1. 45 MB 的 YAML 源文件进 git 会让 clone 变慢，而构建只需要它一次；
#   2. 打包（阶段 10）分发的是**构建产物 + 上游来源说明**，用脚本抓源码更容易核对 provenance。
# 如果你希望把 cn_dicts 直接提交进仓库（路线 A 允许），说一声即可改。
set -euo pipefail
cd "$(dirname "$0")/.."

# 更新这个数字即更新词库版本；同时要把 scripts/gen_syllable_table.py 里的 COMMIT 一起改掉。
readonly PINNED_COMMIT="da1fbe602e38f26db846fa10120ee64c2b0324c0"
readonly DEST="third_party/rime-ice"

mkdir -p third_party
if [[ ! -d "$DEST/.git" ]]; then
  git clone --filter=blob:none --no-checkout https://github.com/iDvel/rime-ice "$DEST"
fi
git -C "$DEST" fetch --quiet origin "$PINNED_COMMIT"
git -C "$DEST" sparse-checkout init --cone
git -C "$DEST" sparse-checkout set cn_dicts
git -C "$DEST" checkout --quiet "$PINNED_COMMIT"

echo "rime-ice @ $(git -C "$DEST" rev-parse HEAD)"
du -sh "$DEST/cn_dicts"
