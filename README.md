<div align="center">

<img src="assets/logo.svg" alt="Smart Context Menu Logo" width="84" />

# Antigravity Smart Context Menu

[![CI](https://github.com/JYL32tgr/antigravity-context-menu/actions/workflows/ci.yml/badge.svg)](https://github.com/JYL32tgr/antigravity-context-menu/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/JYL32tgr/antigravity-context-menu?style=flat-square&color=0ea5e9)](https://github.com/JYL32tgr/antigravity-context-menu/releases/latest)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg?style=flat-square)](LICENSE)
[![Rust](https://img.shields.io/badge/Backend-Rust%20%28Zero--Dep%20Runtime%29-f97316?style=flat-square)](Cargo.toml)
[![Zero Patch](https://img.shields.io/badge/app.asar-Zero%20Patch-10b981?style=flat-square)](#设计原理)
[![100% AI Generated](https://img.shields.io/badge/Code-100%25%20AI%20Generated-8b5cf6?style=flat-square)](#声明与免责条款)

**简体中文** · [English](README.en.md)

适用于 **Google Antigravity 2.0 桌面端** 与 **Antigravity IDE** 的**零补丁、零上下文 Token 开销、纯 Rust 后端**右键菜单增强插件。

</div>

---

> [!IMPORTANT]
> ## 声明与免责条款
>
> **1. 100% AI 产物声明**
> 本仓库的全部源代码、构建脚本、CI/CD 工作流及文档均 **100% 由 AI（Gemini Carbon 与 Gemini Helium）自动生成**，未经人工逐行工程审计。
>
> **2. 免责声明与防御性条款**
> - 本软件依据 [MIT 许可证](LICENSE) **“按原样”（AS IS）** 提供，不附带任何明示或暗示的担保（包括但不限于适销性、特定用途适用性及不侵权担保）。
> - **不承诺后续维护**：作者与仓库托管者不保证提供持续更新、Bug 修复、新版本适配或技术支持。
> - **零责任声明**：因下载、编译、安装或使用本插件及其衍生修改所导致的任何直接或间接损失（包括但不限于数据丢失、文件误操作、软件崩溃、客户端兼容故障或账号状态变化），作者、AI 模型提供方及仓库托管者均不承担任何法律、经济或其他责任。
> - **自行评估与风险自担**：所有预编译二进制文件均通过本仓库公开的 [GitHub Actions 工作流](.github/workflows/release.yml) 由源码自动构建并附带 `SHA256SUMS.txt` 校验值。用户在运行前应自行审查源码、校验哈希并自行承担全部使用风险。
> - **非官方背书**：本项目为独立开源实验性工具，与 Google LLC 或 Antigravity 官方团队无任何隶属、合作、赞助或背书关系。
>
> **3. Google Antigravity 政策合规说明（核查时间：2026 年 12 月）**
> 依据核查时现行的 Google Antigravity 附加服务条款（Additional Terms of Service, Section 6）与官方自定义插件规范，本插件的设计遵循以下合规边界：
> - **不修改官方二进制**：绝不解包、篡改或注入 `app.asar`、`Antigravity.exe` 或任何官方安装包文件；
> - **不触碰凭据与模型接口**：绝不读取、拦截、转发或代理 OAuth 令牌、登录态、模型 API 请求、计费数据或配额信息；
> - **遵循官方插件与协议**：通过官方 `~/.gemini/config/plugins/` 目录与标准 MCP Stdio 协议加载（`tools/list` 返回空数组 `[]`，消耗 0 个对话 Token）；
> - **纯本地 UI 交互增强**：仅通过本机回环地址（`127.0.0.1`）的 CDP 调试端口渲染 Shadow DOM 右键菜单，并在本地调用系统文件管理器/默认程序。
>
> *防御性提示：上述合规说明仅反映 2026 年 12 月的公开条款核查结果，**不构成法律意见**。官方服务条款与客户端安全策略可能随时变更，使用者须自行关注并遵守最新条款。*

---

## 核心特性

- **零补丁、跨版本免维护**：不碰 `app.asar`，Antigravity 每次升级均不会覆盖插件；前端识别仅依赖浏览器标准 API 与语义属性，不绑定易变的混淆类名。
- **纯 Rust 原生后端**：单文件静态二进制（Windows / macOS arm64 & x86_64 / Linux x86_64），无需本地安装 Node.js 或 Python 运行时；内置极简纯 Rust RFC 6455 WebSocket 客户端与回环 HTTP 服务，内存与 CPU 占用极低。
- **0 上下文 Token 开销**：MCP `tools/list` 固定返回空列表 `[]`，不会往任何对话上下文塞入工具说明书。
- **零外部安全隐患**：所有外部程序启动均净化宿主环境变量（剔除 `ELECTRON_RUN_AS_NODE`、`ANTIGRAVITY_*` 等），杜绝令牌泄露或外部 Electron 编辑器（VS Code / Cursor）静默启动失败。
- **温和共存 & 一键退回**：自动避让 `usage-monitor` 胶囊与面板、左侧历史会话列表原生菜单（重命名/置顶/删除）以及 IDE 编辑器区域；随时按住 **`Shift` + 右键** 可放行官方原生菜单。

---

## 安装方式

> **前置说明**：运行时注入依赖 Electron 本地调试端口（`--remote-debugging-port=0`）。如果你已经安装了 `usage-monitor` 等 CDP 插件，本机通常已经具备该配置；一键安装脚本也会**安全地检查并补齐用户级快捷方式 / `~/.antigravity-ide/argv.json`**，绝不触碰官方安装目录或 `app.asar`。

### 方式一：一键脚本安装（推荐）

**Windows（PowerShell）**

```powershell
irm https://raw.githubusercontent.com/JYL32tgr/antigravity-context-menu/main/scripts/install.ps1 | iex
```

或下载脚本后带参数运行（可指定版本或跳过快捷方式修改）：

```powershell
iwr https://raw.githubusercontent.com/JYL32tgr/antigravity-context-menu/main/scripts/install.ps1 -OutFile "$env:TEMP\acm-install.ps1"
powershell -ExecutionPolicy Bypass -File "$env:TEMP\acm-install.ps1" -Version latest
```

**macOS / Linux（Bash）**

```bash
curl -fsSL https://raw.githubusercontent.com/JYL32tgr/antigravity-context-menu/main/scripts/install.sh | bash
```

> 安装脚本会自动匹配当前操作系统与 CPU 架构、从 GitHub Releases 下载对应压缩包，并**强制校验 `SHA256SUMS.txt`** 后再解压到 `~/.gemini/config/plugins/context-menu`。

### 方式二：在 Antigravity 对话中让 AI 安装

直接复制发送给 Antigravity：

```text
请帮我查看并运行 https://github.com/JYL32tgr/antigravity-context-menu 的安装脚本（先展示脚本内容确认安全），将 Smart Context Menu 安装到 ~/.gemini/config/plugins/context-menu。
```

### 方式三：手动下载 Release 压缩包

前往 [GitHub Releases](https://github.com/JYL32tgr/antigravity-context-menu/releases/latest) 下载对应平台压缩包及 `SHA256SUMS.txt`：

| 平台 | 文件名 |
| :--- | :--- |
| Windows x86_64 | `context-menu-windows-x86_64.zip` |
| macOS Apple Silicon (M 系列) | `context-menu-macos-aarch64.zip` |
| macOS Intel | `context-menu-macos-x86_64.zip` |
| Linux x86_64 | `context-menu-linux-x86_64.zip` |

校验哈希后，将压缩包内容解压到：
- Windows: `%USERPROFILE%\.gemini\config\plugins\context-menu\`
- macOS / Linux: `~/.gemini/config/plugins/context-menu/`

（macOS / Linux 请确认 `bin/context-menu-daemon` 具有可执行权限：`chmod +x ~/.gemini/config/plugins/context-menu/bin/context-menu-daemon`。）

### 卸载方式

**Windows（PowerShell）**

```powershell
irm https://raw.githubusercontent.com/JYL32tgr/antigravity-context-menu/main/scripts/uninstall.ps1 | iex
```

**macOS / Linux（Bash）**

```bash
curl -fsSL https://raw.githubusercontent.com/JYL32tgr/antigravity-context-menu/main/scripts/uninstall.sh | bash
```

---

## 使用说明

1. 安装完成后，打开 Antigravity → **Customizations → Installed**，找到 **Smart Context Menu** 并开启（首次安装建议**重启一次 Antigravity**）。
2. 在对话区直接右键点击对应目标，菜单会按上下文智能切换：

### 右键菜单功能一览

| 触发对象 | 菜单项 | 说明 |
| :--- | :--- | :--- |
| **本地文件 / 路径**（支持 `file://`、`vscode-file://`、React 文件卡片、代码块/报错堆栈中的路径与 Python `File "...", line N`、行内代码 `` `C:\...` ``、选中路径） | **在资源管理器中显示**（macOS: Finder / Linux: 打开目录） | 直接打开所在位置并高亮选中；若文件已被删除，自动回退打开最近存在的上级目录 |
| | **用默认程序打开** | 调用系统默认关联程序打开文件或文件夹 |
| | **打开方式 ▸** | 自动扫描本机已安装工具（含 Windows 注册表 `App Paths` / Scoop / 标准目录：VS Code、Cursor、PyCharm、IDEA、Notepad++、Sublime Text、WinMerge、HxD、7-Zip、记事本等，支持 `:行号` 精准跳转）及系统「选择其他程序…」 |
| | **在此处打开终端** | 一级菜单直达，在目标文件所在目录（或当前文件夹）打开 Windows Terminal / PowerShell 7 / iTerm / Terminal |
| | **复制路径** / **复制路径:行号** / **插入路径到输入框** / **复制文件名** | 规范化本地绝对路径复制，或一键将 `` `路径` `` 插入底部聊天输入框并聚焦 |
| | **文件信息与哈希 ▸** | 悬停即时读取文件大小，支持纯 Rust 零依赖流式计算并复制 **`SHA-256`** / **`MD5`**（内置 512 MB 安全上限） |
| **选中文本** | **复制** / **引用到输入框** / **网页搜索** | 一键按 `> 引用` 格式插入底部聊天输入框，或调用默认浏览器搜索 |
| **网址链接 / 选中 URL** | **在浏览器中打开链接** / **复制链接地址** | 仅允许合法 `http://` / `https://` 协议 |
| **图片（`<img>`）** | **复制图片** / **在浏览器中打开图片** / **复制图片链接** | 本地截图（`file://` / `vscode-file://`）同时提供完整文件操作与一键**复制图片像素**；外部网页图片额外提供打开/复制链接 |
| **代码块 / 行内代码**（未手动选字时） | **复制整段代码** / **引用代码到输入框** / **复制代码片段** | 免拖选复制整段代码或带围栏引用到底部输入框；若右键落点所在行含报错路径与行号，自动叠加文件跳转菜单 |
| **输入框** | **剪切** / **复制** / **粘贴** / **全选** | 完整覆盖普通输入交互 |
| **键盘导航 & 子菜单防误触** | `↑` / `↓` / `→` / `←` / `Enter` / `Esc` | 完整键盘导航，二级菜单具备斜向滑鼠悬停宽限防误收 |
| **任意位置** | **`Shift` + 右键** | 立即放行 Antigravity 官方原生菜单 |

> **可选自定义工具（绿色版 / 逆向工具等）**：如需把自定义路径的外部程序加入「打开方式 ▸」，可自行创建 `~/.gemini/config/context-menu-apps.json`（不创建则完全忽略，零开销）：
>
> ```json
> {
>   "editors": [
>     { "id": "jadx", "label": "JADX GUI", "exe": "C:\\Tools\\jadx-gui.exe", "supportsLine": "none" }
>   ]
> }
> ```

> **自动避让区域**：`usage-monitor` 顶栏胶囊与悬浮面板、左侧历史会话列表（保留原生重命名/置顶/删除菜单）、弹出菜单以及 Antigravity IDE 的非对话编辑器区域。

---

## 设计原理

### 整体架构

```mermaid
flowchart LR
    AGY["Antigravity 宿主\n(Desktop / IDE)"] -- "MCP Stdio (tools: [])\n0 Token 开销" --> RUST["context-menu-daemon\n(单文件 Rust 二进制)"]
    RUST -- "短连接 CDP Runtime.evaluate\n(不开启 Runtime.enable)" --> DOM["Shadow DOM 悬浮菜单\n(#agy-smart-context-menu-host)"]
    DOM -- "127.0.0.1 HTTP POST /rpc\n(Origin + 256-bit Token)" --> RUST
    DOM -. "CSP 严格时自动降级\n队列轮询通道" .-> RUST
    RUST -- "净化环境变量\n无 Shell 拼接注入" --> OS["资源管理器 / 编辑器 / 终端\n默认浏览器 / 系统剪贴板"]
```

### 为什么选“零补丁 + Rust 后端 + 编译期嵌入 JS”？

1. **为什么不用 `app.asar` 补丁？**
   修改 `app.asar` 既容易在每次官方自动更新后被覆盖失效，也可能触碰客户端完整性边界。改为官方插件目录下的 0 工具 MCP 保活进程 + 运行时 CDP 内存注入，升级客户端完全无感，关闭插件开关即可自动卸载 DOM。
2. **为什么用 Rust 后端？**
   这个工具定位是“装完长期不用管”的小组件。把后端写成纯 Rust 并通过 `include_str!("injected_menu.js")` 将前端脚本直接编译进单个二进制文件后：
   - 不依赖用户电脑上是否安装了特定版本的 Node.js 或 Python；
   - 仅依赖 3 个纯 Rust crate（`getrandom`、`serde`、`serde_json`），无 C/OpenSSL/Tokio 等重型依赖，构建体积小、跨平台稳定、运行时内存占用极低；
   - 内置极简 RFC 6455 WebSocket 客户端，每次注入/探活完成即断开连接，**从不开启 `Runtime.enable`**，避免 Electron/V8 长期保留控制台对象导致内存泄漏。
3. **为什么前端仍然是 JS？**
   Antigravity 本质是 Electron（Chromium），操作 DOM、读取 `window.getSelection()` 和拦截捕获阶段 `contextmenu` 事件只能由浏览器内核执行 JS。前端脚本采用纯原生 DOM API 构建，**零 `innerHTML`**（完全兼容 Trusted Types / CSP），并通过开放 ShadowRoot 实现样式隔离和深浅色主题自适应。
4. **核心安全设计**
   - **严格回环隔离**：HTTP RPC 服务仅绑定 `127.0.0.1:0` 随机端口，强制校验回环 `Origin` / `Host`，并使用每次启动随机生成的 256-bit 令牌做常量时间校验；
   - **零空转阻塞监听 & 自适应巡检**：回环 HTTP 服务采用纯阻塞 `accept()`（静息态 0 次 CPU 唤醒，退出时通过回环自连瞬间唤醒）；窗口稳定挂载后 CDP 探活自动从 `2.5s` 退避至 `10s`，租约写入降频至 `9s` 以上；
   - **原生 Win32 动作与环境变量净化**：启动初期单线程态先缓存宿主目录并剥离 `ELECTRON_RUN_AS_NODE`、`NODE_OPTIONS`、`ANTIGRAVITY_*`、`CODEIUM_*` 等敏感环境变量；Windows 下直接调用 `ShellExecuteW` 与 Win32 Unicode 剪贴板 API（零 `powershell.exe` 子进程开销，响应 `<1ms`）；
   - **零 Shell 字符串拼接**：所有外部调用均直接传递参数数组，杜绝路径含空格、引号或特殊字符引起的命令注入；
   - **单实例租约协调**：在临时目录维护带 PID 存活检测的租约文件，避免多窗口同时启动时重复注入。

---

## 本地构建（可选）

所有官方 Release 二进制均由 GitHub Actions 在云端免费构建器自动编译。如需自行从源码构建（需要 Rust stable）：

```bash
node --check src/injected_menu.js
cargo clippy --all-targets -- -D warnings
cargo test --verbose
cargo build --release
```

---

## Contributors / 作者

本项目全部代码、脚本、工作流与文档均由以下 AI 模型创作完成：

- **Gemini Carbon**
- **Gemini Helium**

---

## 许可证

[MIT License](LICENSE) © 2026 Gemini Carbon & Gemini Helium
