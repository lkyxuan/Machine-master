//! CPU, memory, disks, network, temperatures, and pid -> program name lookups.

use std::collections::HashSet;
use std::time::Instant;

use sysinfo::{Components, Disks, Networks, Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

use crate::report::{clean_name, clean_path, Cpu, Disk, Mem, Net, Temp};

pub struct Base {
    pub hostname: String,
    pub uptime_s: u64,
    pub cpu: Cpu,
    pub mem: Mem,
    pub disks: Vec<Disk>,
    pub net: Net,
    pub temps: Vec<Temp>,
}

pub struct Collector {
    sys: System,
    disks: Disks,
    nets: Networks,
    comps: Components,
    last_net: Instant,
}

impl Collector {
    pub fn new() -> Self {
        Collector {
            sys: System::new().expect("sysinfo: cannot read system"),
            disks: Disks::new_with_refreshed_list().unwrap_or_else(|_| Disks::new().expect("sysinfo disks")),
            nets: Networks::new_with_refreshed_list().unwrap_or_else(|_| Networks::new().expect("sysinfo networks")),
            comps: Components::new_with_refreshed_list().unwrap_or_else(|_| Components::new().expect("sysinfo components")),
            last_net: Instant::now(),
        }
    }

    pub fn sample(&mut self) -> Base {
        self.sys.refresh_cpu_usage();
        self.sys.refresh_memory();
        self.disks.refresh(true);
        self.comps.refresh(true);

        let elapsed = self.last_net.elapsed().as_secs_f64().max(0.5);
        self.nets.refresh(true);
        self.last_net = Instant::now();
        let (mut rx, mut tx) = (0u64, 0u64);
        for (name, data) in self.nets.iter() {
            if is_virtual_iface(&name.to_string_lossy()) {
                continue;
            }
            rx += data.received();
            tx += data.transmitted();
        }

        let mut seen = HashSet::new();
        let mut disks: Vec<Disk> = self
            .disks
            .iter()
            .filter(|d| d.total_space() >= 1 << 30)
            .filter(|d| {
                let fs = d.file_system().to_string_lossy().to_lowercase();
                !matches!(fs.as_str(), "tmpfs" | "overlay" | "squashfs" | "devtmpfs" | "ramfs" | "autofs" | "nullfs")
            })
            .filter(|d| seen.insert((d.total_space(), d.available_space())))
            .map(|d| Disk {
                mount: clean_path(&d.mount_point().to_string_lossy()),
                total_b: d.total_space(),
                available_b: d.available_space(),
            })
            .collect();
        disks.truncate(16);

        let mut temps: Vec<Temp> = self
            .comps
            .iter()
            .filter_map(|c| c.temperature().filter(|t| t.is_finite() && *t > 0.0).map(|t| Temp { label: clean_path(c.label()), c: t }))
            .collect();
        temps.truncate(16);

        Base {
            hostname: clean_path(&System::host_name().unwrap_or_default()),
            uptime_s: System::uptime().unwrap_or(0),
            cpu: Cpu {
                usage_pct: self.sys.global_cpu_usage(),
                cores: self.sys.cpus().len() as u32,
                load1: System::load_average().map(|l| l.one).unwrap_or(0.0),
            },
            mem: Mem {
                total_b: self.sys.total_memory(),
                available_b: self.sys.available_memory(),
                swap_total_b: self.sys.total_swap(),
                swap_used_b: self.sys.used_swap(),
            },
            disks,
            net: Net { rx_bps: (rx as f64 / elapsed) as u64, tx_bps: (tx as f64 / elapsed) as u64 },
            temps,
        }
    }

    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    /// Program name for a pid: name only, never the command line or the user.
    pub fn proc_name(&mut self, pid: u32) -> String {
        let p = Pid::from_u32(pid);
        self.sys.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[p]),
            true,
            ProcessRefreshKind::nothing().with_exe(UpdateKind::OnlyIfNotSet),
        );
        match self.sys.process(p) {
            Some(proc_) => clean_name(&proc_.name().to_string_lossy()),
            None => "?".to_string(),
        }
    }
}

fn is_virtual_iface(name: &str) -> bool {
    name == "lo" || name.starts_with("lo0") || name.starts_with("docker") || name.starts_with("veth") || name.starts_with("br-") || name.starts_with("utun") || name.starts_with("tailscale")
}
