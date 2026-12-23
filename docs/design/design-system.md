# Rclash-CPUI 设计规范

适用于 `crates/rclash_app` 的全部界面（桌面宽屏侧栏与移动窄屏底部导航）。本规范基于 **暖纸霁蓝（Warm Paper × Calm Cerulean）** 品牌体系与 **纸面抬升（Paper Elevation）** 原则，面向代理客户端高密度实时监控、高频节点切换与多维检索的场景。

> 状态：旧 GPUI / Rune / `vendor/mark-ui` 实现已移除；当前全部界面由 CPUI 0.4.3 立即模式控件与 `painter` 画布实现。

## 1. 代码结构

- **调色板与语义色**：`crates/rclash_core/src/theme.rs` 定义 `PaletteSpec`（9 套内置调色板 + 自定义）、`RgbColor`、`NetworkSemanticColors` 与 WCAG `readable()` 对比度求解。
- **CPUI 主题映射**：`crates/rclash_app/src/theme.rs` 将调色板映射为 `cpui::Theme`（`cpui_theme` / `theme_pair`），并把延迟/路由语义色暴露给自绘画布。
- **应用壳层与视图**：`crates/rclash_app/src/views/mod.rs` 负责侧栏、底部导航、页头与通知条；`views/{home,proxies,profiles,connections,rules,logs,settings}.rs` 各自读取 `client::Client` 状态。
- **状态与异步动作**：`crates/rclash_app/src/client.rs` 持有界面状态并通过 Tokio 后台任务与 `Event` 通道驱动重绘；视图不直接执行网络或内核 I/O。

## 2. 核心原则

1. **纸面抬升**：暖纸画布 + 微沉侧栏 + 抬升卡片 + 细边框。卡片统一使用 `theme.surface`、`rounded(10)`、`p(12..14)`，页面背景使用 `theme.background`。
2. **语义颜色优先**：延迟、路由与健康度只通过 `theme.{accent,success,warning,danger,foreground,muted}` 或 `NetworkSemanticColors` 取色，禁止在视图中硬编码色值。
3. **全量主题适配**：所有颜色来自 `ui.theme()`；设置修改后由 `RclashApp::sync_appearance` 调用 `ui.set_theme` / `ui.set_themes` 与 `ui.set_locale` 立即生效。
4. **可读性**：正文使用 `theme.foreground`，辅助文字使用 `.text_sm().muted()`；对比度由 `PaletteSpec::network_colors()` 的 `readable()` 保证至少 4.5:1。
5. **等宽数据**：延迟、流量、速率与日志内容使用 `.mono()`；标题与按钮使用 `.font_bold()` 或组件默认字重。
6. **克制装饰**：状态圆点与图标仅用于真实状态或导航；空状态使用 `ui.empty(...)`，错误与通知使用 `ui.alert(...)`。
7. **五端一致**：共享视图按可用宽度响应式切换——宽度小于 `780px` 或运行于 Android/iOS 时显示底部导航（`NavPage::PRIMARY` 四页）与返回按钮，否则显示 196px 左侧栏。

## 3. 尺寸与间距

| 项目 | 取值 |
|---|---|
| 桌面主窗口 | `1120 × 780`，最小 `860 × 600` |
| 宽屏侧栏宽度 | `196px`，内边距 `12px` |
| 内容区内边距 | 宽屏 `18px`，窄屏 `12px` |
| 卡片圆角 / 内边距 | `10px` / `12–14px` |
| 小控件圆角 / 行圆角 | 组件默认 / `6px` |
| 页面区块间距 | `10–12px`，行内间距 `6–8px` |
| 界面缩放 | 设置项 `ui_zoom` 范围 `0.8–1.5`，映射到 CPUI 主题字号 |

## 4. 组件约定

- 页面操作按钮优先 `ui.button(...).primary()`；破坏性操作用 `.danger()`；次要动作用 `.ghost()` / `.outline()` / `.small()`。
- 状态标签使用 `ui.badge(...)` 的 `.primary()` / `.success()` / `.warning()` / `.danger()`。
- 搜索、过滤、暂停/清空等工具栏使用单行 `ui.row().w_fill().gap(8).items_center()`，输入框 `.w_fill()`。
- 可滚动页面统一 `ui.scroll().w_fill().fill().children(...)`；日志使用 `.stick_to_end()`。
- 流量图通过 `ui.canvas(Sizing::FILL, 130.0).paint(|p| ...)` 自绘，颜色取自 `theme::semantic()` 与 `p.theme()`。
- 所有界面文案通过 `views::t(zh, en, zh_s)` 提供中英双语；新增语言时跟随 `SupportedLocale` 扩展。

## 5. 移动端

- 入口在 `crates/rclash_app/src/mobile.rs`，打包骨架位于 `packaging/mobile/{android,ios}`。
- 移动端隐藏桌面专属功能（托管内核子进程、托盘、开机启动、自动更新、Clash Verge 导入）；远程端点与配置管理保持可用。
- 触控目标遵循 CPUI 默认控件尺寸，布局优先单列与换行，不依赖悬浮提示。
