# Tact

面向开发与运维的原生跨平台块状终端与企业级 SSH / SFTP / 持久隧道 / 堡垒机 / RDP 工作台。

## 核心特性

- **块状命令与编辑器级输入**：每条命令与输出独立成块，支持快捷复制、折叠、搜索与多行编辑；内置智能历史与参数补全。
- **企业级主机管理与堡垒机**：支持分组与子分组、JumpServer 等堡垒机直达、SSH 密钥/Agent 转发与加密凭据导入导出。
- **常驻持久 SSH 隧道**：独立无终端后台隧道引擎，支持 `-L` / `-R` / `-D`（SOCKS5）与断线自动无限重连。
- **可视化 SFTP 与远程监控**：内置高速并发 SFTP 文件管理、在线编辑与实时主机状态面板。
- **GPU 加速渲染与多工作区**：支持深浅色自动跟随系统、多套经典终端配色、自定义壁纸与多工作区丝滑切换。
- **应用内自动更新**：基于 GitHub Releases 按操作系统与芯片架构精准匹配版本，下载后强制 SHA-256 校验并一键原地升级。

## 下载安装

请前往 [Releases 页面](https://github.com/lighting0623/tact-terminal/releases/latest) 获取最新版本，或直接下载对应平台安装包：

| 操作系统 | 芯片架构 | 安装包 |
| --- | --- | --- |
| macOS 12+ | Apple Silicon (M1 / M2 / M3 / M4) | `Tact-<version>-arm64.dmg` |
| macOS 12+ | Intel (x86_64) | `Tact-<version>-amd64.dmg` |
| Windows 10 / 11 | 64 位 (amd64 / x64) | `Tact-<version>-amd64-setup.exe` |
| Windows 11 | ARM64 | `Tact-<version>-arm64-setup.exe` |

> 所有发行版本均附带 `SHA256SUMS.txt` 与 `latest.json`，可自行核验文件完整性：
> - **macOS**：`shasum -a 256 Tact-*.dmg`
> - **Windows**：`certutil -hashfile Tact-*.exe SHA256`

## 自动更新

打开 **Tact → 偏好设置 → 关于与更新**，客户端会自动按当前操作系统与 CPU 架构（macOS arm64/amd64、Windows x64/ARM64）检测 GitHub Releases 中的对应新版本并完成安全升级。如网络访问 GitHub 较慢，也可在设置中为更新源添加下载加速前缀。
