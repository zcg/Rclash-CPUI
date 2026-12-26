# Rclash-CPUI 设计规范（CPUI 0.4.3 官方体系）

适用于 `crates/rclash_app` 的全部界面（Windows / macOS / Linux 桌面宽屏与 Android 移动端窄屏）。

> **最高准则：CPUI 官方设计指导与原生组件优先。** 本项目 UI 以 CPUI 官方 `Gallery`（`examples/common/gallery.rs`）和 `Catalog`（`examples/common/catalog.rs`）的设计语言为基准。旧的 GPUI、`vendor/mark-ui` 实现已彻底移除，任何新代码不得引用或模仿它们。

## 1. 代码结构

- **主题映射**：`crates/rclash_app/src/theme.rs` 将品牌调色板（`rclash_core::theme::PaletteSpec`）映射为官方 `cpui::Theme`，并暴露延迟色与流量曲线色。
- **壳层与共享原语**：`crates/rclash_app/src/views/mod.rs` 提供 `block` / `block_header`、`labelled`、`divider`、`dot`、侧栏、页头、移动底栏和通知区。
- **页面视图**：`views/{home,proxies,profiles,connections,rules,logs,settings}.rs` 读取 `client::Client` 状态，通过 `Client` 方法触发异步动作，不在视图层直接执行网络或内核 I/O。
- **局部 UI 状态**：纯界面交互状态（如展开详情、排序指针）优先使用官方 `ui.local` / `ui.local_mut`，不污染全局持久化偏好。

## 2. 官方主题 Token（严禁破坏）

| Token | 官方值 | 用途 |
|---|---|---|
| `spacing` | **8.0** | 基础间距；控件内边距、卡片间距、表单行间距都由它派生（**绝不能改成 4**，否则所有按钮/徽章内边距减半变形） |
| `radius_sm` / `radius` / `radius_lg` | **4 / 6 / 10** | 小标签 / 按钮与输入框 / 面板与弹窗圆角 |
| `control_height_sm` / `control_height` / `control_height_lg` | **24 / 32 / 40** | 三档控件高度 |
| `row_height` | **28** | 列表、表格、侧栏行高 |
| 字号基准 | `with_font_size(14.0)` | `font_size` 14、注记 `text_sm` 12、标题 `heading` 18、`title` 24 |
| `motion` | 默认 `0.12`（`reduce_motion` 时为 `0`） | 官方过渡动画时长 |

**缩放与字体**：`ui_zoom` 通过 `ui.set_zoom(prefs.ui_zoom.clamp(0.8, 1.5))` 整体等比缩放界面，**不要把 `ui_zoom` 乘进主题字号**（那会导致文字挤爆固定高度的按钮）。
**配色**：使用 `Theme::light()` / `Theme::dark()` 的 `.with_accent(accent).with_font_size(14.0)` 派生 `accent_hover`、`accent_active`、`ring`、`selection` 和 `accent_foreground`，禁止手写 `accent_foreground = 白` 或把 `border_strong` 设为强调色。

## 3. 视觉节奏与组件规范

1. **区块用细线而非卡片堆叠**：`block(ui, title, note, body)` = 顶部 1px `border` 分隔线 + `font_medium` 标题 + 右侧 `text_sm().mono().muted()` 注记 + `gap(16)` 内容。仅在需要强调表面分组的单面板（如概览控制面板）使用 `theme.muted` 浅底 + `1px` 边框 + `radius_lg`，不使用大阴影。
2. **侧栏**：官方 `ui.sidebar_item`（选中态自带浅 `muted` 底与前景图标）与 `ui.sidebar_label` 分组小标题，支持折叠为纯图标模式（`prefs.sidebar_collapsed` 持久化）。底部状态条用状态圆点 + `status_label` + Core 版本，不套重卡片。
3. **按钮层级**：主操作唯一 `.primary()`；常规次级操作 `.outline()`（白底细描边，如“刷新”“测速”“编辑”）；弱/工具图标操作 `.ghost()`（配合 `.icon_only().small().tooltip(...)`）；破坏性操作谨慎用 `.danger()`。
4. **徽章用于状态**：`ui.badge` 用 `.success()/.warning()/.danger()` 表达状态；普通计数与属性用 `.text_sm().muted()` 或 `.mono().muted()` 文本，避免满屏徽章。
5. **数字等宽对齐**：IP、延迟、速率、字节数、日志级别用 `.mono()`，表格数值列用 `Align::End` 右对齐。
6. **列表与表格**：
   - 结构化数据（连接、规则、配置列表）使用原生 `ui.table(&columns, len).row_height(...).h_fill()`，开启 `.scrollbar_gutter()`，用 `.selected(&mut sel)` 管理选中行、`.sort(&mut sort)` 支持表头排序。
   - 代理节点支持网格与列表双模式（`prefs.proxy_view_mode`），网格也按“行”用 `ui.list` 虚拟化，保证上千节点只实例化可见项。
- 卡片网格统一用官方响应式 `ui.grid(min_column).gap(...)`（如设置页内核能力、概览服务连通性、已保存端点、概览节点卡片），按可用宽度自动决定列数，不再手写分块/固定列宽。
- **代理页随路由模式自适应**：规则模式显示策略组；全局模式只显示「全部节点」（去重后的 GLOBAL 直选，点选即生效）；直连模式不展示节点与策略组，仅说明并给出切换按钮。代理提供者区块只展示真实 `proxy-providers`（隐藏内核合成的 `default`），窄屏改为两行卡片。
- **配置页「已安装配置」**：桌面表格列出 名称 / 类型 / 到期时间 / 剩余流量（带使用比例进度条）/ 更新时间 / 状态（宽屏显示全部列，中屏隐藏类型与更新时间），窄屏为两行卡片；选中行后下方为操作栏（启用 / 编辑 / 刷新订阅 / 删除）。
   - 日志使用 `ui.list` + `.stick_to_end()` 自动跟随最新条目，行高 26，固定 `Level` 列宽避免横向跳动。
   - 工具栏（搜索、过滤、暂停、刷新）放在外层非滚动列中固定，不随列表滚动；窄屏（可用宽度 `< 640`）时代理、日志、连接工具栏拆成两行/三行，避免搜索框被固定宽度控件挤没。
7. **表单与设置**：
   - 桌面宽屏用 `ui.form()` 自动对齐标签列 + `ui.field("标签")`；窄屏（可用宽度 < 540 或 Android/iOS）自动切换为纵向堆叠的 `ui.field`，控件宽度 `.w_fill()` 自适应，杜绝 360dp 屏幕溢出。
   - 开关状态类设置使用 `ui.switch`，`labelled` 行用于右侧放滑块/下拉框的场景。

## 4. 窄屏与移动端适配

- 当窗口宽度 `< 920` 或为 Android/iOS 时进入窄屏模式：隐藏左侧栏，底部导航为 **4 个主入口（概览、代理、配置、设置）+「更多」**，图标在上、文字在下的原生 Android 样式；进入连接/规则/日志等二级页面时，在底栏上方显示三枚大触控入口，随时切换，不挤压 7 个标签。
- 窄屏工具栏启用 `.flex_wrap()`，节点列表在宽度 `< 520` 时强制使用单列紧凑行，不显示拥挤多列网格。
- 页面内边距：宽屏 `28px`，窄屏 `14–18px`；移动底栏触摸目标保持高度充足（图标 18px + 文字 + `py(4)`）。

## 5. 性能与内存预算

- **零 I/O 空闲**：CPUI 立即模式在窗口无变化时零重绘；界面代码不得在 `view()` 中执行阻塞 I/O 或创建后台任务。后台数据由 `Client` 通过 `Event` 通道与 `ui.request_repaint` 推送。
- **虚拟化优先**：代理、连接、规则、日志四个数据密集页面在原生层只实例化可见行，不在内存中缓存大量 widget 结构。
- **流量图开销**：`ui.canvas` 用 `Path` 三次贝塞尔平滑曲线与 `fill_path_gradient` 绘制，仅对 `TRAFFIC_HISTORY`（90 点）建少量栈上路径对象。

## 6. UI 预览隔离（`--ui-preview`）

- `crates/rclash_app/src/ui_preview.rs` 提供内存态 `PreviewBackend`，数据目录指向系统临时目录，独立单实例 ID `io.rclash.cpui.ui-preview`。
- `Client` 在 `--ui-preview` 下拦截：真实内核启停（改为内存 `health` 翻转）、系统代理开关（仅改内存布尔值）、`attach_backend` 自动开系统代理、`save_prefs` 落盘、`refresh_exit_ip` 与 `probe_service_statuses` 外部网络请求、托盘创建及轻量模式关窗行为。确保预览完全不影响用户真实环境。
