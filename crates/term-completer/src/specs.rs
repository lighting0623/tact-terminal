use std::collections::HashMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// Dynamic argument generator kinds (executed locally OR remotely via SSH exec).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GeneratorKind {
    Files,
    Directories,
    GitBranches,
    GitRemotes,
    DockerContainers,
    DockerImages,
    SystemctlUnits,
    KubectlPods,
    KubectlNamespaces,
    SshHosts,
    Processes,
    CargoTargets,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OptionSpec {
    pub names: Vec<String>,
    pub description: String,
    #[serde(default)]
    pub generator: Option<GeneratorKind>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SubcommandSpec {
    pub name: String,
    pub description: String,
    #[serde(default)]
    pub subcommands: Vec<SubcommandSpec>,
    #[serde(default)]
    pub options: Vec<OptionSpec>,
    #[serde(default)]
    pub arg_generator: Option<GeneratorKind>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CommandSpec {
    pub name: String,
    pub description: String,
    #[serde(default)]
    pub subcommands: Vec<SubcommandSpec>,
    #[serde(default)]
    pub options: Vec<OptionSpec>,
    #[serde(default)]
    pub arg_generator: Option<GeneratorKind>,
}

pub struct SpecRegistry {
    specs: HashMap<String, CommandSpec>,
}

impl Default for SpecRegistry {
    fn default() -> Self {
        Self::with_builtins()
    }
}

impl SpecRegistry {
    pub fn with_builtins() -> Self {
        let mut reg = Self {
            specs: HashMap::new(),
        };
        for spec in builtin_specs() {
            reg.specs.insert(spec.name.clone(), spec);
        }
        reg.load_user_specs();
        reg
    }

    pub fn get(&self, cmd: &str) -> Option<&CommandSpec> {
        self.specs.get(cmd)
    }

    pub fn all_commands(&self) -> impl Iterator<Item = &CommandSpec> {
        self.specs.values()
    }

    /// Load user-defined JSON specs from `~/.config/my-terminal/specs/*.json`.
    pub fn load_user_specs(&mut self) {
        let Some(dir) = dirs::config_dir().map(|d| d.join("my-terminal").join("specs")) else {
            return;
        };
        self.load_specs_from_dir(dir);
    }

    pub fn load_specs_from_dir(&mut self, dir: PathBuf) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) == Some("json")
                && let Ok(content) = std::fs::read_to_string(&path)
                && let Ok(spec) = serde_json::from_str::<CommandSpec>(&content)
            {
                self.specs.insert(spec.name.clone(), spec);
            }
        }
    }
}

fn opt(names: &[&str], desc: &str) -> OptionSpec {
    OptionSpec {
        names: names.iter().map(|s| s.to_string()).collect(),
        description: desc.to_string(),
        generator: None,
    }
}

fn opt_gen(names: &[&str], desc: &str, generator: GeneratorKind) -> OptionSpec {
    OptionSpec {
        names: names.iter().map(|s| s.to_string()).collect(),
        description: desc.to_string(),
        generator: Some(generator),
    }
}

fn sub(
    name: &str,
    desc: &str,
    options: Vec<OptionSpec>,
    arg_generator: Option<GeneratorKind>,
) -> SubcommandSpec {
    SubcommandSpec {
        name: name.to_string(),
        description: desc.to_string(),
        subcommands: Vec::new(),
        options,
        arg_generator,
    }
}

fn simple_cmd(
    name: &str,
    desc: &str,
    options: Vec<OptionSpec>,
    arg_generator: Option<GeneratorKind>,
) -> CommandSpec {
    CommandSpec {
        name: name.into(),
        description: desc.into(),
        options,
        arg_generator,
        subcommands: vec![],
    }
}

fn builtin_specs() -> Vec<CommandSpec> {
    vec![
        CommandSpec {
            name: "git".into(),
            description: "分布式版本控制系统".into(),
            options: vec![
                opt(&["-C"], "在指定目录运行 git"),
                opt(&["--version"], "查看 git 版本"),
                opt(&["--help"], "显示帮助信息"),
            ],
            arg_generator: None,
            subcommands: vec![
                sub(
                    "status",
                    "查看工作区和暂存区状态",
                    vec![
                        opt(&["-s", "--short"], "以精简格式输出状态"),
                        opt(&["-b", "--branch"], "同时显示当前分支与上游状态"),
                    ],
                    None,
                ),
                sub(
                    "checkout",
                    "切换分支或恢复工作区文件",
                    vec![
                        opt(&["-b"], "创建并切换到新分支"),
                        opt(&["-B"], "创建或重置并切换到指定分支"),
                        opt(&["--track"], "设置上游追踪分支"),
                    ],
                    Some(GeneratorKind::GitBranches),
                ),
                sub(
                    "switch",
                    "切换分支（推荐新命令）",
                    vec![
                        opt(&["-c", "--create"], "创建并切换到新分支"),
                        opt(&["-d", "--detach"], "以分离头指针检出提交"),
                    ],
                    Some(GeneratorKind::GitBranches),
                ),
                sub(
                    "branch",
                    "列出、创建或删除分支",
                    vec![
                        opt(&["-a", "--all"], "列出本地及远程跟踪分支"),
                        opt(&["-d", "--delete"], "删除已合并的分支"),
                        opt(&["-D"], "强制删除分支"),
                        opt(&["-m", "--move"], "重命名分支"),
                    ],
                    Some(GeneratorKind::GitBranches),
                ),
                sub(
                    "add",
                    "将文件内容添加到暂存区",
                    vec![
                        opt(&["-A", "--all"], "暂存所有新增、修改和删除"),
                        opt(&["-p", "--patch"], "交互式逐块暂存改动"),
                        opt(&["-u", "--update"], "仅暂存已追踪文件的修改"),
                    ],
                    Some(GeneratorKind::Files),
                ),
                sub(
                    "commit",
                    "提交暂存区变更到本地仓库",
                    vec![
                        opt(&["-m", "--message"], "指定提交说明"),
                        opt(&["-a", "--all"], "自动暂存已修改和删除的文件"),
                        opt(&["--amend"], "修改上一次提交"),
                        opt(&["--no-verify"], "跳过 pre-commit 钩子检查"),
                    ],
                    None,
                ),
                sub(
                    "push",
                    "推送本地分支到远程仓库",
                    vec![
                        opt(&["-u", "--set-upstream"], "关联上游分支"),
                        opt(&["--force-with-lease"], "安全强制推送（防覆盖他人提交）"),
                        opt(&["-f", "--force"], "强制覆盖远程分支"),
                        opt(&["--tags"], "推送所有标签"),
                    ],
                    Some(GeneratorKind::GitRemotes),
                ),
                sub(
                    "pull",
                    "拉取远程更新并合并到本地",
                    vec![
                        opt(&["--rebase"], "使用变基方式整合远程更新"),
                        opt(&["--ff-only"], "仅允许快进合并"),
                    ],
                    Some(GeneratorKind::GitRemotes),
                ),
                sub(
                    "fetch",
                    "仅获取远程仓库更新不自动合并",
                    vec![
                        opt(&["--all"], "拉取所有远程仓库"),
                        opt(&["--prune", "-p"], "清理远程已删除的跟踪分支"),
                    ],
                    Some(GeneratorKind::GitRemotes),
                ),
                sub(
                    "log",
                    "查看提交历史记录",
                    vec![
                        opt(&["--oneline"], "每条提交单行精简显示"),
                        opt(&["--graph"], "绘制 ASCII 分支合并图"),
                        opt(&["-n"], "限制显示的提交条数"),
                        opt(&["--stat"], "显示每次提交的文件变更统计"),
                    ],
                    Some(GeneratorKind::GitBranches),
                ),
                sub(
                    "diff",
                    "对比工作区、暂存区或分支差异",
                    vec![
                        opt(&["--staged", "--cached"], "查看已暂存区差异"),
                        opt(&["--stat"], "仅显示改动统计"),
                        opt(&["--name-only"], "仅输出变动文件名"),
                    ],
                    Some(GeneratorKind::Files),
                ),
                sub(
                    "merge",
                    "合并指定分支到当前分支",
                    vec![
                        opt(&["--no-ff"], "禁用快进，保留合并提交"),
                        opt(&["--squash"], "压缩为一个暂存改动"),
                        opt(&["--abort"], "中止当前冲突合并"),
                    ],
                    Some(GeneratorKind::GitBranches),
                ),
                sub(
                    "rebase",
                    "将当前分支变基到目标分支",
                    vec![
                        opt(&["-i", "--interactive"], "交互式变基（合并/重排提交）"),
                        opt(&["--continue"], "解决冲突后继续变基"),
                        opt(&["--abort"], "放弃本次变基"),
                    ],
                    Some(GeneratorKind::GitBranches),
                ),
                sub(
                    "stash",
                    "临时储藏当前工作区未提交改动",
                    vec![
                        opt(&["-u", "--include-untracked"], "同时储藏未追踪文件"),
                        opt(&["-m", "--message"], "为储藏添加备注说明"),
                    ],
                    None,
                ),
                sub(
                    "reset",
                    "回退 HEAD 到指定状态",
                    vec![
                        opt(&["--soft"], "保留工作区与暂存区"),
                        opt(&["--mixed"], "保留工作区，清空暂存区"),
                        opt(&["--hard"], "彻底回退工作区与暂存区（危险）"),
                    ],
                    Some(GeneratorKind::GitBranches),
                ),
                sub(
                    "clone",
                    "克隆远程仓库到本地",
                    vec![
                        opt(&["--depth"], "浅克隆指定提交深度"),
                        opt(&["--recursive"], "递归初始化子模块"),
                    ],
                    None,
                ),
            ],
        },
        CommandSpec {
            name: "docker".into(),
            description: "容器运行时与镜像管理工具".into(),
            options: vec![
                opt(&["-H", "--host"], "指定连接的 Docker 守护进程地址"),
                opt(&["--context"], "指定 Docker 上下文"),
            ],
            arg_generator: None,
            subcommands: vec![
                sub(
                    "ps",
                    "查看容器列表",
                    vec![
                        opt(&["-a", "--all"], "显示全部容器（含已停止）"),
                        opt(&["-q", "--quiet"], "仅输出容器 ID"),
                        opt(&["--format"], "自定义 Go 模板输出格式"),
                    ],
                    None,
                ),
                sub(
                    "exec",
                    "在运行中的容器内执行命令",
                    vec![
                        opt(&["-it"], "分配交互式伪终端"),
                        opt(&["-i", "--interactive"], "保持标准输入打开"),
                        opt(&["-t", "--tty"], "分配伪终端"),
                        opt(&["-u", "--user"], "指定容器内执行用户"),
                        opt(&["-w", "--workdir"], "指定容器内工作目录"),
                    ],
                    Some(GeneratorKind::DockerContainers),
                ),
                sub(
                    "logs",
                    "查看容器标准输出日志",
                    vec![
                        opt(&["-f", "--follow"], "持续实时跟踪日志"),
                        opt(&["--tail"], "仅显示最后 N 行日志"),
                        opt(&["-t", "--timestamps"], "输出每行时间戳"),
                    ],
                    Some(GeneratorKind::DockerContainers),
                ),
                sub(
                    "stop",
                    "停止运行中的容器",
                    vec![opt(&["-t", "--time"], "强制杀死前等待秒数")],
                    Some(GeneratorKind::DockerContainers),
                ),
                sub(
                    "start",
                    "启动已停止的容器",
                    vec![],
                    Some(GeneratorKind::DockerContainers),
                ),
                sub(
                    "restart",
                    "重启容器",
                    vec![],
                    Some(GeneratorKind::DockerContainers),
                ),
                sub(
                    "rm",
                    "删除容器",
                    vec![
                        opt(&["-f", "--force"], "强制删除运行中的容器"),
                        opt(&["-v", "--volumes"], "同时删除关联的匿名卷"),
                    ],
                    Some(GeneratorKind::DockerContainers),
                ),
                sub(
                    "images",
                    "列出本地镜像",
                    vec![
                        opt(&["-a", "--all"], "显示全部中间层镜像"),
                        opt(&["-q", "--quiet"], "仅显示镜像 ID"),
                    ],
                    None,
                ),
                sub(
                    "rmi",
                    "删除本地镜像",
                    vec![opt(&["-f", "--force"], "强制删除镜像")],
                    Some(GeneratorKind::DockerImages),
                ),
                sub(
                    "run",
                    "从镜像创建并启动新容器",
                    vec![
                        opt(&["-d", "--detach"], "后台运行容器"),
                        opt(&["-it"], "交互式终端运行"),
                        opt(&["--rm"], "容器退出后自动删除"),
                        opt(&["-p", "--publish"], "映射宿主机端口到容器端口"),
                        opt(&["-v", "--volume"], "挂载宿主机目录或卷"),
                        opt(&["-e", "--env"], "设置容器环境变量"),
                        opt(&["--name"], "指定容器名称"),
                    ],
                    Some(GeneratorKind::DockerImages),
                ),
                sub(
                    "build",
                    "根据 Dockerfile 构建镜像",
                    vec![
                        opt(&["-t", "--tag"], "指定镜像名称和标签"),
                        opt(&["-f", "--file"], "指定 Dockerfile 路径"),
                        opt(&["--no-cache"], "构建时不使用缓存"),
                        opt(&["--platform"], "指定目标 CPU 架构平台"),
                    ],
                    Some(GeneratorKind::Directories),
                ),
                SubcommandSpec {
                    name: "compose".into(),
                    description: "多容器编排管理工具".into(),
                    options: vec![opt(&["-f", "--file"], "指定 compose 配置文件")],
                    arg_generator: None,
                    subcommands: vec![
                        sub(
                            "up",
                            "创建并启动编排服务",
                            vec![
                                opt(&["-d", "--detach"], "后台启动服务"),
                                opt(&["--build"], "启动前重新构建镜像"),
                                opt(&["--force-recreate"], "强制重建容器"),
                            ],
                            None,
                        ),
                        sub(
                            "down",
                            "停止并清理容器与网络",
                            vec![
                                opt(&["-v", "--volumes"], "同时删除命名数据卷"),
                                opt(&["--remove-orphans"], "移除孤立容器"),
                            ],
                            None,
                        ),
                        sub(
                            "logs",
                            "查看编排服务日志",
                            vec![
                                opt(&["-f", "--follow"], "实时跟踪日志"),
                                opt(&["--tail"], "仅显示末尾 N 行"),
                            ],
                            None,
                        ),
                        sub("ps", "查看编排容器状态", vec![], None),
                        sub("restart", "重启编排服务", vec![], None),
                        sub("pull", "拉取最新服务镜像", vec![], None),
                    ],
                },
            ],
        },
        CommandSpec {
            name: "systemctl".into(),
            description: "systemd 系统与服务管理器".into(),
            options: vec![
                opt(&["--user"], "管理当前用户级服务"),
                opt(&["--no-pager"], "不通过分页器直接输出"),
            ],
            arg_generator: None,
            subcommands: vec![
                sub(
                    "status",
                    "查看服务运行状态与最近日志",
                    vec![],
                    Some(GeneratorKind::SystemctlUnits),
                ),
                sub(
                    "start",
                    "启动服务",
                    vec![],
                    Some(GeneratorKind::SystemctlUnits),
                ),
                sub(
                    "stop",
                    "停止服务",
                    vec![],
                    Some(GeneratorKind::SystemctlUnits),
                ),
                sub(
                    "restart",
                    "重启服务",
                    vec![],
                    Some(GeneratorKind::SystemctlUnits),
                ),
                sub(
                    "reload",
                    "平滑重载服务配置",
                    vec![],
                    Some(GeneratorKind::SystemctlUnits),
                ),
                sub(
                    "enable",
                    "设置开机自启",
                    vec![opt(&["--now"], "同时立即启动服务")],
                    Some(GeneratorKind::SystemctlUnits),
                ),
                sub(
                    "disable",
                    "取消开机自启",
                    vec![opt(&["--now"], "同时立即停止服务")],
                    Some(GeneratorKind::SystemctlUnits),
                ),
                sub("daemon-reload", "重新加载 systemd 单元文件", vec![], None),
                sub(
                    "list-units",
                    "列出已加载的系统单元",
                    vec![
                        opt(&["--type=service"], "仅查看 service 类型"),
                        opt(&["--failed"], "仅查看失败的服务"),
                    ],
                    None,
                ),
            ],
        },
        simple_cmd(
            "journalctl",
            "查询 systemd 日志系统",
            vec![
                opt_gen(
                    &["-u", "--unit"],
                    "按服务单元名筛选日志",
                    GeneratorKind::SystemctlUnits,
                ),
                opt(&["-f", "--follow"], "持续实时滚动最新日志"),
                opt(&["-n", "--lines"], "显示最近 N 行日志"),
                opt(&["-e", "--pager-end"], "直接跳转到日志末尾"),
                opt(&["--since"], "按起始时间筛选（如 \"1 hour ago\"）"),
                opt(&["-p", "--priority"], "按日志级别筛选（err/warning/info）"),
                opt(&["--no-pager"], "直接输出不使用分页器"),
            ],
            None,
        ),
        CommandSpec {
            name: "kubectl".into(),
            description: "Kubernetes 集群命令行工具".into(),
            options: vec![
                opt_gen(
                    &["-n", "--namespace"],
                    "指定命名空间",
                    GeneratorKind::KubectlNamespaces,
                ),
                opt(&["-A", "--all-namespaces"], "查询所有命名空间"),
                opt(&["-o", "--output"], "指定输出格式（wide/yaml/json）"),
            ],
            arg_generator: None,
            subcommands: vec![
                sub(
                    "get",
                    "查询集群资源列表",
                    vec![
                        opt(&["-w", "--watch"], "持续监听资源变更"),
                        opt(&["-o", "--output"], "输出格式（wide/yaml/json）"),
                        opt(&["-A", "--all-namespaces"], "所有命名空间"),
                    ],
                    Some(GeneratorKind::KubectlPods),
                ),
                sub(
                    "describe",
                    "查看资源详细信息与事件",
                    vec![],
                    Some(GeneratorKind::KubectlPods),
                ),
                sub(
                    "logs",
                    "查看 Pod 容器日志",
                    vec![
                        opt(&["-f", "--follow"], "实时跟踪日志"),
                        opt(&["--tail"], "显示最后 N 行"),
                        opt(&["-c", "--container"], "指定多容器 Pod 中的容器名"),
                    ],
                    Some(GeneratorKind::KubectlPods),
                ),
                sub(
                    "exec",
                    "进入容器执行命令",
                    vec![
                        opt(&["-it"], "交互式终端"),
                        opt(&["-c", "--container"], "指定容器名"),
                    ],
                    Some(GeneratorKind::KubectlPods),
                ),
                sub(
                    "apply",
                    "通过 YAML/JSON 清单应用配置",
                    vec![opt(&["-f", "--filename"], "指定清单文件或目录")],
                    Some(GeneratorKind::Files),
                ),
                sub(
                    "delete",
                    "删除集群资源",
                    vec![
                        opt(&["-f", "--filename"], "指定清单文件"),
                        opt(&["--force"], "强制立即删除"),
                    ],
                    Some(GeneratorKind::KubectlPods),
                ),
            ],
        },
        CommandSpec {
            name: "cargo".into(),
            description: "Rust 包管理与构建工具".into(),
            options: vec![
                opt(&["--release"], "开启 Release 优化构建"),
                opt(&["--workspace"], "对整个 Workspace 所有成员生效"),
                opt(&["-p", "--package"], "指定目标 crate"),
            ],
            arg_generator: None,
            subcommands: vec![
                sub(
                    "build",
                    "编译项目",
                    vec![
                        opt(&["--release"], "Release 优化模式"),
                        opt(&["--all-targets"], "编译所有目标"),
                        opt(&["-p", "--package"], "指定 crate 名称"),
                    ],
                    None,
                ),
                sub(
                    "run",
                    "编译并运行二进制程序",
                    vec![
                        opt(&["--release"], "Release 模式运行"),
                        opt(&["--bin"], "指定运行的二进制名"),
                        opt(&["--example"], "指定运行的示例名"),
                    ],
                    None,
                ),
                sub(
                    "test",
                    "运行单元测试与集成测试",
                    vec![
                        opt(&["--workspace"], "测试整个工作区"),
                        opt(&["--nocapture"], "实时打印测试标准输出"),
                        opt(&["-p", "--package"], "指定 crate"),
                    ],
                    None,
                ),
                sub(
                    "check",
                    "快速类型检查（不生成可执行文件）",
                    vec![
                        opt(&["--workspace"], "检查所有成员"),
                        opt(&["--all-targets"], "检查所有目标"),
                    ],
                    None,
                ),
                sub(
                    "clippy",
                    "运行 Rust 静态代码 lint 检查",
                    vec![
                        opt(&["--all-targets"], "检查所有目标"),
                        opt(&["--fix"], "自动应用可修复建议"),
                    ],
                    None,
                ),
                sub(
                    "fmt",
                    "使用 rustfmt 格式化代码",
                    vec![opt(&["--check"], "仅检查格式是否规范")],
                    None,
                ),
                sub(
                    "add",
                    "向 Cargo.toml 添加依赖",
                    vec![
                        opt(&["--dev"], "添加为开发依赖"),
                        opt(&["-F", "--features"], "启用指定特性"),
                    ],
                    None,
                ),
                sub("update", "更新 Cargo.lock 依赖版本", vec![], None),
                sub("clean", "清理 target 构建缓存", vec![], None),
            ],
        },
        simple_cmd(
            "ssh",
            "OpenSSH 远程安全登录（自动启用块与 SFTP）",
            vec![
                opt(&["-i"], "指定私钥文件路径"),
                opt(&["-p"], "指定远程 SSH 端口"),
                opt(&["-J"], "指定 ProxyJump 跳板机"),
                opt(&["-L"], "本地端口转发"),
                opt(&["-R"], "远程端口转发"),
                opt(&["-D"], "动态 SOCKS5 代理转发"),
                opt(&["-v"], "输出详细调试日志"),
                opt(&["-A"], "转发本地 ssh-agent"),
            ],
            Some(GeneratorKind::SshHosts),
        ),
        simple_cmd(
            "scp",
            "通过 SSH 安全复制文件",
            vec![
                opt(&["-r"], "递归复制整个目录"),
                opt(&["-P"], "指定远程 SSH 端口"),
                opt(&["-i"], "指定私钥文件"),
                opt(&["-C"], "启用传输压缩"),
            ],
            Some(GeneratorKind::Files),
        ),
        simple_cmd(
            "rsync",
            "高效增量同步本地/远程文件",
            vec![
                opt(&["-avz"], "归档、详细输出并压缩传输"),
                opt(&["--progress"], "显示实时传输进度"),
                opt(&["--delete"], "删除目标端多余文件"),
                opt(&["--dry-run", "-n"], "预演同步过程不实际写入"),
                opt(&["--exclude"], "排除匹配模式的文件"),
            ],
            Some(GeneratorKind::Files),
        ),
        simple_cmd(
            "cd",
            "切换当前工作目录（远程自动同步 SFTP）",
            vec![],
            Some(GeneratorKind::Directories),
        ),
        simple_cmd(
            "ls",
            "列出目录内容",
            vec![
                opt(&["-l"], "长列表显示权限、大小与时间"),
                opt(&["-a", "--all"], "显示包含隐藏文件（.开头）"),
                opt(&["-la"], "长列表显示全部文件（含隐藏）"),
                opt(&["-lh"], "人类可读的文件大小（KB/MB/GB）"),
                opt(&["-lt"], "按修改时间倒序排列"),
                opt(&["-R"], "递归列出子目录"),
            ],
            Some(GeneratorKind::Files),
        ),
        simple_cmd(
            "ll",
            "以长列表查看目录内容",
            vec![opt(&["-a"], "包含隐藏文件")],
            Some(GeneratorKind::Files),
        ),
        simple_cmd(
            "cat",
            "查看并输出文件内容",
            vec![opt(&["-n"], "显示行号")],
            Some(GeneratorKind::Files),
        ),
        simple_cmd(
            "tail",
            "查看文件末尾内容",
            vec![
                opt(&["-f", "--follow"], "持续实时监听文件新增内容"),
                opt(&["-n", "--lines"], "指定显示末尾行数"),
            ],
            Some(GeneratorKind::Files),
        ),
        simple_cmd(
            "head",
            "查看文件开头内容",
            vec![opt(&["-n", "--lines"], "指定显示前 N 行")],
            Some(GeneratorKind::Files),
        ),
        simple_cmd(
            "less",
            "分页浏览大文件（自动切换全屏）",
            vec![opt(&["-N"], "显示行号"), opt(&["-R"], "保留 ANSI 彩色输出")],
            Some(GeneratorKind::Files),
        ),
        simple_cmd(
            "vim",
            "终端文本编辑器（自动切换全屏）",
            vec![],
            Some(GeneratorKind::Files),
        ),
        simple_cmd(
            "nvim",
            "Neovim 文本编辑器（自动切换全屏）",
            vec![],
            Some(GeneratorKind::Files),
        ),
        simple_cmd(
            "nano",
            "轻量级终端文本编辑器",
            vec![],
            Some(GeneratorKind::Files),
        ),
        simple_cmd(
            "cp",
            "复制文件或目录",
            vec![
                opt(&["-r", "-R"], "递归复制目录"),
                opt(&["-a"], "归档模式保留权限与软链接"),
                opt(&["-v"], "显示复制过程"),
            ],
            Some(GeneratorKind::Files),
        ),
        simple_cmd(
            "mv",
            "移动或重命名文件/目录",
            vec![
                opt(&["-f", "--force"], "强制覆盖不询问"),
                opt(&["-i", "--interactive"], "覆盖前询问确认"),
                opt(&["-v", "--verbose"], "显示移动详情"),
            ],
            Some(GeneratorKind::Files),
        ),
        simple_cmd(
            "rm",
            "删除文件或目录",
            vec![
                opt(&["-r", "-R", "--recursive"], "递归删除目录及内容"),
                opt(&["-f", "--force"], "强制删除忽略不存在提示"),
                opt(&["-rf"], "强制递归删除（谨慎使用）"),
                opt(&["-i"], "删除前逐项确认"),
            ],
            Some(GeneratorKind::Files),
        ),
        simple_cmd(
            "mkdir",
            "创建目录",
            vec![opt(&["-p", "--parents"], "自动创建缺失的父目录")],
            Some(GeneratorKind::Directories),
        ),
        simple_cmd(
            "touch",
            "创建空文件或更新时间戳",
            vec![],
            Some(GeneratorKind::Files),
        ),
        simple_cmd(
            "chmod",
            "修改文件/目录权限",
            vec![
                opt(&["-R", "--recursive"], "递归修改子目录权限"),
                opt(&["+x"], "赋予可执行权限"),
            ],
            Some(GeneratorKind::Files),
        ),
        simple_cmd(
            "chown",
            "修改文件/目录所有者",
            vec![opt(&["-R", "--recursive"], "递归修改子目录所有者")],
            Some(GeneratorKind::Files),
        ),
        simple_cmd(
            "ln",
            "创建软链接或硬链接",
            vec![
                opt(&["-s"], "创建符号链接（软链接）"),
                opt(&["-sf"], "强制覆盖已有软链接"),
            ],
            Some(GeneratorKind::Files),
        ),
        simple_cmd(
            "rg",
            "超高速递归文本正则搜索（ripgrep）",
            vec![
                opt(&["-i", "--ignore-case"], "忽略大小写"),
                opt(&["-n", "--line-number"], "显示行号"),
                opt(&["-l", "--files-with-matches"], "仅列出包含匹配的文件名"),
                opt(&["-t", "--type"], "按语言类型筛选（rust/py/ts/go）"),
                opt(&["-g", "--glob"], "按通配符过滤文件路径"),
                opt(&["--hidden"], "同时搜索隐藏文件"),
            ],
            Some(GeneratorKind::Files),
        ),
        simple_cmd(
            "grep",
            "在文本中匹配正则或关键词",
            vec![
                opt(&["-r", "--recursive"], "递归搜索目录"),
                opt(&["-n", "--line-number"], "显示匹配行号"),
                opt(&["-i", "--ignore-case"], "忽略大小写"),
                opt(&["-E", "--extended-regexp"], "使用扩展正则表达式"),
                opt(&["-v", "--invert-match"], "反向匹配（排除包含项）"),
            ],
            Some(GeneratorKind::Files),
        ),
        simple_cmd(
            "find",
            "按名称/类型/大小递归查找文件",
            vec![
                opt(&["-name"], "按文件名通配符匹配"),
                opt(&["-iname"], "忽略大小写匹配文件名"),
                opt(&["-type"], "按类型过滤：f 文件 / d 目录 / l 软链"),
                opt(&["-maxdepth"], "最大递归深度"),
                opt(&["-size"], "按文件大小筛选（如 +100M）"),
            ],
            Some(GeneratorKind::Directories),
        ),
        simple_cmd(
            "tar",
            "打包与解压 tar 归档文件",
            vec![
                opt(&["-czvf"], "创建 gzip 压缩归档"),
                opt(&["-xzvf"], "解压 gzip 归档文件"),
                opt(&["-tzvf"], "查看归档内文件列表"),
                opt(&["-C"], "指定解压或打包的目标目录"),
            ],
            Some(GeneratorKind::Files),
        ),
        simple_cmd(
            "zip",
            "创建 zip 压缩包",
            vec![opt(&["-r"], "递归压缩目录")],
            Some(GeneratorKind::Files),
        ),
        simple_cmd(
            "unzip",
            "解压 zip 压缩包",
            vec![
                opt(&["-d"], "指定解压输出目录"),
                opt(&["-l"], "仅列出压缩包内容"),
            ],
            Some(GeneratorKind::Files),
        ),
        simple_cmd(
            "curl",
            "发送 HTTP/HTTPS 请求或下载文件",
            vec![
                opt(
                    &["-X", "--request"],
                    "指定 HTTP 方法（GET/POST/PUT/DELETE）",
                ),
                opt(&["-H", "--header"], "附加 HTTP 请求头"),
                opt(&["-d", "--data"], "发送请求体数据"),
                opt(&["-o", "--output"], "将响应保存到指定文件"),
                opt(&["-O", "--remote-name"], "按远程文件名保存"),
                opt(&["-L", "--location"], "自动跟随重定向"),
                opt(&["-s", "--silent"], "静默模式隐藏进度条"),
                opt(&["-v", "--verbose"], "输出完整请求与响应头"),
                opt(&["-I", "--head"], "仅获取 HTTP 响应头"),
            ],
            None,
        ),
        simple_cmd(
            "wget",
            "从网络下载文件",
            vec![
                opt(&["-O"], "指定保存文件名"),
                opt(&["-c"], "断点续传"),
                opt(&["-q"], "静默模式"),
            ],
            None,
        ),
        simple_cmd(
            "ping",
            "测试网络主机连通性与延迟",
            vec![opt(&["-c"], "指定发送探测包次数")],
            None,
        ),
        simple_cmd(
            "ss",
            "查看服务器端口监听与网络连接",
            vec![
                opt(&["-tulpn"], "列出所有 TCP/UDP 监听端口与进程"),
                opt(&["-antp"], "列出全部 TCP 连接状态"),
            ],
            None,
        ),
        simple_cmd(
            "lsof",
            "查看进程打开的文件与占用端口",
            vec![
                opt(&["-i"], "按端口或网络连接筛选（如 -i :8080）"),
                opt(&["-P"], "显示原始端口号"),
                opt(&["-n"], "不解析主机名加速输出"),
            ],
            None,
        ),
        simple_cmd(
            "ps",
            "查看当前系统进程快照",
            vec![
                opt(&["aux"], "显示所有用户进程详细信息"),
                opt(&["-ef"], "完整格式列出所有进程"),
            ],
            None,
        ),
        simple_cmd("htop", "交互式进程与 CPU/内存监控", vec![], None),
        simple_cmd("top", "实时系统资源与进程监控", vec![], None),
        simple_cmd(
            "df",
            "查看磁盘分区空间使用率",
            vec![
                opt(&["-h"], "以 GB/MB 可读格式显示"),
                opt(&["-T"], "显示文件系统类型"),
            ],
            None,
        ),
        simple_cmd(
            "du",
            "统计目录与文件磁盘占用",
            vec![
                opt(&["-sh"], "汇总显示当前目录总大小"),
                opt(&["-h"], "人类可读大小格式"),
                opt(&["--max-depth=1"], "仅统计一级子目录"),
            ],
            Some(GeneratorKind::Directories),
        ),
        simple_cmd(
            "free",
            "查看内存与 Swap 使用情况",
            vec![
                opt(&["-h"], "以可读单位（GB/MB）显示"),
                opt(&["-m"], "以 MB 为单位显示"),
            ],
            None,
        ),
        simple_cmd(
            "kill",
            "向进程发送信号",
            vec![
                opt(&["-9"], "SIGKILL 立即强制终止进程"),
                opt(&["-15"], "SIGTERM 优雅终止进程"),
                opt(&["-HUP"], "SIGHUP 通知进程重载配置"),
            ],
            Some(GeneratorKind::Processes),
        ),
        simple_cmd(
            "nginx",
            "Nginx Web 服务器控制命令",
            vec![
                opt(&["-t"], "测试配置文件语法是否正确"),
                opt(&["-s"], "发送信号：reload / stop / quit"),
                opt(&["-V"], "查看版本与编译参数"),
            ],
            None,
        ),
        CommandSpec {
            name: "tmux".into(),
            description: "终端多路复用器".into(),
            options: vec![],
            arg_generator: None,
            subcommands: vec![
                sub(
                    "new",
                    "新建 tmux 会话",
                    vec![opt(&["-s"], "指定会话名")],
                    None,
                ),
                sub(
                    "attach",
                    "重新接入已有会话",
                    vec![opt(&["-t"], "目标会话名")],
                    None,
                ),
                sub("ls", "列出所有活跃会话", vec![], None),
                sub(
                    "kill-session",
                    "关闭指定会话",
                    vec![opt(&["-t"], "目标会话名")],
                    None,
                ),
            ],
        },
        CommandSpec {
            name: "apt".into(),
            description: "Debian / Ubuntu 软件包管理器".into(),
            options: vec![opt(&["-y"], "自动确认所有提示")],
            arg_generator: None,
            subcommands: vec![
                sub("update", "刷新软件源索引", vec![], None),
                sub(
                    "upgrade",
                    "升级所有可更新软件包",
                    vec![opt(&["-y"], "自动确认")],
                    None,
                ),
                sub(
                    "install",
                    "安装软件包",
                    vec![opt(&["-y"], "自动确认")],
                    None,
                ),
                sub("remove", "卸载软件包", vec![], None),
                sub("search", "搜索软件包", vec![], None),
                sub("autoremove", "清理不再需要的依赖包", vec![], None),
            ],
        },
        CommandSpec {
            name: "brew".into(),
            description: "macOS Homebrew 软件包管理器".into(),
            options: vec![],
            arg_generator: None,
            subcommands: vec![
                sub(
                    "install",
                    "安装软件或 Cask 应用",
                    vec![opt(&["--cask"], "按图形应用 Cask 安装")],
                    None,
                ),
                sub("uninstall", "卸载软件", vec![], None),
                sub("upgrade", "升级已安装软件", vec![], None),
                sub("update", "更新 Homebrew 仓库", vec![], None),
                sub("search", "搜索软件包", vec![], None),
                sub("list", "列出已安装的软件", vec![], None),
                sub("services", "管理后台守护服务", vec![], None),
            ],
        },
        CommandSpec {
            name: "npm".into(),
            description: "Node.js 包管理工具".into(),
            options: vec![],
            arg_generator: None,
            subcommands: vec![
                sub(
                    "install",
                    "安装依赖包",
                    vec![
                        opt(&["-D", "--save-dev"], "保存为开发依赖"),
                        opt(&["-g", "--global"], "全局安装"),
                    ],
                    None,
                ),
                sub("run", "运行 package.json 脚本", vec![], None),
                sub("test", "运行测试脚本", vec![], None),
                sub("build", "构建项目", vec![], None),
                sub("ci", "严格按 lockfile 干净安装", vec![], None),
            ],
        },
        CommandSpec {
            name: "pnpm".into(),
            description: "高性能 Node.js 包管理工具".into(),
            options: vec![],
            arg_generator: None,
            subcommands: vec![
                sub("install", "安装项目依赖", vec![], None),
                sub(
                    "add",
                    "添加依赖包",
                    vec![opt(&["-D"], "添加为开发依赖")],
                    None,
                ),
                sub("run", "执行脚本", vec![], None),
                sub("dev", "启动开发服务器", vec![], None),
                sub("build", "打包构建项目", vec![], None),
            ],
        },
        simple_cmd(
            "python3",
            "Python 3 解释器",
            vec![
                opt(&["-m"], "以模块方式运行（如 -m http.server）"),
                opt(&["-c"], "直接执行单行 Python 代码"),
                opt(&["--version"], "查看 Python 版本"),
            ],
            Some(GeneratorKind::Files),
        ),
        CommandSpec {
            name: "uv".into(),
            description: "极速 Rust 编写的 Python 包与虚拟环境管理器".into(),
            options: vec![],
            arg_generator: None,
            subcommands: vec![
                sub(
                    "run",
                    "在虚拟环境中运行命令/脚本",
                    vec![],
                    Some(GeneratorKind::Files),
                ),
                sub("sync", "同步锁定的项目依赖", vec![], None),
                sub("add", "添加 Python 依赖包", vec![], None),
                sub("venv", "创建 Python 虚拟环境", vec![], None),
            ],
        },
        CommandSpec {
            name: "go".into(),
            description: "Go 语言开发与构建工具链".into(),
            options: vec![],
            arg_generator: None,
            subcommands: vec![
                sub(
                    "run",
                    "编译并运行 Go 程序",
                    vec![],
                    Some(GeneratorKind::Files),
                ),
                sub(
                    "build",
                    "编译可执行文件",
                    vec![opt(&["-o"], "指定输出路径")],
                    None,
                ),
                sub(
                    "test",
                    "运行 Go 测试",
                    vec![opt(&["-v"], "输出详细测试日志")],
                    None,
                ),
                sub("mod", "管理 Go 模块依赖", vec![], None),
            ],
        },
        CommandSpec {
            name: "pm2".into(),
            description: "Node.js 生产进程守护管理器".into(),
            options: vec![],
            arg_generator: None,
            subcommands: vec![
                sub("list", "查看所有托管进程列表", vec![], None),
                sub(
                    "logs",
                    "查看进程实时日志",
                    vec![opt(&["--lines"], "显示末尾行数")],
                    None,
                ),
                sub("restart", "重启应用进程", vec![], None),
                sub("reload", "零停机重载应用", vec![], None),
                sub("stop", "停止应用进程", vec![], None),
                sub("monit", "打开实时资源监控面板", vec![], None),
            ],
        },
        simple_cmd(
            "jq",
            "命令行 JSON 查询与格式化工具",
            vec![
                opt(&["-r", "--raw-output"], "直接输出裸字符串不带引号"),
                opt(&["-c", "--compact-output"], "紧凑单行输出"),
            ],
            Some(GeneratorKind::Files),
        ),
        simple_cmd(
            "crontab",
            "管理定时任务计划表",
            vec![
                opt(&["-l"], "列出当前定时任务"),
                opt(&["-e"], "编辑当前定时任务"),
            ],
            None,
        ),
        simple_cmd("clear", "清空当前终端块列表", vec![], None),
        simple_cmd("exit", "退出当前 SSH / Shell 会话", vec![], None),
        simple_cmd("logout", "退出当前登录 Shell", vec![], None),
        // POSIX / Bash / Zsh shell builtins & everyday ops utilities
        simple_cmd(
            "history",
            "查看或管理当前 Shell 命令历史",
            vec![
                opt(&["-c"], "清空当前内存历史列表"),
                opt(&["-d"], "按序号删除指定历史记录"),
                opt(&["-a"], "立即将新历史写入历史文件"),
            ],
            None,
        ),
        simple_cmd("alias", "查看或定义命令别名", vec![], None),
        simple_cmd(
            "unalias",
            "取消已定义的命令别名",
            vec![opt(&["-a"], "清除全部命令别名")],
            None,
        ),
        simple_cmd("export", "设置并导出环境变量", vec![], None),
        simple_cmd("unset", "删除环境变量或函数定义", vec![], None),
        simple_cmd(
            "source",
            "在当前 Shell 环境中加载执行脚本",
            vec![],
            Some(GeneratorKind::Files),
        ),
        simple_cmd(
            "pwd",
            "显示当前工作目录绝对路径",
            vec![opt(&["-P"], "解析软链接显示物理路径")],
            None,
        ),
        simple_cmd(
            "pushd",
            "切换目录并将原目录压入目录栈",
            vec![],
            Some(GeneratorKind::Directories),
        ),
        simple_cmd("popd", "弹出目录栈顶并返回上一个目录", vec![], None),
        simple_cmd("dirs", "显示当前目录栈列表", vec![], None),
        simple_cmd(
            "jobs",
            "查看当前后台作业列表",
            vec![opt(&["-l"], "同时显示作业进程 PID")],
            None,
        ),
        simple_cmd("fg", "将后台作业切回前台运行", vec![], None),
        simple_cmd("bg", "让挂起的作业在后台继续运行", vec![], None),
        simple_cmd("disown", "让后台作业脱离当前 Shell 持久运行", vec![], None),
        simple_cmd(
            "type",
            "查看命令类型（内置命令、别名或路径）",
            vec![opt(&["-a"], "列出所有匹配定义")],
            None,
        ),
        simple_cmd(
            "which",
            "查找可执行命令所在路径",
            vec![opt(&["-a"], "列出 PATH 中全部匹配路径")],
            None,
        ),
        simple_cmd("whereis", "查找命令的二进制、源码与手册路径", vec![], None),
        simple_cmd(
            "ulimit",
            "查看或设置进程资源限制",
            vec![
                opt(&["-a"], "查看所有当前资源限制"),
                opt(&["-n"], "查看或设置最大打开文件数"),
            ],
            None,
        ),
        simple_cmd("umask", "查看或设置新建文件默认权限掩码", vec![], None),
        simple_cmd(
            "echo",
            "输出文本或环境变量内容",
            vec![
                opt(&["-n"], "输出末尾不换行"),
                opt(&["-e"], "启用反斜杠转义解析"),
            ],
            None,
        ),
        simple_cmd("env", "显示当前环境变量或临时指定环境运行命令", vec![], None),
        simple_cmd("printenv", "打印指定或全部环境变量", vec![], None),
        simple_cmd("whoami", "显示当前登录用户名", vec![], None),
        simple_cmd("id", "查看当前用户 UID、GID 与所属组", vec![], None),
        simple_cmd(
            "hostname",
            "查看或设置主机名",
            vec![opt(&["-I"], "显示主机所有非回环 IP 地址")],
            None,
        ),
        simple_cmd(
            "uname",
            "查看操作系统内核与 CPU 架构信息",
            vec![opt(&["-a"], "显示完整系统内核信息")],
            None,
        ),
        simple_cmd("uptime", "查看系统运行时间与平均负载", vec![], None),
        simple_cmd("date", "查看或格式化系统日期时间", vec![], None),
        simple_cmd(
            "sudo",
            "以管理员或其他用户身份执行命令",
            vec![
                opt(&["-i"], "切换为 root 登录 Shell"),
                opt(&["-u"], "指定目标用户名执行"),
            ],
            None,
        ),
        simple_cmd("su", "切换当前用户身份", vec![], None),
        simple_cmd("passwd", "修改用户登录密码", vec![], None),
        simple_cmd(
            "nohup",
            "忽略挂断信号在后台持久运行命令",
            vec![],
            None,
        ),
        simple_cmd(
            "watch",
            "按固定间隔周期执行命令并刷新输出",
            vec![
                opt(&["-n"], "指定刷新间隔秒数"),
                opt(&["-d"], "高亮两次输出的差异"),
            ],
            None,
        ),
        simple_cmd(
            "xargs",
            "将标准输入组装为参数批量执行命令",
            vec![
                opt(&["-I"], "指定参数占位符（如 -I {}）"),
                opt(&["-P"], "指定最大并发进程数"),
            ],
            None,
        ),
        simple_cmd(
            "tee",
            "同时输出到屏幕并写入文件",
            vec![opt(&["-a"], "追加写入而不覆盖原文件")],
            Some(GeneratorKind::Files),
        ),
        simple_cmd(
            "sort",
            "对文本行进行排序",
            vec![
                opt(&["-r"], "逆序排列"),
                opt(&["-n"], "按数值大小排序"),
                opt(&["-u"], "排序并去重"),
                opt(&["-k"], "按指定列排序"),
            ],
            Some(GeneratorKind::Files),
        ),
        simple_cmd(
            "uniq",
            "过滤或统计相邻重复行",
            vec![
                opt(&["-c"], "统计每行连续出现次数"),
                opt(&["-d"], "仅显示重复出现的行"),
            ],
            Some(GeneratorKind::Files),
        ),
        simple_cmd(
            "wc",
            "统计文本行数、词数与字节数",
            vec![
                opt(&["-l"], "统计总行数"),
                opt(&["-w"], "统计总词数"),
                opt(&["-c"], "统计总字节数"),
            ],
            Some(GeneratorKind::Files),
        ),
        simple_cmd(
            "diff",
            "对比两个文件或目录的内容差异",
            vec![
                opt(&["-u"], "以统一上下文格式输出差异"),
                opt(&["-r"], "递归对比整个目录"),
            ],
            Some(GeneratorKind::Files),
        ),
        simple_cmd("stat", "查看文件详细状态与时间戳", vec![], Some(GeneratorKind::Files)),
        simple_cmd("file", "检测文件格式与字符编码类型", vec![], Some(GeneratorKind::Files)),
        simple_cmd(
            "tree",
            "以树形结构展示目录层级",
            vec![
                opt(&["-L"], "限制目录展开深度"),
                opt(&["-a"], "同时显示隐藏文件"),
            ],
            Some(GeneratorKind::Directories),
        ),
        CommandSpec {
            name: "ip".into(),
            description: "Linux 网络接口、IP 地址与路由管理".into(),
            options: vec![opt(&["-c"], "彩色高亮输出")],
            arg_generator: None,
            subcommands: vec![
                sub("addr", "查看或配置网卡 IP 地址（简写 ip a）", vec![], None),
                sub("route", "查看或配置系统路由表（简写 ip r）", vec![], None),
                sub("link", "查看或启停网络接口（简写 ip l）", vec![], None),
                sub("neigh", "查看 ARP / 邻居表", vec![], None),
            ],
        },
        simple_cmd(
            "netstat",
            "查看网络连接、监听端口与路由状态",
            vec![opt(&["-tulnp"], "显示所有 TCP/UDP 监听端口与进程")],
            None,
        ),
        simple_cmd(
            "dig",
            "DNS 域名解析查询工具",
            vec![opt(&["+short"], "仅输出简洁解析结果")],
            None,
        ),
        simple_cmd("nslookup", "DNS 记录查询工具", vec![], None),
        simple_cmd(
            "nc",
            "Netcat 端口连通性探测与 TCP/UDP 调试工具",
            vec![opt(&["-zv"], "探测目标端口是否开放")],
            None,
        ),
        simple_cmd(
            "gzip",
            "压缩文件为 .gz 格式",
            vec![
                opt(&["-d"], "解压 .gz 文件"),
                opt(&["-k"], "保留原始文件"),
            ],
            Some(GeneratorKind::Files),
        ),
        simple_cmd("gunzip", "解压 .gz 压缩文件", vec![], Some(GeneratorKind::Files)),
        simple_cmd(
            "dmesg",
            "查看 Linux 内核日志",
            vec![
                opt(&["-T"], "以可读日期时间格式显示"),
                opt(&["-w"], "持续跟踪最新内核日志"),
            ],
            None,
        ),
        simple_cmd(
            "lsblk",
            "查看块设备、磁盘与分区挂载关系",
            vec![opt(&["-f"], "显示文件系统类型与 UUID")],
            None,
        ),
        simple_cmd(
            "screen",
            "终端会话多路复用与后台保持工具",
            vec![
                opt(&["-ls"], "列出所有 screen 会话"),
                opt(&["-r"], "恢复已脱离的会话"),
                opt(&["-S"], "创建指定名称的新会话"),
            ],
            None,
        ),
    ]
}
