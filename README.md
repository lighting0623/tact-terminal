# Tact

使用 **Rust + GPUI 0.3.0** 构建的跨平台现代块状终端（macOS Metal / Windows DirectX GPU 加速），内置 **SSH / 堡垒机管理**、**常驻持久 SSH 隧道**、**多路复用 SFTP 拖拽传输**、**实时主机监控**、**MCP 协议接入** 与 **GitHub Releases 自动更新**，并支持直接敲 `ssh user@host` 自动开启远程块模式、补全与 SFTP。

## 下载安装

前往 [GitHub Releases](https://github.com/lighting0623/tact-terminal/releases/latest) 获取对应平台的最新安装包：

| 操作系统 | 芯片架构 | 安装包 |
| --- | --- | --- |
| macOS 12+ | Apple Silicon (M1 / M2 / M3 / M4) | `Tact-<version>-arm64.dmg` |
| macOS 12+ | Intel (x86_64) | `Tact-<version>-amd64.dmg` |
| Windows 10 / 11 | 64 位 (amd64 / x64) | `Tact-<version>-amd64-setup.exe` |
| Windows 11 | ARM64 | `Tact-<version>-arm64-setup.exe` |

> 每个发行版本均附带 `SHA256SUMS.txt` 与 `latest.json`，客户端可在「偏好设置 → 关于与更新」中按本机操作系统与架构自动检测升级，支持填写 GitHub 加速镜像前缀。

## 核心特性

1. **Warp 风格极简块状展示**
   - 自动注入轻量 `OSC 9999` + `OSC 133` 钩子（支持 `zsh`、`bash`、`fish`、PowerShell、Git Bash），每条命令与输出独立成块
   - 正在运行的命令留在最下面，占着输入行的位置，要输密码或回答问题直接打在输出里；结束后归档到上方，输入行自动回来
   - 显示目录、Git 分支、退出状态、耗时与时间，支持一键「复制命令 / 复制输出 / 重跑 / 折叠 / 收藏」以及 `⌘F` / `Ctrl+F` 块内搜索高亮
   - 输出很长时，路径和命令固定在顶上，点击即可回到块开头；遇到 `vim`、`htop`、`less`、`tmux` 自动无缝切换全屏交互模式

2. **类文本编辑器输入框 + Vim 模式**
   - 支持多行编辑（`Shift+Enter`）、鼠标点击定位、连击逐级选中、拖动选区、撤销/重做、实时 Shell 语法高亮与一键 **Vim 模式**
   - 内置 SQLite 命令历史，支持行内灰字联想（`→` 采纳整条、`Option+→` 逐词采纳）与 `Ctrl+R` 模糊历史搜索

3. **实时智能补全（中文说明 + 本地/远程统一）**
   - `Tab` 补全当前词，再按 `Tab` / `↓` 切换候选，`空格` 选中，`Esc` 还原，`Enter` 直接执行当前看到的命令
   - 内置 55+ 常用开发与运维命令的中文参数说明（支持扩展自定义 specs），并支持本地/远程文件目录补全及异步动态补全（`git`、`docker`、`systemctl`、`kubectl`、SSH 主机）

4. **多工作区、侧边窗口列表与新窗口首页**
   - 支持多工作区切换与绑定主机分组；侧边栏与顶部标签栏可自由切换，并支持全套内置明暗主题、系统深浅色自动跟随、自定义壁纸与快捷键自定义

5. **SSH 主机管理 + 堡垒机 + 常驻持久隧道 + SFTP**
   - 支持分组与子分组（默认折叠）、`~/.ssh/config` 导入、本地主密码加密保险库、`ssh-agent` / 私钥 / 密码 / `ProxyJump` 跳板机 / **JumpServer 直连与多级菜单** / Windows RDP
   - **直接在终端输入 `ssh user@host` 登录成功后**：自动检测提示符、切换远程块模式并开启旁路 SFTP 与远程补全；`exit` 后回到本地模式
   - **常驻持久 SSH 隧道**：独立无终端后台隧道引擎，支持 `-L` 本地转发、`-R` 远程转发与 `-D` SOCKS5 代理，结合 TCP Keepalive 与指数退避无限重连，掉线后本地监听不中断
   - **可视化 SFTP 抽屉与断点续传**：跟随远程目录、支持拖入文件或文件夹递归并发上传、在线编辑与 14 天断点续传队列

6. **同时发送、运维巡检、远程监控与 MCP 服务**
   - **同时发送 / 批量巡检（Fleet Run）**：多窗口并行发送命令或对分组主机批量执行巡检并对比输出，生产主机写操作自动二次确认
   - **远程主机监控**：实时展示 CPU、内存、磁盘、网络、负载、挂载点与进程，可自由拖动停靠位置
   - **内置 MCP 服务**：让 Claude / Cursor / Antigravity 等 AI 工具按安全审批策略安全操作主机与文件

## 仓库架构

```text
crates/
├── term-core/       # 终端状态机、块状引擎、VTE/网格、OSC 钩子与安全审批规则
├── term-editor/     # 多行文本编辑器缓冲、选区、Vim 状态与 Shell 语法高亮
├── term-completer/  # SQLite 命令历史、55+ 中文补全规范与异步动态补全引擎
├── term-ssh/        # russh 客户端、JumpServer 适配、常驻隧道引擎、SFTP、RDP 与本地加密保险库
├── term-session/    # 本地 PTY 与远程 SSH 统一会话层
├── term-mcp/        # 内置 MCP HTTP 服务与工具协议
└── term-app/        # GPUI 0.3 GPU 加速桌面应用（macOS & Windows）与 GitHub Releases 自动更新器
```

## 从源码构建

### 环境要求
- Rust `stable`（Edition 2024）
- macOS：Xcode Command Line Tools
- Windows：MSVC Build Tools + NSIS（如需打包 `.exe` 安装程序）

### 本地运行

```bash
git clone https://github.com/lighting0623/tact-terminal.git
cd tact-terminal

# macOS / Linux 启动优化版
./run.sh

# 或直接使用 cargo 运行
cargo run --release --bin tact
```

### 打包安装包

```bash
# macOS Apple Silicon / Intel DMG
./scripts/package_dmg.sh arm64
./scripts/package_dmg.sh amd64

# 推送 v* Tag 自动触发 GitHub Actions 构建四架构安装包并发布 Release
git tag v1.0.1 && git push origin v1.0.1
```

## 开源协议

本项目基于 [MIT License](LICENSE) 开源。
