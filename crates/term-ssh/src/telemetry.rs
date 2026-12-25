use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DiskMountInfo {
    pub mount: String,
    pub used_pct: u8,
    pub used_gb: f32,
    pub total_gb: f32,
    pub avail_gb: f32,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TopProcInfo {
    pub pid: u32,
    pub name: String,
    pub cpu_pct: f32,
    pub mem_pct: f32,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GpuMetrics {
    pub index: u16,
    pub name: String,
    pub power_w: f32,
    pub power_limit_w: f32,
    pub mem_used_mb: u64,
    pub mem_total_mb: u64,
    pub temp_c: u16,
    pub util_pct: u8,
}

impl GpuMetrics {
    pub fn mem_pct(&self) -> f32 {
        if self.mem_total_mb == 0 {
            0.0
        } else {
            ((self.mem_used_mb as f32 / self.mem_total_mb as f32) * 100.0).clamp(0.0, 100.0)
        }
    }

    pub fn mem_human(&self) -> String {
        if self.mem_total_mb >= 1024 {
            format!(
                "{:.1} G / {:.1} G",
                self.mem_used_mb as f64 / 1024.0,
                self.mem_total_mb as f64 / 1024.0
            )
        } else {
            format!("{} M / {} M", self.mem_used_mb, self.mem_total_mb)
        }
    }
}

/// Lightweight remote Linux/macOS host telemetry sampled over a multiplexed SSH exec channel.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RemoteMetrics {
    pub cpu_pct: f32,
    pub cpu_cores: u16,
    pub mem_used_mb: u64,
    pub mem_total_mb: u64,
    pub swap_used_mb: u64,
    pub swap_total_mb: u64,
    pub load_1m: f32,
    pub load_5m: f32,
    pub load_15m: f32,
    pub disk_used_pct: u8,
    pub disk_label: String,
    pub disk_used_gb: f32,
    pub disk_total_gb: f32,
    pub disk_read_bps: u64,
    pub disk_write_bps: u64,
    pub net_rx_bps: u64,
    pub net_tx_bps: u64,
    pub uptime_text: String,
    pub disks: Vec<DiskMountInfo>,
    pub top_procs: Vec<TopProcInfo>,
    pub gpus: Vec<GpuMetrics>,
}

impl RemoteMetrics {
    pub fn mem_pct(&self) -> f32 {
        if self.mem_total_mb == 0 {
            0.0
        } else {
            ((self.mem_used_mb as f32 / self.mem_total_mb as f32) * 100.0).clamp(0.0, 100.0)
        }
    }

    pub fn swap_pct(&self) -> f32 {
        if self.swap_total_mb == 0 {
            0.0
        } else {
            ((self.swap_used_mb as f32 / self.swap_total_mb as f32) * 100.0).clamp(0.0, 100.0)
        }
    }

    pub fn mem_human(&self) -> String {
        if self.mem_total_mb >= 1024 {
            format!(
                "{:.1}/{:.1}G",
                self.mem_used_mb as f64 / 1024.0,
                self.mem_total_mb as f64 / 1024.0
            )
        } else {
            format!("{}/{}M", self.mem_used_mb, self.mem_total_mb)
        }
    }

    pub fn swap_human(&self) -> String {
        if self.swap_total_mb >= 1024 {
            format!(
                "{:.1}/{:.1}G",
                self.swap_used_mb as f64 / 1024.0,
                self.swap_total_mb as f64 / 1024.0
            )
        } else {
            format!("{}/{}M", self.swap_used_mb, self.swap_total_mb)
        }
    }
}

pub fn format_rate_bps(bps: u64) -> String {
    if bps >= 1024 * 1024 * 1024 {
        format!("{:.1}G/s", bps as f64 / (1024.0 * 1024.0 * 1024.0))
    } else if bps >= 1024 * 1024 {
        format!("{:.1}M/s", bps as f64 / (1024.0 * 1024.0))
    } else if bps >= 1024 {
        format!("{:.0}K/s", bps as f64 / 1024.0)
    } else {
        format!("{bps}B/s")
    }
}

/// Clean tabular I/O rate formatter without `/s` suffix (e.g. `0.0 B`, `12.4 K`, `148.2 M`, `1.2 G`)
/// for headers already labeled `读/s` / `写/s`.
pub fn format_io_rate_bps(bps: u64) -> String {
    if bps >= 1024 * 1024 * 1024 {
        format!("{:.1} G", bps as f64 / (1024.0 * 1024.0 * 1024.0))
    } else if bps >= 1024 * 1024 {
        format!("{:.1} M", bps as f64 / (1024.0 * 1024.0))
    } else if bps >= 1024 {
        format!("{:.1} K", bps as f64 / 1024.0)
    } else {
        format!("{:.1} B", bps as f64)
    }
}

/// Compact storage capacity formatter matching `3.7 T`, `512 G`, `48.2 G`, `512 M`.
pub fn format_storage_gb(gb: f32) -> String {
    if gb >= 1024.0 {
        format!("{:.1} T", gb / 1024.0)
    } else if gb >= 100.0 {
        format!("{:.0} G", gb)
    } else if gb >= 1.0 {
        format!("{:.1} G", gb)
    } else {
        format!("{:.0} M", (gb * 1024.0).max(0.0))
    }
}

/// Previous `/proc/stat`, `/proc/net/dev`, and `/proc/diskstats` counters used to compute deltas.
#[derive(Clone, Copy, Debug, Default)]
pub struct CpuDeltaState {
    pub prev_total: u64,
    pub prev_idle: u64,
    pub prev_net_rx: u64,
    pub prev_net_tx: u64,
    pub prev_disk_read_sectors: u64,
    pub prev_disk_write_sectors: u64,
    pub prev_sample_ms: u64,
}

/// CPU, memory, load, uptime and traffic since boot, as far as there is a `/proc`.
macro_rules! basics {
    () => {
        r#"if [ -r /proc/stat ]; then awk '/^cpu /{print "CPU",$2+$3+$4+$5+$6+$7+$8,$5+$6} /^cpu[0-9]+ /{c++} END{if(c>0)print "CORES",c}' /proc/stat; awk '/^MemTotal:/{t=$2} /^MemAvailable:/{a=$2} /^MemFree:/{f=$2} /^SwapTotal:/{st=$2} /^SwapFree:/{sf=$2} END{if(a==0)a=f; print "MEM",int((t-a)/1024),int(t/1024); if(st>0)print "SWAP",int((st-sf)/1024),int(st/1024)}' /proc/meminfo; awk '{print "LOAD",$1,$2,$3}' /proc/loadavg; awk '{print "UP",int($1)}' /proc/uptime; awk -F'[: ]+' 'NR>2 && $1!="lo" && $1!=""{rx+=$2; tx+=$10} END{print "NET",rx+0,tx+0}' /proc/net/dev 2>/dev/null; else echo "LOAD $(sysctl -n vm.loadavg 2>/dev/null | tr -d '{}')"; fi; "#
    };
}

/// How full the disks are. `/` is always among them, whatever it lies on, and what is too small to
/// be of interest is not.
macro_rules! disks {
    () => {
        r#"df -Pk 2>/dev/null | awk 'NR>1 && ($6 == "/" || ($2 > 102400 && $1 ~ /^\/dev\// && $6 !~ /^\/(snap|boot\/efi|System|run|etc|private\/var\/run)\//)) {gsub(/%/,"",$5); printf "MNT %s %s %.1f %.1f %.1f\n",$5,$6,$3/1048576,$2/1048576,$4/1048576}' | head -n 10"#
    };
}

/// The figures that the small picture of the monitor shows. Takes a few milliseconds.
pub const TELEMETRY_PROBE_CMD: &str = concat!(basics!(), disks!());

/// Those and what is read from and written to the disks, the processes that take the most CPU and
/// the most memory (`PID CPU MEM CMD`), and NVIDIA GPUs.
pub const TELEMETRY_DETAIL_PROBE_CMD: &str = concat!(
    basics!(),
    r#"[ -r /proc/diskstats ] && awk '$3 ~ /^(sd[a-z]+|vd[a-z]+|xvd[a-z]+|hd[a-z]+|nvme[0-9]+n[0-9]+|mmcblk[0-9]+)$/{r+=$6; w+=$10} END{print "DIO",r+0,w+0}' /proc/diskstats 2>/dev/null; "#,
    disks!(),
    r#"; P=$(ps -eo pid,pcpu,pmem,args 2>/dev/null || ps -eo pid,pcpu,pmem,comm 2>/dev/null); for k in 2 3; do printf '%s\n' "$P" | LC_ALL=C sort -rn -k"$k,$k" | head -n 15; done | awk '$1 ~ /^[0-9]+$/ && !seen[$1]++ {pid=$1; c=$2; m=$3; $1=""; $2=""; $3=""; sub(/^ +/,""); printf "PROC %s %s %s %s\n",pid,c,m,substr($0,1,96)}'; "#,
    r#"command -v nvidia-smi >/dev/null 2>&1 && nvidia-smi --query-gpu=index,name,power.draw,power.limit,memory.used,memory.total,temperature.gpu,utilization.gpu --format=csv,noheader,nounits 2>/dev/null | awk -F', *' '{printf "GPU %s|%s|%s|%s|%s|%s|%s|%s\n",$1,$2,$3,$4,$5,$6,$7,$8}' || true"#
);

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Parse output produced by [`TELEMETRY_PROBE_CMD`] or [`TELEMETRY_DETAIL_PROBE_CMD`] into [`RemoteMetrics`].
pub fn parse_telemetry_output(
    output: &str,
    cpu_state: &mut CpuDeltaState,
) -> Option<RemoteMetrics> {
    parse_telemetry_output_at(output, cpu_state, now_epoch_ms())
}

pub fn parse_telemetry_output_at(
    output: &str,
    cpu_state: &mut CpuDeltaState,
    now_ms: u64,
) -> Option<RemoteMetrics> {
    let mut metrics = RemoteMetrics::default();
    let mut saw_any = false;
    let mut saw_rate_sample = false;
    let prev_ms = cpu_state.prev_sample_ms;
    let valid_dt = (prev_ms > 0 && now_ms > prev_ms)
        .then(|| now_ms - prev_ms)
        .filter(|&dt| dt >= 200);

    for raw in output.lines() {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        // `GPU index|name|power_w|power_limit_w|mem_used_mb|mem_total_mb|temp_c|util_pct`
        if let Some(rest) = trimmed.strip_prefix("GPU ") {
            let fields: Vec<&str> = rest.split('|').map(str::trim).collect();
            if fields.len() >= 8 {
                let parse_f = |s: &str| s.parse::<f32>().unwrap_or(0.0).max(0.0);
                let parse_u64 = |s: &str| {
                    s.parse::<u64>()
                        .ok()
                        .or_else(|| s.parse::<f64>().ok().map(|v| v.max(0.0).round() as u64))
                        .unwrap_or(0)
                };
                metrics.gpus.push(GpuMetrics {
                    index: fields[0]
                        .parse::<u16>()
                        .unwrap_or(metrics.gpus.len() as u16),
                    name: fields[1].to_string(),
                    power_w: parse_f(fields[2]),
                    power_limit_w: parse_f(fields[3]),
                    mem_used_mb: parse_u64(fields[4]),
                    mem_total_mb: parse_u64(fields[5]),
                    temp_c: parse_u64(fields[6]).min(200) as u16,
                    util_pct: parse_u64(fields[7]).min(100) as u8,
                });
                saw_any = true;
            }
            continue;
        }

        let parts: Vec<&str> = trimmed.split_whitespace().collect();
        if parts.is_empty() {
            continue;
        }
        match parts[0] {
            "CPU" if parts.len() >= 3 => {
                if let (Ok(total), Ok(idle)) = (parts[1].parse::<u64>(), parts[2].parse::<u64>()) {
                    if cpu_state.prev_total > 0 && total > cpu_state.prev_total {
                        let dt = total.saturating_sub(cpu_state.prev_total);
                        let di = idle.saturating_sub(cpu_state.prev_idle);
                        let busy = dt.saturating_sub(di);
                        metrics.cpu_pct = ((busy as f32 / dt as f32) * 100.0).clamp(0.0, 100.0);
                    }
                    cpu_state.prev_total = total;
                    cpu_state.prev_idle = idle;
                    saw_any = true;
                }
            }
            "CORES" if parts.len() >= 2 => {
                if let Ok(c) = parts[1].parse::<u16>() {
                    metrics.cpu_cores = c;
                }
            }
            "MEM" if parts.len() >= 3 => {
                if let (Ok(used), Ok(total)) = (parts[1].parse::<u64>(), parts[2].parse::<u64>()) {
                    metrics.mem_used_mb = used;
                    metrics.mem_total_mb = total;
                    saw_any = true;
                }
            }
            "SWAP" if parts.len() >= 3 => {
                if let (Ok(used), Ok(total)) = (parts[1].parse::<u64>(), parts[2].parse::<u64>()) {
                    metrics.swap_used_mb = used;
                    metrics.swap_total_mb = total;
                }
            }
            "LOAD" if parts.len() >= 4 => {
                if let (Ok(l1), Ok(l5), Ok(l15)) = (
                    parts[1].parse::<f32>(),
                    parts[2].parse::<f32>(),
                    parts[3].parse::<f32>(),
                ) {
                    metrics.load_1m = l1;
                    metrics.load_5m = l5;
                    metrics.load_15m = l15;
                    saw_any = true;
                }
            }
            "UP" if parts.len() >= 2 => {
                if let Ok(secs) = parts[1].parse::<u64>() {
                    metrics.uptime_text = format_uptime(secs);
                    saw_any = true;
                }
            }
            "NET" if parts.len() >= 3 => {
                if let (Ok(rx), Ok(tx)) = (parts[1].parse::<u64>(), parts[2].parse::<u64>()) {
                    if let Some(dt_ms) = valid_dt {
                        let drx = rx.saturating_sub(cpu_state.prev_net_rx);
                        let dtx = tx.saturating_sub(cpu_state.prev_net_tx);
                        metrics.net_rx_bps = drx.saturating_mul(1000) / dt_ms;
                        metrics.net_tx_bps = dtx.saturating_mul(1000) / dt_ms;
                    }
                    cpu_state.prev_net_rx = rx;
                    cpu_state.prev_net_tx = tx;
                    saw_rate_sample = true;
                    saw_any = true;
                }
            }
            "DIO" if parts.len() >= 3 => {
                if let (Ok(r_sec), Ok(w_sec)) = (parts[1].parse::<u64>(), parts[2].parse::<u64>()) {
                    if let Some(dt_ms) = valid_dt
                        && (cpu_state.prev_disk_read_sectors > 0
                            || cpu_state.prev_disk_write_sectors > 0)
                    {
                        let dr = r_sec
                            .saturating_sub(cpu_state.prev_disk_read_sectors)
                            .saturating_mul(512);
                        let dw = w_sec
                            .saturating_sub(cpu_state.prev_disk_write_sectors)
                            .saturating_mul(512);
                        metrics.disk_read_bps = dr.saturating_mul(1000) / dt_ms;
                        metrics.disk_write_bps = dw.saturating_mul(1000) / dt_ms;
                    }
                    cpu_state.prev_disk_read_sectors = r_sec;
                    cpu_state.prev_disk_write_sectors = w_sec;
                    saw_rate_sample = true;
                    saw_any = true;
                }
            }
            "DISK" | "MNT" if parts.len() >= 2 => {
                if let Ok(pct) = parts[1].parse::<u8>() {
                    let pct = pct.min(100);
                    let mount = parts.get(2).copied().unwrap_or("/").to_string();
                    let used_gb = parts
                        .get(3)
                        .and_then(|s| s.parse::<f32>().ok())
                        .unwrap_or(0.0);
                    let total_gb = parts
                        .get(4)
                        .and_then(|s| s.parse::<f32>().ok())
                        .unwrap_or(0.0);
                    let avail_gb = parts
                        .get(5)
                        .and_then(|s| s.parse::<f32>().ok())
                        .unwrap_or_else(|| (total_gb - used_gb).max(0.0));
                    if mount == "/" || metrics.disk_label.is_empty() {
                        metrics.disk_used_pct = pct;
                        metrics.disk_label = mount.clone();
                        metrics.disk_used_gb = used_gb;
                        metrics.disk_total_gb = total_gb;
                    }
                    if !metrics.disks.iter().any(|d| d.mount == mount) {
                        metrics.disks.push(DiskMountInfo {
                            mount,
                            used_pct: pct,
                            used_gb,
                            total_gb,
                            avail_gb,
                        });
                    }
                    saw_any = true;
                }
            }
            "PROC" if parts.len() >= 5 => {
                if let (Ok(pid), Ok(cpu_pct), Ok(mem_pct)) = (
                    parts[1].parse::<u32>(),
                    parts[2].parse::<f32>(),
                    parts[3].parse::<f32>(),
                ) {
                    let name = parts[4..].join(" ");
                    metrics.top_procs.push(TopProcInfo {
                        pid,
                        name,
                        cpu_pct,
                        mem_pct,
                    });
                }
            }
            _ => {}
        }
    }

    if saw_rate_sample {
        cpu_state.prev_sample_ms = now_ms;
    }

    saw_any.then_some(metrics)
}

fn format_uptime(secs: u64) -> String {
    let days = secs / 86_400;
    let hours = (secs % 86_400) / 3600;
    let mins = (secs % 3600) / 60;
    if days > 0 {
        format!("{days}天{hours}时")
    } else if hours > 0 {
        format!("{hours}时{mins}分")
    } else {
        format!("{mins}分")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_linux_telemetry_and_computes_cpu_net_disk_io_and_gpu() {
        let mut state = CpuDeltaState::default();
        let sample1 = "CPU 1000 800\nCORES 8\nMEM 4096 16384\nSWAP 512 4096\nLOAD 0.42 0.35 0.28\nUP 90061\nNET 100000 50000\nDIO 2000 1000\nDISK 46 / 45.2 98.0 52.8\n";
        let m1 = parse_telemetry_output_at(sample1, &mut state, 10_000).expect("m1");
        assert_eq!(m1.cpu_cores, 8);
        assert_eq!(m1.mem_used_mb, 4096);
        assert_eq!(m1.mem_total_mb, 16384);
        assert_eq!(m1.swap_used_mb, 512);
        assert_eq!(m1.disk_used_pct, 46);
        assert_eq!(m1.uptime_text, "1天1时");

        let sample2 = "\
CPU 1200 950
CORES 8
MEM 4096 16384
LOAD 0.50 0.40 0.30
UP 90065
NET 304800 101200
DIO 2400 1200
MNT 4 / 148.0 3788.8 3379.2
MNT 72 /data 720.0 1000.0 280.0
PROC 60123 33.0 8.3 /app/ai-server --port 8080
GPU 0|NVIDIA RTX PRO 5000 72GB Blackwell|10.4|300.0|51916|73420|33|0
";
        let m2 = parse_telemetry_output_at(sample2, &mut state, 14_000).expect("m2");
        // dt=200, di=150 -> busy=50 -> 25%
        assert!((m2.cpu_pct - 25.0).abs() < 0.1);
        assert_eq!(m2.mem_human(), "4.0/16.0G");
        // drx = 204800 in 4s = 51200 B/s = 50K/s
        assert_eq!(m2.net_rx_bps, 51_200);
        assert_eq!(format_rate_bps(m2.net_rx_bps), "50K/s");
        // DIO: +400 sectors read = 204800 B in 4s = 51200 B/s = 50.0 K; +200 sectors write = 25.0 K
        assert_eq!(m2.disk_read_bps, 51_200);
        assert_eq!(m2.disk_write_bps, 25_600);
        assert_eq!(format_io_rate_bps(m2.disk_read_bps), "50.0 K");
        assert_eq!(format_io_rate_bps(0), "0.0 B");

        // Disk mount formatting
        assert_eq!(m2.disks.len(), 2);
        assert_eq!(format_storage_gb(m2.disks[0].total_gb), "3.7 T");
        assert_eq!(format_storage_gb(m2.disks[0].avail_gb), "3.3 T");
        assert_eq!(m2.disks[0].used_pct, 4);

        // Full command path preserved
        assert_eq!(m2.top_procs.len(), 1);
        assert_eq!(m2.top_procs[0].pid, 60123);
        assert_eq!(m2.top_procs[0].name, "/app/ai-server --port 8080");

        // NVIDIA GPU parsed cleanly
        assert_eq!(m2.gpus.len(), 1);
        let g = &m2.gpus[0];
        assert_eq!(g.name, "NVIDIA RTX PRO 5000 72GB Blackwell");
        assert_eq!(g.power_w.round() as u32, 10);
        assert_eq!(g.temp_c, 33);
        assert_eq!(g.util_pct, 0);
        assert_eq!(g.mem_human(), "50.7 G / 71.7 G");
    }
}
