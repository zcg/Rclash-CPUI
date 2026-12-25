# Rclash 项目约定

**适用范围：本项目所有开发与审查任务。开始任务前先读本文件。**

## 修改与提交

- 每次修改完成后，按主题整理本次任务的改动并提交到本地 Git 仓库。**仅在用户明确要求时推送远端**；涉及 GitHub Release 或 `gh` 操作时必须显式指定 `-R zcg/Rclash-CPUI`（自己的 fork），严禁推送到上游原版 `2716190547/Rclash`。
- 新增或修改 `crates/` 下的 Rust 代码时，遵循项目工具链的 `rustfmt` 格式（可用 `rustfmt --edition 2021 <文件>` 或 `cargo fmt -p <包名>`）。项目已全面迁移到 CPUI 0.4.3，**不存在 `vendor/mark-ui` 或旧 GPUI 组件**，严禁引用或恢复它们。
- 完成修改后由用户自行检查；未经用户要求不打开预览、不用 computer use 操作桌面。

## 严禁中断用户代理（血泪教训）

- **本机网络高度依赖 Rclash 常驻，任何任务中严禁随意断开、杀死或重启用户正在运行的代理客户端或 `rclash_service.exe`。**
- 构建、测试、依赖下载必须在用户代理保持在线的前提下进行；不要先退出 Rclash 再去编译、打包或等待人工操作。
- 重启应用、切换内核、切换系统代理或执行任何可能影响代理的操作后，**必须实测确认代理仍然连通**（例如 `curl -x http://127.0.0.1:<port> https://www.gstatic.com/generate_204`）。
- 任何需要管理员授权弹窗的脚本操作，不得在已停止代理的空窗期发起。

## UI 与组件规范（CPUI 0.4.3 优先）

- **最高准则是 CPUI 0.4.3 官方设计指导与原生组件**，优于本地旧代码和历史设计稿。参考来源：
  - 官方文档（`dev` 分支）：`https://github.com/DEEIX-AI/cpui/tree/dev/docs`（`design.md`、`theming.md`、`layout.md`、`widgets.md`、`guide.md`、`performance.md`）。
  - 官方示例源码：`cpui/examples/common/gallery.rs` 与 `catalog.rs`（本地 Cargo registry 源码 `cpui-0.4.3`）。
  - 本地 UI 规范：`docs/design/design-system.md`。
- **以用户肉眼验收为准，禁止 computer use 自动截图测试**：UI 改动完成后，可构建并用 `--ui-preview` 拉起完全隔离的预览窗口交给用户亲眼看、反馈迭代，直到用户明确满意。预览模式绝不能启动真实内核、修改系统代理、发外部探测请求或读写真实用户配置。
- 主题与尺寸：使用 `Theme::light()` / `Theme::dark()` 配合 `with_accent` / `with_font_size`，**不得篡改 `spacing = 8`、`row_height = 28`、控件高度 `24/32/40` 等官方几何 token**，否则会破坏内置按钮、输入框与分段控件的默认内边距。整体缩放统一走 `ui.set_zoom(ui_zoom)`。
- 视觉节奏：优先官方 `block`（细分隔线 + `font_medium` 标题 + 等宽注记）、`ui.sidebar_item` / `ui.sidebar_label`、`ui.form` / `ui.field`、`ui.labelled` 行、原生 `ui.table` 与虚拟化 `ui.list`；避免卡片套卡片与大面积重阴影。
- 数据列表（代理节点、连接、规则、日志）必须使用虚拟化 `ui.list` 或 `ui.table`，工具栏固定在滚动容器外；日志使用 `.stick_to_end()`，行带按钮时使用 `.scrollbar_gutter()` 防止布局位移。

## 按需构建与安装

- **Windows**：`just win-release` 或 `powershell -ExecutionPolicy Bypass -File packaging/build-windows.ps1`。产出 `dist/windows/` 下的 zip 与 NSIS 安装包。打包只读构建产物；覆盖安装前须用户确认旧客户端已关闭。
- **Android**：`just android-release`（arm64 真机）或 `python scripts/android-build.py x86_64 release`（x86_64 模拟器），产出 `dist/android/*.apk`。
- 完成修改并交付安装包后，等待用户实际安装验证反馈。
