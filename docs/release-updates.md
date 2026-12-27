# 发布应用更新

从 v0.2.2 开始，正式版优先从 GitHub Releases 获取 `Rclash-update.json`，连接失败时可从 [Gitee 镜像](https://gitee.com/zeng_sc/rclash-releases/releases) 获取。旧客户端需要先手动安装一次。更新使用独立的 Ed25519 密钥，macOS 仍使用 ad-hoc 签名，Windows 安装器仍未做 Authenticode 签名。

## 首次配置

如果已有用于 Rclash 更新的密钥，请沿用原密钥。首次生成可在仓库外的安全目录中用 OpenSSL 3 执行以下命令。

```bash
umask 077
openssl genpkey -algorithm ED25519 -out rclash-update.pem
openssl pkey -in rclash-update.pem -pubout -outform DER | tail -c 32 | od -An -v -tx1 | tr -d ' \n'
echo
```

在仓库的 **Settings → Secrets and variables → Actions** 中配置下列各项。妥善保管私钥的离线备份，避免将私钥写入仓库、构建日志或聊天。

| 类型 | 名称 | 内容 |
| --- | --- | --- |
| Repository variable | `RCLASH_UPDATE_PUBLIC_KEY` | 第二条命令输出的 64 位十六进制公钥 |
| Repository secret | `RCLASH_UPDATE_PRIVATE_KEY` | 完整的未加密 PKCS#8 PEM，含首尾行与换行 |
| Repository secret | `GITEE_RELEASE_TOKEN` | 用于创建 Gitee 发行版和上传附件的访问令牌，仅镜像任务使用 |

客户端编译时嵌入公钥。直接切换密钥会导致已安装版本拒绝新清单，需要先用旧密钥发布支持新公钥的过渡版本。限制发布标签和工作流的写权限。

## 发布流程

在 Apple Silicon Mac 上安装项目工具链与 Xcode，使用 `gh auth login` 登录有发布权限的 GitHub 账号。同步 `Cargo.toml`、`Cargo.lock` 与 `CHANGELOG.md` 后，将待发布提交推到 `main`。在与远端 `main` 一致的干净工作区执行

```bash
./scripts/release-macos.sh
```

1. 本机从仓库变量读取更新公钥，运行完整的 macOS release 构建，检查应用签名与 arm64 架构。脚本不安装、不重启，不采用个人 GeoDB 目录或自定义内核路径。DMG 供手动安装，ZIP 供应用内更新。
2. 脚本将两份安装包上传到以提交 SHA 为目标的 GitHub 草稿，草稿正文暂存公钥和两个 SHA-256。随后触发 `main` 上的 Desktop release。云端只构建 Windows、Linux 各两份安装包。日常 CI 仍包括 macOS 和 iOS 目标。
3. 发布任务核对草稿状态、提交、公钥及下载摘要。[签名脚本](../scripts/sign-update.py)只在 GitHub 的签名步骤读取私钥，为六份安装包签署更新清单。发布前再次逐项比对八份附件，含 `Rclash-update.json` 和 `SHA256SUMS`。发布时用对应版本的变更记录替换草稿正文。
4. 含预发布标识的版本仅发布为 Pre-release。正式版同步 Gitee，并从 `website` 分支部署官网。只有开启 Beta 通道的客户端接收测试版。

### 分步操作与恢复

- 仅打本机包用 `./packaging/build-macos.sh`。仅构建 Windows 和 Linux 时，在 Desktop release 留空 `publish_tag`。
- `./scripts/release-macos.sh --stage-only` 只上传草稿。随后在同一提交上手动运行 Desktop release 并填写 `publish_tag`，或推送对应的版本标签。两种方式选其一。单独推标签无法生成 macOS 包。
- 草稿完整但触发失败时，可从 `main` 手动触发。云端任务中断时优先重跑原任务的失败步骤，保留已上传且摘要相同的附件。不要修改草稿正文或手动发布。若草稿不完整、版本或摘要不符，先检查对应提交和文件，仅在确认未发布后清理错误草稿，已发布标签不得重用。

### 构建耗时与缓存

| 场景 | 如何减少重复工作 |
| --- | --- |
| 本机 macOS 安装 | `./packaging/build-macos.sh --install --no-dmg` 使用开启增量编译的 `release-local`，跳过 DMG 和 ZIP。已有归档不会刷新。需要分发时运行不带参数的脚本。 |
| 日常 CI | 仅改网站、文档或根目录 Markdown 时跳过 Rust CI。其余变更在三平台执行工作区测试，保留脚本集成测试需要的独立 runner，省去先跑一轮 `cargo check`。 |
| 正式发布 | macOS 复用本机 Cargo 和 Concord 缓存，Windows 与 Linux 优先从 `main` 触发以复用 Actions 缓存。正式包保留 ThinLTO。 |
| 打包与签名 | Windows、Linux 安装包上传为 Actions artifact，macOS 包从草稿读取。签名脚本复用六个包的 SHA-256，另算一次签名清单摘要生成 `SHA256SUMS`。 |

macOS 的 `release-local` 安装包在签名前裁剪本地符号。排查崩溃时，可使用同一次构建保存在 `target/release-local/` 下的原始可执行文件。

macOS 默认不随包附带 GeoDB，也不会自动读取 `.cache/core-assets/`。已有安装继续使用用户目录中的数据库。若要让新安装离线使用地理分流规则，打包时将 `RCLASH_GEODB_DIR` 指向备有相应数据的目录。例如，在 Apple Silicon 上使用已缓存的数据库时运行以下命令。

```bash
RCLASH_GEODB_DIR="$PWD/.cache/core-assets/arm64/geodb" ./packaging/build-macos.sh --install --no-dmg
```

脚本只打包该目录中已有且非空的 `Country.mmdb`、`geoip.dat`、`geosite.dat` 和 `ASN.mmdb`。指定目录中没有符合条件的文件时，脚本会在编译前退出。

比较构建时间时，按平台区分冷构建与缓存命中。先看 `concord-cache` 命中后是否跳过源码准备和 Go 安装，再看 Rust 缓存恢复、平台打包和上传各自耗时。镜像同步时间单独记录。

#### v0.2.2 编译耗时记录

以下取自 [首次构建](https://github.com/2716190547/Rclash/actions/runs/49758688728) 和 [发布构建](https://github.com/2716190547/Rclash/actions/runs/49763913326) 的 Cargo 日志。首次构建在上传安装包并保存内核缓存后取消，以便纳入字体修复。发布构建复用了 Rust 依赖和固定版本的 Concord。两次提交有少量差异，数据用于定位耗时，不含排队、恢复缓存、打包和上传。

| 平台 | 首次编译 Rclash | 首次编译 Concord | 缓存命中后合计 |
| --- | ---: | ---: | ---: |
| macOS arm64 | 9 分 42 秒 | 9 分 37 秒 | 3 分 03 秒 |
| Linux x86_64 | 7 分 51 秒 | 8 分 26 秒 | 2 分 13 秒 |
| Windows x86_64 | 11 分 14 秒 | 14 分 00 秒 | 3 分 13 秒 |

### Gitee 正式版镜像

发布任务直接调用 [镜像工作流](../.github/workflows/mirror-gitee.yml)。手工在 GitHub 发布正式版时也会触发同步。镜像只存放发行附件和下载说明，源码保留在 GitHub。草稿和预发布版不参与同步。

[镜像脚本](../scripts/mirror-gitee.py) 读取 GitHub 发行页，只下载缺失的附件，按 GitHub 提供的 SHA-256 校验后上传。确认三个平台共六个安装包都已就位，再依次同步 `SHA256SUMS` 和原始的 `Rclash-update.json`。客户端只使用镜像 API 提供的稳定版标签，在固定域名下载并按内置公钥验证。

若镜像失败，保留已发布的 GitHub 版本，在 **Mirror stable release to Gitee** 中指定原标签补传即可。也可待线上任务结束后，在已登录 `gh` 并配置了 `GITEE_TOKEN` 的发布机上执行 `python3 -u scripts/mirror-gitee.py v0.2.2`。省略标签时同步最新正式版。不要重建同名安装包或重签清单。

## 下载与提示

支持自动安装的正式版默认在启动 30 秒后和此后每 6 小时检查一次。自动检查与下载不显示进度，失败只记日志，等待下次检查。手动检查会在「设置 → 关于与诊断」显示结果。关闭「自动下载更新」会停止后台检查，已就绪的安装包会保留。

客户端在数据目录的 `updates/` 保存已校验的安装包和签名清单 `release.json`。启动时在后台重新验证签名、版本、平台、文件大小和 SHA-256。验证通过后，即使离线也能显示「安装更新」。安装时会再次验证独立副本。应用更新或回滚后会清理缓存，回滚当次会话暂停自动检查。

## 切换与恢复

macOS 需要可写的 `Rclash.app` 所在目录。Windows 需要安装版目录及卸载器（支持自定义安装路径）。用户点击「安装更新」后，客户端将安装包展开到同卷临时目录。Windows 使用 NSIS 的 `/S /RCLASHSTAGE` 模式，暂不改动快捷方式和卸载信息。启用 TUN 时，在旧代理运行期间预先同步受信任内核。取消授权或准备失败会终止更新。

更新助手收到回滚配置和明确的安装信号后，等待原进程退出，再将原安装移入备份目录。切换会短暂重启托管内核。新应用确认配置匹配、托管内核运行、端口可连、系统代理与 TUN 状态恢复后，助手才清理备份。外部内核由用户自行管理。

正常启动失败时助手尝试恢复原安装和偏好设置并重新启动。若系统锁定文件导致无法复原目录，助手会尝试从同级 `.rclash-update-*/previous` 启动，并保留备份。遇到断电、磁盘损坏或回滚失败时，请保留该目录，先确认代理和应用的运行状态，再处理安装文件。


## v0.2.8-beta.4（UI 官方化重构 + 代理断流根治 + 移动端适配）

### 界面：全面对齐 CPUI 0.4.3 官方 Gallery 体系
- 抛弃卡片堆叠与重阴影，采用官方细分隔线 `block`、`sidebar_item`/`sidebar_label` 侧栏（支持折叠为纯图标）、原生 `ui.table` 表格、`ui.form`/`ui.field` 表单、`ui.description_list` 键值说明与 `ui.color_picker` 自定义调色板。
- 修正 `Theme` 几何 token（恢复官方 `spacing=8`、圆角 `4/6/10`、行高 `28`、控件高度 `24/32/40`），`ui_zoom` 改用官方 `ui.set_zoom` 等比缩放，彻底解决字体放大撑爆按钮的问题。
- 代理节点支持网格/列表视图切换并按行虚拟化；连接、规则改用原生可排序表格；日志用虚拟化 `ui.list` + `.stick_to_end()` 自动跟随。
- 移动端与窄屏：底栏扩展为全部 7 个页面（修复旧版手机上无法进入“连接/规则/日志”的问题），工具栏自适应换行，设置表单在窄屏自动改为上下堆叠并避免固定宽度溢出。
- 清理 `AGENTS.md` 与 `docs/design/design-system.md` 中过时的 GPUI / `vendor/mark-ui` 规范，全面替换为 CPUI 0.4.3 官方设计规范。
- 新增 `--ui-preview` 完全隔离预览模式（内存模拟后端 + 临时目录 + 拦截系统代理/内核启停/外部探测/磁盘写入）。

### 网络：根治“代理显示开启但网页打不开，重启才好”
- **TUN 出口网卡防黑洞**：新增 `net_egress` 模块，Windows 下自动识别并避开 Hyper-V (`Default Switch`)、VMware、VirtualBox 及第三方虚拟网卡，在运行时配置中显式注入真实物理网卡 `interface-name`（如 WLAN/以太网），避免内核出站 socket（尤其 Hysteria2/UDP 与 DNS）绑死到无公网路由的内部虚拟交换机。
- **TUN MTU 收敛到 1500**：Concord 在配置未指定时默认 MTU 9000，桌面与 Android VPN 均修正为 1500，消除 Wi-Fi 抖动或 ICMP 受限下的 PMTUD 大包黑洞。
- **数据面健康守护**：每 10 秒轻量巡检（轻量模式/休眠/断开时零网络开销），通过本地代理做真实 CONNECT+TLS 探测并与直连对照；连续 3 次失败且直连正常时，优先通过 `PUT /configs?force=true` **热重载配置免重启修复出口绑定**，无效再优雅重启内核；自动识别休眠唤醒时刻并立即复测；频率限制防止反复重启。
- **系统代理可靠性**：开启系统代理时清理残留 `AutoConfigURL`（PAC）冲突、关闭 `AutoDetect`，备份/恢复保留原始 `ProxyServer` 与 `AutoConfigURL`；开启失败不再静默吞错（回滚开关并提示原因）；后台守护定期检测并修复被其他代理软件篡改的本地系统代理端口。
- **工具链修复**：修复 `scripts/cmake-android.py` 包装器在 `cmake --build` 阶段错误前置 `-DCMAKE_TOOLCHAIN_FILE` 导致 CMake 报 `Unknown argument --parallel` 的问题；修复 `packaging/build-windows.ps1` 生成 SHA256 摘要的跨环境兼容性。


## v0.2.8-beta.5（网卡手动绑定 + 严谨 Auto 逻辑 + 详情/命中率/静默日志 + 安卓专属适配）

### 网卡绑定与自动恢复逻辑重做
- **设置页新增「出口网卡绑定」**：默认 `Auto（自动）`，也可手动指定本机任意网卡（所有物理与虚拟网卡均列出并标注类型/连接状态）。
- **手动模式严格锁定**：手动选网卡后，后台守护绝不自动切换或修改你的选择；点「应用并测试」立即生效并报告真实链路延迟结果。
- **Auto 模式严谨判定**：结合虚拟网卡特征过滤与 Windows `GetBestRoute2` 操作系统真实路由源地址验证，只在当前绑定网卡与系统最佳物理出口**真的不一致**时才热重载切换，提示如实写明 `旧网卡 → 新网卡`（同一张卡不再误弹“已绑定 WLAN”）。
- **砍掉节点抖动触发的自动热重载与公网定时探测**：后台不再每 10 秒向 `gstatic.com` 发外部探测包（流量图上也不会再出现规律的探测尖刺），不会因为节点慢就打断连接或重启内核；睡眠唤醒只刷新状态，不盲目重载。
- **热重载安全性加固**：热重载基于当前真实运行配置文件，并强制对齐客户端正在连接的内核控制器地址与密钥，绝不因重新生成随机控制器端口导致失联。

### 桌面体验改进
- **连接页**：拆分独立的「下载速度」「上传速度」列（与累计下载/上传量分开），所有列支持表头排序；新增「进程」列；底部详情面板补齐进程完整路径、来源/目标地址端口、完整代理链、命中规则与规则序号、实时上下行速度、累计上下行流量、协议类型与关闭按钮。
- **规则页**：新增「命中率」列（基于内核返回的真实命中规则下标 `ruleIndex` 精确统计占比与次数），支持按命中率排序；规则提供者（Rule Providers）以可折叠面板完整保留刷新入口；计数 500ms 缓存避免帧抖动。
- **日志级别新增 `Silent（完全静默）`**：内核不输出日志、客户端暂停日志流订阅，减少 CPU 与内存开销（应用本身从不向硬盘写日志文件）。
- **减少动态效果**：开启后同时关闭全部 4 类 CPUI 内建动画（悬停反馈、弹窗淡入淡出、滚轮平滑滚动、列表重排）并清零过渡时长，开关效果直观可感；下方补充明确说明。
- **概览页端口文案**：将 `:7890 · 混合端口` 改为直观的「本地代理 127.0.0.1:7890」。

### 安卓专属适配与内存优化
- 与桌面逻辑明确分离：安卓底栏改为「4 个主入口（概览/代理/配置/设置）+ 更多」宽松布局，点「更多」展开大触控按钮进入连接/规则/日志，小屏不挤压。
- 规则页在窄屏/安卓改用紧凑触控行（内容 → 目标 + 命中率），全部走虚拟化列表，内存占用恒定。
- 安卓 VPN MTU 统一为 1500，后台轻量模式下守护与遥测完全挂起。


## Rclash-CPUI v0.2.8-beta.6

修复 v0.2.8-beta.5 实测反馈的交互细节问题，仅发布在个人 fork (`zcg/Rclash-CPUI`)。

### 修复内容
- **出口网卡下拉框选择立即生效**：此前在「设置 → 出口网卡绑定」下拉选择后只改了内部待选值、未立即同步保存，导致上方仍显示 `Auto`。现在下拉框直接绑定持久化偏好，**选中即保存并热应用生效**，下方实时显示 `自动模式 / 手动锁定` 徽章与当前已锁定的具体网卡名，并提供「重新应用并测试链路」「仅测试当前链路」按钮。
- **规则页「按命中率排序」修复**：此前按钮与表格本地 `sort` 状态互相覆盖导致点击无反应。现在统一为单一排序状态机，按钮支持「命中率降序 → 命中率升序 → 恢复原顺序」三态循环，同时支持点击表头「命中率 / 类型 / 匹配内容」排序，行顺序真实重排。
- **日志页新增 `Silent`（完全静默）且真正关闭日志**：日志页顶部下拉框现在直接控制内核日志输出级别（与设置页同步），选中 `Silent（静默）` 会立即下发 `log-level: silent` 给内核、清空当前内存日志队列，并在客户端 `Event::Log` 入口硬拦截丢弃后续日志条目（此前桌面端 `set_log_stream_paused` 为空实现、且日志页下拉只过滤显示不控制内核输出，导致静默不生效）。Silent 开启时页面显示明确提示。

### 说明
- Windows 安装器 `setup.exe` 安装前请先从托盘正常退出旧客户端；Android 包 `versionCode=4` 可直接覆盖更新。


## Rclash-CPUI v0.2.8-beta.7（Concord 0.1.1+3 升级 + 内核能力开放 + 编译缓存根治）

仅发布在个人 fork (`zcg/Rclash-CPUI`)。

### 核心升级：Concord 0.1.0 → 官方最新 v0.1.1+3
- **Windows 桌面**：直接打包 Concord 官方预编译 `concord.exe`（v0.1.1+3，经官方 `SHA256SUMS` 校验），打包脚本已改为直接从 GitHub Release 下载预编译内核，**不再在本地重编 Concord**，打包速度从几十分钟缩到几分钟；不附带可选模块 `concord_tsnet.dll`（Tailscale 组网懒加载库，本界面未暴露该功能），安装包更精简且不影响普通代理。
- **Android 移动端**：内嵌 `concord-android` / `concord-ffi` 源码 rev 升级到官方 `v0.1.1+3`（`fcd534e1`），并将 `vendor/concord` 补丁源码完整同步对齐官方 0.1.1+3。

### 多内核能力矩阵与运行时自适应
- `BackendCapabilities` 新增细粒度能力位（规则禁用、DNS/fake-ip 缓存清理、DNS 查询诊断、连接诊断、提供者健康检查），根据**实际 `/version` 返回值**识别 Concord / Mihomo / meow / clash-rs 点亮对应能力。
- 运行时若内核返回 404 / 501 / Unsupported，客户端**自动熔断关闭对应按钮**（例如 Mihomo 嵌入式模式禁用规则 PATCH 接口时会自动隐藏开关），绝不报错弹窗。

### 新增内核能力（在支持的内核上自动点亮）
- **规则页**：
  - 优先使用内核原生 `extra.hitCount` 统计真实命中率（比仅用当前连接推算更准确），保留旧内核回退方案；
  - 新增「启用 / 禁用」单条规则开关（Concord & Mihomo 支持，禁用状态实时显示，重载配置自动恢复）；
  - 新增「网络诊断」区：清空 DNS 缓存、清空 fake-ip 缓存（Concord & Mihomo），输入域名一键 DNS 查询诊断（Concord 专属，已适配官方 DoH `Answer`/`TTL` 格式）。
- **连接页详情**：展示内核上报的拨号失败原因（`failure`）与连接各阶段耗时（DNS / TCP / TLS 毫秒数，`timing`），仅在有数据时展示。
- **代理页**：代理提供者列表新增「健康检查」按钮（Concord & Mihomo 支持）。

### 机制级 bug 修复与缓存收敛
- **日志生命周期独立化**：日志 WebSocket 流从其他遥测流（流量/内存/连接）中独立出来，选中 `Silent` 或「暂停」时**立即物理断开日志订阅连接**（Concord 无订阅流时自动关闭 LogGate，彻底停止日志生成），不再连带重启其他流。
- **网络环境隔离**：启动时清理进程残留的 `HTTP_PROXY`/`HTTPS_PROXY`/`ALL_PROXY` 环境变量（可用 `RCLASH_ALLOW_ENV_PROXY=1` 豁免），非提权内核子进程同样剥离继承的外部代理环境变量；订阅 `AutoFallback` 直连首跳头超时从 30s 缩短至 12s 快速回退。
- **反复全量编译根治**：发现并关闭全局 Cargo 配置 `[unstable] gc = true` 导致自动垃圾回收删除构建指纹（`.fingerprint`）的问题，在项目 `.cargo/config.toml` 中固定 `gc = false`，实测连续编译缓存命中（秒级增量）。
- **设置页**：补充引擎/端口等改动「需重启内核生效」提示。

### UI 修复与代理页收敛
- **规则页**：修复点击「按命中率排序 / 恢复原顺序」后只排一帧、下一帧又回到配置原顺序的问题（现在每帧按当前排序状态稳定生效）；禁启用规则成功后自动刷新快照，状态立即更新。
- **连接页**：修复表头列排序映射错位（点「下载速度」「上传速度」「进程」「规则」等实际按错列排序），新增「进程」排序列；默认按下载速度降序。
- **代理页 · 代理提供者**：隐藏内核自动生成的虚拟 `default` 提供者（它是内联节点 + 策略组的混合清单，不是订阅也无法刷新）；只显示真实 `proxy-providers`（HTTP/File），修复 `subscriptionInfo` 大写字段解析（流量已用/总量/到期时间），高度按行数自适应，并显示到期与更新时间。
- **代理页 · 按路由模式自适应**：全局模式下显示「全部节点」（按名字去重汇总全部代理节点：内联 + 提供者，排除策略组与 DIRECT/REJECT 等内置出站），支持搜索、排序、单节点测速，点选即设为 GLOBAL 全局出口、立即生效并跳过所有策略组；规则模式只显示策略组；直连模式不再展示节点/策略组，仅说明并给出「切换到规则 / 全局模式」按钮。概览页节点卡片同步按模式适配。
- **设置页 · 内核能力**：新增「内核能力」区块，显示已识别内核（Concord / Mihomo / Meow / clash-rs）与各项扩展能力（规则禁用、缓存清理、DNS 查询、连接诊断、提供者健康检查、运行时配置热更新、系统代理、TUN）的启用状态，并说明不支持的能力会自动隐藏、不报错弹窗。

## Rclash-CPUI v0.2.8-beta.8（配置页重做 + 全站响应式 UI 打磨）

仅发布在个人 fork (`zcg/Rclash-CPUI`)。本版在 beta.7（Concord 0.1.1+3、多内核能力矩阵、编译缓存根治）基础上重做配置页，并系统打磨桌面与 Android 界面。

### 配置页（Profiles）重做
- 「已安装配置」改为信息更全的表格：名称 / 类型 / **到期时间**（含剩余天数，≤30 天黄色、≤7 天或已过期红色）/ **剩余流量**（带已用比例进度条，≥75% 黄色、≥90% 红色）/ 更新时间 / 状态；行高 36，高度随配置数量自适应（最多 360px 后滚动）。
- 宽屏显示全部列；中等宽度隐藏「类型」「更新时间」；窄屏（<640px）切换为两行紧凑卡片（名称 + 使用中徽章 / 类型 · 到期 · 剩余流量）。
- 选中行下方操作栏：配置名 +「启用 / 当前配置」+「编辑」+「刷新订阅」+ 右侧「删除」。
- 「已保存端点」改为响应式卡片网格；订阅 / 本地 / 端点表单在窄屏自动堆叠，输入框自适应宽度不再溢出。

### 代理页
- 按路由模式自适应：规则模式只显示策略组；全局模式只显示「全部节点」（去重汇总所有真实节点，点选即设为 GLOBAL 全局出口并立即生效）；直连模式不显示节点 / 策略组，只给说明与「切换到规则模式 / 全局模式」按钮。概览页节点卡片同步按模式适配。
- 「代理提供者」只展示真实 `proxy-providers`（隐藏内核合成的虚拟 `default`），修复 `subscriptionInfo` 大写字段解析，显示到期时间，窄屏改为两行卡片 + 图标按钮。
- 工具栏在窄屏拆为三行（搜索 + 刷新 / 排序 / 仅可用 + 视图切换），不再挤压搜索框。

### 概览页
- 顶部控制面板底部新增当前订阅摘要：到期时间（含剩余天数）与剩余流量，颜色随风险等级变化。
- 「服务连通性」改为响应式卡片网格，可点击单项重测；节点卡片改为自适应网格列数。
- 直连模式 / 全局模式下的节点卡片按模式显示说明或全局出口直选。

### 连接页 / 规则页 / 日志页 / 设置页
- 连接页：工具栏窄屏拆为两行；失败连接在表格与窄屏列表直接显示红色「失败」徽章；详情头部与底部统计行支持换行。
- 规则页：禁用规则的类型 / 目标策略改为弱化样式，窄屏行「已禁用」补齐英文；修复命中率排序只排一帧的回归（现在每帧稳定按当前排序状态生效）；禁用 / 启用成功后自动刷新快照。
- 日志页：工具栏窄屏拆为两行（搜索 + 暂停 / 清空 / 输出级别）；Silent 模式仍显示说明条。
- 设置页：「内核能力」改为响应式卡片网格，显示已识别内核与各能力启用状态；出口网卡下拉、TUN 服务状态行窄屏自适应；补全出口网卡告警的中英文案。

### Android 专属
- 底部导航改为原生 Android 风格：图标在上、文字在下（4 个主入口 +「更多」）；进入连接 / 规则 / 日志时在底栏上方显示三枚大触控入口。
- 各页工具栏、卡片网格、表单在 320–360dp 窄屏下均不溢出。

### 安装提示
- Windows：先退出正在运行的 Rclash-CPUI（托盘 → 退出）再运行 setup.exe 覆盖安装。
- Android：versionCode 6，可直接覆盖安装 arm64-v8a APK。

## Rclash-CPUI v0.2.8-beta.9（Android 修复版：VPN 启动、配置校验与 RPC 能力）

> 本版为正式 Release（非 Pre-release），已设为 Latest，可直接在 Releases 页面看到。

仅发布在个人 fork (`zcg/Rclash-CPUI`)。本版修复 beta.8 在 Android 上暴露的启动失败与校验报错，并补齐 Android 端的内核能力与若干解析缺陷。

### 关键修复
- **Android VPN 启动失败（`config.apply: missing field 'source'`）**：Concord 0.1.1 将 `config.apply` 参数改为 `{ source: ApplySource }`，不再接受 0.1.0 的 `profile` + `overlay`。Android 宿主改为把合并后的配置（mixed-port / log-level / 去掉 tun 段）写入 `profile.yaml`，以 `source.whole` 整份应用。已用官方 Concord 0.1.1 + 你的真实订阅配置在本地实测：配置正常加载、混合端口监听、代理转发成功（HTTP 204）。
- **Android 编辑器「校验预览」报错**：不再返回 "Pipeline preview requires the desktop script runner and kernel validators."。改为调用内嵌 Concord 的 `config.validate` + `profile.inspect`，校验编辑器当前内容（未保存也可校验），通过时显示代理节点 / 策略组 / 规则数量，失败时列出具体错误。

### Android 内核能力与解析修复
- **新实现的能力（经 FFI JSON-RPC）**：清空 DNS 缓存（`dns.clearCache`）、清空 fake-ip 缓存（`dns.flushFakeIp`）、DNS 查询诊断（`dns.query`）、代理提供者健康检查（`provider.healthCheck`）。
- **规则禁用开关在 Android 隐藏**：内嵌 FFI 协议没有规则禁用方法（仅 HTTP 控制器有），不再显示点了必失败的按钮；同时修复规则页 — Concord RPC 的规则字段名是 `kind` 而不是 `type`，之前规则类型全为空、命中率统计失效，现已恢复并带上规则序号。
- **连接诊断**：Android 端连接记录现在解析 `ruleIndex`、`failure`（失败原因）与 `timing`（DNS/TCP/TLS 阶段耗时），详情面板与桌面一致。
- **提供者更新时间**：Android 端 `updatedAt`（Unix 毫秒）按日期格式化显示。
- **设置页内核识别**：Android 端「内核能力」区块正确显示 Concord 与各项能力开关状态。

### Android 交互修复
- 在 Android 上切换当前配置或保存编辑器后，若 VPN 已连接会自动重启 VPN 应用新配置（与桌面端重启内核一致）。
- VPN 启动失败或被拒绝权限时：清除残留的「正在请求系统 VPN 权限并启动本地内核…」提示条，状态回到未连接，不再卡在「启动中」；JNI/编码等早期失败也会正确复位状态。
- 修正 Android 英文界面下少量硬编码中文提示；概览页顶部不再为移动端渲染空的桌面开关行。

### 安装提示
- Windows：先退出正在运行的 Rclash-CPUI（托盘 → 退出）再运行 setup.exe 覆盖安装。
- Android：versionCode 7，可直接覆盖安装 arm64-v8a APK。

## Rclash-CPUI v0.2.8-beta.10（Tailscale 异地组网完整支持）

仅发布在个人 fork (`zcg/Rclash-CPUI`)。本版基于 Concord 官方 `mesh.tailscale` 与 `concord_tsnet.dll` / `libconcord_tsnet.so`（懒加载），在软件内完整支持 Tailscale 组网（NAT 打洞 / WireGuard 加密）。

### 核心特性
- **默认关闭、零内存开销**：未开启时不加载 tsnet 动态库、不启动组网节点，不占任何额外内存；开启后自动按需加载。
- **新增独立「Tailscale 组网」页面**：
  - Windows 左侧栏「网络」分组下新增 `Tailscale` 入口（收起侧栏时也有图标入口）；
  - Android / 窄屏从底栏「更多」里的 `Tailscale 异地组网` 一键进入。
- **完整配置与认证**：
  - **登录支持**：浏览器交互登录（自动生成并展示登录链接，支持「在浏览器打开」和「复制链接」）或填写预授权密钥 **AuthKey**（支持明文查看）；
  - 设备名称（Hostname）、临时设备（Ephemeral，断开/退出忘记状态）、退出登录（Sign out）、重试获取登录链接；
  - 支持自定义控制服务器 **Control URL**（官方 Tailscale 或自建 **Headscale**）。
- **网络路由与出口**：
  - **Exit Node（出口节点）**：下拉选择网内宣告了出口功能的设备，一键让全部公网流量从该设备出口，支持一键取消；支持「使用 Exit Node 时允许访问本地局域网」；
  - **子网路由**：支持开关「接收对端宣告的子网路由（Subnet routes）」；
  - **入站端口**：支持配置允许网内设备访问本机的 TCP / UDP 端口列表（自动校验端口范围并拒绝保留端口 1）。
- **拨号代理（应对网络封锁）**：可选让 Tailscale 的控制连接与 DERP 中继走指定代理分组/节点（UDP 打洞保持本地直连），解决部分网络下控制服务器连不上的问题。
- **设备列表与打洞诊断**：实时展示组网内其他设备名称、100.x IP、在线状态、系统平台与 Exit Node 标识，并支持对单个设备 **Ping** 测试，直接显示是 **Direct（P2P 直连打洞成功）** 还是 **DERP（中继转发）** 及延迟。

### 平台实现说明
- **Windows 桌面**：直接打包官方预编译 `concord_tsnet.dll`（与 `concord.exe` 同放 `sidecar`）；普通模式与升级后的 TUN 服务模式均通过 Concord 原生内嵌 IPC 连接实现实时状态与热更新（不重启代理）。
  - 若本机 TUN 服务仍是旧版 `rclash_service`（不支持 IPC 模式），会自动回退为 HTTP + 配置热重启模式，Tailscale 依然可用；如需实时 Ping/热切换/实时状态推送，可在「设置 → TUN 系统服务」点击一次「安装」升级服务。
- **Android**：APK 内打包源码编译的 `libconcord_tsnet.so` 并自动注入 `CONCORD_TSNET_LIB` 路径，支持实时状态推送、热切换配置（不中断 VPN）、Ping、登录与登出。

### 安装提示
- Windows：先退出正在运行的 Rclash-CPUI（托盘 → 退出）再运行 setup.exe 覆盖安装。
- Android：versionCode 8，可直接覆盖安装 arm64-v8a APK。

## Rclash-CPUI v0.2.8-beta.11（正式版：Tailscale 异地组网完整支持 + 桌面/Android 全量修复）

本版为**正式 Release**，已设为 Latest，可直接在 Releases 页面看到。包含 `v0.2.8-beta.10` 未正式发布前的全部复审收敛与 UI 修正。

### Tailscale 异地组网（Concord 内核专属能力）
- **Concord 专属与内核能力矩阵**：仅 Concord 支持 Tailscale 原生组网（NAT 打洞 / WireGuard）；使用其他内核时页面开关置灰并明确提示不支持，不报错。
- **默认关闭、零内存占用**：未开启时不加载 `concord_tsnet.dll` / `libconcord_tsnet.so`，不占任何额外运行内存；开启后自动懒加载。侧栏入口未开启时显示灰色，启用后正常点亮并带 `ON` 标识。
- **独立顶级导航页（无多余返回按钮）**：
  - 桌面侧栏「网络」分组下原生 `ui.sidebar_item`（收起侧栏时为图标按钮），与概览、代理、配置完全平级；
  - Android / 窄屏从底栏「更多」进入，返回走标准系统/顶栏逻辑。
- **完整认证与接入**：
  - 浏览器交互登录：自动生成登录链接卡片，支持「在浏览器打开」「复制链接」「重试获取登录链接」；
  - 预授权密钥 **AuthKey**（可显隐）；
  - 自定义设备名称（Hostname）、临时设备（Ephemeral）、退出登录、自建控制服务器 **Control URL**（支持 **Headscale**）。
- **出口与路由**：
  - **Exit Node（出口节点）**：下拉选择网内设备一键切换 / 取消，支持「使用出口节点时允许访问本地局域网」；
  - 接收对端子网路由（Subnet routes）开关；
  - 入站 TCP / UDP 端口白名单（支持自动校验，拒绝保留端口 1）；
  - 拨号代理（Dialer Proxy）：可将控制面与 DERP 中继流量指定走某个代理分组，解决特定网络下控制服务器被墙/超时的场景。
- **实时设备列表与打洞诊断**：查看所有节点名称、100.x 地址、在线状态、系统、Exit Node 标识，支持单设备 **Ping** 测试，直观显示 **Direct（P2P 直连打洞）** 还是 **DERP（中继转发）** 及延迟。
- **跨内核/旧服务兼容不断流**：
  - 普通模式（不开 TUN）：Concord 以内嵌 IPC 模式启动，获得原生 `mesh.*` 实时推送、`config.apply` 热更新（不重启内核）；
  - TUN 服务模式：若服务已升级为新版（安装包内已附带新版 `rclash_service.exe`，点一次「安装」即可升级），同样支持 IPC 实时状态与热更新；若服务未升级，3 秒内自动回退 HTTP 热重载模式，登录链接从内核日志实时提取展示，绝不报错或卡死；
  - Android：内嵌引擎原生支持 `mesh.*`，APK 内置源码编译的 `libconcord_tsnet.so`，热切换不中断 VPN。

### 交互修复（根据用户实测反馈）
- 修复服务卸载重装后内核停留在「错误 / 正在启动内核」状态：服务安装成功后若偏好开启 TUN 会自动拉起内核并清除残留错误提示。
- 修复侧栏 Tailscale 图标与文字发灰且样式不一致的问题（未启用灰色提示、启用后高亮、选中态与其他页面一致）。
- 修复 Tailscale 页顶部多余的「返回」按钮及重复卡片标题，改为标准 `NavPage` 顶级页面。
- 修正配置页列布局（名称、类型、到期时间、剩余流量进度条、更新时间、状态自适应显示）。

### 安装提示
- **Windows**：先退出正在运行的 Rclash-CPUI（托盘 → 退出）再运行 `setup.exe` 覆盖安装。安装后在「设置 → TUN 系统服务」点一次「安装」以将系统服务升级到支持 IPC 实时控制的版本。
- **Android**：versionCode 9，可直接覆盖安装 `arm64-v8a` APK（真机推荐）。

## Rclash-CPUI v0.2.8-beta.12（正式版：Tailscale 组网收敛修复 + 全端稳定版）

本版为**正式 Release**（已设为 Latest），替代之前所有 beta 测试版本，包含 Tailscale 异地组网全部能力及完整审查收敛。

### 登录交互流程（一次授权、长期记住）
- **凭证持久化**：登录成功后设备凭证保存在内核目录 `tailscale/tailscaled.state`，只要不勾「临时设备」、不点「退出登录」，重启 App / 电脑均免重新登录。
- **顺滑授权流程**：开启 Tailscale → 界面自动展示授权链接卡片（「在浏览器打开」一键拉起浏览器授权 + 「复制链接」备用）→ 你在 Tailscale 网页授权完成后，App 在数秒内自动检测转为绿色「已连接」，显示本机 `100.x` IP 并自动拉取设备列表与 Exit Node 列表，无需再点额外按钮。
- 授权链接过期或首次没显示时，点「重新获取登录链接」通过热重载刷新配置并在后台轮询状态与日志自动抓取新链接。

### 稳定性根因修复（针对实测反馈）
- **修复 `Tailscale 应用失败: runtime config path unknown`**：所有热重载配置统一基于 App 自有可写的 `runtime_config.yaml` 生成；IPC 模式写入 App 自有目录下的 `applied_profile.yaml` 再应用，HTTP 模式直接以 YAML 内容（`payload`）提交内核热重载，**彻底消除 SYSTEM 隔离目录权限和路径找不到问题**。
- **修复点击「重新获取登录链接」后永远卡在「正在启动内核」**：Tailscale 相关配置和登录请求**全部改为热重载（不调用重启内核 `start_managed`）**；同时加入 40 秒启动超时保护，异常卡住会自动复位。
- **启动失败不再擅自关闭用户的 TUN 开关**：保留你的 TUN 偏好，仅提示具体错误原因。
- **日志级别低时也能识别已登录**：结合 `tailscale/tailscaled.state` 状态文件与内核日志双重判定登录状态。
- **Tailscale 成为真正的顶级页面**：侧栏直接选中高亮，无多余「返回」按钮，无重复大标题；未启用时侧栏图标文字为灰色，开启后点亮并显示 `ON` 徽标；非 Concord 内核明确提示不支持且开关置灰。

### Tailscale 完整功能
- 支持 AuthKey / 浏览器授权登录、自定义设备名、临时设备、退出登录、自建控制服务器（Headscale / 自定义 Control URL）。
- 支持 **Exit Node** 一键选择与取消、允许访问本地局域网、接收子网路由、入站 TCP/UDP 端口白名单、**拨号代理**（控制面与 DERP 中继走代理）。
- 实时设备列表（IP、系统、在线状态、Exit Node 标识）与单设备 **Ping**（区分 Direct P2P 打洞 / DERP 中继及延迟）。
- **默认关闭不占内存**：关闭时不加载 `concord_tsnet.dll` / `libconcord_tsnet.so`。
- **Windows** 打包官方预编译 `concord_tsnet.dll` 与升级后的 `rclash_service.exe`；**Android** 打包源码编译的 `libconcord_tsnet.so`（arm64 真机优先，x86_64 附带）。

### 安装提示
- **Windows**：先退出 Rclash-CPUI（托盘 → 退出）再运行 `setup.exe`。如需 TUN 下的实时状态/Ping/热切换，请在「设置 → TUN 系统服务」点一次「安装」升级服务（不升级也能用 HTTP 热重载正常工作）。
- **Android**：versionCode 10，直接覆盖安装 arm64-v8a APK。

## Rclash-CPUI v0.2.8-beta.13（正式版：TUN 服务通信根因修复 + Tailscale 组网完整闭环）

本版为**正式 Release**（已设为 Latest）。修复了导致 Tailscale 和 TUN 服务无法正确联动的底层根因。

### 根本根因修复（为什么之前一直卡「正在启动内核」、没有登录链接）
- **TUN 系统服务命名管道致命 bug**：`rclash_service` 的 Windows 命名管道监听循环中，任意客户端提前断开都会让 `connect()` 返回 `Err` 并被 `?` 直接终止整个服务管道循环——结果是 Windows 里服务显示“Running”，但通信管道早已消失，App 之后所有启动内核、热加载配置的请求全部失败。现已改为**单客户端断开只重建监听实例，永不退出服务循环**，并将服务运行时升级为多线程 runtime。
- **Tailscale 登录交互完整闭环**：
  - **默认直连**：Tailscale 组网数据（P2P 打洞 / WireGuard）天生就是直连，默认不经过机场代理；只有当你的网络封锁 Tailscale 控制服务器/中继时，才可在「拨号代理」里选代理分组。
  - **凭证持久化**：授权登录后，凭证自动保存在内核目录 `tailscale/` 下，以后重启 App 免登录；只有「临时设备」勾选时才不保存。
  - **一键获取登录链接**：IPC 通道直接热调 `mesh.login` 获取链接并轮询直到返回；HTTP 旧通道会明确执行一次干净的托管内核启动（把 `mesh.tailscale` 注入首次启动配置），自动产出登录链接并在界面上展示「在浏览器打开」「复制链接」。
  - **状态自动更新**：后台定时拉取节点状态，同时监听内核日志和持久化状态文件，你在网页授权成功后，界面会在数秒内自动变为绿色「已连接」、显示 `100.x` IP 并列出所有组网设备。

### 关于 Tailscale 使用建议
- **首次使用**：开启 Tailscale → 点「获取登录链接」→ 若提示 TUN 服务未安装/不可达，请到「设置 → TUN 系统服务」点一次「安装」升级到本版服务（已自动修复管道 bug），随后就能正常启动并登录。
- 页面已为标准顶级导航页（无多余返回按钮、无重复标题、开启后侧栏正常点亮 `ON` 徽标）。

### 安装提示
- **Windows**：先退出 Rclash-CPUI（托盘 → 退出）再运行 `setup.exe`。安装后在「设置 → TUN 系统服务」点一次「安装」将系统服务更新为管道修复版（这步很关键，解决旧服务管道半死问题）。
- **Android**：versionCode 11，直接覆盖安装 arm64-v8a APK。

## Rclash-CPUI v0.2.8-beta.14（正式版：Concord 原生内嵌 IPC 全链路打通）

本版为正式 Release（Latest），针对 Concord 内核完成了底层通信协议的根因级重构与修复。

### 根因级修复（为什么之前 Tailscale 一直拿不到真实链接）
- **会话令牌长度错误**：Concord 官方 `Token::parse` 要求严格的 **32 位小写十六进制**（`TOKEN_LEN = 32`），而旧代码生成了 64 位，导致 `concord <port>` 内嵌进程每次启动都在读 token 阶段报 `malformed` 立即退出，随后被静默降级为 `concord run` HTTP 模式——这就是之前只能靠“猜日志”取链接的根本原因。现已修正为标准 32 位 hex。
- **`core.hello` 门控与流信用协议**：Concord 规定 `core.hello` 未完成前拒绝一切请求；`$/credit` 消息必须用标准 JSON-RPC 通知包装。现已严格按官方协议实现：`core.hello` 同步握手 → `core.init` → `config.apply` → `engine.start` → `mesh.watch` 推送，**已在真实 Concord v0.1.1+3 二进制上实测拿到官方真实登录链接并通过 `mesh.watch` 实时收到状态与设备变化**。
- **`config.apply` 参数对齐官方**：严格按官方 `source.whole` 协议传递 `host`（控制器地址与密钥）与 `tailscaleInbound`（组网入站端口），剔除无效字段。

### 架构对齐 FlClash 最佳实践
- **服务只负责启停，配置直连内核**：提权模式下 `rclash_service` 只负责用管理员权限拉起和停止进程；所有配置下发、Tailscale 开关/热应用全部通过 App 与内核之间的原生 IPC `config.apply` 直接完成。
- **所有内核与数据都在用户目录**：不再把 `concord.exe` 拷贝到 `C:\ProgramData\Rclash\bin`，不往 SYSTEM 私有目录写配置。内核 home、`applied_profile.yaml`、Tailscale 登录凭证全部位于用户的 `%APPDATA%\Rclash-CPUI\runtime` 目录下（App 可写、SYSTEM 内核可读写，双向无权限墙）。
- **支持自定义内核路径**：支持任意位置、任意文件名（如自定义目录下的 `my-concord.exe`）的 Concord 二进制，服务以 App 传入的内核类型与 SHA-256 精确校验执行，并以可写运行目录作为工作目录；自动匹配 `concord_tsnet.dll`（非 Unix setuid 下支持 `CONCORD_TSNET_LIB`）。
- **原生服务守护修复**：
  - 服务命名管道监听循环不再因单个客户端提前断开而退出（原 `res?` 致命 bug），运行时升级为多线程；
  - 内核回收改为检测**发起进程 PID 是否真实存活**（`OpenProcess` + `GetExitCodeProcess`），不再因临时管道连接关闭而误杀正在运行的代理内核；
  - 服务安装器支持重命名替换占用中的旧服务二进制，卡死旧服务会自动结束并更新。

### Tailscale 交互
- **纯原生状态驱动**：删除所有日志猜测与乐观假状态，完全以 `mesh.watch` / `mesh.status` 返回的真实状态为准（未登录 / 正在获取 / 已连接 / 失败原因）。
- 拿到 `https://` 登录链接后自动尝试在浏览器打开（同时保留「在浏览器打开」「复制链接」按钮）；网页授权后由内核主动推送变为「已连接」并显示 `100.x` IP、设备列表、Exit Node 与 Ping。
- 默认直连不走机场代理；非 Concord 内核不支持（开关置灰提示）；默认关闭不占内存；登录后非临时模式凭证持久化在 `runtime/tailscale/` 下免重登。

### 安装提示（重要）
- **Windows**：先完全退出 Rclash-CPUI（托盘右键退出），运行 `setup.exe` 安装。安装后打开「设置 → TUN 系统服务」**点一次「安装」**更新系统服务（把旧的服务二进制替换为本版修复版）。之后开启 Tailscale 即可一键获取链接完成登录。
- **Android**：versionCode 12，直接覆盖安装 `arm64-v8a` 安装包。

## Rclash-CPUI v0.2.8-beta.15（正式版：1:1 对齐 FlClash 原生内嵌架构与服务就绪机制）

本版为正式 Release（Latest）。彻底删除所有「失败后退回/降级」分支，从机制上与 FlClash 对齐。

### 1. Concord 内核 100% 原生内嵌模式（零降级）
- **删除所有退回 `concord run` HTTP 模式的分支**（非提权与提权全部删除）。Concord 只通过 `<端口>` + stdin 32 位十六进制 token 内嵌启动，通过原生 JSON-RPC 完成全部工作：`core.hello` → `core.init` → `config.apply` → `engine.start` → `mesh.watch` / `mesh.status` / `mesh.login` / `mesh.ping`。
- 若原生会话建立失败，直接如实报错（附带内核 stderr 原因），不再静默换模式造成后续状态错乱。Mihomo 等其他内核保持各自的运行方式。

### 2. 服务生命周期管理 1:1 对齐 FlClash（前置预检，不事后救火）
- **安装包不碰服务**：`setup.exe` 只安装 App 文件，**绝不自动重启/升级正在运行的系统服务**，不弹多余 UAC，不打断正在运行的代理。
- **启动内核前预检服务（对应 FlClash `helperClient.readiness`）**：
  - 检查服务管道在线、协议版本匹配（当前协议版本为 3），且已安装的服务二进制与 App 自带 `rclash_service.exe` **逐字节一致**；
  - 一致则直接启动，**不重启服务、不中断任何代理**；
  - 不一致（例如从旧版覆盖安装 App 后服务还是旧二进制）：**在启动内核之前**自动弹出一次管理员授权（UAC）执行服务自安装更新，然后循环等待服务就绪（最长 15 秒），就绪后紧接着自动拉起内核并恢复系统代理，**无需手动卸载或重装服务**。
- **服务只负责启停**：配置下发、热重载、Tailscale 开关与登录全部由 App 直连内核的原生 IPC 完成，不经过服务管道转交配置。
- **内核和数据全部留在用户目录**：服务二进制由 SCM 托管，内核（`concord.exe` 及 `concord_tsnet.dll`）、`applied_profile.yaml`、GeoDB 与 Tailscale 登录凭证全部位于用户目录（如 `%APPDATA%\Rclash-CPUI\runtime` 和 App `sidecar` 目录），服务对任意路径下 SHA-256 匹配的内核均可执行（支持自定义内核路径与文件名）。**绝不向 `C:\ProgramData` 拷贝内核**。

### 3. 根治 Tailscale 开关报错与服务管道假死
- **根治关闭 Tailscale 报 `os error 10061`**：根因是热重载 `config.apply` 曾把 `runtime_config.yaml` 里旧的控制器端口（如 `9090`）覆盖到内核的 `host.externalController`，导致控制器端口被搬走、密钥变化。现已强制**控制器地址与密钥永远以 App 当前连接端点为准**，任何热重载都不会改变内核控制器监听位置。
- **服务命名管道不再假死**：单个客户端提前断开只重建监听实例，不再退出整个服务监听循环；服务运行时改为多线程。
- **绝不误杀运行中的内核**：服务不再因某条临时 IPC 管道连接关闭就杀掉内核，而是检查启动内核的**客户端进程 PID 是否真实存活**；只有拥有者进程真正退出才会回收孤儿内核并恢复系统代理。
- **防断网保护**：若内核启动失败且系统注册表残留指向无人监听的本地代理端口的系统代理，自动清理该残留代理，保证网络不断。

### 4. Tailscale 体验（已验证好用的原生机制完整保留）
- 默认关闭不占内存，仅 Concord 内核支持（其他内核开关置灰）；未启用时侧栏灰色、启用后点亮 `ON` 徽标。
- 获取登录链接 → 自动在浏览器打开（也可点按钮复制）→ 网页授权后由内核 `mesh.watch` 主动推送状态自动变为「已连接」，显示 `100.x` IP、本机名称、设备列表（在线状态/直连或中继延迟 Ping）、Exit Node 选择。
- 拨号代理默认直连（不走机场代理）；非临时模式凭证保存在用户 runtime 目录下，重启免登录。

### 安装提示
- **Windows**：退出托盘中的 Rclash-CPUI 后运行 `setup.exe`。安装后首次启动内核（或开启 Tailscale）时，如果检测到系统服务还是旧版二进制，会自动提示一次 UAC 授权完成服务更新并继续启动，之后永久顺畅。
- **Android**：versionCode 13，直接覆盖安装 `arm64-v8a` APK。

## Rclash-CPUI v0.2.8-beta.16（正式版：修复服务版本判断顺序与 Tailscale 热重载）

本版为正式 Release。彻底修复 beta.15 中出现的 `OUTDATED_SERVICE: service protocol Some(2) < required 3` 启动失败，以及 Tailscale 关闭时的 `os error 10061` 报错。

### 修复内容
1. **服务就绪预检顺序根治**：此前预检 `ensure_service_ready_preflight` 被放在了旧协议检查之后，导致旧版服务先触发报错而根本走不到自动升级。现已改为**任何需要 TUN 提权的内核启动，第一步先做 FlClash 式服务预检**：若服务未安装、管道未就绪或版本与当前 App 不一致，先通过一次管理员授权（UAC）自动更新服务并循环等待它就绪（最长 15 秒），随后立即继续正常启动内核——**绝不出现旧服务报错拦截、绝不需手动卸载重装**。
2. **服务版本判断不误报**：改为对比 `ping` 返回的服务协议版本（3）与服务程序版本号（与 App 的 `0.2.8-beta.16` 一致），不再比较不同编译时间产生的二进制字节哈希，避免同版本重编误触发服务重装。
3. **Concord 100% 原生内嵌模式（零降级）**：彻底删除内嵌 IPC 失败退回 `concord run` HTTP 模式的分支；配置与 Tailscale 全部通过原生 JSON-RPC（`config.apply` + `mesh.*`）直连内核，不经过服务管道转发配置。
4. **根治关闭 Tailscale 报 10061**：热重载控制器地址与密钥强制锁定为 App 当前连接端点，绝不再被 YAML 中旧的 `9090` 覆盖导致控制器端口被搬走。
5. **内核与配置全部在用户目录**：不往 `C:\ProgramData` 拷贝内核；支持任意用户路径和自定义文件名（服务按 SHA-256 核验执行）；服务 EOF 回收改为检查拥有者进程 PID 是否真实存活，杜绝误杀代理；安装包不触碰正在运行的服务。

### 安装提示
先完全退出 Rclash-CPUI（托盘右键退出），运行 `setup.exe` 覆盖安装。安装后打开 App 正常启动内核即可：首次若识别到旧服务会自动弹一次 UAC 授权更新服务并紧接着把内核拉起来。
