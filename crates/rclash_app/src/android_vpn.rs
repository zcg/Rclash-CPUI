//! Embedded Concord engine and Android VpnService bridge (statically linked into `librclash_app.so`).
//!
//! Lifecycle:
//! 1. `MainActivity` registers itself via `nativeActivityCreated` (held as a JNI WeakRef).
//! 2. UI calls `request_vpn_start` -> Java `MainActivity.requestLocalVpn` -> `VpnService.prepare` consent dialog.
//! 3. Once granted, `RclashVpnService` builds the TUN interface and calls `nativeStartTunnel(fd, ...)`.
//! 4. Rust starts Concord in-process (`concord_start`, JSON-RPC `core.init` once, `config.apply` each time),
//!    adopts the TUN fd (`concord_adopt_fd`) and calls `tun.start` (`inherited`).
//! 5. Concord serves a local Clash-compatible controller on 127.0.0.1; `Client` connects to it.

#![cfg(target_os = "android")]
#![allow(unsafe_code)]

use crate::client::Event;
use async_channel::Sender;
use cpui::Waker;
use jni::objects::{GlobalRef, JClass, JObject, JValue, WeakRef};
use jni::{JNIEnv, JavaVM};
use serde_json::{json, Value};
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use concord::{concord_set_platform_host, concord_start, ConcordPlatformHost};
use concord_ffi::{concord_adopt_fd, concord_close, concord_open_callback, concord_send};

struct JavaBridge {
    vm: JavaVM,
    vpn_service_cls: GlobalRef,
    protect_method: jni::objects::JStaticMethodID,
    current_activity: Mutex<Option<WeakRef>>,
}

// SAFETY: `JStaticMethodID` is a valid jmethodID for the lifetime of the loaded class.
unsafe impl Send for JavaBridge {}
unsafe impl Sync for JavaBridge {}
static BRIDGE: Mutex<Option<JavaBridge>> = Mutex::new(None);

fn bridge() -> Result<&'static JavaBridge, String> {
    // SAFETY: initialized once by `init_jni_store` and never replaced or removed for the
    // lifetime of the process.
    static BRIDGE_REF: OnceLock<&'static JavaBridge> = OnceLock::new();
    BRIDGE_REF
        .get()
        .copied()
        .or_else(|| {
            let guard = BRIDGE.lock().ok()?;
            let b = guard.as_ref()?;
            Some(*BRIDGE_REF.get_or_init(|| unsafe { &*(b as *const JavaBridge) }))
        })
        .ok_or_else(|| "JNI bridge not initialized".to_owned())
}

#[allow(clippy::not_unsafe_ptr_arg_deref)] // Called from JNI bridge which supplies the live JavaVM pointer
pub fn init_jni_store(
    env: &mut JNIEnv,
    activity: &JObject,
    vm_ptr: *mut jni::sys::JavaVM,
) -> Result<(), String> {
    let vm = unsafe { JavaVM::from_raw(vm_ptr) }.map_err(|e| format!("vm: {e}"))?;
    let loader = env
        .call_method(activity, "getClassLoader", "()Ljava/lang/ClassLoader;", &[])
        .map_err(|e| format!("getClassLoader: {e}"))?
        .l()
        .map_err(|e| e.to_string())?;
    let mut load_class = |name: &str| -> Result<jni::objects::JClass, String> {
        let jname = env.new_string(name).map_err(|e| e.to_string())?;
        let obj = env
            .call_method(
                &loader,
                "loadClass",
                "(Ljava/lang/String;)Ljava/lang/Class;",
                &[JValue::Object(&JObject::from(jname))],
            )
            .map_err(|e| format!("loadClass {name}: {e}"))?
            .l()
            .map_err(|e| e.to_string())?;
        Ok(unsafe { jni::objects::JClass::from_raw(obj.into_raw()) })
    };
    let main_cls = load_class("io.rclash.cpui.MainActivity")?;
    let vpn_cls = load_class("io.rclash.cpui.RclashVpnService")?;
    let main_methods = [
        jni::NativeMethod {
            name: "nativeTrimMemory".into(),
            sig: "(I)V".into(),
            fn_ptr: native_trim_memory as *mut c_void,
        },
        jni::NativeMethod {
            name: "nativeUiStopped".into(),
            sig: "()V".into(),
            fn_ptr: native_ui_stopped as *mut c_void,
        },
        jni::NativeMethod {
            name: "nativeUiResumed".into(),
            sig: "()V".into(),
            fn_ptr: native_ui_resumed as *mut c_void,
        },
        jni::NativeMethod {
            name: "nativeActivityCreated".into(),
            sig: "(Lio/rclash/cpui/MainActivity;)V".into(),
            fn_ptr: native_activity_created as *mut c_void,
        },
        jni::NativeMethod {
            name: "nativeVpnPermissionDenied".into(),
            sig: "(Ljava/lang/String;)V".into(),
            fn_ptr: native_vpn_denied as *mut c_void,
        },
    ];
    let vpn_methods = [
        jni::NativeMethod {
            name: "nativeStartTunnel".into(),
            sig: "(ILjava/lang/String;ILjava/lang/String;Ljava/lang/String;)V".into(),
            fn_ptr: native_start_tunnel as *mut c_void,
        },
        jni::NativeMethod {
            name: "nativeStopTunnel".into(),
            sig: "()V".into(),
            fn_ptr: native_stop_tunnel as *mut c_void,
        },
        jni::NativeMethod {
            name: "nativeTunnelFailed".into(),
            sig: "(Ljava/lang/String;)V".into(),
            fn_ptr: native_tunnel_failed as *mut c_void,
        },
    ];
    env.register_native_methods(&main_cls, &main_methods)
        .map_err(|e| format!("register main natives: {e}"))?;
    env.register_native_methods(&vpn_cls, &vpn_methods)
        .map_err(|e| format!("register vpn natives: {e}"))?;
    let weak = env
        .new_weak_ref(activity)
        .map_err(|e| format!("weak activity ref: {e}"))?
        .ok_or_else(|| "null activity".to_owned())?;
    let vpn_service_cls = env.new_global_ref(&vpn_cls).map_err(|e| e.to_string())?;
    let protect_method = env
        .get_static_method_id(&vpn_cls, "protectSocket", "(I)Z")
        .map_err(|e| format!("protectSocket method id: {e}"))?;
    let mut slot = BRIDGE
        .lock()
        .map_err(|_| "JNI bridge lock poisoned".to_owned())?;
    if slot.is_none() {
        *slot = Some(JavaBridge {
            vm,
            vpn_service_cls,
            protect_method,
            current_activity: Mutex::new(Some(weak)),
        });
    } else if let Ok(mut cur) = slot.as_ref().unwrap().current_activity.lock() {
        *cur = Some(weak);
    }
    Ok(())
}

unsafe extern "system" fn native_ui_stopped(_env: JNIEnv, _cls: JClass) {
    with_app_events(|ctx| emit(ctx, Event::UiBackgrounded));
}

unsafe extern "system" fn native_ui_resumed(_env: JNIEnv, _cls: JClass) {
    with_app_events(|ctx| emit(ctx, Event::UiForegrounded));
}

unsafe extern "system" fn native_trim_memory(_env: JNIEnv, _cls: JClass, level: jni::sys::jint) {
    // Android TRIM_MEMORY_UI_HIDDEN = 20; BACKGROUND = 40; RUNNING_LOW = 10; RUNNING_CRITICAL = 15.
    // Concord's `core.releaseMemory` calls `reset_outbound_sessions()`, which closes pooled
    // AnyTLS/QUIC (Hysteria/Hysteria2) sessions. Only invoke it under real background pressure
    // (>= 40), never on ordinary UI_HIDDEN (20). `core.setPressure` level 1 maps to
    // MemoryPressure::None on Concord, so level 10 is intentionally a no-op; level 2 maps to
    // Warning and expires after Concord's 60s hold timer (level 0 does not clear an existing hold).
    std::thread::spawn(move || {
        if level < 20 {
            return;
        }
        if level >= 40 {
            if let Ok(mut s) = Session::open() {
                let _ = s.call("core.releaseMemory", json!({}));
            }
        }
    });
}

unsafe extern "system" fn native_activity_created(env: JNIEnv, _cls: JClass, self_obj: JObject) {
    if let Ok(b) = bridge() {
        if let Ok(Some(weak)) = env.new_weak_ref(&self_obj) {
            if let Ok(mut slot) = b.current_activity.lock() {
                *slot = Some(weak);
            }
        }
    }
}

unsafe extern "C" fn on_thread_start(_ctx: *mut c_void) {
    // Attach each Concord runtime thread once for its whole lifetime; `on_protect` then only
    // does `GetEnv` instead of a full ART attach/detach cycle per outbound socket.
    if let Ok(b) = bridge() {
        if let Ok(vm) = jni::JavaVM::from_raw(b.vm.get_java_vm_pointer()) {
            let _ = vm.attach_current_thread_permanently();
        }
    }
}

unsafe extern "C" fn on_protect(_ctx: *mut c_void, fd: i32) -> bool {
    let Ok(b) = bridge() else { return false };
    let Ok(mut env) = b.vm.attach_current_thread() else {
        return false;
    };
    match env.call_static_method_unchecked(
        &b.vpn_service_cls,
        b.protect_method,
        jni::signature::ReturnType::Primitive(jni::signature::Primitive::Boolean),
        &[jni::sys::jvalue { i: fd }],
    ) {
        Ok(v) => v.z().unwrap_or(false),
        Err(_) => {
            if env.exception_check().unwrap_or(false) {
                let _ = env.exception_clear();
            }
            false
        }
    }
}

unsafe extern "C" fn on_resolve_uid(
    _ctx: *mut c_void,
    _proto: i32,
    _src: *const std::ffi::c_char,
    _dst: *const std::ffi::c_char,
) -> i32 {
    -1
}

unsafe extern "C" fn on_resolve_package(
    _ctx: *mut c_void,
    _uid: i32,
    _buf: *mut u8,
    _cap: usize,
) -> usize {
    0
}

struct HostWrapper(ConcordPlatformHost);
unsafe impl Send for HostWrapper {}
unsafe impl Sync for HostWrapper {}
static PLATFORM_HOST: OnceLock<HostWrapper> = OnceLock::new();
static CORE_STARTED: OnceLock<bool> = OnceLock::new();

pub(crate) fn ensure_core() -> Result<(), String> {
    let started = *CORE_STARTED
        .get_or_init(|| unsafe { concord_start(Some(on_thread_start), std::ptr::null_mut()) == 0 });
    if !started {
        return Err("Concord in-process runtime failed to start".into());
    }
    let host = PLATFORM_HOST.get_or_init(|| {
        HostWrapper(ConcordPlatformHost {
            context: std::ptr::null_mut(),
            protect: on_protect,
            resolve_uid: on_resolve_uid,
            resolve_package: on_resolve_package,
            release: None,
        })
    });
    unsafe { concord_set_platform_host(&host.0 as *const ConcordPlatformHost) };
    Ok(())
}

pub(crate) struct Inbox {
    messages: std::sync::Mutex<Vec<Value>>,
    cv: std::sync::Condvar,
}

unsafe extern "C" fn on_deliver(ctx: *mut c_void, data: *const u8, len: usize) -> bool {
    if ctx.is_null() || data.is_null() || len == 0 {
        return true;
    }
    let inbox = &*(ctx as *const Inbox);
    if let Ok(value) = serde_json::from_slice::<Value>(std::slice::from_raw_parts(data, len)) {
        if let Ok(mut list) = inbox.messages.lock() {
            list.push(value);
            inbox.cv.notify_all();
        }
    }
    true
}

unsafe extern "C" fn on_session_release(ctx: *mut c_void) {
    if !ctx.is_null() {
        drop(Arc::from_raw(ctx as *const Inbox));
    }
}

pub(crate) struct Session {
    pub(crate) raw: u64,
    pub(crate) inbox: Arc<Inbox>,
    pub(crate) next_id: u64,
}

impl Session {
    pub(crate) fn open() -> Result<Self, String> {
        let inbox: Arc<Inbox> = Arc::new(Inbox {
            messages: std::sync::Mutex::new(Vec::new()),
            cv: std::sync::Condvar::new(),
        });
        let ctx_ptr = Arc::into_raw(Arc::clone(&inbox)) as *mut c_void;
        let raw = unsafe { concord_open_callback(on_deliver, ctx_ptr, Some(on_session_release)) };
        if raw == 0 {
            // `concord_open_callback` has already invoked `on_session_release` when it returns 0.
            return Err("concord_open_callback failed".into());
        }
        let mut s = Self {
            raw,
            inbox,
            next_id: 1,
        };
        s.call(
            "core.hello",
            json!({
                "protocol": {"min": 1, "max": 1},
                "client": {"name": "rclash-cpui", "version": env!("CARGO_PKG_VERSION")}
            }),
        )?;
        Ok(s)
    }

    pub(crate) fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        let id = self.next_id;
        self.next_id += 1;
        let bytes =
            json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string();
        if unsafe { concord_send(self.raw, bytes.as_ptr(), bytes.len()) } == 0 {
            return Err(format!("concord_send failed for {method}"));
        }
        let mut guard = self
            .inbox
            .messages
            .lock()
            .map_err(|_| "inbox lock poisoned".to_owned())?;
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if let Some(pos) = guard
                .iter()
                .position(|m| m.get("id").and_then(|i| i.as_u64()) == Some(id))
            {
                let reply = guard.remove(pos);
                if let Some(err) = reply.get("error") {
                    let msg = err
                        .get("message")
                        .and_then(|v| v.as_str())
                        .unwrap_or("rejected");
                    return Err(format!("{method}: {msg}"));
                }
                return Ok(reply.get("result").cloned().unwrap_or(Value::Null));
            }
            let now = Instant::now();
            if now >= deadline {
                return Err(format!("{method} timed out"));
            }
            let remaining = deadline.saturating_duration_since(now);
            let (g, timeout_res) = self
                .inbox
                .cv
                .wait_timeout(guard, remaining)
                .map_err(|_| "inbox condvar poisoned".to_owned())?;
            guard = g;
            if timeout_res.timed_out() {
                return Err(format!("{method} timed out"));
            }
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        concord_close(self.raw);
    }
}

static CORE_INITIALIZED: OnceLock<Mutex<bool>> = OnceLock::new();

fn mixed_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .ok()
        .and_then(|l| l.local_addr().ok().map(|a| a.port()))
        .unwrap_or(17890)
}

fn prepare_geo_home(home: &PathBuf) {
    // Point Concord's GeoStore directly at the single bundled copy in `/files/geodb`
    // instead of duplicating ~36MB of databases into `/files/concord`.
    let _ = std::fs::create_dir_all(home);
    let src_dir = home.join("../geodb");
    if !src_dir.is_dir() {
        return;
    }
    for (src_name, dst_name) in [
        ("Country.mmdb", "Country.mmdb"),
        ("geosite.dat", "GeoSite.dat"),
        ("ASN.mmdb", "ASN.mmdb"),
    ] {
        let src = src_dir.join(src_name);
        let dst = home.join(dst_name);
        if dst.is_file() || dst.is_symlink() {
            continue;
        }
        let _ = std::os::unix::fs::symlink(&src, &dst);
    }
}

fn emit(ctx: &BridgeCtx, event: Event) {
    let _ = ctx.tx.try_send(event);
    if let Ok(g) = ctx.waker.lock() {
        if let Some(w) = g.as_ref() {
            w.wake();
        }
    }
}

struct BridgeCtx {
    tx: Sender<Event>,
    waker: Arc<Mutex<Option<Waker>>>,
}
static APP_EVENTS: Mutex<Option<BridgeCtx>> = Mutex::new(None);

pub fn set_bridge(tx: Sender<Event>, waker: Arc<Mutex<Option<Waker>>>, app_data: PathBuf) {
    let _ = ANDROID_DATA_DIR.set(app_data);
    if let Ok(mut slot) = APP_EVENTS.lock() {
        *slot = Some(BridgeCtx { tx, waker });
    }
}

/// App internal data directory passed by `android_main`, for paths the UI needs before the
/// VPN host hands over its own (e.g. the embedded engine's home for profile validation).
static ANDROID_DATA_DIR: OnceLock<PathBuf> = OnceLock::new();
/// Home directory the VPN host gave Concord in `native_start_tunnel`; it wins over
/// `data_dir/concord` so every caller uses the exact path `core.init` saw.
static CONCORD_HOME: OnceLock<PathBuf> = OnceLock::new();

fn core_home() -> PathBuf {
    if let Some(home) = CONCORD_HOME.get() {
        return home.clone();
    }
    ANDROID_DATA_DIR
        .get()
        .cloned()
        .unwrap_or_else(|| std::env::temp_dir().join("rclash-cpui"))
        .join("concord")
}

/// `core.init` runs once per process: Concord keeps the home from that call.
fn init_core_session(session: &mut Session, home: &std::path::Path) -> Result<(), String> {
    let slot = CORE_INITIALIZED.get_or_init(|| Mutex::new(false));
    let mut inited = slot.lock().map_err(|_| "init lock poisoned".to_owned())?;
    if !*inited {
        let sdk_int = std::env::var("RCLASH_CPUI_SDK_INT")
            .ok()
            .and_then(|v| v.parse::<i32>().ok())
            .unwrap_or(34);
        session.call(
            "core.init",
            json!({"home": home.to_string_lossy(), "sdkInt": sdk_int}),
        )?;
        *inited = true;
    }
    Ok(())
}

fn with_app_events(f: impl FnOnce(&BridgeCtx)) {
    if let Ok(slot) = APP_EVENTS.lock() {
        if let Some(ctx) = slot.as_ref() {
            f(ctx);
        }
    }
}

fn report_error(text: impl Into<String>) {
    let text = text.into();
    with_app_events(|ctx| {
        emit(
            ctx,
            Event::Action {
                message: None,
                error: Some(text),
                refresh: false,
            },
        );
    });
}

fn report_vpn_start_error(text: impl Into<String>) {
    with_app_events(|ctx| emit(ctx, Event::AndroidCoreStopped));
    report_error(text);
}

pub fn request_vpn_start(yaml: String, mtu: u32, log_level: &str) {
    let Ok(b) = bridge() else {
        report_vpn_start_error("JNI bridge not initialized");
        return;
    };
    let Ok(mut env) = b.vm.attach_current_thread() else {
        report_vpn_start_error("Failed to attach JNI thread");
        return;
    };
    let activity_obj = b
        .current_activity
        .lock()
        .ok()
        .and_then(|slot| {
            slot.as_ref()
                .and_then(|weak| weak.upgrade_local(&env).ok())
        })
        .and_then(|opt| opt);
    let Some(act_obj) = activity_obj else {
        report_vpn_start_error("界面未在前台，请先打开 Rclash-CPUI 再启动 VPN");
        return;
    };
    let Ok(jyaml) = env.new_string(&yaml) else {
        report_vpn_start_error("Failed to encode profile YAML");
        return;
    };
    let Ok(jlevel) = env.new_string(log_level) else {
        report_vpn_start_error("Failed to encode log level");
        return;
    };
    if let Err(e) = env.call_method(
        &act_obj,
        "requestLocalVpn",
        "(Ljava/lang/String;ILjava/lang/String;)V",
        &[
            JValue::Object(&jyaml.into()),
            JValue::Int(mtu as i32),
            JValue::Object(&jlevel.into()),
        ],
    ) {
        let _ = env.exception_clear();
        report_vpn_start_error(format!("Cannot start VPN: {e}"));
    }
}

/// Triggers Concord's native `core.releaseMemory` (resets outbound session pools and asks the
/// allocator to return free pages) off the UI thread. Safe to call at any time.
pub fn request_release_memory() {
    std::thread::spawn(|| {
        if CORE_STARTED.get().copied().unwrap_or(false) {
            if let Ok(mut s) = Session::open() {
                let _ = s.call("core.releaseMemory", json!({}));
            }
        }
    });
}

pub fn request_vpn_stop() {
    let Ok(b) = bridge() else { return };
    let Ok(mut env) = b.vm.attach_current_thread() else {
        return;
    };
    if let Ok(mut slot) = b.current_activity.lock() {
        if let Some(weak) = slot.take() {
            if let Ok(Some(act_obj)) = weak.upgrade_local(&env) {
                let _ = env.call_method(act_obj, "stopLocalVpn", "()V", &[]);
            }
            *slot = Some(weak);
        }
    }
}

fn launch_core_and_tun(fd: i32, yaml: &str, mtu: u32, home_str: &str, log_level: &str) {
    let home = PathBuf::from(home_str);
    prepare_geo_home(&home);
    match run_core_and_tun(fd, &home, yaml, mtu, log_level) {
        Ok(()) => {
            with_app_events(|ctx| {
                emit(
                    ctx,
                    Event::AndroidCoreReady {
                        base_url: String::new(),
                        secret: String::new(),
                    },
                )
            });
        }
        Err(err) => {
            with_app_events(|ctx| emit(ctx, Event::AndroidCoreStopped));
            report_error(err);
            // The Service already established the TUN and entered foreground; on failure
            // stop it so we do not leave a dead VPN notification and an unowned tunFd.
            request_vpn_stop();
        }
    }
}

fn run_core_and_tun(
    fd: i32,
    home: &std::path::Path,
    yaml: &str,
    mtu: u32,
    log_level: &str,
) -> Result<(), String> {
    ensure_core()?;
    let profile_path = home.join("profile.yaml");
    let mixed_port = mixed_port();
    // Concord 0.1.1's `config.apply` takes `{source: ApplySource}` and no longer merges a
    // `profile` with an `overlay`. `ApplySource::Whole` applies one complete profile file
    // from the home directory, so the host overrides (mixed port, log level, no tun block —
    // the Android VpnService owns the TUN device) are merged into the document written to
    // `profile.yaml` before applying it.
    let mut doc: Value =
        serde_yaml_ng::from_str(yaml).map_err(|e| format!("invalid profile YAML: {e}"))?;
    let Some(map) = doc.as_object_mut() else {
        return Err("profile YAML must be a mapping".into());
    };
    map.insert("mixed-port".into(), json!(mixed_port));
    map.insert("log-level".into(), json!(log_level));
    map.remove("tun");
    let merged =
        serde_yaml_ng::to_string(&doc).map_err(|e| format!("cannot encode profile YAML: {e}"))?;
    std::fs::write(&profile_path, merged.as_bytes()).map_err(|e| e.to_string())?;
    {
        let mut session = Session::open()?;
        init_core_session(&mut session, home)?;
        let mut whole = json!({"path": profile_path.to_string_lossy()});
        if let Some(inb) = doc
            .get("mesh")
            .and_then(|m| m.get("tailscale"))
            .and_then(|t| t.get("inbound"))
        {
            let tcp = inb
                .get("tcp")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            let udp = inb
                .get("udp")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            whole["tailscaleInbound"] = json!({"tcp": tcp, "udp": udp});
        }
        session.call("config.apply", json!({"source": {"whole": whole}}))?;
    }
    if let Ok(mut session) = Session::open() {
        let _ = session.call("tun.stop", json!({}));
    }
    let handle = concord_adopt_fd(fd);
    if handle == 0 {
        return Err("Failed to hand TUN descriptor to Concord".into());
    }
    let mut session = Session::open()?;
    session.call(
        "tun.start",
        json!({
            "source": {"kind": "inherited", "handle": handle},
            "mtu": mtu,
            "address": ["172.19.0.1/30"],
            "dns": ["1.1.1.1", "223.5.5.5"],
        }),
    )?;
    Ok(())
}

/// Validates a profile's YAML with the embedded Concord engine (`config.validate` +
/// `profile.inspect`) so the editor's Validate button works on Android too.
pub fn preview_yaml(yaml: &str) -> rclash_backend::PipelineOutcome {
    let mut outcome = rclash_backend::PipelineOutcome {
        success: false,
        rolled_back_to_last_good: false,
        error: None,
        console_logs: Vec::new(),
        base_yaml: yaml.to_owned(),
        runtime_yaml: None,
    };
    let home = core_home();
    if let Err(e) = std::fs::create_dir_all(&home) {
        outcome.error = Some(format!("cannot create core home: {e}"));
        return outcome;
    }
    prepare_geo_home(&home);
    let preview_path = home.join("preview.yaml");
    if let Err(e) = std::fs::write(&preview_path, yaml.as_bytes()) {
        outcome.error = Some(format!("cannot write preview file: {e}"));
        return outcome;
    }
    let run = (|| -> Result<Vec<String>, String> {
        ensure_core()?;
        let mut session = Session::open()?;
        init_core_session(&mut session, &home)?;
        let path_str = preview_path.to_string_lossy().to_string();
        let res = session.call("config.validate", json!({"profile": {"path": path_str}}))?;
        let issues: Vec<String> = res
            .get("issues")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .map(|i| {
                        i.get("message")
                            .and_then(|m| m.as_str())
                            .unwrap_or("invalid profile")
                            .to_owned()
                    })
                    .collect()
            })
            .unwrap_or_default();
        if !issues.is_empty() {
            return Err(issues.join(
                "
",
            ));
        }
        let mut logs = Vec::new();
        if let Ok(insp) = session.call("profile.inspect", json!({"profile": {"path": path_str}})) {
            let proxies = insp.get("proxies").and_then(|v| v.as_u64()).unwrap_or(0);
            let groups = insp
                .get("proxyGroups")
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            let rules = insp.get("rules").and_then(|v| v.as_u64()).unwrap_or(0);
            logs.push(format!(
                "proxies: {proxies} · proxy groups: {groups} · rules: {rules}"
            ));
        }
        Ok(logs)
    })();
    let _ = std::fs::remove_file(&preview_path);
    match run {
        Ok(logs) => {
            outcome.success = true;
            outcome.console_logs = logs;
        }
        Err(msg) => {
            outcome.error = Some(msg);
        }
    }
    outcome
}

unsafe extern "system" fn native_start_tunnel(
    mut env: JNIEnv,
    _cls: JClass,
    fd: jni::sys::jint,
    yaml: jni::objects::JString,
    mtu: jni::sys::jint,
    home: jni::objects::JString,
    log_level: jni::objects::JString,
) {
    let yaml_str: String = env.get_string(&yaml).map(|s| s.into()).unwrap_or_default();
    let home_str: String = env.get_string(&home).map(|s| s.into()).unwrap_or_default();
    let log_level_str: String = env
        .get_string(&log_level)
        .map(|s| s.into())
        .unwrap_or_else(|_| "info".into());
    if !home_str.is_empty() {
        let _ = CONCORD_HOME.set(PathBuf::from(&home_str));
    }
    std::thread::spawn(move || {
        launch_core_and_tun(fd, &yaml_str, mtu as u32, &home_str, &log_level_str)
    });
}

unsafe extern "system" fn native_stop_tunnel(_env: JNIEnv, _cls: JClass) {
    std::thread::spawn(|| {
        if let Ok(mut session) = Session::open() {
            let _ = session.call("tun.stop", json!({}));
        }
        with_app_events(|ctx| emit(ctx, Event::AndroidCoreStopped));
    });
}

unsafe extern "system" fn native_tunnel_failed(
    mut env: JNIEnv,
    _cls: JClass,
    msg: jni::objects::JString,
) {
    let text: String = env
        .get_string(&msg)
        .map(|s| s.into())
        .unwrap_or_else(|_| "VPN establish failed".into());
    with_app_events(|ctx| emit(ctx, Event::AndroidCoreStopped));
    report_error(text);
}

unsafe extern "system" fn native_vpn_denied(
    mut env: JNIEnv,
    _cls: JClass,
    msg: jni::objects::JString,
) {
    let text: String = env
        .get_string(&msg)
        .map(|s| s.into())
        .unwrap_or_else(|_| "VPN permission denied".into());
    with_app_events(|ctx| emit(ctx, Event::AndroidCoreStopped));
    report_error(text);
}

/// Re-applies the running profile with updated `mesh.tailscale` settings via `config.apply`
/// over the embedded FFI RPC, without restarting the Android VPN or its TUN descriptor.
pub fn apply_tailscale_settings(
    prefs: &rclash_core::config::TailscalePreferences,
) -> Result<(), String> {
    if CORE_INITIALIZED
        .get()
        .and_then(|m| m.lock().ok().map(|g| *g))
        != Some(true)
    {
        return Err("本地内核尚未启动，请先启动 VPN 再启用 Tailscale。".into());
    }
    let home = core_home();
    let base_path = home.join("profile.yaml");
    let base_yaml =
        std::fs::read_to_string(&base_path).map_err(|e| format!("读取当前运行配置失败: {e}"))?;
    let mut doc: Value =
        serde_yaml_ng::from_str(&base_yaml).map_err(|e| format!("解析当前配置失败: {e}"))?;
    let Some(map) = doc.as_object_mut() else {
        return Err("当前配置格式无效".into());
    };
    let tcp: Vec<i64> = prefs.inbound_tcp.iter().map(|&p| i64::from(p)).collect();
    let udp: Vec<i64> = prefs.inbound_udp.iter().map(|&p| i64::from(p)).collect();
    if prefs.enable {
        let mut ts = serde_json::Map::new();
        ts.insert("enable".into(), json!(true));
        for (k, v) in [
            ("hostname", prefs.hostname.as_str()),
            ("auth-key", prefs.auth_key.as_str()),
            ("control-url", prefs.control_url.as_str()),
            ("exit-node", prefs.exit_node.as_str()),
            ("dialer-proxy", prefs.dialer_proxy.as_str()),
        ] {
            if !v.trim().is_empty() {
                ts.insert(k.into(), json!(v.trim()));
            }
        }
        ts.insert("ephemeral".into(), json!(prefs.ephemeral));
        ts.insert("accept-routes".into(), json!(prefs.accept_routes));
        ts.insert(
            "exit-node-allow-lan-access".into(),
            json!(prefs.exit_node_allow_lan_access),
        );
        ts.insert("inbound".into(), json!({"tcp": tcp, "udp": udp}));
        map.insert("mesh".into(), json!({"tailscale": ts}));
    } else {
        map.remove("mesh");
    }
    let clean = serde_yaml_ng::to_string(&doc).map_err(|e| e.to_string())?;
    let ts_apply = home.join("tailscale_apply.yaml");
    std::fs::write(&ts_apply, clean.as_bytes()).map_err(|e| e.to_string())?;
    let mut session = Session::open()?;
    session.call(
        "config.apply",
        json!({
            "source": {
                "whole": {
                    "path": ts_apply.to_string_lossy(),
                    "tailscaleInbound": {"tcp": tcp, "udp": udp},
                }
            }
        }),
    )?;
    Ok(())
}

/// Opens a URL in Android's default browser from native code via MainActivity.openUrl.
pub fn open_url_android(url: &str) -> bool {
    let Ok(b) = bridge() else { return false };
    let Ok(mut env) = b.vm.attach_current_thread() else {
        return false;
    };
    let Ok(jurl) = env.new_string(url) else {
        return false;
    };
    // Load MainActivity via the stored class loader using activity context's class loader.
    let activity_obj = b
        .current_activity
        .lock()
        .ok()
        .and_then(|slot| slot.as_ref().and_then(|w| w.upgrade_local(&env).ok()))
        .and_then(|o| o);
    let cls_obj = if let Some(act) = activity_obj {
        env.call_method(&act, "getClass", "()Ljava/lang/Class;", &[])
            .and_then(|v| v.l())
            .ok()
    } else {
        None
    };
    let Some(cls) = cls_obj else { return false };
    let cls = unsafe { jni::objects::JClass::from_raw(cls.into_raw()) };
    let r = env.call_static_method(
        &cls,
        "openUrl",
        "(Ljava/lang/String;)Z",
        &[JValue::Object(&jurl.into())],
    );
    match r {
        Ok(v) => v.z().unwrap_or(false),
        Err(_) => {
            let _ = env.exception_clear();
            false
        }
    }
}

/// Points Concord's lazy tsnet loader at the APK's read-only native library directory, so
/// `libconcord_tsnet.so` is found reliably on Android 14+ without staging into writable files.
pub fn configure_tsnet_lib_path(env: &mut JNIEnv, activity: &JObject) {
    let dir = env
        .call_method(
            activity,
            "getApplicationInfo",
            "()Landroid/content/pm/ApplicationInfo;",
            &[],
        )
        .and_then(|v| v.l())
        .ok()
        .and_then(|info| {
            env.get_field(&info, "nativeLibraryDir", "Ljava/lang/String;")
                .ok()
                .and_then(|v| v.l().ok())
        })
        .and_then(|s| {
            env.get_string(&jni::objects::JString::from(s))
                .ok()
                .map(Into::<String>::into)
        });
    if let Some(dir) = dir {
        if !dir.is_empty() {
            let lib = format!("{dir}/libconcord_tsnet.so");
            if std::path::Path::new(&lib).is_file() {
                // SAFETY: called on the UI main thread during android_main before worker threads spawn.
                unsafe { std::env::set_var("CONCORD_TSNET_LIB", &lib) };
            }
        }
    }
}
