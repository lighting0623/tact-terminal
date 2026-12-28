<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="https://cdn.jsdelivr.net/gh/lighting0623/tact-terminal@54e72f8/assets/logo_light.png">
  <source media="(prefers-color-scheme: light)" srcset="https://cdn.jsdelivr.net/gh/lighting0623/tact-terminal@54e72f8/assets/logo_dark.png">
  <img alt="Tact Logo" src="https://cdn.jsdelivr.net/gh/lighting0623/tact-terminal@54e72f8/assets/logo_dark.png" width="88" height="88">
</picture>

# Tact

**基于 Rust + GPUI 0.3 构建的跨平台现代块状终端与企业级 SSH / SFTP / 隧道工作台**

[![Release](https://img.shields.io/github/v/release/lighting0623/tact-terminal?style=flat-square&color=3b82f6&label=Release)](https://github.com/lighting0623/tact-terminal/releases/latest)
[![Platform](https://img.shields.io/badge/Platform-macOS%20%7C%20Windows-10b981?style=flat-square)](#下载安装)
[![Stack](https://img.shields.io/badge/Built%20with-Rust%20%2B%20GPUI%200.3-f97316?style=flat-square)](#仓库架构)
[![License](https://img.shields.io/github/license/lighting0623/tact-terminal?style=flat-square&color=6366f1)](LICENSE)

[下载安装](#下载安装) · [工作区全景切换](#工作区全景与丝滑切换) · [界面预览](#界面与功能预览) · [核心能力](#核心能力一览) · [快捷键](#常用快捷键) · [从源码构建](#从源码构建)

<br>

<img src="https://cdn.jsdelivr.net/gh/lighting0623/tact-terminal@54e72f8/docs/media/hero-blocks.png" alt="Tact 块状终端、类编辑器输入框与中文智能补全" width="100%">

<sub>macOS Metal / Windows DirectX GPU 加速渲染 · Warp 风格命令块 · 类文本编辑器输入行 · 55+ 中文命令参数补全</sub>

</div>

---

## 工作区全景与丝滑切换

针对同时维护本地开发、生产集群与测试环境的多任务场景，Tact 引入了隔离式 **多工作区（Workspaces）** 与临界阻尼弹簧缩放交互：

<div align="center">
  <img src="https://cdn.jsdelivr.net/gh/lighting0623/tact-terminal@54e72f8/docs/media/workspace-switch.gif" alt="Tact 按住 Option+S 丝滑切换多工作区演示" width="100%">
</div>

- **按住 `⌥S`（Windows `Alt+S`）一键俯瞰**：当前终端以 GPU 弹簧动画平滑缩进「工作区全景网格」，每张卡片实时缩略展示对应工作区的命令块、当前目录与 Git 分支。
- **不松手连续轻按 `S` 瞬切**：蓝色焦点光环与 `⌥ S` 标识在各工作区之间快速流转（`Shift+S` 反向），松开 `⌥` 瞬间放大展开至目标工作区并恢复上次停留的标签页。
- **环境分组强隔离**：每个工作区可绑定独立的 SSH 主机分组（例如「生产运维」绑定红标生产分组），搭配侧边窗口列表彻底告别标签页混乱。

---

## 界面与功能预览

### 全局命令面板（`⌘K` / `Ctrl+Shift+K`）

在任意页面按下 `⌘K`，即可跨窗口、SSH 主机、工作区、运维模板与明暗主题极速模糊检索，支持 `@主机`、`#工作区`、`$模板`、`>操作`、`~主题` 前缀过滤。

<div align="center">
  <img src="https://cdn.jsdelivr.net/gh/lighting0623/tact-terminal@54e72f8/docs/media/command-palette.png" alt="Tact 全局命令面板与模糊检索" width="100%">
</div>

### 企业级 SSH / 堡垒机 / 常驻持久隧道管理

统一管理直连 SSH、`ProxyJump` 多跳跳板链、**JumpServer 堡垒机直连（支持 TOTP 动态口令）** 与 Windows RDP；主机分组支持多级嵌套且默认折叠，生产分组自带红标警示与高危命令二次确认。内置独立无终端后台隧道引擎，支持 `-L` 本地、`-R` 远端与 `-D` SOCKS5 常驻转发，网络抖动后自动指数退避重连且本地端口不中断。

<div align="center">
  <img src="https://cdn.jsdelivr.net/gh/lighting0623/tact-terminal@54e72f8/docs/media/ssh-manager.png" alt="Tact SSH 主机管理、JumpServer 堡垒机与常驻隧道配置" width="100%">
</div>

### 20 套精选明暗主题与自定义壁纸

内置 **Solarized、Catppuccin、Gruvbox、Tokyo Night、Rosé Pine、Kanagawa、Everforest、Flexoki、GitHub、One (Atom)** 十大家族共 20 套调优配色，支持浅色/深色自由搭配并随系统外观自动切换；内置 iTerm2 配色在线/本地导入，以及纯色、氛围渐变与自定义毛玻璃壁纸。

<div align="center">
  <img src="https://cdn.jsdelivr.net/gh/lighting0623/tact-terminal@54e72f8/docs/media/themes-wallpaper.png" alt="Tact 主题库实时预览与壁纸外观设置" width="100%">
</div>

### 内置 MCP 服务与精细化安全审批（浅色主题预览）

内置本地 Streamable HTTP 与 Stdio 桥接 MCP 服务，一键复制接入配置即可让 Claude、Cursor、Antigravity 等 AI 助手安全连接你的服务器与 SFTP 文件系统；支持「高危审批」「分组白名单」「只读安全」多级风控策略，高危操作实时弹窗确认。

<div align="center">
  <img src="https://cdn.jsdelivr.net/gh/lighting0623/tact-terminal@54e72f8/docs/media/mcp-light.png" alt="Tact 内置 MCP 服务与安全审批策略（Catppuccin Latte 浅色主题）" width="100%">
</div>

### 原生 Windows 11 GPU 加速、分屏与块内检索

完整原生支持 Windows 10 / 11（x64 & ARM64）DirectX GPU 渲染与 Fluent 标题栏，兼容 PowerShell、Git Bash 与 WSL；支持左右/上下自由分屏、`Ctrl+F` 块内高亮筛选与多窗格「同时发送」同步运维。

<div align="center">
  <img src="https://cdn.jsdelivr.net/gh/lighting0623/tact-terminal@54e72f8/docs/media/windows-split.png" alt="Tact Windows 11 原生分屏、块状输出与块内搜索高亮" width="100%">
</div>

---

## 核心能力一览

| 模块 | 亮点特性 |
| :--- | :--- |
| **Warp 风格命令块** | 自动注入 `OSC 9999` + `OSC 133` 钩子（`zsh` / `bash` / `fish` / PowerShell / Git Bash），展示目录、Git 分支、耗时与退出码；支持一键复制命令/输出、重跑、折叠、收藏、吸顶路径栏与 `vim`/`htop`/`tmux` 自动全屏切换 |
| **类编辑器输入行** | 多行编辑（`Shift+Enter`）、鼠标点击定位与拖选、撤销/重做、实时 Shell 语法高亮、Vim 编辑模式；内置 SQLite 历史库，支持行内灰字联想（`→` / `Option+→`）与 `Ctrl+R` 模糊搜索 |
| **本地/远程统一补全** | `Tab` 补全并切换候选、`空格` 确认、`Esc` 还原、`Enter` 直接执行；内置 55+ 常用开发运维命令中文说明及 `git` / `docker` / `kubectl` / `systemctl` / SSH 主机异步动态补全 |
| **零配置远程块模式** | 直接在本地终端敲 `ssh user@host` 登录后，自动识别远端提示符并升级为远程块模式，同步开启旁路 SFTP 抽屉与远端目录/命令补全；`exit` 后无缝切回本地 |
| **可视化 SFTP 与断点续传** | 跟随远端目录、拖拽上传文件/整个目录递归并发传输、远程文本在线编辑、权限修改与 14 天断点续传队列 |
| **运维巡检与实时监控** | 分组批量巡检（Fleet Run）并发执行并对比差异；远程主机 CPU / 内存 / 磁盘 / 网络 / 负载 / GPU / 进程实时监控面板，支持自由拖拽停靠位置 |
| **本地主密码加密保险库** | 所有主机密码、私钥口令与 TOTP 密钥均通过本地主密码加密存储，支持加密备份导入导出，无需受限系统钥匙串，跨机迁移更省心 |

---

## 下载安装

前往 [**GitHub Releases**](https://github.com/lighting0623/tact-terminal/releases/latest) 下载对应系统与芯片架构的最新安装包：

| 操作系统 | 芯片架构 | 安装包 |
| :--- | :--- | :--- |
| **macOS 12+** | Apple Silicon (`M 系列` / `arm64`) | [`Tact-latest-macos-arm64.dmg`](https://github.com/lighting0623/tact-terminal/releases/latest) |
| **macOS 12+** | Intel (`x64` / `x86_64`) | [`Tact-latest-macos-x64.dmg`](https://github.com/lighting0623/tact-terminal/releases/latest) |
| **Windows 10 / 11** | 64 位 (`x64` / `x86_64`) | [`Tact-latest-windows-x64-setup.exe`](https://github.com/lighting0623/tact-terminal/releases/latest) |
| **Windows 11** | ARM64 (`arm64`) | [`Tact-latest-windows-arm64-setup.exe`](https://github.com/lighting0623/tact-terminal/releases/latest) |

> **自动更新**：每个发行版本均随附 `SHA256SUMS.txt` 与 `latest.json`。打开客户端「偏好设置 → 关于与更新」即可按本机平台与架构自动检测新版，下载后严格校验 SHA-256 并一键覆盖重启升级。

---

## 常用快捷键

所有快捷键均可在「偏好设置 → 快捷键」中按个人习惯自由录制修改：

| 操作 | macOS | Windows |
| :--- | :--- | :--- |
| **工作区全景 / 按住连按切工作区** | `⌥ S` | `Alt + S` |
| **全局命令面板 / 快速连主机** | `⌘ K` | `Ctrl + Shift + K` |
| **左右分屏 / 上下分屏** | `⌘ D` / `⇧ ⌘ D` | `Ctrl + Shift + D` / `Ctrl + Alt + D` |
| **切换标签页** | `⌥ ⌘ ←` / `⌥ ⌘ →` | `Ctrl + Alt + ←` / `Ctrl + Alt + →` |
| **块内搜索高亮** | `⌘ F` | `Ctrl + Shift + F` |
| **历史模糊搜索** | `Ctrl + R` | `Ctrl + R` |
| **SSH 主机管理 / 偏好设置** | `⇧ ⌘ S` / `⌘ ,` | `Ctrl + Shift + S` / `Ctrl + ,` |

---

## 仓库架构

```text
crates/
├── term-core/       # 终端状态机、块状引擎、VTE 网格、OSC 钩子与生产安全风控规则
├── term-editor/     # 类文本编辑器缓冲、多行选区、Vim 状态机与 Shell 语法高亮
├── term-completer/  # SQLite 命令历史、55+ 中文补全规范与本地/远程异步补全引擎
├── term-ssh/        # russh 客户端、JumpServer 适配、常驻隧道引擎、SFTP、RDP 与本地加密保险库
├── term-session/    # 本地 PTY 与远程 SSH 统一会话抽象层
├── term-mcp/        # 内置 MCP Streamable HTTP / Stdio 桥接服务与工具协议
└── term-app/        # GPUI 0.3 GPU 加速桌面客户端（macOS / Windows）与 GitHub Releases 自动更新器
```

## 从源码构建

### 环境要求

- Rust `stable`（Edition 2024）
- **macOS**：Xcode Command Line Tools
- **Windows**：MSVC Build Tools + NSIS（如需打包 `.exe` 安装向导）

### 本地编译与运行

```bash
git clone https://github.com/lighting0623/tact-terminal.git
cd tact-terminal

# macOS 启动发布优化版
./run.sh

# 或直接使用 Cargo 运行
cargo run --release --bin tact
```

### 打包与发版

```bash
# 本地构建 macOS Apple Silicon / Intel DMG 安装包
./scripts/package_dmg.sh arm64
./scripts/package_dmg.sh x64

# 推送 v* Tag 自动触发 GitHub Actions 构建四架构安装包并发布 Release
git tag v1.0.2 && git push origin v1.0.2
```

---

## 开源协议

本项目基于 Rust 与 [GPUI](https://github.com/zed-industries/zed)（Apache-2.0）从零独立实现，在块状终端交互理念上受现代终端启发，不含任何第三方 AGPL / GPL 源码，基于 [MIT License](LICENSE) 开源。欢迎 Star、Issue 与 Pull Request。
