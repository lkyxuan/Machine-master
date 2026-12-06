//! RigTower probe.
//!
//! Reads this machine's status every few seconds and pushes it to the RigTower hub.
//! Rules (see README): read-only, push-only, never listens on a port, never runs
//! anything, reports program names only (no arguments, no user names), keeps
//! nothing on disk, and drops samples while the hub is unreachable.

mod gpu;
mod report;
mod services;
mod system;

use std::path::PathBuf;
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
    #[serde(default)]
    services: services::ServicesConfig,
}

fn default_interval() -> u64 {
    5
}

fn usage() -> ! {
    eprintln!("usage: rigtower-agent --config <file> [--once]\n  --once  print one report as JSON and exit (sends nothing)");
    std::process::exit(2);
}

fn main() {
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
    let svc = services::Services::new(cfg.services);

    if once {
        // Two samples so CPU and network rates are meaningful.
        sys.sample();
        std::thread::sleep(Duration::from_secs(1));
        let r = build(&cfg.machine_id, &mut sys, &mut gpus, &svc);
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
    loop {
        std::thread::sleep(interval);
        // Keep the CPU/network baselines fresh even while backing off.
        if Instant::now() < next_send {
            sys.sample();
            continue;
        }
        let r = build(&cfg.machine_id, &mut sys, &mut gpus, &svc);
        let res = http
            .post(&url)
            .header("Authorization", &format!("Bearer {key}"))
            .send_json(&r);
        match res {
            Ok(_) => {
                if failures > 0 {
                    eprintln!("rigtower-agent: hub reachable again after {failures} failed attempts");
                }
                failures = 0;
                backoff = Duration::ZERO;
                next_send = Instant::now();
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

fn build(machine_id: &str, sys: &mut system::Collector, gpus: &mut gpu::Gpus, svc: &services::Services) -> report::Report {
    let base = sys.sample();
    let gpu_list = gpus.read(sys);
    report::Report {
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
        services: svc.read(),
    }
}

fn jitter_ms(max: u64) -> u64 {
    let n = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.subsec_nanos() as u64).unwrap_or(0);
    n % max.max(1)
}
