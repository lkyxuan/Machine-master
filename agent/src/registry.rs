//! Services registered by hand (or by the service itself) on this machine:
//! `rigtower register ...`. Kept in <state_dir>/services.json. Descriptions only: the probe
//! never starts, stops or calls a registered service, it just checks that the port answers.

use std::net::IpAddr;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::report::{clean_model, clean_name, clean_note, ModelEntry, ServiceEntry};
use crate::services::{on_ip, port_open};

const MAX_SERVICES: usize = 24;
/// Over all registrations together, so a report always fits the hub's size limit.
const MAX_MODELS: usize = 128;
/// 16 TB: far above any real need, far below what the hub refuses.
const MAX_VRAM_B: u64 = 16 << 40;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Registration {
    pub name: String,
    #[serde(default)]
    pub caps: Vec<String>,
    #[serde(default)]
    pub port: Option<u16>,
    /// Where on this machine the port is; default loopback. For containers, their private address.
    #[serde(default)]
    pub host: Option<String>,
    #[serde(default)]
    pub vram_b: Option<u64>,
    #[serde(default)]
    pub models: Vec<ModelEntry>,
    #[serde(default)]
    pub note: String,
}

impl Registration {
    pub fn cleaned(mut self) -> Result<Self, String> {
        self.name = clean_name(&self.name).to_lowercase();
        if self.name == "?" {
            return Err("name is empty".into());
        }
        if self.port == Some(0) {
            return Err("port 0 is not a port".into());
        }
        if self.vram_b.iter().chain(self.models.iter().filter_map(|m| m.vram_b.as_ref())).any(|v| *v > MAX_VRAM_B) {
            return Err("memory need is too large".into());
        }
        self.caps = self.caps.iter().map(|c| clean_name(c).to_lowercase()).filter(|c| c != "?").take(12).collect();
        self.note = clean_note(&self.note);
        self.models.truncate(64);
        for m in &mut self.models {
            m.name = clean_model(&m.name);
            m.loaded = false;
            m.vram_from = if m.vram_b.is_some() { "declared".into() } else { String::new() };
        }
        if let Some(h) = &self.host {
            // Only this machine and its private container networks: never a scanner for others.
            let ok = match h.parse::<IpAddr>() {
                Ok(IpAddr::V4(ip)) => ip.is_loopback() || (ip.octets()[0] == 172 && (16..32).contains(&ip.octets()[1])),
                Ok(IpAddr::V6(ip)) => ip.is_loopback(),
                Err(_) => false,
            };
            if !ok {
                return Err("host must be a loopback or 172.16-31.x.x container address".into());
            }
        }
        Ok(self)
    }
}

pub struct Registry {
    file: Option<PathBuf>,
    pub list: Vec<Registration>,
}

impl Registry {
    pub fn load(file: Option<PathBuf>) -> Self {
        let list: Vec<Registration> = file
            .as_ref()
            .and_then(|f| std::fs::read_to_string(f).ok())
            .and_then(|s| match serde_json::from_str(&s) {
                Ok(l) => Some(l),
                Err(e) => {
                    eprintln!("rigtower-agent: services.json is broken ({e}); starting with none");
                    None
                }
            })
            .unwrap_or_default();
        // The file may have been edited by hand: hold it to the same rules.
        let list: Vec<Registration> = list
            .into_iter()
            .filter_map(|r: Registration| r.cleaned().map_err(|e| eprintln!("rigtower-agent: skipping a registration: {e}")).ok())
            .take(MAX_SERVICES)
            .collect();
        Registry { file, list }
    }

    /// Add, or replace the one with the same name.
    pub fn put(&mut self, r: Registration) -> Result<(), String> {
        let r = r.cleaned()?;
        let mut next = self.list.clone();
        next.retain(|x| x.name != r.name);
        if next.len() >= MAX_SERVICES {
            return Err(format!("at most {MAX_SERVICES} registered services"));
        }
        next.push(r);
        if next.iter().map(|x| x.models.len()).sum::<usize>() > MAX_MODELS {
            return Err(format!("at most {MAX_MODELS} registered models on one machine"));
        }
        self.save(next)
    }

    pub fn remove(&mut self, name: &str) -> Result<bool, String> {
        let name = name.to_lowercase();
        let mut next = self.list.clone();
        next.retain(|x| x.name != name);
        let removed = next.len() != self.list.len();
        self.save(next)?;
        Ok(removed)
    }

    fn save(&mut self, next: Vec<Registration>) -> Result<(), String> {
        let f = self.file.as_ref().ok_or("no state_dir in the config, cannot keep registrations")?;
        write_atomic(f, &serde_json::to_vec_pretty(&next).map_err(|e| e.to_string())?).map_err(|e| format!("cannot save: {e}"))?;
        self.list = next;
        Ok(())
    }
}

pub fn write_atomic(f: &std::path::Path, data: &[u8]) -> std::io::Result<()> {
    let tmp = f.with_extension("tmp");
    std::fs::write(&tmp, data)?;
    std::fs::rename(&tmp, f)
}

/// Registered services checked now, merged onto the detected ones with the same name
/// (that is how a memory need is added to a ComfyUI or Ollama model).
pub fn merge(mut found: Vec<ServiceEntry>, regs: &[Registration], own_ip: Option<IpAddr>) -> Vec<ServiceEntry> {
    for r in regs {
        if let Some(e) = found.iter_mut().find(|e| e.name == r.name) {
            e.source = "auto+registered".into();
            for c in &r.caps {
                if !e.caps.contains(c) {
                    e.caps.push(c.clone());
                }
            }
            for m in &r.models {
                match e.models.iter_mut().find(|x| x.name == m.name) {
                    Some(x) if m.vram_b.is_some() && x.vram_from != "measured" => {
                        x.vram_b = m.vram_b;
                        x.vram_from = m.vram_from.clone();
                    }
                    Some(_) => {}
                    None => e.models.push(m.clone()),
                }
            }
            e.vram_b = r.vram_b;
            e.note = r.note.clone();
            continue;
        }
        let on_tailnet = on_ip(own_ip, r.port);
        let ok = r.port.map(|p| {
            let host = r.host.as_deref().unwrap_or("127.0.0.1");
            on_tailnet || port_open(&if host.contains(':') { format!("[{host}]:{p}") } else { format!("{host}:{p}") })
        });
        found.push(ServiceEntry {
            name: r.name.clone(),
            source: "registered".into(),
            caps: r.caps.clone(),
            port: r.port,
            ok,
            on_tailnet,
            vram_b: r.vram_b,
            models: r.models.clone(),
            note: r.note.clone(),
            ..Default::default()
        });
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reg(name: &str) -> Registration {
        Registration { name: name.into(), caps: vec!["TTS".into()], ..Default::default() }
    }

    #[test]
    fn put_replace_remove_and_reload() {
        let dir = std::env::temp_dir().join(format!("rigtower-reg-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("services.json");
        let mut r = Registry::load(Some(f.clone()));
        r.put(reg("Kiki-Voice")).unwrap();
        r.put(Registration { note: "v2".into(), ..reg("kiki-voice") }).unwrap();
        let again = Registry::load(Some(f));
        assert_eq!(again.list.len(), 1);
        assert_eq!((again.list[0].note.as_str(), again.list[0].caps[0].as_str()), ("v2", "tts"));
        assert!(r.remove("Kiki-Voice").unwrap());
        assert!(!r.remove("kiki-voice").unwrap());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn values_the_hub_would_refuse_are_refused_here() {
        assert!(Registration { port: Some(0), ..reg("x") }.cleaned().is_err());
        assert!(Registration { vram_b: Some(u64::MAX), ..reg("x") }.cleaned().is_err());
        let m = ModelEntry { name: "m".into(), vram_b: Some(u64::MAX), ..Default::default() };
        assert!(Registration { models: vec![m], ..reg("x") }.cleaned().is_err());
    }

    #[test]
    fn hosts_are_this_machine_only() {
        let at = |h: &str| Registration { host: Some(h.into()), ..reg("x") }.cleaned().is_ok();
        assert!(at("127.0.0.1") && at("172.17.0.2") && at("::1"));
        assert!(!at("192.168.1.1") && !at("8.8.8.8") && !at("example.com"));
    }

    #[test]
    fn registration_adds_memory_need_to_detected_model() {
        let found = vec![ServiceEntry {
            name: "comfyui".into(),
            source: "auto".into(),
            models: vec![ModelEntry { name: "sdxl".into(), vram_b: Some(5), vram_from: "estimated".into(), loaded: false }],
            ..Default::default()
        }];
        let r = Registration { models: vec![ModelEntry { name: "sdxl".into(), vram_b: Some(9), ..Default::default() }], ..reg("comfyui") }.cleaned().unwrap();
        let out = merge(found, &[r], None);
        assert_eq!(out.len(), 1);
        assert_eq!((out[0].models[0].vram_b, out[0].models[0].vram_from.as_str()), (Some(9), "declared"));
        assert_eq!(out[0].source, "auto+registered");
    }

    #[test]
    fn port_checked_and_unknown_without_port() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let up = Registration { port: Some(l.local_addr().unwrap().port()), ..reg("up") };
        let out = merge(vec![], &[up, reg("noport")], None);
        assert_eq!((out[0].ok, out[1].ok), (Some(true), None));
    }
}
