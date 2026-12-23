# Rclash-CPUI 移动端打包骨架

当前移动端使用与桌面端相同的 CPUI 视图与状态层，默认以**远程控制器端点**模式运行；托管内核子进程、托盘、自启动、自动更新和 TUN 服务仅在桌面端提供。Android / iOS 的原生 VPN 宿主（`VpnService` / `NETunnelProvider`）与进程内内核属于后续工作。

## Android

要求：JDK 17+、Android SDK（platform 36、build-tools）、NDK 28+、Rust 目标（`rustup target add aarch64-linux-android x86_64-linux-android`）以及 `cargo-ndk`。

```bash
# 真机 / arm64 模拟器
cd packaging/mobile/android
./gradlew assembleDebug -Pcpui.abis=arm64-v8a

# x86_64 模拟器（如 MuMu / Android Studio AVD）
./gradlew assembleDebug -Pcpui.abis=x86_64
```

产物位于 `packaging/mobile/android/app/build/outputs/apk/debug/app-debug.apk`，包名 `io.rclash.cpui`，应用名 `Rclash-CPUI`。

- 原生库由 `cargo ndk` 构建 `rclash-app-cpui` 的 `cdylib`（`librclash_app.so`），入口为 `crates/rclash_app/src/mobile.rs` 的 `android_main`。
- 应用数据目录默认使用 Android `internal_data_path()`（可用环境变量 `RCLASH_CPUI_DATA_DIR` 覆盖）。
- 首次启动默认打开「配置 → 端点」页，填入远程 Clash 兼容控制器地址即可使用。
- 发布签名：在 `packaging/mobile/android/keystore.properties` 配置 `storeFile`、`storePassword`、`keyAlias`、`keyPassword`（不要提交该文件）。
- 已在本机 MuMu 模拟器（x86_64）安装并启动 `app-debug.apk` 验证：首页、配置页、设置页与底部导航显示正常。debug 包在模拟器上偏慢属正常现象，体验请使用 `assembleRelease` 构建。

## iOS

要求：macOS + Xcode 16+、`xcodegen`、Rust 目标（`aarch64-apple-ios`、`aarch64-apple-ios-sim`）。

```bash
cd packaging/mobile/ios
xcodegen generate
open RclashCpui.xcodeproj
```

- `build-rust.sh` 会构建 `rclash-app-cpui` 静态库并由 Xcode 链接；入口为 `rclash_cpui_main`。
- Bundle ID 为 `io.rclash.cpui`，显示名称 `Rclash-CPUI`。
- 需要在 Xcode 中配置 `DEVELOPMENT_TEAM` 后才能在真机运行。
