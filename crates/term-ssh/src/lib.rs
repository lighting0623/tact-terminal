pub mod agent;
pub mod client;
pub mod fleet;
pub mod keys;
pub mod login;
pub mod profile;
pub mod rdp;
pub mod sftp;
pub mod telemetry;
pub mod totp;
pub mod tunnel;
pub mod vault;

pub use agent::{
    AgentKeyInfo, AgentSnapshot, KnownAgentSocket, agent_add_key_path, agent_remove_all,
    agent_remove_key_openssh, detect_known_agent_sockets, inspect_agent, resolve_agent_socket,
};
pub use client::{ExecOutput, SshConnectOptions, SshConnection, test_host_connection};
pub use fleet::{
    FleetHostResult, FleetHostStatus, FleetLimits, compute_output_fingerprint, group_fleet_outputs,
    run_fleet_command,
};
pub use keys::{
    ManagedSshKey, SshKeyAlgorithm, delete_ssh_key, deploy_public_key_to_host, generate_ssh_key,
    import_ssh_key_from_file, import_ssh_key_from_pem, inspect_private_key_file, scan_ssh_keys,
    scan_ssh_keys_in_dir, ssh_keys_dir,
};
pub use login::{LoginAsker, LoginChoice, LoginError, LoginPrompt, LoginQuestion};
pub use profile::{
    BastionMode, ForwardKind, HostProtocol, ImportSummary, PortForwardRule, SSH_CONFIG_GROUP,
    SshAuthMethod, SshHostGroup, SshHostProfile, SshHostStore, expand_tilde_path, expand_tilde_str,
    group_matches_tree, load_secret, normalize_group_path, parse_ssh_config, store_secret,
};
pub use rdp::{ActiveRdpSession, MacRdpClient, RdpSettings, generate_rdp_file, parse_rdp_file};
pub use sftp::{
    RemoteEntry, SftpClient, TransferDirection, TransferStatus, TransferSummary, TransferTask,
    UnfinishedUpload, UploadPlan, describe, format_human_size, format_octal_mode,
    format_permissions, is_likely_text_bytes, join_remote_path, parse_octal_mode,
    remote_parent_dir,
};
pub use telemetry::{
    CpuDeltaState, DiskMountInfo, GpuMetrics, RemoteMetrics, TELEMETRY_DETAIL_PROBE_CMD,
    TELEMETRY_PROBE_CMD, TopProcInfo, format_io_rate_bps, format_rate_bps, format_storage_gb,
    parse_telemetry_output,
};
pub use totp::{
    delete_totp_secret, generate_totp_at, generate_totp_now, load_totp_secret, store_totp_secret,
};
pub use tunnel::{
    DaemonConnState, DaemonTunnelSnapshot, PersistentTunnelDaemon, RemoteForwardRegistry,
    TunnelManager, TunnelStatus, daemon_backoff_secs,
};
pub use vault::{
    EncryptedImportSummary, VaultStatus, delete_key_passphrase, is_encrypted_backup_str,
    load_key_passphrase, store_key_passphrase, vault_counts, vault_lock, vault_path,
    vault_set_master_password, vault_status, vault_unlock,
};

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn a_slip_in_the_host_list_does_not_cost_the_hosts() {
        let dir = std::env::temp_dir().join(format!("mt-hosts-{}", uuid::Uuid::new_v4()));
        let path = dir.join("ssh_hosts.toml");
        let mut store = SshHostStore::load(path.clone(), None);
        for i in 0..30 {
            let host = SshHostProfile::new(format!("server-{i}"), format!("10.9.0.{i}"), "ops");
            store.upsert(host).expect("save");
        }
        // One quote is missing.
        let text = std::fs::read_to_string(&path).expect("read");
        let slip = text.replacen("host = \"10.9.0.1\"", "host = \"10.9.0.1", 1);
        assert_ne!(slip, text);
        std::fs::write(&path, &slip).expect("write");

        let mut store = SshHostStore::load(path.clone(), None);
        assert_eq!(store.saved_hosts().len(), 30);
        let new = SshHostProfile::new("new", "10.9.0.99", "ops");
        store.upsert(new).expect("save");
        assert_eq!(SshHostStore::load(path, None).saved_hosts().len(), 31);
        // What was edited is still there to be corrected.
        let kept = std::fs::read_dir(&dir)
            .expect("dir")
            .map(|f| f.expect("file").path())
            .find(|p| p.to_string_lossy().contains(".broken-"))
            .expect("the damaged file");
        assert_eq!(std::fs::read_to_string(kept).expect("read"), slip);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_openssh_config_hosts_and_skips_wildcards() {
        let cfg = r#"
Host *
    ServerAliveInterval 60

Host prod-api
    HostName 10.20.30.40
    User deploy
    Port 2222
    IdentityFile ~/.ssh/id_ed25519
    ProxyJump bastion

Host bastion
    HostName 192.168.1.10
    User ops
"#;
        let parsed = parse_ssh_config(cfg);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].name, "prod-api");
        assert_eq!(parsed[0].host, "10.20.30.40");
        assert_eq!(parsed[0].user, "deploy");
        assert_eq!(parsed[0].port, 2222);
        assert_eq!(parsed[0].proxy_jump.as_deref(), Some("bastion"));
        assert_eq!(parsed[0].bastion_mode, BastionMode::ProxyJumpChain);
        assert_eq!(parsed[1].name, "bastion");
    }

    #[test]
    fn host_store_crud_groups_and_search() {
        let dir = std::env::temp_dir().join(format!("term_ssh_test_{}", uuid::Uuid::new_v4()));
        let tmp = dir.join("ssh_hosts.toml");
        let mut store = SshHostStore::load(tmp.clone(), None);
        assert!(store.groups().iter().any(|g| g.is_production));

        let mut p = SshHostProfile::new("gpu-node", "10.0.0.8", "ubuntu");
        p.group = "生产环境".into();
        p.tags = vec!["ml".into(), "a100".into()];
        let id = p.id.clone();
        store.upsert(p.clone()).expect("upsert");
        assert!(store.is_host_production(&p));

        let found = store.search("a100");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].host, "10.0.0.8");

        let reloaded = SshHostStore::load(tmp.clone(), None);
        assert_eq!(reloaded.saved_hosts().len(), 1);
        assert!(reloaded.is_host_production(&reloaded.saved_hosts()[0]));

        let only = HashSet::from([id]);
        assert_eq!(store.remove(&only, &HashSet::new()).expect("delete"), 1);
        assert_eq!(store.remove(&only, &HashSet::new()).expect("again"), 0);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn openssh_hosts_get_a_flat_virtual_tree_group_that_is_never_stored() {
        let id = uuid::Uuid::new_v4();
        let toml = std::env::temp_dir().join(format!("term_ssh_tree_{id}.toml"));
        let cfg = std::env::temp_dir().join(format!("term_ssh_tree_{id}.config"));
        std::fs::write(&cfg, "Host runner\n  HostName 10.0.7.5\n  User ci\n").expect("write cfg");

        let store = SshHostStore::load(toml.clone(), Some(cfg.clone()));
        assert!(!store.groups().iter().any(|g| g.name == SSH_CONFIG_GROUP));

        let tree = store.tree_groups();
        let virt = tree.last().expect("virtual group");
        assert_eq!(virt.name, SSH_CONFIG_GROUP);
        assert_eq!(virt.depth(), 0);
        assert_eq!(virt.leaf_name(), SSH_CONFIG_GROUP);
        assert!(
            store
                .all_hosts()
                .iter()
                .any(|h| group_matches_tree(&h.group, &virt.name))
        );

        let without_cfg = SshHostStore::load(toml, None);
        assert_eq!(without_cfg.tree_groups().len(), without_cfg.groups().len());
        let _ = std::fs::remove_file(cfg);
    }

    #[test]
    fn nested_subgroups_inherit_production_and_sort_hierarchically() {
        let dir = std::env::temp_dir().join(format!("term_ssh_subgrp_{}", uuid::Uuid::new_v4()));
        let tmp = dir.join("ssh_hosts.toml");
        let mut store = SshHostStore::load(tmp.clone(), None);
        store
            .upsert_group(SshHostGroup::new(
                "生产环境/华东区/GPU集群",
                "#dc322f",
                false,
            ))
            .expect("upsert nested subgroup");

        // Intermediate ancestor `生产环境/华东区` is auto-created and ordered right under `生产环境`
        let names: Vec<&str> = store.groups().iter().map(|g| g.name.as_str()).collect();
        let prod_idx = names.iter().position(|&n| n == "生产环境").unwrap();
        let east_idx = names.iter().position(|&n| n == "生产环境/华东区").unwrap();
        let gpu_idx = names
            .iter()
            .position(|&n| n == "生产环境/华东区/GPU集群")
            .unwrap();
        assert!(prod_idx < east_idx && east_idx < gpu_idx);

        let mut h = SshHostProfile::new("a100-01", "10.0.1.9", "root");
        h.group = "生产环境/华东区/GPU集群".into();
        store.upsert(h.clone()).expect("upsert host");
        // Inherits production guard from ancestor `生产环境`
        assert!(store.is_host_production(&h));
        // Querying parent group includes hosts in descendant subgroups
        assert_eq!(store.hosts_in_group("生产环境").len(), 1);
        assert_eq!(store.hosts_in_group("生产环境/华东区").len(), 1);

        // Deleting subgroup reassigns hosts cleanly to its parent (`生产环境/华东区`)
        let group = HashSet::from(["生产环境/华东区/GPU集群".to_string()]);
        let removed = store.remove(&HashSet::new(), &group);
        assert_eq!(removed.expect("delete subgroup"), 0);
        assert!(store.group_by_name("生产环境/华东区/GPU集群").is_none());
        assert_eq!(store.saved_hosts()[0].group, "生产环境/华东区");

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn hosts_and_groups_go_in_one_step() {
        let dir = std::env::temp_dir().join(format!("term_ssh_remove_{}", uuid::Uuid::new_v4()));
        let path = dir.join("ssh_hosts.toml");
        let mut store = SshHostStore::load(path.clone(), None);
        let mut ids = Vec::new();
        for (name, group) in [
            ("a", "机房/一柜/上层"),
            ("b", "机房/一柜"),
            ("c", "机房"),
            ("d", "机房二"),
            ("e", "默认分组"),
        ] {
            let mut host = SshHostProfile::new(name, "10.0.0.1", "root");
            host.group = group.into();
            store_secret(&host.id, name).expect("password");
            ids.push(host.id.clone());
            store.upsert(host).expect("save");
        }
        let set =
            |names: &[&str]| -> HashSet<String> { names.iter().map(|n| n.to_string()).collect() };
        let left = |store: &SshHostStore| -> Vec<(String, String)> {
            let hosts = store.saved_hosts().iter();
            hosts.map(|h| (h.name.clone(), h.group.clone())).collect()
        };

        // One host and the group above it: the other one in there goes up as far as it has to.
        let removed = store.remove(&set(&[&ids[1]]), &set(&["机房/一柜", "默认分组"]));
        assert_eq!(removed.expect("remove"), 1);
        let expected = [
            ("a", "机房"),
            ("c", "机房"),
            ("d", "机房二"),
            ("e", "默认分组"),
        ];
        let expected = expected.map(|(name, group)| (name.to_string(), group.to_string()));
        assert_eq!(left(&store), expected);
        assert_eq!(left(&SshHostStore::load(path.clone(), None)), expected);
        assert!(store.group_by_name("机房/一柜/上层").is_none());
        // The group for the rest has to stay, and one with a similar name has nothing to do with it.
        assert!(store.group_by_name("默认分组").is_some());

        // A group with everything in it.
        let removed = store.remove(&set(&[&ids[0], &ids[2]]), &set(&["机房"]));
        assert_eq!(removed.expect("remove"), 2);
        assert_eq!(left(&store), expected[2..]);
        assert!(store.group_by_name("机房").is_none() && store.group_by_name("机房二").is_some());

        let saved = |id: &String| load_secret(id).is_some();
        assert_eq!(
            ids.iter().map(saved).collect::<Vec<_>>(),
            [false, false, false, true, true]
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn jumpserver_logs_in_to_the_asset_directly() {
        let mut p = SshHostProfile::new("jms-prod-db", "jms.company.com", "alice");
        p.port = 2222;
        p.bastion_mode = BastionMode::JumpServerDirect;
        p.jumpserver_user = Some("alice".into());
        p.jumpserver_system_user = Some("root".into());
        p.target_asset = Some("10.10.2.55".into());
        assert_eq!(p.effective_ssh_user(), "alice@root@10.10.2.55");
        assert!(p.display_address().contains("10.10.2.55"));

        // How JumpServer takes the name apart (KoKo, `ParseDirectUserFormat`).
        let read = |name: &str| -> Option<Vec<String>> {
            let split = |by: char| name.split(by).map(str::to_string).collect::<Vec<_>>();
            [split('@'), split('#')]
                .into_iter()
                .find(|parts| (3..=4).contains(&parts.len()))
        };
        for user in ["alice", "alice@company.com", "alice.w@mail.company.com"] {
            p.jumpserver_user = Some(user.into());
            let parts = read(&p.effective_ssh_user());
            let expected = [user, "root", "10.10.2.55"].map(str::to_string);
            assert_eq!(parts.as_deref(), Some(&expected[..]), "{user}");
        }

        // Without the account it could only be taken for the name of somebody else.
        p.jumpserver_system_user = Some("  ".into());
        assert_eq!(p.effective_ssh_user(), "alice.w@mail.company.com");
    }

    #[test]
    fn hosts_saved_with_a_login_script_can_still_be_read() {
        let dir = std::env::temp_dir().join(format!("term_ssh_script_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("dir");
        let tmp = dir.join("ssh_hosts.toml");
        std::fs::write(
            &tmp,
            r#"
[[hosts]]
id = "old"
name = "老堡垒机"
host = "10.0.0.2"
user = "ops"
bastion_mode = "bastion_expect"
target_asset = "10.0.8.1"

[[hosts.expect_steps]]
expect = "Opt>"
send = "{{asset}}"
append_enter = true
delay_ms = 150

[[hosts]]
id = "jms"
name = "jms"
host = "10.0.0.3"
user = "ops"
bastion_mode = "jump_server_direct"
"#,
        )
        .expect("write");
        let mut store = SshHostStore::load(tmp.clone(), None);
        let modes = |store: &SshHostStore| -> Vec<BastionMode> {
            store.saved_hosts().iter().map(|h| h.bastion_mode).collect()
        };
        let expected = vec![BastionMode::Direct, BastionMode::JumpServerDirect];
        assert_eq!(modes(&store), expected);

        // Nothing of the script is written back.
        let host = store.saved_hosts()[0].clone();
        store.upsert(host).expect("upsert");
        assert_eq!(modes(&SshHostStore::load(tmp.clone(), None)), expected);
        assert!(!std::fs::read_to_string(&tmp).unwrap().contains("expect"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn json_and_openssh_import_export_roundtrip() {
        let dir = std::env::temp_dir().join(format!("term_ssh_roundtrip_{}", uuid::Uuid::new_v4()));
        let mut store = SshHostStore::load(dir.join("from.toml"), None);
        let mut p1 = SshHostProfile::new("prod-db", "10.10.0.5", "postgres");
        p1.port = 2222;
        p1.group = "生产环境".into();
        p1.proxy_jump = Some("jump.example.com".into());
        store.upsert(p1).expect("upsert");

        let json = store.export_json().expect("export json");
        let ssh_cfg = store.export_ssh_config();
        assert!(ssh_cfg.contains("Host prod-db"));
        assert!(ssh_cfg.contains("Port 2222"));
        assert!(ssh_cfg.contains("ProxyJump jump.example.com"));

        let mut store2 = SshHostStore::load(dir.join("to.toml"), None);
        let sum = store2.import_from_str(&json).expect("import json");
        assert_eq!(sum.added, 1);
        assert_eq!(store2.saved_hosts()[0].name, "prod-db");
        assert_eq!(store2.saved_hosts()[0].port, 2222);
        assert_eq!(store2.saved_hosts()[0].group, "生产环境");

        let sum_dup = store2.import_from_str(&ssh_cfg).expect("import ssh config");
        assert_eq!(sum_dup.added, 0);
        assert_eq!(sum_dup.updated, 1);

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn sftp_path_and_permission_helpers() {
        assert_eq!(join_remote_path("/var/log", "nginx"), "/var/log/nginx");
        assert_eq!(join_remote_path("/", "etc"), "/etc");
        assert_eq!(
            remote_parent_dir("/var/log/nginx").as_deref(),
            Some("/var/log")
        );
        assert_eq!(remote_parent_dir("/var").as_deref(), Some("/"));
        assert_eq!(remote_parent_dir("/"), None);
        assert_eq!(format_human_size(1536), "1.5 KB");
    }
}
