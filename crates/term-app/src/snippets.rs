use std::collections::HashMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// A reusable Warp-style Ops Workflow / Command Snippet supporting `{{var}}` or `{{var:default}}` placeholders.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandSnippet {
    pub id: String,
    pub name: String,
    pub category: String,
    pub command: String,
    pub description: String,
    #[serde(default)]
    pub tags: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SnippetParam {
    pub name: String,
    pub default_value: String,
}

impl CommandSnippet {
    /// Extract ordered unique `{{name}}` / `{{name:default}}` placeholders from the command template.
    pub fn placeholders(&self) -> Vec<SnippetParam> {
        extract_placeholders(&self.command)
    }

    /// Render the command by substituting parameter values (falling back to defaults).
    pub fn render(&self, values: &HashMap<String, String>) -> String {
        render_template(&self.command, values)
    }
}

pub fn extract_placeholders(template: &str) -> Vec<SnippetParam> {
    let mut out = Vec::new();
    let mut rest = template;
    while let Some(start) = rest.find("{{") {
        let after = &rest[start + 2..];
        let Some(end) = after.find("}}") else {
            break;
        };
        let token = after[..end].trim();
        let (name, def) = if let Some((k, v)) = token.split_once(':') {
            (k.trim().to_string(), v.trim().to_string())
        } else {
            (token.to_string(), String::new())
        };
        if !name.is_empty() && !out.iter().any(|p: &SnippetParam| p.name == name) {
            out.push(SnippetParam {
                name,
                default_value: def,
            });
        }
        rest = &after[end + 2..];
    }
    out
}

pub fn render_template(template: &str, values: &HashMap<String, String>) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let Some(end) = after.find("}}") else {
            out.push_str("{{");
            rest = after;
            break;
        };
        let token = after[..end].trim();
        let (name, def) = if let Some((k, v)) = token.split_once(':') {
            (k.trim(), v.trim())
        } else {
            (token, "")
        };
        let val = values
            .get(name)
            .map(String::as_str)
            .filter(|v| !v.is_empty())
            .unwrap_or(def);
        out.push_str(val);
        rest = &after[end + 2..];
    }
    out.push_str(rest);
    out
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct SnippetsFile {
    #[serde(default)]
    snippets: Vec<CommandSnippet>,
}

/// Persistent store for Ops Command Snippets (`~/.config/my-terminal/snippets.json`).
pub struct SnippetStore {
    path: PathBuf,
    snippets: Vec<CommandSnippet>,
}

impl SnippetStore {
    pub fn load_default() -> Self {
        let path = dirs::config_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("my-terminal")
            .join("snippets.json");
        let file = term_core::load_config(&path, "命令模板", |s| {
            serde_json::from_str::<SnippetsFile>(s).ok()
        });
        let loaded = file
            .map(|f| f.snippets)
            .filter(|v| !v.is_empty())
            .unwrap_or_else(default_snippets);
        Self {
            path,
            snippets: loaded,
        }
    }

    pub fn all(&self) -> &[CommandSnippet] {
        &self.snippets
    }

    pub fn search(&self, query: &str) -> Vec<CommandSnippet> {
        let q = query.trim().to_lowercase();
        if q.is_empty() {
            return self.snippets.clone();
        }
        self.snippets
            .iter()
            .filter(|s| {
                s.name.to_lowercase().contains(&q)
                    || s.category.to_lowercase().contains(&q)
                    || s.command.to_lowercase().contains(&q)
                    || s.description.to_lowercase().contains(&q)
                    || s.tags.iter().any(|t| t.to_lowercase().contains(&q))
            })
            .cloned()
            .collect()
    }

    pub fn add_or_update(&mut self, mut snippet: CommandSnippet) {
        if snippet.id.trim().is_empty() {
            snippet.id = Uuid::new_v4().to_string();
        }
        if let Some(ex) = self.snippets.iter_mut().find(|s| s.id == snippet.id) {
            *ex = snippet;
        } else {
            self.snippets.insert(0, snippet);
        }
        self.save();
    }

    pub fn delete(&mut self, id: &str) {
        self.snippets.retain(|s| s.id != id);
        self.save();
    }

    pub fn save(&self) {
        if let Ok(json) = serde_json::to_string_pretty(&SnippetsFile {
            snippets: self.snippets.clone(),
        }) {
            let _ = term_core::save_config(&self.path, &json, false);
        }
    }
}

pub fn default_snippets() -> Vec<CommandSnippet> {
    vec![
        CommandSnippet {
            id: "snip-docker-logs".into(),
            name: "Docker 容器日志".into(),
            category: "Docker".into(),
            command: "docker logs --tail {{行数:200}} -f {{容器名}}".into(),
            description: String::new(),
            tags: vec!["docker".into(), "logs".into()],
        },
        CommandSnippet {
            id: "snip-docker-stats".into(),
            name: "容器的 CPU 和内存".into(),
            category: "Docker".into(),
            command: "docker stats --no-stream --format 'table {{.Name}}\t{{.CPUPerc}}\t{{.MemUsage}}\t{{.NetIO}}'".into(),
            description: String::new(),
            tags: vec!["docker".into(), "cpu".into()],
        },
        CommandSnippet {
            id: "snip-port-listen".into(),
            name: "哪个进程占了端口".into(),
            category: "网络".into(),
            command: "ss -tulpn | grep ':{{端口:8080}}'".into(),
            description: String::new(),
            tags: vec!["port".into(), "ss".into(), "network".into()],
        },
        CommandSnippet {
            id: "snip-big-files".into(),
            name: "最大的 20 个文件夹".into(),
            category: "磁盘".into(),
            command: "du -xhd 2 {{目录:/var}} 2>/dev/null | sort -hr | head -n 20".into(),
            description: String::new(),
            tags: vec!["disk".into(), "du".into()],
        },
        CommandSnippet {
            id: "snip-journalctl".into(),
            name: "systemd 服务日志".into(),
            category: "服务".into(),
            command: "journalctl -u {{服务名:nginx}} -n {{行数:100}} --no-pager".into(),
            description: String::new(),
            tags: vec!["systemd".into(), "logs".into()],
        },
        CommandSnippet {
            id: "snip-nginx-reload".into(),
            name: "检查并重载 Nginx 配置".into(),
            category: "Nginx".into(),
            command: "sudo nginx -t && sudo systemctl reload nginx".into(),
            description: String::new(),
            tags: vec!["nginx".into()],
        },
        CommandSnippet {
            id: "snip-gpu-watch".into(),
            name: "显卡使用情况".into(),
            category: "GPU".into(),
            command: "nvidia-smi --query-gpu=index,name,utilization.gpu,memory.used,memory.total,temperature.gpu --format=csv".into(),
            description: String::new(),
            tags: vec!["gpu".into(), "nvidia".into()],
        },
        CommandSnippet {
            id: "snip-k8s-pods".into(),
            name: "不正常的 Pod".into(),
            category: "Kubernetes".into(),
            command: "kubectl get pods -n {{命名空间:default}} --field-selector=status.phase!=Running".into(),
            description: String::new(),
            tags: vec!["k8s".into(), "kubectl".into()],
        },
        CommandSnippet {
            id: "snip-k8s-logs".into(),
            name: "Pod 日志".into(),
            category: "Kubernetes".into(),
            command: "kubectl logs -n {{命名空间:default}} --tail={{行数:200}} -f {{Pod名称}}".into(),
            description: String::new(),
            tags: vec!["k8s".into(), "logs".into()],
        },
        CommandSnippet {
            id: "snip-tcp-states".into(),
            name: "TCP 连接状态统计".into(),
            category: "网络".into(),
            command: "ss -ant | awk 'NR>1{s[$1]++} END{for(k in s) print k, s[k]}' | sort -k2 -nr".into(),
            description: String::new(),
            tags: vec!["tcp".into(), "network".into()],
        },
        CommandSnippet {
            id: "snip-top-mem".into(),
            name: "占内存最多的进程".into(),
            category: "进程".into(),
            command: "ps aux --sort=-%mem | head -n 16".into(),
            description: String::new(),
            tags: vec!["memory".into(), "ps".into()],
        },
        CommandSnippet {
            id: "snip-tar-gz".into(),
            name: "打包成 .tar.gz".into(),
            category: "文件".into(),
            command: "tar -czvf {{归档名:backup.tar.gz}} {{目标目录}}".into(),
            description: String::new(),
            tags: vec!["tar".into(), "backup".into()],
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_and_renders_snippet_placeholders() {
        let tmpl = "docker logs --tail {{行数:200}} -f {{容器名}}";
        let params = extract_placeholders(tmpl);
        assert_eq!(params.len(), 2);
        assert_eq!(params[0].name, "行数");
        assert_eq!(params[0].default_value, "200");
        assert_eq!(params[1].name, "容器名");

        let mut vals = HashMap::new();
        vals.insert("容器名".into(), "api-prod".into());
        assert_eq!(
            render_template(tmpl, &vals),
            "docker logs --tail 200 -f api-prod"
        );
    }
}
