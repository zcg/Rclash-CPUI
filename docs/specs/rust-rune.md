# CPUI 五端架构（替代旧 GPUI / Rune 方案）

> 状态：已实施。旧 GPUI 桌面实现、`vendor/mark-ui` 与 `crates/rclash_rune` 已删除；产品名为 **Rclash-CPUI**，与仍在维护的原版 Rclash 并存（独立数据目录、App ID `io.rclash.cpui.desktop` / `io.rclash.cpui`）。

## 结构

- `crates/rclash_core`：模型、配置（`AppPaths::resolve` / `portable`）、主题调色板、i18n、`CoreBackend` trait；不依赖任何 UI。
- `crates/rclash_state`：诊断/规则快照与共享状态辅助。
- `crates/rclash_backend`：HTTP/WS 控制器客户端、`CoreBackend` 实现、订阅/覆盖管线、桌面端 `core_supervisor`/TUN/系统代理/导入/更新安装器。桌面子系统通过 `cfg(any(macos, windows, linux))` 与移动端隔离。
- `crates/rclash_app`（Cargo 包 `rclash-app-cpui`，二进制 `rclash-cpui`）：CPUI 0.4.3 实现。
  - `client.rs`：UI 线程状态 + Tokio 后台运行时；所有后台结果经 `Event` 通道与 `cpui::Waker` 回到 `drain_events`。
  - `managed.rs`：桌面托管内核生命周期（配置覆写 → 沙箱校验 → `CoreSupervisor` → 端口就绪 → 失败回滚）；移动端返回 `Unsupported`。
  - `app.rs`：`cpui::App` 实现、托盘（`cpui-desktop`）、单实例、主题/语言热切换、关闭到托盘。
  - `views/`：`shell`（宽屏侧栏 / 窄屏底部导航）、首页、代理、配置/端点/编辑、连接、规则、日志、设置。
  - `mobile.rs`：Android `android_main` 与 iOS `rclash_cpui_main` 导出，宿主注入 `AppPaths::portable`。
- `crates/rclash_service`：受保护的系统服务与 IPC；新增 issue #14 的内嵌内核宿主接口（可选 feature，见 `docs/plans/embedded-rust-kernels.md`）。
- `crates/rclash_script_runner`：独立 JS 覆盖脚本执行器。

## 平台边界

- 桌面（macOS / Windows / Linux）：完整功能——托管内核、托盘、单实例、开机启动、更新、Clash Verge 导入、脚本执行器。
- 移动（Android / iOS）：同一套 CPUI 视图与状态层；仅保留远程控制器端点、配置/编辑/预览与移动布局。不链接 `cpui-desktop`，不编译子进程/TUN/提权/更新/托盘逻辑。Android 入口 `packaging/mobile/android`（Gradle + cargo-ndk，`dev.cpui.CpuiActivity`），iOS 入口 `packaging/mobile/ios`（XcodeGen + `build-rust.sh`），Bundle 使用独立的 Rclash-CPUI 标识。
- 移动端目前通过远程 Clash 兼容控制器工作；原生 VPN（`VpnService` / `NETunnelProvider`）宿主与 DNS/流量统计属于后续移动打包工作，接口已在 `managed.rs`/`client.rs` 预留。
- 移动端数据目录：Android 使用 `internal_data_path()`（可由 `RCLASH_CPUI_DATA_DIR` 覆盖），iOS 使用 `dirs::data_dir()/Rclash-CPUI`；首次启动默认进入「配置 → 端点」页。
- 打包步骤见 `packaging/mobile/README.md`；`cargo ndk -t arm64-v8a check -p rclash-app-cpui` 已通过。

## 设计约束

- 立即模式：一帧可能执行两次，回调内只改状态，不执行幂等性未保证的副作用。
- 主题：`PaletteSpec::resolve_with_custom` 与 `network_colors()` 映射到 CPUI `Theme`；支持跟随系统 / 浅色 / 深色、调色板、缩放与减少动效。
- 响应式：可用宽度 < 780 或移动平台切换为底部四主入口（首页 / 代理 / 配置 / 设置），次级页面（连接 / 规则 / 日志）从页面顶部返回或首页快捷入口进入。
- 数据订阅：连接/流量/内存/日志流按 generation 校验，断开或切换内核后旧流自动失效。

## 验证与发布

- `cargo fmt -p <包名>` 按包格式化，避免触及已删除的 vendor 目录。
- 桌面打包脚本和 CI 源目录已更名为 `rclash-app-cpui` / `rclash-cpui` / `Rclash-CPUI`；发布产物外层文件名沿用 `Rclash-v...` 以匹配既有签名/镜像脚本，应用显示名、安装标识与数据目录均为 `Rclash-CPUI`。
- 待完成项：在内嵌内核上游提供库入口后接通 `rclash_service::embedded`；移动端原生 VPN 宿主、签名与商店配置。
