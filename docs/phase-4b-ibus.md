# 阶段 4b：IBus 前端（GNOME / KDE 原生接入）—— 已完成，待真机验收

Spec 依据：用户在阶段 4 收尾前签字定下的子阶段——**在阶段 5 之前补 IBus 通道**。
动机来自一个硬事实：Mutter（GNOME）不实现 `zwp_input_method_manager_v2`，
Wayland 原生前端在 GNOME 里没有落点；而 GNOME 的输入法栈是 IBus。
本阶段让 RustIME 以一个真正的 IBus 引擎出现：GNOME 设置里能看到「RustIME 拼音」，
候选由 GNOME 原生渲染，中英切换仍是单击 Shift。

范围外（留给后续阶段）：KDE 的验证、英文模式下的完整行为打磨、指标上报。

## 1. IBus 1.5.34 协议勘察（全部按源码核实）

协议不是猜的：所有结论都在 `ibus-daemon` 1.5.34 的源码（`src/ibusimpl.c`、
`bus/inputcontext.c`、`bus/engineproxy.c`、`bus/panelproxy.c`、`src/ibusregistry.c`、
`src/ibusshare.c`）里逐行对过，并做了两个 /tmp 下的最小探针验证线上格式。

### 1.1 注册与生命周期

- 组件进程（我们）启动顺序：连总线 → 在 `/org/freedesktop/IBus/Factory` 提供
  `Factory` 接口 → `RequestName("org.freedesktop.IBus.RustIME")` →
  调 daemon 的 `RegisterComponent(v)`。daemon 按**组件名**匹配
  `NameOwnerChanged`（`bus_ibus_impl_component_name_owner_changed`），
  两者必须一字不差，所以 `COMPONENT_NAME` 常量只有一处。
- `RegisterComponent` 的线上参数签名是 `v`（一个 variant）。zbus 顶层
  `Structure` 会被扁平化（线上 `("a", 3u32)` 写的是 `su` 而不是 `(su)`），
  /tmp 原始字节探针确认过，序列化按 `&(Variant::new(component),)` 走。
- daemon 不为每个输入框起进程：它给每个 context 调
  `Factory.CreateEngine(name)`，我们返回一个新引擎对象的路径；
  `Service.Destroy` 到来时回收该对象。一个进程内可同时存在多个引擎实例，
  按键顺序由 `#[interface(..., spawn = false)]` 保证串行。
- 引擎对象上的 `ProcessKeyEvent(u,u,u)` 返回 `b`：`true` = 已处理。
  **IBus 没有显式的 "forward key" 请求**——返回 `false` 就等于交给应用。

### 1.2 全局引擎模式

1.5.34 里 `ibus->use_global_engine` 是写死 `TRUE` 的：`InputContext.SetEngine`
永远报 "Cannot set engines when use-global-engine is enabled"。GNOME 的行为是
对 daemon 调 `SetGlobalEngine("rustime")`。所以文档里不提供任何 SetEngine 路径。

### 1.3 组件 XML 与 registry 缓存

- daemon 默认 `-t auto`：**先读 registry 缓存**，缓存新鲜时不会重新扫描组件目录；
  排障时必须知道 `-t none`/`-t refresh` 或删缓存（见 §6 的激活步骤）。
- 组件目录 = 编译期固定的 `IBUS_DATA_DIR/component`（发行版是
  `/usr/share/ibus/component`）+ 环境变量 `IBUS_COMPONENT_PATH`（设置后**只**扫它）。
  用户级目录（`$XDG_DATA_HOME/ibus/component`）在 1.5.34 源码里被 `#if 0` 禁用，
  这就是 tarball 装 `~/.local` 无法启用 IBus 通道的原因，install.sh 会明确提示。
- 组件的 `<engines exec="…"/>` 由 daemon 执行并解析输出。我们用
  `ime-frontend-ibus --xml` 输出 `<engines>` 片段——引擎元数据只有
  `lib.rs::engines_xml` 一个事实来源，`RegisterComponent` 的动态路径与
  静态 XML 路径不可能悄悄漂移。

### 1.4 能力位与信号转发

- 位值（`ibustypes.h`）：PREEDIT=1<<0、AUXILIARY=1<<1、LOOKUP=1<<2、FOCUS=1<<3。
  客户端必须 `SetCapabilities(13)`，daemon 才会转发 `UpdateLookupTable` 并允许
  `FocusIn`。探针里 `caps=9` 时 "does not support focus"、`caps=13` 才收全信号。
- 引擎到应用三个信号：`CommitText(v)`、`UpdatePreeditText(v,u,b,u)`、
  `UpdateLookupTable(v,b)`。preedit 的 mode 位取 0（CLEAR）。
- 面板点选候选不是 InputContext 的方法：面板在
  `/org/freedesktop/IBus/Panel` 上发 `CandidateClicked(u,u,u)` 信号，
  daemon 的 panelproxy 按 well-known name 订阅，转发给聚焦 context 的引擎
  `CandidateClicked` 方法（`bus_input_context_candidate_clicked`）。

### 1.5 总线地址发现

daemon 不向引擎子进程注入 `IBUS_ADDRESS`。引擎按 libibus 的规则找地址文件：
`$XDG_CONFIG_HOME|~/.config/ibus/bus/<machine-id>-<host>-<display>`，
Wayland 下 host 固定 `unix`、display 取 `WAYLAND_DISPLAY` 原值；内容形如
`IBUS_ADDRESS=unix:path=…`，pid 行（可选）用于判过期。这套规则在
`service.rs` 里是纯函数 + 单测（`display_splitting_matches_libibus` 等 4 个）。

## 2. 架构：只做协议翻译，不 fork 引擎

```
ime-frontend-ibus/src/
  keymap.rs    keysym/state → KeyEvent（IBus 给的 keyval 已应用 shift，需要反查）
  session.rs   一次引擎激活的按键会话（Wayland state.rs 的语义镜像）
  setup.rs     Dicts / engine / make_fuzzy_table —— 与 Wayland loop_.rs 同一套装配
  variants.rs  手写 serde 的 IBus 线上结构（IBusText/IBusLookupTable/…）
  service.rs   zbus 接口：Factory/Service/Engine + 地址发现 + 注册与 Ping 守护
  lib.rs       常量、--xml 输出、setup_command
  main.rs      --ibus / --check / --xml
```

三条不容妥协的口径：

1. **引擎逻辑零复制**。所有拼音行为来自 `ime_core::ImeEngine`，两个前端
   各自只把 EngineOutput 翻译成自己的协议。装配参数（页容量、标点提交候选、
   模糊表、简拼）两边逐字段相同，`tests/consistency.rs` 用真实词库对一条
   80 个事件的按键序列**逐字节比对**上屏文本、preedit、候选页与
   "按下是否交给应用"。
2. **不吞键**。Wayland 前端靠主动转发表达直通；IBus 靠返回 `false`。session
   记账的规则是：按下返回 `false` 的 keycode，它的松开必须也返回 `false`
   （否则应用收到按下却收不到松开，修饰键会卡住）。引擎对松开通常返回
   `consumed = true`，所以返回值不能照抄 `consumed`。
3. **信号只在变化时发**。session 维护 preedit 与候选页镜像，避免每次按键
   都重发相同内容（GNOME 的渲染路径对无变化刷新最敏感）。翻页时 preedit
   不变但候选页变，镜像是两条独立通道。

### 2.1 keymap：shift 已应用的反查

GTK/Qt 交给 IBus 的 keyval 是 **shift 与布局已经应用过的 X11 keysym**
（`gdk_keymap_translate_keyboard_state` 的产物）。`ime_core` 的约定是
`Shift+2` → `Digit(2) + SHIFT`，所以 `keymap.rs` 先按 US 布局把 `@`、`_`、
`?` 这类字符反查回 level 0 键位（`base_char`），字母统一小写交给
`Key::from_char`。US 布局不是假设：组件 XML 声明了 `<layout>us</layout>`。

### 2.2 热重载

每个引擎一个 `ime_config::Watcher`（1 秒节流，按键与合成键前 poll）。
只有 `engine_settings_differ`（命中页容量/标点/模糊音/默认模式）才重建引擎，
且重建时保留**当前**中英模式——改模糊音开关不该把正在用英文的人踢回中文。
模糊表按 `FuzzySettings` 的相等性缓存共享，只有真变才展开新表。
配置读坏时保留上一份并打日志，继续输入。

### 2.3 合成按键

`PageUp`/`PageDown`/`CursorUp`/`CursorDown`/`CandidateClicked` 没有 keycode、
不该转发给应用，走 `process_synthetic`（只发按下、不记账）。候选点选把 0 基
页内下标转成数字键 `1..=9`，与键盘选词同一口径；≥9 的下标忽略。

## 3. 验证

### 3.1 单测（27 个）

`cargo test -p ime-frontend-ibus`：keymap 反查（shift/大写/符号）、session
信号序列、直通松开成对、点选、setup 模糊表、service 的地址发现 4 个纯函数。
`cargo clippy --workspace --all-targets` 0 警告。

### 3.2 前端一致性（`tests/consistency.rs`）

真实词库，同一语义按键序列（整句/简拼/数字选词/Esc/翻页/Shift 切中英/退格/
Caps Lock/Shift+数字标点）喂给两个前端，**每一步**断言：上屏序列、preedit、
候选页指纹（条目文本/注释/页码/总数/前后页/高亮）完全相等，外加按下事件的
"是否交给应用"一致。IBus 侧在测试里把语义键编码回 keysym+state（shift 已
应用），所以 `keymap.rs` 的反查也真正走了。结果：**逐字节一致**。

### 3.3 真机 E2E（`scripts/e2e-ibus.sh`）

隔离的 `ibus-daemon`（私有 `unix:path`，绝不触碰桌面会话里的真实 daemon）：

```
ibus-daemon -s -v -d -t none -n e2e -a "unix:path=$RT/bus"
```

组件 XML 指向 debug 二进制与开发词库，`-t none` 强制扫描
`IBUS_COMPONENT_PATH`。断言（全部通过）：

1. daemon 自动拉起引擎进程并完成 Factory.CreateEngine；
2. `n` `i` `空格` 三键都返回 handled；preedit 依次 `"" → n → ni → ""`；
3. 候选表一页 8 条，首条「你」，上屏后隐藏；
4. 空格上屏 `"你"`；
5. 模拟面板（先 `RequestName("org.freedesktop.IBus.Panel")`）发
   `CandidateClicked(4)` 信号 → 引擎 `CandidateClicked` 方法 → 上屏 `"拟"`。

本轮开发期的原始探针输出（7 个信号逐一核对）与此一致；差异只有探针脚本
没有占面板名、直接调用过 InputContext.CandidateClicked（不存在的方法，
说明该动作确实只走面板信号一条路）。

### 3.4 尚未验证（留给真机验收）

- Ubuntu GNOME 实机：装 deb → 重新登录 → 设置里添加输入源 → 打字。
- KDE（Plasma）下的表现未测。
- GNOME 原生候选窗的样式不可定制（由桌面渲染），与 Wayland 前端的双胶囊
  视觉是两套外观——这是协议差异，不是缺陷。

## 4. 打包与安装

- 组件 XML 模板：`packaging/ibus/rustime.xml.in`（`@EXEC@`/`@DICT@`/`@VERSION@`）。
- deb / Arch：XML 展开后装到 `/usr/share/ibus/component/rustime.xml`，
  exec 指向 `/usr/bin/ime-frontend-ibus` 与 `/usr/share/rustime/zh-rime-ice.ridx`；
  postinst 打印激活提示；`Recommends: ibus`。
- tarball：模板随包分发（保留占位）；`install.sh --prefix /usr` 时展开安装
  XML，其它前缀明确提示 IBus 通道需要系统级安装。
- `uninstall.sh --prefix /usr` 删除 XML；用户级安装无需处理。

激活步骤（GNOME）：

1. `sudo apt install ./rustime_0.4.1_amd64.deb`（或 Arch 包）。
2. 注销重新登录（或 `ibus restart`）——daemon 有 registry 缓存，必须让它重扫。
3. 「设置 → 键盘 → 输入源 → +」里选「汉语（中国）」或直接搜「RustIME 拼音」。
4. 单击 Shift 切中英；组合串与候选窗由 GNOME 原生渲染。

排障：

- `ime-frontend-ibus --check`：开词库、建引擎、打印页容量/模糊音/标点档位。
- `ibus list-engine | grep rustime`：组件是否被 daemon 看到（看不到先查
  `/usr/share/ibus/component/rustime.xml` 的 exec 路径与 registry 缓存）。
- 组件 XML 的 exec 和 `--xml` 指向同一个二进制；`ime-frontend-ibus --xml`
  可单独运行核对输出。

## 5. 验收清单

| 条目 | 状态 |
| --- | --- |
| 引擎名/组件名与 daemon 协议一字不差 | ✅ 源码核对 + E2E |
| daemon 注册组件、SetGlobalEngine 成功（隔离 daemon） | ✅ e2e-ibus.sh |
| 按键 → preedit/lookup/commit 信号正确 | ✅ e2e-ibus.sh + 一致性测试 |
| 候选点选（面板信号路径） | ✅ e2e-ibus.sh |
| 与 Wayland 前端输出逐字节一致 | ✅ tests/consistency.rs |
| 配置热重载（引擎重建、模式保留） | ✅ 单测 + session 复用 |
| 打包三格式含 XML 与二进制 | ✅ package.sh（XML 解析验证） |
| Ubuntu GNOME 实机日常使用 | ⏳ 用户验收 |

遗留问题（已登记）：

- GNOME 里切换输入源后立即打字，偶发的第一键丢失取决于 GNOME 的输入源切换实现，
  真机验收时若复现再查。
- KDE 的 IBus 集成（kimpanel）未验证。
