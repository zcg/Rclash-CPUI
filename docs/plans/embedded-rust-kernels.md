# Issue #14 — 评估以 crate 形式嵌入 Rust 内核

## 结论摘要

| 内核 | 上游/版本 | 可嵌入性 | 结论 |
| --- | --- | --- | --- |
| `meow-rs` | `meow-rs/meow-rs` `a32fc9b51fd7c6fa314ce67e85cba7adab04a5be` | 引擎组装全部在二进制 crate `meow-app/src/main.rs` 的私有 `async fn run(...)` 中；`meow-app/src/lib.rs` 只导出 `memory_reclaim` | 需要上游先提供公开库入口（`embedded::launch`），Rclash 侧宿主接口与 feature 已就绪 |
| `clash-rs` | `ibigbug/clash-rs` `master` `585699f51f2c8b21c4daf834a29ab25de228b03a`（`clash-lib` 0.13.0） | `clash-lib/src/lib.rs` 使用 `#![feature(ip)]`、`#![feature(duration_millis_float)]` | 需要 nightly 工具链，与工作区固定的稳定版 Rust 1.100 不兼容；暂不嵌入 |
| `Concord` | `concord-net/concord` `0b9ec3d6200428f03647bda4de7a534878021aa7` | 有独立的 core 进程（stdin 传 32 字节 hex session token，本地端点 + 长度前缀 JSON-RPC），Android 才有进程内 `concord_start` C API | 桌面按认证 IPC 集成；进程内嵌入仅 Android 可行，受 GPL 与打包许可约束 |
| `Mihomo`（Go） | 外部二进制 | 非 Rust | 保持子进程监督，不在本 issue 范围 |

## 目标与收益

- 去掉子进程拉起、日志转发、控制器 TCP/Unix/命名管道往返的开销。
- 配置热重载/TUN 开关在同一进程内完成，避免重启内核与端口竞争。
- 共享 Tokio 运行时，降低常驻内存。

## 架构

```
rclash_app (CPUI)  ──HTTP/WS──►  rclash_service（可选内嵌内核 / 默认仍用外部内核）
                                     │
                                     ├─ default: core_supervisor 拉起外部二进制
                                     ├─ embedded-meow       (feature)
                                     ├─ embedded-clash-rs   (feature)
                                     └─ embedded-concord    (feature)
```

`rclash_service` 新增独立模块 `src/embedded.rs`，暴露稳定契约：

- `EmbeddedEngine`：`Meow` / `ClashRs` / `Concord`，`compiled_in()` 反映对应 Cargo feature。
- `EmbeddedLaunch`：由 `rclash_backend` 的 `RuntimeInjection` 与 `OverridePipeline` 生成后传入（runtime 目录、运行配置路径、控制器端点与随机密钥、日志级别）。
- `EmbeddedHandle`：持有停止回调，`shutdown()`/`Drop` 幂等地释放监听器与 TUN。
- `launch(EmbeddedLaunch)`：按引擎分发；未启用 feature 返回 `FeatureDisabled`，已启用但上游缺公开入口时返回 `UpstreamEntryMissing`，不会 panic。

Cargo features（`crates/rclash_service/Cargo.toml`，均非默认）：

```toml
[features]
default = []
embedded-meow = []
embedded-clash-rs = []
embedded-concord = []
```

默认构建不引入任何新依赖、不启用任何新代码路径，保持现有外部内核监督行为。

## 各内核接入步骤

### meow-rs（issue #14 主目标）

已核对的上游结构：

- `crates/meow-app/Cargo.toml`：`default = ["full"]`；`full`/`minimal` 均硬依赖 BoringSSL（`boring-sys`，需要 `cmake` 与 C++ 编译器）。
- `crates/meow-app/src/main.rs:1223` `async fn run(config, config_path, disk_baseline, log_tx, shutdown, on_ready, early_binding, reclaimer)`：包含：
  - 全局 host resolver hook（`meow_common::connect_tcp_host`）；
  - Android `SocketProtector`/VPN 特殊路径；
  - `ShutdownSignal`、early outbound binding、内存回收器；
  - 订阅/配置重载与 API/DNS/各监听器组装。
- `crates/meow-app/src/lib.rs` 目前只有内存回收辅助，无运行入口。

接入方案（上游补丁）：

1. 在 `meow-app` 增加 `src/embedded.rs`，把 `run(...)` 及 `Args` 中与 CLI 无关的配置构造抽成：
   ```rust
   pub struct EmbeddedOptions {
       pub config_path: String,
       pub config_yaml: Option<String>,
       pub log_tx: tokio::sync::broadcast::Sender<meow_api::log_stream::LogMessage>,
   }
   pub struct EmbeddedRunning {
       pub api_addr: SocketAddr,
       pub shutdown: ShutdownSignal,
       pub join: tokio::task::JoinHandle<anyhow::Result<()>>,
   }
   pub async fn launch(opts: EmbeddedOptions) -> anyhow::Result<EmbeddedRunning>;
   ```
   `main.rs` 改为调用同一入口，避免两份组装逻辑。
2. Cargo 依赖改为固定 git rev 的 `meow-app`（`default-features = false` 加显式协议/监听器 feature，排除 `external-ui-download`、SQLite logbook 等托管端不需要的部分），或把上游作为受控 fork 固定提交。
3. `rclash_service::embedded::launch_meow` 构造 `EmbeddedOptions`，把 `log_tx` 接入服务日志/IPC 事件，返回 `EmbeddedHandle`（`stop` 触发 `shutdown` 并 `block_on(join)`）。
4. `rclash_backend` 增加 `EmbeddedBackend` 实现 `CoreBackend`，直接复用本地控制器或进程内状态，`ManagedCoreBackend` 仅保留外部二进制路径。
5. 构建前置：`cmake`、C++ 工具链（BoringSSL）；桌面打包需附带相应许可说明。

在入口落地前，启用 `embedded-meow` 仅编译宿主契约，`launch` 明确返回 `UpstreamEntryMissing`，调用方自动回退到外部子进程，不会静默失败。

### clash-rs

- 上游 `clash-lib` 已拆成库 crate，但根文件 `#![feature(ip)]` / `#![feature(duration_millis_float)]` 需要 nightly。
- 工作区 `rust-toolchain.toml` 固定 1.100.0 稳定版；为单个 feature 切换工具链会污染全部 crates 与打包脚本。
- 结论：`embedded-clash-rs` 仅保留开关与原因说明，不纳入本轮；若上游移除 nightly 特性或提供稳定版 feature，可按与 meow-rs 相同的 `EmbeddedLaunch` 契约接入。

### Concord

- 进程模式：host 监听 Unix socket / Windows named pipe / 环回 TCP，把端点作为唯一参数启动 `concord`，通过 stdin 发送 32 位小写 hex session token，双向认证后交换长度前缀 JSON-RPC（host→core ≤64 MiB，core→host ≤1 GiB）。
- Android 进程内：`libconcord.so` 使用每进程一个 core 的纯 C API（`concord_start` / `concord_set_platform_host`），需在 runtime 线程启动前 hook 并实现 `protect` 回调，避免 VPN 路由回环。
- 许可：Concord 为 GPL；Rclash 打包/分发需核查 GPL 义务、iOS 扩展与签名条件（见 `docs/specs/rust-rune.md`）。
- 结论：桌面不把 Concord 链入服务进程；`embedded-concord` 保留给后续 Android 原生 VPN 宿主或 GPL 合规方案。

## 当前实现状态（2026-12）

- `rclash_service/src/embedded.rs` 已提供 `EmbeddedEngine::from_name`、`available_engines()`、`launch()` 与 3 个单元测试，验证 feature 开关与未落地原因。
- 默认构建（无 feature）不引入任何新依赖，`launch()` 返回 `FeatureDisabled`。
- 已启用 feature 时返回明确的 `UpstreamEntryMissing`，调用方回退外部子进程。
- Android 侧：`packaging/mobile/android` 已可用 `cargo ndk` 构建 APK；`rclash-service` 不参与移动端构建，未来 Android 进程内内核可通过 Concord C API 或 meow-rs 运行层另行接入。

## 风险与兼容性

- feature 未启用时编译产物、依赖图、运行行为与现版本一致。
- 内嵌内核崩溃会带崩 `rclash_service`：正式启用前需要把内核运行在独立 Tokio task + 取消安全边界，或仍由 supervisor 监视；这也是本 issue 标记“实验性”的原因。
- 上游协议/配置 schema 漂移：固定 git rev，并在 `rclash_backend` 校验运行时配置。
- 移动端不链接 `rclash_service`/子进程逻辑，内嵌方案只在桌面服务进程评估。

## Android 已落地：Concord 内核静态链接进 `librclash_app.so`（2026-12-24）

桌面端与移动端分开处理：

- **桌面端**（macOS / Windows / Linux）：继续使用 `core_supervisor` 拉取外部二进制内核（Concord / Mihomo / meow-rs / clash-rs 可选），**没有**把 Concord 静态链接进桌面程序，所以桌面端使用的 `tokio`、`rustls` 等仍是原版 crates.io 依赖。
- **Android 端**：`crates/rclash_app/src/android_vpn.rs` 直接把上游 `concord-android` 作为 Cargo crate 依赖链接进同一个 `librclash_app.so`（单个原生库，无运行时 dlopen）。配合 Java 层的 `io.rclash.cpui.MainActivity` 与 `io.rclash.cpui.RclashVpnService`（系统 VPN 授权弹窗 + 前台服务 + TUN 网卡 fd），流量真正在进程内由 Concord 转发。

### 为什么打补丁、为什么对齐版本（原理解释）

1. **上游本身就改了 13 个第三方库的源码**：Concord 为了性能与特定协议（如 TUN 队列 reactor 需要的 `tun-rs::AsyncDevice::into_sync`、`boring` 的 `SslRef` 记录层读取接口、`rustls` 的内核连接交接接口），在它自己的 `vendor/` 目录里改了 `tokio`、`rustls`、`boring`、`tun-rs`、`quinn`、`h3` 等 13 个库的代码，并通过上游根 `Cargo.toml` 的 `[patch.crates-io]` 替换了这些库。
2. **Cargo 规则会忽略依赖内部的 `[patch]`**：当我们把 `concord-android` 加为普通依赖时，上游的 `[patch]` 表不会自动生效，Cargo 会去 crates.io 下载原版 `tun-rs 2.8.16`、`boring` 和 `rustls`。结果就是上游源码调用 `into_sync` / `read_sequence` 等方法时**找不到方法编译报错**——不是 Concord 代码坏了，而是它依赖自己改过的那版库。
3. **补丁与版本号必须精确对应**：上游 vendor 目录里的 `boring` 是 `5.4.0`、`rustls` 是 `0.23.46`。Cargo 在 `[patch]` 里如果声明的版本低于依赖要求的小版本（例如依赖要 `^5.4` 却用了 `5.4.0` 或 Cargo 自动选到 `5.7.2`），Cargo 会**同时保留原版新版和补丁版**，Concord 链到了原版新版上，依然报“方法不存在”。所以构建 Android 前必须把这 6 个包锁到 vendor 目录声明的版本。
4. **为什么 patch 不直接换成最新版依赖**：如果给上游 vendor 的补丁改版本号强行套到最新 `boring` / `rustls` 上，上游 C 结构体绑定（`boring-sys` 的 BoringSSL C 接口、`rustls` 内部方法签名）已经对不上，会因为 API 变更编译失败或产生 ABI 内存崩溃。用 Concord 官方锁定的那组版本是**唯一保证内存安全的组合**。
5. **补丁为什么不影响桌面端**：`scripts/build-android.py` 只在构建 Android 的那条 `cargo` 命令上用 `--config patch.crates-io...` 传补丁，并在 `finally` 中恢复桌面 `Cargo.lock`，同时 Android 使用独立的 `target-android/` 编译目录。桌面打包脚本（`build-windows.ps1` 等）走正常 `Cargo.lock`，完全不接触补丁。

### 复现构建命令

```bash
python scripts/build-android.py --abi arm64-v8a          # 真机 release APK
python scripts/build-android.py --abi arm64-v8a --debug  # debug APK
```

输出：`dist/android/Rclash-CPUI-android-arm64-release.apk`（已验证包含 `librclash_app.so` 内嵌 `concord_start`/`concord_adopt_fd` 符号、`libc++_shared.so`、GeoDB 资源与完整 INTERNET/VPN 权限声明）。
