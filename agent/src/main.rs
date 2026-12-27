//! RigTower probe.
//!
//! Reads this machine's status and its AI services every few seconds, pushes it to the
//! RigTower hub, and keeps the hub's view of all machines so any machine can be asked about
//! all of them (`rigtower status`, `rigtower mcp`), also while the hub is down.
//! Rules (see README): listens on 127.0.0.1 only, never runs or submits anything, takes no
//! instructions from the hub, reports program names only (no arguments, no user names).

mod cli;
mod fleet;
mod gpu;
mod local;
mod mcp;
mod pick;
mod registry;
mod report;
mod services;
mod system;

use std::net::{IpAddr, ToSocketAddrs, UdpSocket};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Deserialize;

pub const AGENT_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Deserialize)]
struct Config {
    hub_url: String,
    machine_id: String,
    key_file: PathBuf,
    #[serde(default = "default_interval")]
    interval_s: u64,
    /// Where registered services and the last fleet view are kept.
    state_dir: Option<PathBuf>,
    /// Port of the local door on 127.0.0.1; 0 turns it off.
    #[serde(default = "default_local_port")]
    local_port: u16,
    #[serde(default)]
    services: services::ServicesConfig,
}

fn default_interval() -> u64 {
    5
}

fn default_local_port() -> u16 {
    local::DEFAULT_PORT
}

/// This machine's address as the hub sees it (its Tailscale address). Sends nothing.
fn own_ip(hub_url: &str) -> Option<IpAddr> {
    let host = hub_url.split("://").last()?.split('/').next()?;
    let hub = if host.contains(':') { host.to_string() } else { format!("{host}:80") }.to_socket_addrs().ok()?.next()?;
    let s = UdpSocket::bind(if hub.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" }).ok()?;
    s.connect(hub).ok()?;
    s.local_addr().ok().map(|a| a.ip()).filter(|ip| !ip.is_loopback())
}

fn usage() -> ! {
    eprintln!("usage: rigtower-agent --config <file> [--once]\n  --once  print one report as JSON and exit (sends nothing)\n\n{}", cli::USAGE);
    std::process::exit(2);
}

fn main() {
    let all: Vec<String> = std::env::args().skip(1).collect();
    if all.first().is_some_and(|a| !a.starts_with('-')) {
        std::process::exit(cli::run(&all));
    }
    let mut args = std::env::args().skip(1);
    let mut config_path: Option<PathBuf> = None;
    let mut once = false;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--config" => config_path = Some(args.next().map(PathBuf::from).unwrap_or_else(|| usage())),
            "--once" => once = true,
            "--version" => {
                println!("rigtower-agent {AGENT_VERSION}");
                return;
            }
            _ => usage(),
        }
    }
    let config_path = config_path.unwrap_or_else(|| usage());
    let cfg: Config = match std::fs::read_to_string(&config_path)
        .map_err(|e| e.to_string())
        .and_then(|s| toml::from_str(&s).map_err(|e| e.to_string()))
    {
        Ok(c) => c,
        Err(e) => {
            eprintln!("rigtower-agent: cannot read config {}: {e}", config_path.display());
            std::process::exit(1);
        }
    };
    if !report::valid_id(&cfg.machine_id) {
        eprintln!("rigtower-agent: machine_id must be 1-32 chars of [a-z0-9-]");
        std::process::exit(1);
    }

    let interval = Duration::from_secs(cfg.interval_s.clamp(2, 300));
    let mut sys = system::Collector::new();
    let mut gpus = gpu::Gpus::new();
    let mut svc = services::Services::new(cfg.services);
    let state = |name: &str| cfg.state_dir.as_ref().map(|d| d.join(name));
    let shared = Arc::new(Mutex::new(local::Shared {
        fleet: fleet::Fleet::load(state("fleet.json"), &cfg.machine_id),
        registry: registry::Registry::load(state("services.json")),
        own_ip: own_ip(&cfg.hub_url),
    }));

    if once {
        // Two samples so CPU and network rates are meaningful.
        sys.sample();
        std::thread::sleep(Duration::from_secs(1));
        let r = build(&cfg.machine_id, &mut sys, &mut gpus, &mut svc, &shared);
        println!("{}", serde_json::to_string_pretty(&r).expect("serialize"));
        return;
    }

    // The key is read once at start from a file only this service user can read.
    let key = match std::fs::read_to_string(&cfg.key_file) {
        Ok(k) if !k.trim().is_empty() => k.trim().to_string(),
        _ => {
            eprintln!("rigtower-agent: cannot read key file {}", cfg.key_file.display());
            std::process::exit(1);
        }
    };
    let url = format!("{}/v1/readings", cfg.hub_url.trim_end_matches('/'));
    let fleet_url = format!("{}/v1/fleet", cfg.hub_url.trim_end_matches('/'));
    if cfg.local_port != 0 {
        local::serve(cfg.local_port, shared.clone());
    }
    let http: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(3)))
        .user_agent(format!("rigtower-agent/{AGENT_VERSION}"))
        .build()
        .into();

    eprintln!("rigtower-agent {AGENT_VERSION}: machine {} -> {url} every {}s", cfg.machine_id, interval.as_secs());
    sys.sample();
    let mut backoff = Duration::ZERO;
    let mut next_send = Instant::now();
    let mut failures: u32 = 0;
    let mut fleet_failed = false;
    loop {
        std::thread::sleep(interval);
        // Read even while backing off: this machine still answers about itself.
        let mut r = build(&cfg.machine_id, &mut sys, &mut gpus, &mut svc, &shared);
        if lock(&shared).own_ip.is_none() {
            let ip = own_ip(&cfg.hub_url);
            lock(&shared).own_ip = ip;
        }
        if Instant::now() < next_send {
            continue;
        }
        let post = |r: &report::Report| http.post(&url).header("Authorization", &format!("Bearer {key}")).send_json(r);
        let mut res = post(&r);
        if let Err(ureq::Error::StatusCode(code @ (413 | 422))) = res {
            // The service list must never hide the machine itself: send the rest without it.
            eprintln!("rigtower-agent: hub refused the report ({code}); sending it without the service list");
            r.registry.clear();
            std::thread::sleep(Duration::from_secs(1)); // the hub's minimum gap between reports
            res = post(&r);
        }
        match res {
            Ok(_) => {
                if failures > 0 {
                    eprintln!("rigtower-agent: hub reachable again after {failures} failed attempts");
                }
                failures = 0;
                backoff = Duration::ZERO;
                next_send = Instant::now();
                match http.get(&fleet_url).header("Authorization", &format!("Bearer {key}")).call().and_then(|mut r| r.body_mut().read_json::<serde_json::Value>()) {
                    Ok(mut v) => {
                        if let serde_json::Value::Array(m) = v["machines"].take() {
                            lock(&shared).fleet.set_hub(m, fleet::now());
                            fleet_failed = false;
                        }
                    }
                    Err(e) => {
                        if !fleet_failed {
                            eprintln!("rigtower-agent: cannot read the fleet view ({e})");
                        }
                        fleet_failed = true;
                    }
                }
            }
            Err(e) => {
                // Drop this sample; never buffer. Back off 5s -> 60s with jitter.
                failures += 1;
                backoff = if backoff.is_zero() { Duration::from_secs(5) } else { (backoff * 2).min(Duration::from_secs(60)) };
                let jitter = Duration::from_millis(jitter_ms(1000));
                next_send = Instant::now() + backoff + jitter;
                if failures == 1 || failures % 20 == 0 {
                    eprintln!("rigtower-agent: push failed ({e}); retry in {}s", (backoff + jitter).as_secs());
                }
            }
        }
    }
}

fn lock(s: &Mutex<local::Shared>) -> std::sync::MutexGuard<'_, local::Shared> {
    s.lock().unwrap_or_else(|e| e.into_inner())
}

fn build(machine_id: &str, sys: &mut system::Collector, gpus: &mut gpu::Gpus, svc: &mut services::Services, shared: &Mutex<local::Shared>) -> report::Report {
    let base = sys.sample();
    let gpu_list = gpus.read(sys);
    // Copy what is needed and let go of the lock: the checks below can take seconds.
    let (own_ip, regs) = {
        let st = lock(shared);
        (st.own_ip, st.registry.list.clone())
    };
    let (services, found) = svc.read(own_ip);
    let registry = registry::merge(found, &regs, own_ip);
    let r = report::Report {
        schema: report::SCHEMA,
        agent_version: AGENT_VERSION.to_string(),
        machine_id: machine_id.to_string(),
        os: std::env::consts::OS.to_string(),
        arch: std::env::consts::ARCH.to_string(),
        hostname: base.hostname,
        uptime_s: base.uptime_s,
        cpu: base.cpu,
        mem: base.mem,
        disks: base.disks,
        net: base.net,
        temps: base.temps,
        gpus: gpu_list,
        services,
        registry,
    };
    lock(shared).fleet.set_own(&r, fleet::now());
    r
}

fn jitter_ms(max: u64) -> u64 {
    let n = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.subsec_nanos() as u64).unwrap_or(0);
    n % max.max(1)
}
