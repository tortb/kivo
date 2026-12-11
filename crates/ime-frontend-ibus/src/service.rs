//! D-Bus 服务：地址发现、Factory、每个输入上下文的引擎对象、生命周期与热重载。
//!
//! 与 daemon 的握手顺序（1.5.34 源码 `bus/ibusimpl.c`、`bus/component.c`）：
//!
//! 1. 连上 bus 地址（`IBUS_ADDRESS`，否则地址文件）；
//! 2. 在 `/org/freedesktop/IBus/Factory` 挂 `org.freedesktop.IBus.Factory`；
//! 3. `RequestName("org.freedesktop.IBus.RustIME")`——daemon 按组件名监听
//!    `NameOwnerChanged`，名字出现才会给组件建 factory proxy；
//! 4. `RegisterComponent`：没装组件 XML 的手工联调靠它让 daemon 认识引擎；
//!    装了 XML 也不冲突（`GetEngines` 只读 `engine_table`，动态注册不动它）。
//!
//! 之后 daemon 每要一个输入上下文就调一次 `Factory.CreateEngine("rustime")`，
//! 我们在 `/org/freedesktop/IBus/Engine/<id>` 同时挂 Engine 与 Service 两个接口；
//! daemon 不再需要时调 `Service.Destroy` 把两者摘掉（zbus 连路径一起回收）。
//!
//! 引擎热路径纪律：按键在 `spawn = false` 的接口方法里**同步**过一遍引擎算好
//! 信号计划，解锁后才 `await` 发射信号；顺序由 zbus 的串行派发保证。

// zbus 的 `#[interface]` 会生成 pub 的 Signals trait 且不带文档，模块级关掉该告警
#![allow(missing_docs)]

use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use ime_config::Watcher;
use ime_core::fuzzy::FuzzyTable;
use ime_core::input::{Arrow, Key};
use ime_core::{ImeEngine, InputMode};
use zbus::connection::Builder;
use zbus::fdo::{RequestNameFlags, RequestNameReply};
use zbus::object_server::SignalEmitter;
use zbus::zvariant::{OwnedObjectPath, Value};
use zbus::{interface, Connection, ObjectServer};

use crate::session::{Session, SignalOut};
use crate::setup::{self, Dicts};
use crate::variants::{IbusComponent, IbusLookupTable, IbusText, Variant};

/// daemon 的 well-known name 与对象路径（`src/ibusshare.h`）。
const BUS_NAME: &str = "org.freedesktop.IBus";
/// `IBUS_PATH_IBUS`。
const BUS_PATH: &str = "/org/freedesktop/IBus";
/// `IBUS_PATH_FACTORY`。
const FACTORY_PATH: &str = "/org/freedesktop/IBus/Factory";
/// 引擎对象路径前缀；后面拼实例序号。
const ENGINE_PATH: &str = "/org/freedesktop/IBus/Engine";

// ---------------------------------------------------------------------------
// 地址发现（`src/ibusshare.c` 的移植）
// ---------------------------------------------------------------------------

/// 找到 daemon 的 bus 地址。
///
/// 与 libibus 相同的顺序：`IBUS_ADDRESS` → 地址文件；地址文件里记录的
/// daemon pid 已死时是**过期文件**，不连它，直接报错让用户处理。
fn discover_address() -> Result<String, String> {
    if let Some(addr) = std::env::var_os("IBUS_ADDRESS") {
        let addr = addr.to_string_lossy().into_owned();
        if !addr.is_empty() {
            return Ok(addr);
        }
        return Err("IBUS_ADDRESS 是空的；unset 它让前端自己找地址文件".to_string());
    }
    let path = address_file_path()?;
    let text = std::fs::read_to_string(&path)
        .map_err(|e| format!("读不了 ibus 地址文件 {}: {e}", path.display()))?;
    let (address, pid) = parse_address_file(&text)
        .ok_or_else(|| format!("地址文件 {} 里没有 IBUS_ADDRESS", path.display()))?;
    if let Some(pid) = pid {
        if !daemon_alive(pid) {
            return Err(format!(
                "地址文件 {} 记录的 ibus-daemon（pid {pid}）已经不在了；\
                 先启动 ibus-daemon（或重新登录桌面）",
                path.display()
            ));
        }
    }
    Ok(address)
}

/// 地址文件位置：`IBUS_ADDRESS_FILE` → `$XDG_CONFIG_HOME/ibus/bus/<name>`。
fn address_file_path() -> Result<PathBuf, String> {
    if let Some(path) = std::env::var_os("IBUS_ADDRESS_FILE") {
        if !path.is_empty() {
            return Ok(PathBuf::from(path));
        }
    }
    let config_home = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
        .ok_or_else(|| "既没有 XDG_CONFIG_HOME 也没有 HOME，找不到 ibus 地址文件".to_string())?;
    Ok(config_home.join("ibus").join("bus").join(bus_file_name()))
}

/// 地址文件名：`<machine-id>-<host>-<display>`（`ibus_get_socket_path`）。
fn bus_file_name() -> String {
    let wayland = std::env::var_os("WAYLAND_DISPLAY").map(|v| v.to_string_lossy().into_owned());
    let x11 = std::env::var_os("DISPLAY").map(|v| v.to_string_lossy().into_owned());
    bus_file_name_with(&machine_id(), wayland.as_deref(), x11.as_deref())
}

fn bus_file_name_with(machine: &str, wayland: Option<&str>, x11: Option<&str>) -> String {
    // Wayland 下 host 固定 "unix"、display 取 WAYLAND_DISPLAY 原值（即使空串）。
    let (host, display) = if let Some(wayland) = wayland {
        ("unix".to_string(), wayland.to_string())
    } else if let Some(x11) = x11 {
        split_display(x11)
    } else {
        ("unix".to_string(), "0".to_string())
    };
    format!("{machine}-{host}-{display}")
}

/// 解析 `host:num.screen`；与 libibus 一致：无冒号视为 "host" 整串 + 屏幕 0。
fn split_display(display: &str) -> (String, String) {
    match display.split_once(':') {
        Some((host, rest)) => {
            let host = if host.is_empty() { "unix" } else { host };
            let number = rest.split('.').next().unwrap_or("");
            (host.to_string(), number.to_string())
        }
        None => {
            let host = if display.is_empty() { "unix" } else { display };
            (host.to_string(), "0".to_string())
        }
    }
}

/// machine-id：优先 `/var/lib/dbus/machine-id`，其次 `/etc/machine-id`，兜底同名占位串。
fn machine_id() -> String {
    for path in ["/var/lib/dbus/machine-id", "/etc/machine-id"] {
        if let Ok(text) = std::fs::read_to_string(path) {
            let line = text.lines().next().map(str::trim).unwrap_or("");
            if !line.is_empty() {
                return line.to_string();
            }
        }
    }
    "machine-id".to_string()
}

/// 地址文件内容解析：`IBUS_ADDRESS=...` 与可选的 `IBUS_DAEMON_PID=...`。
///
/// 没有 pid 行时返回 `None`（与 libibus 相同：不做存活检查）；
/// pid 解析不出来同样按"不检查"处理。
fn parse_address_file(text: &str) -> Option<(String, Option<u32>)> {
    let mut address = None;
    let mut pid = None;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        match key.trim() {
            "IBUS_ADDRESS" => {
                let value = value.trim().trim_matches(|c| c == '"' || c == '\'');
                if !value.is_empty() {
                    address = Some(value.to_string());
                }
            }
            "IBUS_DAEMON_PID" => {
                pid = value.trim().parse::<u32>().ok().filter(|p| *p > 0);
            }
            _ => {}
        }
    }
    address.map(|address| (address, pid))
}

/// pid 对应的进程是否还活着。用 `/proc/<pid>` 代替 `kill(pid, 0)`，不需要 libc。
fn daemon_alive(pid: u32) -> bool {
    PathBuf::from("/proc").join(pid.to_string()).is_dir()
}

// ---------------------------------------------------------------------------
// 进程级装配：词库一份、模糊表按配置缓存
// ---------------------------------------------------------------------------

/// 模糊音表缓存。
///
/// 每个输入上下文一个引擎实例，若各自 `Box::leak` 一张表会随上下文数增长；
/// 设置没变时全进程共享同一张（约 10 KB），真改了才换新的。
struct FuzzyCache {
    settings: ime_config::FuzzySettings,
    table: Option<&'static FuzzyTable>,
}

impl FuzzyCache {
    fn new(config: &ime_config::Config) -> Self {
        Self {
            settings: config.fuzzy.clone(),
            table: setup::make_fuzzy_table(config),
        }
    }

    fn get(&mut self, config: &ime_config::Config) -> Option<&'static FuzzyTable> {
        if self.settings != config.fuzzy {
            self.settings = config.fuzzy.clone();
            self.table = setup::make_fuzzy_table(config);
        }
        self.table
    }
}

/// 全进程共享的装配上下文。
struct FactoryCtx {
    dicts: Dicts,
    /// 启动快照：配置文件读坏时退回它。
    fallback: ime_config::Config,
    fuzzy: Mutex<FuzzyCache>,
    next_id: AtomicU32,
}

impl FactoryCtx {
    fn lock_fuzzy(&self) -> MutexGuard<'_, FuzzyCache> {
        self.fuzzy.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// 新引擎用的配置：现读文件（可能刚被设置页改过），坏了退回启动快照。
    fn fresh_config(&self) -> ime_config::Config {
        match ime_config::load() {
            Ok(loaded) => {
                self.apply_global(&loaded.config);
                for warning in &loaded.warnings {
                    eprintln!("配置: {warning}");
                }
                loaded.config
            }
            Err(e) => {
                eprintln!("配置不可用，沿用启动时的配置: {e}");
                self.fallback.clone()
            }
        }
    }

    /// 进程级开关（性能统计、日志级别）；热重载时同样要跟上。
    fn apply_global(&self, config: &ime_config::Config) {
        ime_config::set_perf_stats(config.advanced.perf_stats || ime_config::perf_stats_from_env());
        ime_config::set_log_level(config.advanced.log_level);
    }

    fn build_engine(
        &self,
        config: &ime_config::Config,
        start_english: bool,
    ) -> Box<dyn ImeEngine + Send> {
        let fuzzy = self.lock_fuzzy().get(config);
        Box::new(self.dicts.engine(config, start_english, fuzzy))
    }
}

/// 一个输入上下文的引擎对象内容：会话 + 配置热重载。
struct EngineRuntime {
    ctx: Arc<FactoryCtx>,
    session: Session,
    config: ime_config::Config,
    watcher: Watcher,
}

impl EngineRuntime {
    fn new(ctx: Arc<FactoryCtx>) -> Self {
        let config = ctx.fresh_config();
        let engine = ctx.build_engine(&config, config.start_english());
        Self {
            ctx,
            session: Session::new(engine),
            config,
            watcher: Watcher::new(),
        }
    }

    /// 按键前轮询配置（每秒至多一次 stat）。返回换引擎时要发的清屏信号。
    fn poll_config(&mut self) -> Vec<SignalOut> {
        let Some(result) = self.watcher.poll() else {
            return Vec::new();
        };
        let loaded = match result {
            Ok(loaded) => loaded,
            Err(e) => {
                eprintln!("配置重载失败，继续用上一份: {e}");
                return Vec::new();
            }
        };
        let old = std::mem::replace(&mut self.config, loaded.config);
        self.ctx.apply_global(&self.config);
        let mut signals = Vec::new();
        if old.engine_settings_differ(&self.config) {
            // 默认模式是"启动默认"：保持用户当前的中/英状态。
            let start_english = self.session.mode() == InputMode::English;
            let engine = self.ctx.build_engine(&self.config, start_english);
            signals = self.session.replace_engine(engine);
            eprintln!(
                "配置: 引擎已按新设置重建（每页 {} 条、模糊音{}、标点{}）",
                self.config.page_size(),
                if self.config.fuzzy.any_enabled() {
                    "开"
                } else {
                    "关"
                },
                if self.config.halfwidth_punctuation() {
                    "半角"
                } else {
                    "全角"
                },
            );
        }
        for warning in &loaded.warnings {
            eprintln!("配置: {warning}");
        }
        signals
    }
}

// ---------------------------------------------------------------------------
// Factory 与 Engine 接口
// ---------------------------------------------------------------------------

/// `org.freedesktop.IBus.Factory`：daemon 每个输入上下文要一个引擎实例。
struct Factory {
    ctx: Arc<FactoryCtx>,
}

#[interface(name = "org.freedesktop.IBus.Factory")]
impl Factory {
    /// `CreateEngine(s) -> o`。对象路径由本进程分配；daemon 只记账。
    async fn create_engine(
        &self,
        name: &str,
        #[zbus(object_server)] server: &ObjectServer,
    ) -> zbus::fdo::Result<OwnedObjectPath> {
        if name != crate::ENGINE_NAME {
            return Err(zbus::fdo::Error::Failed(format!(
                "这个进程只提供 {}，不认识 {name}",
                crate::ENGINE_NAME
            )));
        }
        let id = self.ctx.next_id.fetch_add(1, Ordering::Relaxed);
        let path: OwnedObjectPath = format!("{ENGINE_PATH}/{id}")
            .try_into()
            .map_err(|e| zbus::fdo::Error::Failed(format!("引擎对象路径不合法: {e}")))?;
        let runtime = EngineRuntime::new(Arc::clone(&self.ctx));
        server
            .at(
                path.clone(),
                EngineIface {
                    runtime: Mutex::new(runtime),
                },
            )
            .await
            .map_err(|e| zbus::fdo::Error::Failed(format!("挂载 Engine 接口失败: {e}")))?;
        server
            .at(path.clone(), ServiceIface { path: path.clone() })
            .await
            .map_err(|e| zbus::fdo::Error::Failed(format!("挂载 Service 接口失败: {e}")))?;
        eprintln!("引擎实例已创建: {path}");
        Ok(path)
    }
}

/// `org.freedesktop.IBus.Service`：daemon 销毁输入上下文时调 `Destroy`。
struct ServiceIface {
    path: OwnedObjectPath,
}

#[interface(name = "org.freedesktop.IBus.Service")]
impl ServiceIface {
    async fn destroy(&self, #[zbus(object_server)] server: &ObjectServer) {
        // 先摘 Engine 再摘 Service；最后一个接口摘光后 zbus 连对象路径一起回收。
        if let Err(e) = server.remove::<EngineIface, _>(self.path.as_str()).await {
            eprintln!("销毁引擎对象失败（{}）: {e}", self.path);
        }
        if let Err(e) = server.remove::<ServiceIface, _>(self.path.as_str()).await {
            eprintln!("销毁服务对象失败（{}）: {e}", self.path);
        }
    }
}

/// `org.freedesktop.IBus.Engine`：一个输入上下文对应一个实例。
///
/// `spawn = false`：同一对象上的方法按到达顺序串行执行，按键不会乱序。
struct EngineIface {
    runtime: Mutex<EngineRuntime>,
}

impl EngineIface {
    fn lock(&self) -> MutexGuard<'_, EngineRuntime> {
        self.runtime.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// 清组合 + 让应用侧 preedit/候选消失（失焦、Reset、Disable 共用）。
    async fn clear_and_emit(&self, emitter: &SignalEmitter<'_>) {
        let signals = self.lock().session.reset();
        emit(emitter, signals).await;
    }

    async fn synthetic(&self, key: Key, emitter: &SignalEmitter<'_>) {
        let signals = {
            let mut runtime = self.lock();
            let mut signals = runtime.poll_config();
            signals.extend(runtime.session.process_synthetic(key));
            signals
        };
        emit(emitter, signals).await;
    }
}

#[interface(name = "org.freedesktop.IBus.Engine", spawn = false)]
impl EngineIface {
    /// 返回 `true` = 引擎消费、应用收不到；`false` = 交还应用（IBus 里等于转发）。
    async fn process_key_event(
        &self,
        keyval: u32,
        keycode: u32,
        state: u32,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> bool {
        let (handled, signals) = {
            let mut runtime = self.lock();
            let mut signals = runtime.poll_config();
            let reply = runtime.session.process_key(keyval, keycode, state);
            signals.extend(reply.signals);
            (reply.handled, signals)
        };
        emit(&emitter, signals).await;
        handled
    }

    fn focus_in(&self) {}

    fn focus_in_id(&self, _object_path: &str, _client: &str) {}

    async fn focus_out(&self, #[zbus(signal_emitter)] emitter: SignalEmitter<'_>) {
        self.clear_and_emit(&emitter).await;
    }

    fn focus_out_id(&self, _object_path: &str) {}

    async fn reset(&self, #[zbus(signal_emitter)] emitter: SignalEmitter<'_>) {
        self.clear_and_emit(&emitter).await;
    }

    fn enable(&self) {}

    async fn disable(&self, #[zbus(signal_emitter)] emitter: SignalEmitter<'_>) {
        self.clear_and_emit(&emitter).await;
    }

    fn set_cursor_location(&self, _x: i32, _y: i32, _w: i32, _h: i32) {}

    fn set_capabilities(&self, _caps: u32) {}

    async fn page_up(&self, #[zbus(signal_emitter)] emitter: SignalEmitter<'_>) {
        self.synthetic(Key::PageUp, &emitter).await;
    }

    async fn page_down(&self, #[zbus(signal_emitter)] emitter: SignalEmitter<'_>) {
        self.synthetic(Key::PageDown, &emitter).await;
    }

    async fn cursor_up(&self, #[zbus(signal_emitter)] emitter: SignalEmitter<'_>) {
        self.synthetic(Key::Arrow(Arrow::Up), &emitter).await;
    }

    async fn cursor_down(&self, #[zbus(signal_emitter)] emitter: SignalEmitter<'_>) {
        self.synthetic(Key::Arrow(Arrow::Down), &emitter).await;
    }

    /// 面板点选候选；`index` 是**页内** 0 基下标（与数字键标签 1..=9 同一口径）。
    async fn candidate_clicked(
        &self,
        index: u32,
        _button: u32,
        _state: u32,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) {
        let signals = {
            let mut runtime = self.lock();
            let mut signals = runtime.poll_config();
            signals.extend(runtime.session.click_candidate(index));
            signals
        };
        emit(&emitter, signals).await;
    }

    fn property_activate(&self, _name: &str, _state: u32) {}

    fn property_show(&self, _name: &str) {}

    fn property_hide(&self, _name: &str) {}

    /// 手写输入：RustIme 不支持，收下坐标丢弃。
    fn process_hand_writing_event(&self, _coordinates: Vec<f64>) {}

    fn cancel_hand_writing(&self, _n_strokes: u32) {}

    fn set_surrounding_text(&self, _text: Value<'_>, _cursor_pos: u32, _anchor_pos: u32) {}

    fn panel_extension_received(&self, _event: Value<'_>) {}

    fn panel_extension_register_keys(&self, _data: Value<'_>) {}

    /// 上屏。
    #[zbus(signal)]
    async fn commit_text(emitter: &SignalEmitter<'_>, text: Variant<IbusText>) -> zbus::Result<()>;

    /// preedit 更新。第 4 个参数是 mode：0 = `IBUS_ENGINE_PREEDIT_CLEAR`。
    #[zbus(signal)]
    async fn update_preedit_text(
        emitter: &SignalEmitter<'_>,
        text: Variant<IbusText>,
        cursor_pos: u32,
        visible: bool,
        mode: u32,
    ) -> zbus::Result<()>;

    /// 候选表更新。
    #[zbus(signal)]
    async fn update_lookup_table(
        emitter: &SignalEmitter<'_>,
        table: Variant<IbusLookupTable>,
        visible: bool,
    ) -> zbus::Result<()>;

    /// 状态提示（面板 aux 区一行）。
    #[zbus(signal)]
    async fn update_auxiliary_text(
        emitter: &SignalEmitter<'_>,
        text: Variant<IbusText>,
        visible: bool,
    ) -> zbus::Result<()>;
}

/// 把 session 的信号计划翻译成 IBus 信号。
///
/// 发射失败只可能是连接断了；不在这里重试，每 10 秒的 Ping 会收尾。
async fn emit(emitter: &SignalEmitter<'_>, signals: Vec<SignalOut>) {
    for signal in signals {
        let sent = match signal {
            SignalOut::CommitText(text) => {
                emitter.commit_text(Variant::new(IbusText::new(text))).await
            }
            SignalOut::UpdatePreeditText {
                text,
                caret,
                visible,
            } => {
                emitter
                    .update_preedit_text(Variant::new(IbusText::new(text)), caret, visible, 0)
                    .await
            }
            SignalOut::UpdateLookupTable { page, visible } => {
                let table = if visible {
                    IbusLookupTable::page(&page)
                } else {
                    IbusLookupTable::hidden()
                };
                emitter
                    .update_lookup_table(Variant::new(table), visible)
                    .await
            }
            SignalOut::UpdateAuxiliaryText { text, visible } => {
                emitter
                    .update_auxiliary_text(Variant::new(IbusText::new(text)), visible)
                    .await
            }
        };
        if sent.is_err() {
            return;
        }
    }
}

// ---------------------------------------------------------------------------
// 启动与保活
// ---------------------------------------------------------------------------

/// 当前可执行文件路径（组件 `exec` 用）。
fn exe_command() -> String {
    std::env::current_exe()
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_else(|_| "ime-frontend-ibus".to_string())
}

/// `RegisterComponent`：没有组件 XML 时也能让 daemon 认出引擎。
async fn register_component(connection: &Connection) -> Result<(), String> {
    let component = IbusComponent::rustime(
        crate::VERSION,
        &format!("{} --ibus", exe_command()),
        &crate::setup_command().unwrap_or_default(),
    );
    connection
        .call_method(
            Some(BUS_NAME),
            BUS_PATH,
            Some(BUS_NAME),
            "RegisterComponent",
            &(Variant::new(component),),
        )
        .await
        .map_err(|e| format!("RegisterComponent 失败: {e}"))?;
    Ok(())
}

/// daemon 的连接没有断开通知；每 10 秒 `Ping` 一次（daemon 原样回显入参）。
async fn wait_for_daemon(connection: &Connection) -> Result<(), String> {
    loop {
        async_io::Timer::after(Duration::from_secs(10)).await;
        let ping = connection
            .call_method(
                Some(BUS_NAME),
                BUS_PATH,
                Some(BUS_NAME),
                "Ping",
                &Value::from(0u32),
            )
            .await;
        if let Err(e) = ping {
            eprintln!("ibus-daemon 连接已断开（{e}），引擎进程退出");
            return Ok(());
        }
    }
}

/// 连上 daemon 并常驻：Factory → 名字 → RegisterComponent → Ping 保活。
///
/// 返回 `Ok` 只出现在 daemon 正常退出导致的连接断开；启动期任何失败都是 `Err`。
pub async fn run(
    dicts: Dicts,
    fallback: ime_config::Config,
    address: Option<String>,
) -> Result<(), String> {
    let address = match address {
        Some(address) => address,
        None => discover_address()?,
    };

    let ctx = Arc::new(FactoryCtx {
        fuzzy: Mutex::new(FuzzyCache::new(&fallback)),
        dicts,
        fallback,
        next_id: AtomicU32::new(1),
    });
    ctx.apply_global(&ctx.fallback);

    let connection = Builder::address(address.as_str())
        .map_err(|e| format!("IBus 地址解析失败（{address}）: {e}"))?
        .method_timeout(Duration::from_secs(10))
        .serve_at(
            FACTORY_PATH,
            Factory {
                ctx: Arc::clone(&ctx),
            },
        )
        .map_err(|e| format!("挂载 Factory 接口失败: {e}"))?
        .build()
        .await
        .map_err(|e| format!("连不上 ibus-daemon（{address}）: {e}"))?;

    let reply = connection
        .request_name_with_flags(crate::COMPONENT_NAME, RequestNameFlags::DoNotQueue.into())
        .await
        .map_err(|e| format!("申请名字 {} 失败: {e}", crate::COMPONENT_NAME))?;
    if !matches!(
        reply,
        RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner
    ) {
        return Err(format!(
            "名字 {} 已被另一个引擎进程占用（{reply:?}）",
            crate::COMPONENT_NAME
        ));
    }

    register_component(&connection).await?;
    eprintln!(
        "已连上 ibus-daemon（{address}），组件 {} 就绪",
        crate::COMPONENT_NAME
    );
    wait_for_daemon(&connection).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_splitting_matches_libibus() {
        assert_eq!(split_display(":0.0"), ("unix".to_string(), "0".to_string()));
        assert_eq!(
            split_display(":10.1"),
            ("unix".to_string(), "10".to_string())
        );
        assert_eq!(
            split_display("host:2.3"),
            ("host".to_string(), "2".to_string())
        );
        assert_eq!(split_display(""), ("unix".to_string(), "0".to_string()));
        assert_eq!(
            split_display("local"),
            ("local".to_string(), "0".to_string())
        );
    }

    #[test]
    fn bus_file_name_prefers_wayland_display() {
        assert_eq!(
            bus_file_name_with("mid", Some("wayland-0"), Some(":0")),
            "mid-unix-wayland-0"
        );
        assert_eq!(
            bus_file_name_with("mid", None, Some("host:2.3")),
            "mid-host-2"
        );
        assert_eq!(bus_file_name_with("mid", None, None), "mid-unix-0");
    }

    #[test]
    fn address_file_parsing() {
        let text = "# 注释\nIBUS_ADDRESS=unix:path=/run/user/1000/ibus/dbus-x,guid=abc\nIBUS_DAEMON_PID=4321\n";
        let (address, pid) = parse_address_file(text).expect("应当解析出地址");
        assert_eq!(address, "unix:path=/run/user/1000/ibus/dbus-x,guid=abc");
        assert_eq!(pid, Some(4321));

        assert!(
            parse_address_file("IBUS_DAEMON_PID=1\n").is_none(),
            "没有地址行不算"
        );
        let (_, pid) = parse_address_file("IBUS_ADDRESS=unix:path=/x\n").expect("地址在就行");
        assert_eq!(pid, None, "没有 pid 行时不做存活检查（与 libibus 一致）");
    }

    #[test]
    fn fuzzy_cache_rebuilds_only_when_settings_change() {
        let config = ime_config::Config {
            fuzzy: ime_config::FuzzySettings {
                n_ng: false,
                an_ang: false,
                en_eng: false,
                in_ing: false,
                l_n: false,
                z_zh: false,
                c_ch: false,
                s_sh: false,
                f_h: false,
                ..ime_config::FuzzySettings::default()
            },
            ..ime_config::Config::default()
        };
        let mut cache = FuzzyCache::new(&config);
        assert!(cache.get(&config).is_none(), "全关时没有表");

        let mut changed = config.clone();
        changed.fuzzy.z_zh = true;
        let first = cache.get(&changed).expect("开了 z/zh 就该有表");
        assert_eq!(
            first as *const FuzzyTable,
            cache.get(&changed).expect("设置没再变") as *const FuzzyTable,
            "设置不变时必须复用同一张表"
        );

        let mut reverted = changed.clone();
        reverted.fuzzy.z_zh = false;
        assert!(cache.get(&reverted).is_none(), "又全关了就回到没有表");
    }
}
