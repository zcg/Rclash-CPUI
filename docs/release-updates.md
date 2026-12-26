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
- **Windows 桌面**：直接打包 Concord 官方预编译 `concord.exe`（v0.1.1+3，经官方 `SHA256SUMS` 校验），打包脚本已改为直接从 GitHub Release 下载预编译内核，**不再在本地重编 Concord**，打包速度从几十分钟缩到几分钟；附带 `concord_tsnet.dll` 支持模块。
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
