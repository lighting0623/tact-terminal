/// Lightweight on-demand probe for running Docker containers and Kubernetes pods
/// on either a local macOS shell or a connected SSH host (zero background polling!).

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DockerContainerInfo {
    pub id: String,
    pub name: String,
    pub image: String,
    pub status: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct K8sPodInfo {
    pub namespace: String,
    pub name: String,
    pub ready: String,
    pub status: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ContainerSnapshot {
    pub docker: Vec<DockerContainerInfo>,
    pub k8s: Vec<K8sPodInfo>,
    pub docker_available: bool,
    pub k8s_available: bool,
}

/// Single-roundtrip POSIX shell command that probes both `docker ps` and `kubectl get pods`
/// safely with fast timeouts and clean section delimiters.
pub const CONTAINER_PROBE_CMD: &str = r#"printf '__DOCKER__\n'; if command -v docker >/dev/null 2>&1; then printf 'OK\n'; docker ps --format '{{.ID}}	{{.Names}}	{{.Image}}	{{.Status}}' 2>/dev/null | head -n 40; else printf 'NO\n'; fi; printf '__K8S__\n'; if command -v kubectl >/dev/null 2>&1; then printf 'OK\n'; kubectl get pods -A --no-headers --request-timeout=3s 2>/dev/null | head -n 50; else printf 'NO\n'; fi"#;

pub fn parse_container_probe_output(raw: &str) -> ContainerSnapshot {
    let mut snap = ContainerSnapshot::default();
    let mut section = "";
    let mut first_line_in_section = false;

    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed == "__DOCKER__" {
            section = "docker";
            first_line_in_section = true;
            continue;
        }
        if trimmed == "__K8S__" {
            section = "k8s";
            first_line_in_section = true;
            continue;
        }
        if trimmed.is_empty() {
            continue;
        }
        if first_line_in_section {
            first_line_in_section = false;
            if section == "docker" {
                snap.docker_available = trimmed == "OK";
                continue;
            }
            if section == "k8s" {
                snap.k8s_available = trimmed == "OK";
                continue;
            }
        }
        match section {
            "docker" if snap.docker_available => {
                let parts: Vec<&str> = line.split('\t').collect();
                if parts.len() >= 4 {
                    snap.docker.push(DockerContainerInfo {
                        id: parts[0].trim().to_string(),
                        name: parts[1].trim().to_string(),
                        image: parts[2].trim().to_string(),
                        status: parts[3].trim().to_string(),
                    });
                }
            }
            "k8s" if snap.k8s_available => {
                let cols: Vec<&str> = trimmed.split_whitespace().collect();
                if cols.len() >= 4 {
                    snap.k8s.push(K8sPodInfo {
                        namespace: cols[0].to_string(),
                        name: cols[1].to_string(),
                        ready: cols[2].to_string(),
                        status: cols[3].to_string(),
                    });
                }
            }
            _ => {}
        }
    }
    snap
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_docker_containers_and_k8s_pods() {
        let sample = "\
__DOCKER__
OK
a1b2c3d4e5f6\tnginx-gw\tnginx:1.27-alpine\tUp 3 days
f6e5d4c3b2a1\tredis-cache\tredis:7\tUp 12 hours
__K8S__
OK
prod-app   api-server-6d8f9b-x92kl   1/1   Running   0   4d
kube-system   coredns-78fcd69978-9k2m1   1/1   Running   0   18d
";
        let snap = parse_container_probe_output(sample);
        assert!(snap.docker_available);
        assert!(snap.k8s_available);
        assert_eq!(snap.docker.len(), 2);
        assert_eq!(snap.docker[0].name, "nginx-gw");
        assert_eq!(snap.k8s.len(), 2);
        assert_eq!(snap.k8s[0].namespace, "prod-app");
        assert_eq!(snap.k8s[0].name, "api-server-6d8f9b-x92kl");
    }
}
