# Changelog

## [0.2.0] - 2026-10-31

候选窗重构（Spec：拼音输入法前端重构）：

- 新的双胶囊候选窗：输入条 + 候选条，按参考图（深蓝 / 粉紫）重绘；品牌图标、键盘、设置、箭头全部为可替换 SVG。
- 深色 / 浅色两套主题；`theme.toml` 集中管理颜色、尺寸、字体、动效；支持 `auto` 跟随
  xdg-desktop-portal 的 `color-scheme`，并在运行时切换。
- 选词交互：数字选词、空格/回车/Esc、`-`/`=`/`,`/`.`/PgUp/PgDn/方向键、Tab/上下移动高亮、
  鼠标悬停/点击/滚轮、部分上屏（`你好` + `ma`）、中英 Shift 切换。
- 组合中按标点：有候选时先把高亮候选与全角标点合成一条 commit 上屏（Spec §3.1），
  可用 `[ui].punctuation_commits_candidate = false` 恢复旧行为。
- 切换应用/失焦：收到 `zwp_input_method_v2.deactivate` 后清空组合并向应用提交空预编辑，
  候选窗淡出后 `unmap`；回焦后可继续输入（无头 sway 双窗口 E2E 验证）。
- 防闪烁：事件批末只画最新一帧；内容不变不提交；wl_shm 双缓冲 + damage；出现淡入 100ms、
  高亮滑移 120ms（可配置，连续慢帧自动关闭）；输入过程中不重播出现动画。
- HiDPI：`wp_fractional_scale_v1` + `wp_viewporter`，按合成器建议的倍率渲染物理像素。
- 配置热重载：每秒最多一次 mtime 检查；主题/字体/圆角/透明度/键位改完保存即生效。
- 随包字体：JetBrains Mono（拉丁）+ Noto Sans CJK（中文，思源同源字形），干净系统不依赖系统字体。
- 打包：通用 tarball + 安装/卸载脚本、Debian `.deb`、Arch `.pkg.tar.zst`（另附 PKGBUILD 供 makepkg 复现）。
- 测试：按键/翻页/部分上屏/索引换算单测、深浅主题像素基线回归、渲染 P50/P99 基准、
  sway 嵌套会话 11 步端到端脚本（含双窗口失焦收窗、双输出混合缩放、连打压测）、
  鼠标 4 步 E2E（`examples/vptr` 虚拟指针：悬停高亮、点击选词且焦点留在目标应用、滚轮翻页）；
  foot / Chrome 151 / GTK3 原生应用真跑通过。
- X11 会话启动时明确提示“本版本没有 X11/XIM 前端”，以非 0 退出，不再只给一条
  含糊的 Wayland 连接错误。

## [0.1.0] - 2026-10-17

- 引擎、词库、Wayland input-method-v2 前端、离线候选窗渲染的基础版本。

