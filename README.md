# FlClash Helper

在 Chrome、Edge 或桌面上，为网站和单个 IP 设置 **直连、代理、拒绝**。在同一台电脑上，已接入的 FlClash 订阅共享一份通用规则。切换订阅时，代理出口跟随各自绑定的策略组。

[下载发行版](https://github.com/vinyumao/flclash-helper/releases) · [反馈问题](https://github.com/vinyumao/flclash-helper/issues) · [MIT 许可证](LICENSE)

> 早期预览版。接入功能会修改 FlClash 的本地配置和数据库。请先用 FlClash 导出备份，避免在依赖当前网络连接的工作期间接入。建议先用独立测试环境。项目与 FlClash 官方无隶属关系。

<img src="assets/readme/quick.png" alt="粘贴网址，查看提取的域名并选择直连、代理或拒绝" width="392">

## 从安装到第一条规则

1. 安装并配置 [FlClash](https://github.com/concord-net/FlClash)，确认已能通过订阅上网，使用规则模式。助手不提供节点或订阅。
2. 从 [GitHub Releases](https://github.com/vinyumao/flclash-helper/releases) 下载适合本机的发行包。Apple 芯片 Mac 打开 DMG，把应用拖入「应用程序」后再启动。Windows x64 运行安装程序。macOS 包未经过 Apple 公证，Windows 包未使用商业代码签名。请核对来源及校验值，并阅读 [Apple 的安全提示](https://support.apple.com/zh-cn/102445)。
3. 打开「接入 FlClash」，核对订阅与代理组。默认只列出代理组。需要固定到单个节点时，点「展开具体节点」。助手会按名称隐藏常见的流量和到期提示。只有确认后才执行接入，过程可能短暂中断网络。遇到不支持的配置，请保留原配置。
4. 点击 macOS 菜单栏或 Windows 托盘图标，粘贴网址、域名或 IP，核对作用范围后点击策略。未接入时可先管理本地规则。全局快捷键默认留空，可在「扩展与设置」中录入。
5. 要取消覆盖，点击「移除规则」。如果上级域名已有规则，移除精确例外后会继续继承上级策略。

| 输入 | 默认作用范围 |
| --- | --- |
| `https://docs.example.co.uk:8443/help?id=42#start` | `example.co.uk` 和所有子域名。更多选项可改为仅匹配 `docs.example.co.uk` |
| `https://docs.alice.github.io/path` | `alice.github.io` 和子域名，保留托管站点的边界 |
| `http://192.0.2.8:8080/app/#/settings` | 仅 `192.0.2.8`，所有端口 |
| `https://[2001:db8::8]/docs` | 仅 `2001:db8::8`，所有端口 |

规则只影响进入 FlClash 并能匹配目标的新连接。文件更新后通常要等约两秒。浏览器复用旧连接、流量绕过 FlClash、域名不可见或处于其他代理模式时，实际效果可能不同。保存成功不代表已验证公网出口。

## 可以接入哪些订阅

首版针对正式安装的 FlClash 0.9.6、0.9.7 和对应的 v27 数据库。仅支持普通文件或 URL 订阅，需能识别静态节点或只包含代理出口的策略组。已有脚本、动态代理提供者、自动收集成员的组和无法核对的配置会跳过或提示处理。Windows 便携版暂不适用。新增订阅后需单独接入。

- macOS 在接入、更改映射和解除时，如 FlClash 正在运行，需勾选同意重启。助手请求正常退出并检查锁，无法确认时会停止。Windows 先从系统托盘完全退出，完成后自行打开。原本关闭的客户端不会自动启动。
- 助手会为每个接入的订阅绑定一个脚本，写入九条指向本地规则集的附加规则，排在原有规则前。你的每条网址规则保存在助手里。日常增删只更新规则集文件，无需开启外部控制器或重启。
- 精确域名优先于主域范围，同类按拒绝、代理、直连排序。独立文件可能分批生效。订阅刷新后，如脚本发现绑定的出口失效，会把对应的代理请求设为拒绝。请在接入页重新选择有效出口。
- 核心热更新已用隔离的 macOS 环境和合成数据验证，约两秒为观察值。真实客户端的完整接入、浏览器通信、跨版本升级与 Windows 实机行为仍待验证。

## 浏览器当前页

无需访问扩展商店。扩展随助手提供，在 Chrome 和 Edge 中分别加载一次。仅使用手动添加时可以跳过这一步。

1. 在「扩展与设置」选择浏览器，点击「准备扩展」，为该浏览器注册本机通信程序。
2. 打开 `chrome://extensions` 或 `edge://extensions`，启用开发者模式。
3. 在助手中复制实际目录或点击「在 Finder 中打开」「在资源管理器中打开」。在浏览器里加载已解压的扩展，选择直接包含 `manifest.json` 的整个目录。保留该目录。
4. 在普通网页上点击扩展，核对目标，选择策略。升级后如果提示版本不一致，在扩展管理页重新加载。

扩展使用 `activeTab` 读取主动唤起时的当前页，通过 `nativeMessaging` 与本机助手通信。路径、查询参数和片段不进入规则库。请勿在公开问题中附上订阅链接、真实节点、个人路径或原始数据库。

![浏览器扩展本地安装引导](assets/readme/settings.png)

## 管理和移除

「管理规则」可搜索整个本机规则库，按类型和策略组合筛选，切换每页条数、跳页、编辑或移除。规则和设置只保存在本机，不跨设备同步。

![通用规则搜索、筛选与分页](assets/readme/rules.png)

以上截图来自实际前端，使用合成数据。截图中的订阅、握手状态、地址和条目数仅作示例。

## 更新与卸载

在「扩展与设置」点击「检查更新」，确认版本后下载并安装。版本信息和更新包来自本项目的 GitHub Releases，助手会验证更新包签名和版本。首次安装时可以用 Release 中的 `SHA256SUMS` 校验下载文件。应用内更新签名与操作系统的发布者认证相互独立。

本机数据目录为 macOS 的 `~/Library/Application Support/FlClash Helper` 或 Windows 的 `%LOCALAPPDATA%\FlClash Helper Data`。配置变更前的数据库快照 `before-connect.sqlite` 仅保留最近一份，可能含订阅凭据，切勿分享。它不包含所有外部文件，请另行保留完整备份。

卸载助手前，请在「接入 FlClash」逐项解除接入并检查原分流，再到浏览器移除扩展。请勿直接删除已绑定的脚本或规则集文件。退出助手后卸载应用。卸载不会主动清理本机规则、快照和浏览器的本机通信注册。确认不再需要后，可移除助手数据目录和已注册浏览器的 `io.github.flclash_helper` 条目。

## 构建

使用 Node.js 24、pnpm 11、稳定版 Rust 和 [Tauri 2 系统依赖](https://v2.tauri.app/start/prerequisites/)。在对应桌面系统运行以下命令。

```sh
pnpm install --frozen-lockfile
pnpm build
pnpm tauri build --bundles app
```

v0.1.1 提供 Apple 芯片 Mac 的 DMG 和 Windows x64 安装程序。该版 Windows 包使用 LLVM-MinGW 在 macOS 上交叉编译，并随包提供 WebView2Loader。尚未在 Windows 实机验收。

在 Windows 本机构建时，将最后一行替换为 `pnpm tauri build --bundles nsis`。前端构建同时生成桌面资源和扩展目录。不要将签名私钥放入代码仓库。

## 许可

本项目使用 [MIT 许可证](LICENSE)。依赖许可见 [第三方声明](THIRD_PARTY_NOTICES.txt)。
