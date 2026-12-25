//! The commands that PowerShell brings along. They are no programs, so nothing on the `PATH` tells about
//! them, and many go by a name that means another program elsewhere: `ls` takes no `-la` there.

use std::collections::HashMap;

use crate::specs::{CommandSpec, GeneratorKind, OptionSpec};

struct Cmdlet {
    name: &'static str,
    aliases: &'static [&'static str],
    about: &'static str,
    takes: GeneratorKind,
    options: &'static [(&'static str, &'static str)],
}

const fn cmdlet(
    name: &'static str,
    aliases: &'static [&'static str],
    about: &'static str,
    options: &'static [(&'static str, &'static str)],
) -> Cmdlet {
    Cmdlet {
        name,
        aliases,
        about,
        takes: GeneratorKind::Files,
        options,
    }
}

const NAME: (&str, &str) = ("-Name", "按名称");
const FORCE: (&str, &str) = ("-Force", "强制执行");
const RECURSE: (&str, &str) = ("-Recurse", "包括子目录");
const PROPERTY: (&str, &str) = ("-Property", "指定属性");
const ENCODING: (&str, &str) = ("-Encoding", "文件编码");
const WEB: &[(&str, &str)] = &[
    ("-Uri", "网址"),
    ("-Method", "请求方法"),
    ("-Headers", "请求头"),
    ("-Body", "请求内容"),
    ("-OutFile", "保存到文件"),
];

const CMDLETS: &[Cmdlet] = &[
    cmdlet(
        "Get-ChildItem",
        &["ls", "dir", "gci"],
        "列出目录内容",
        &[
            ("-Force", "包括隐藏的文件"),
            RECURSE,
            ("-Filter", "只列出名称符合的"),
            ("-File", "只列出文件"),
            ("-Directory", "只列出目录"),
            ("-Name", "只输出名称"),
        ],
    ),
    Cmdlet {
        takes: GeneratorKind::Directories,
        ..cmdlet(
            "Set-Location",
            &["cd", "chdir", "sl"],
            "切换当前工作目录",
            &[],
        )
    },
    Cmdlet {
        takes: GeneratorKind::Directories,
        ..cmdlet("Push-Location", &["pushd"], "切换目录并记住原来的", &[])
    },
    cmdlet("Pop-Location", &["popd"], "回到记住的目录", &[]),
    cmdlet("Get-Location", &["pwd", "gl"], "显示当前目录", &[]),
    cmdlet(
        "Get-Content",
        &["cat", "gc", "type"],
        "查看文件内容",
        &[
            ("-Tail", "只看最后几行"),
            ("-TotalCount", "只看开头几行"),
            ("-Wait", "持续显示新增的内容"),
            ENCODING,
            ("-Raw", "作为一整段读取"),
        ],
    ),
    cmdlet("Set-Content", &["sc"], "写入文件", &[ENCODING, FORCE]),
    cmdlet("Add-Content", &["ac"], "追加到文件末尾", &[ENCODING]),
    cmdlet(
        "Copy-Item",
        &["cp", "copy", "cpi"],
        "复制文件或目录",
        &[RECURSE, FORCE, ("-Destination", "目标位置")],
    ),
    cmdlet(
        "Move-Item",
        &["mv", "move", "mi"],
        "移动文件或目录",
        &[FORCE, ("-Destination", "目标位置")],
    ),
    cmdlet(
        "Rename-Item",
        &["ren", "rni"],
        "重命名",
        &[("-NewName", "新的名称")],
    ),
    cmdlet(
        "Remove-Item",
        &["rm", "del", "ri", "rd", "rmdir", "erase"],
        "删除文件或目录",
        &[RECURSE, FORCE, ("-WhatIf", "只说明会做什么，不真的删除")],
    ),
    cmdlet(
        "New-Item",
        &["ni"],
        "新建文件或目录",
        &[
            ("-ItemType", "类型，File 或 Directory"),
            FORCE,
            ("-Value", "写入的内容"),
        ],
    ),
    cmdlet("mkdir", &["md"], "新建目录", &[]),
    cmdlet("Invoke-Item", &["ii"], "用默认程序打开", &[]),
    cmdlet("Test-Path", &[], "判断路径是否存在", &[]),
    cmdlet(
        "Compress-Archive",
        &[],
        "压缩为 zip",
        &[
            ("-Path", "要压缩的文件"),
            ("-DestinationPath", "压缩包位置"),
            FORCE,
        ],
    ),
    cmdlet(
        "Expand-Archive",
        &[],
        "解压 zip",
        &[("-DestinationPath", "解压到哪里"), FORCE],
    ),
    cmdlet(
        "Get-FileHash",
        &[],
        "计算文件校验值",
        &[("-Algorithm", "算法，例如 SHA256、MD5")],
    ),
    cmdlet(
        "Select-String",
        &["sls"],
        "在文本中查找",
        &[
            ("-Pattern", "要找的内容"),
            ("-Path", "在哪些文件里找"),
            ("-CaseSensitive", "区分大小写"),
            ("-NotMatch", "只要不符合的行"),
            ("-Context", "连同前后几行"),
        ],
    ),
    cmdlet(
        "Select-Object",
        &["select"],
        "选取属性或条目",
        &[
            ("-First", "前几条"),
            ("-Last", "后几条"),
            ("-Skip", "跳过几条"),
            PROPERTY,
            ("-ExpandProperty", "只输出这个属性的值"),
            ("-Unique", "去掉重复的"),
        ],
    ),
    cmdlet("Where-Object", &["where"], "按条件筛选", &[]),
    cmdlet("ForEach-Object", &["foreach"], "逐个处理", &[]),
    cmdlet(
        "Sort-Object",
        &["sort"],
        "排序",
        &[
            PROPERTY,
            ("-Descending", "从大到小"),
            ("-Unique", "去掉重复的"),
        ],
    ),
    cmdlet(
        "Measure-Object",
        &["measure"],
        "统计数量或求和",
        &[("-Line", "行数"), ("-Sum", "求和"), ("-Average", "平均值")],
    ),
    cmdlet(
        "Group-Object",
        &["group"],
        "分组",
        &[PROPERTY, ("-NoElement", "只要数量")],
    ),
    cmdlet(
        "Compare-Object",
        &["diff", "compare"],
        "比较两组内容的差异",
        &[],
    ),
    cmdlet(
        "Tee-Object",
        &["tee"],
        "输出的同时保存到文件",
        &[("-FilePath", "文件"), ("-Append", "追加到末尾")],
    ),
    cmdlet(
        "Format-Table",
        &["ft"],
        "以表格显示",
        &[
            PROPERTY,
            ("-AutoSize", "按内容调整列宽"),
            ("-Wrap", "过长时换行"),
        ],
    ),
    cmdlet("Format-List", &["fl"], "逐项显示", &[PROPERTY]),
    cmdlet(
        "Out-File",
        &[],
        "输出到文件",
        &[("-FilePath", "文件"), ("-Append", "追加到末尾"), ENCODING],
    ),
    cmdlet("Write-Output", &["echo", "write"], "输出内容", &[]),
    Cmdlet {
        takes: GeneratorKind::Processes,
        ..cmdlet(
            "Get-Process",
            &["ps", "gps"],
            "查看进程",
            &[NAME, ("-Id", "按进程号")],
        )
    },
    Cmdlet {
        takes: GeneratorKind::Processes,
        ..cmdlet(
            "Stop-Process",
            &["kill", "spps"],
            "结束进程",
            &[("-Id", "按进程号"), NAME, FORCE],
        )
    },
    cmdlet(
        "Start-Process",
        &["start", "saps"],
        "启动程序",
        &[
            ("-ArgumentList", "传给程序的参数"),
            ("-Verb", "RunAs 表示以管理员身份"),
            ("-Wait", "等它结束"),
            ("-NoNewWindow", "不打开新窗口"),
        ],
    ),
    cmdlet("Get-Service", &["gsv"], "查看服务", &[NAME]),
    cmdlet("Start-Service", &["sasv"], "启动服务", &[NAME]),
    cmdlet("Stop-Service", &["spsv"], "停止服务", &[NAME, FORCE]),
    cmdlet("Restart-Service", &[], "重启服务", &[NAME, FORCE]),
    cmdlet(
        "Test-NetConnection",
        &["tnc"],
        "测试网络是否连通",
        &[
            ("-ComputerName", "目标主机"),
            ("-Port", "目标端口"),
            ("-TraceRoute", "显示经过的节点"),
        ],
    ),
    cmdlet(
        "Get-NetTCPConnection",
        &[],
        "查看 TCP 连接",
        &[
            ("-LocalPort", "本机端口"),
            ("-RemotePort", "对方端口"),
            ("-State", "连接状态，例如 Listen"),
        ],
    ),
    cmdlet("Get-NetIPAddress", &[], "查看 IP 地址", &[]),
    cmdlet("Resolve-DnsName", &[], "查询域名", &[]),
    cmdlet("Invoke-WebRequest", &["iwr"], "发起网络请求", WEB),
    cmdlet("Invoke-RestMethod", &["irm"], "调用接口并解析结果", WEB),
    cmdlet("Invoke-Expression", &["iex"], "执行一段文本里的命令", &[]),
    cmdlet(
        "Get-Help",
        &["man", "help"],
        "查看帮助",
        &[
            ("-Examples", "只看示例"),
            ("-Full", "全部内容"),
            ("-Online", "在浏览器里打开"),
        ],
    ),
    cmdlet(
        "Get-Command",
        &["gcm"],
        "查找命令",
        &[NAME, ("-Module", "所属模块")],
    ),
    cmdlet("Get-Member", &["gm"], "查看对象的属性和方法", &[]),
    cmdlet("Get-History", &["history", "h", "ghy"], "查看历史命令", &[]),
    cmdlet("Clear-Host", &["clear", "cls"], "清屏", &[]),
    cmdlet("Get-Date", &[], "显示日期和时间", &[("-Format", "格式")]),
    cmdlet(
        "Start-Sleep",
        &["sleep"],
        "等待一段时间",
        &[("-Seconds", "秒"), ("-Milliseconds", "毫秒")],
    ),
    cmdlet("Get-ComputerInfo", &[], "查看系统信息", &[]),
    cmdlet(
        "Get-WinEvent",
        &[],
        "查看系统日志",
        &[("-LogName", "日志名称"), ("-MaxEvents", "最多几条")],
    ),
    cmdlet("Get-Volume", &[], "查看磁盘空间", &[]),
    cmdlet("Get-Clipboard", &["gcb"], "读取剪贴板", &[]),
    cmdlet("Set-Clipboard", &["scb"], "写入剪贴板", &[]),
    cmdlet(
        "Install-Module",
        &[],
        "安装模块",
        &[NAME, ("-Scope", "范围，例如 CurrentUser")],
    ),
    cmdlet(
        "Set-ExecutionPolicy",
        &[],
        "设置脚本执行策略",
        &[("-Scope", "范围，例如 CurrentUser")],
    ),
    cmdlet("Restart-Computer", &[], "重启电脑", &[FORCE]),
    cmdlet("Stop-Computer", &[], "关机", &[FORCE]),
];

/// More names that mean something at the start of a command.
const OTHERS: &[&str] = &[
    // Words of the language.
    "begin", "break", "catch", "class", "continue", "data", "do", "else", "elseif", "end", "enum",
    "exit", "filter", "finally", "for", "function", "if", "param", "process", "return", "switch",
    "throw", "trap", "try", "until", "using", "while",
    // Short names of what is rarely typed.
    "asnp", "clc", "clhy", "cli", "clp", "clv", "cnsn", "curl", "cvpa", "dbp", "dnsn", "ebp",
    "epal", "epcsv", "etsn", "exsn", "fc", "fhx", "fw", "gal", "gbp", "gcs", "gdr", "gi", "gin",
    "gjb", "gmo", "gp", "gpv", "gsn", "gtz", "gu", "gv", "gwmi", "icm", "ihy", "ipal", "ipcsv",
    "ipmo", "more", "mount", "nal", "ndr", "nmo", "nsn", "nv", "ogv", "oh", "oss", "prompt", "r",
    "rbp", "rcjb", "rdr", "rjb", "rmo", "rnp", "rp", "rsn", "rujb", "rv", "rvpa", "sajb", "sal",
    "set", "shcm", "si", "sp", "spjb", "stz", "sv", "wget", "wjb",
];

/// What a command begins with by agreement, as in `Get-Date`.
const VERBS: &str = " add approve assert backup block build checkpoint clear close compare complete \
    compress confirm connect convert convertfrom convertto copy debug deny deploy disable disconnect \
    dismount edit enable enter exit expand export find foreach format get grant group hide import \
    initialize install invoke join limit lock measure merge mount move new open optimize out ping pop \
    protect publish push read receive redo register remove rename repair request reset resize resolve \
    restart restore resume revoke save search select send set show skip sort split start step stop \
    submit suspend switch sync tee test trace unblock undo uninstall unlock unprotect unpublish \
    unregister update use wait watch where write ";

/// Whether PowerShell itself brings `word` along as a command, or a module may do so.
pub fn is_known(word: &str) -> bool {
    let is = |name: &&str| name.eq_ignore_ascii_case(word);
    let is_cmdlet = || {
        word.split_once('-').is_some_and(|(verb, noun)| {
            !noun.is_empty() && VERBS.contains(&format!(" {} ", verb.to_ascii_lowercase()))
        })
    };
    is_cmdlet()
        || OTHERS.iter().any(&is)
        || CMDLETS
            .iter()
            .any(|cmdlet| is(&cmdlet.name) || cmdlet.aliases.iter().any(&is))
}

/// The commands by their names in small letters, the short ones included.
pub fn specs() -> HashMap<String, CommandSpec> {
    let mut specs = HashMap::new();
    for cmdlet in CMDLETS {
        let options = cmdlet.options.iter().map(|(name, about)| OptionSpec {
            names: vec![name.to_string()],
            description: about.to_string(),
            generator: None,
        });
        let options: Vec<OptionSpec> = options.collect();
        for name in std::iter::once(&cmdlet.name).chain(cmdlet.aliases) {
            let spec = CommandSpec {
                name: name.to_string(),
                description: cmdlet.about.to_string(),
                subcommands: Vec::new(),
                options: options.clone(),
                arg_generator: Some(cmdlet.takes.clone()),
            };
            let before = specs.insert(name.to_ascii_lowercase(), spec);
            debug_assert!(before.is_none(), "{name} is there twice");
        }
    }
    specs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_of_powershell_are_known_in_any_spelling() {
        for word in [
            "ls",
            "Dir",
            "Get-ChildItem",
            "get-childitem",
            "Get-Something",
            "ConvertTo-Json",
            "foreach",
            "ForEach-Object",
            "Function",
            "iex",
        ] {
            assert!(is_known(word), "{word}");
        }
        for word in ["", "lss", "grep", "apt-get", "docker-compose", "Get-", "-"] {
            assert!(!is_known(word), "{word}");
        }
    }

    #[test]
    fn short_names_have_the_options_of_what_they_stand_for() {
        let specs = specs();
        let options = |name: &str| -> Vec<&str> {
            let options = &specs[name].options;
            options.iter().map(|o| o.names[0].as_str()).collect()
        };
        assert_eq!(options("rm"), ["-Recurse", "-Force", "-WhatIf"]);
        assert_eq!(options("rm"), options("remove-item"));
        assert_eq!(specs["get-childitem"].name, "Get-ChildItem");
        let takes = specs["cd"].arg_generator.clone();
        assert_eq!(takes, Some(GeneratorKind::Directories));
    }
}
