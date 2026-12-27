//! What this machine knows about all machines: the hub's last answer, kept in memory and on
//! disk so it still answers while the hub is down, with this machine's own part always live.

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::registry::write_atomic;
use crate::report::Report;

pub const STALE_S: f64 = 30.0;
const SAVE_EVERY_S: f64 = 60.0;

#[derive(Serialize, Deserialize, Default)]
struct Saved {
    fetched_at: f64,
    machines: Vec<Value>,
}

pub struct Fleet {
    file: Option<PathBuf>,
    hub: Saved,
    saved_at: f64,
    own: Option<(f64, Value)>,
    own_id: String,
}

pub fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

impl Fleet {
    pub fn load(file: Option<PathBuf>, own_id: &str) -> Self {
        let hub = file.as_ref().and_then(|f| std::fs::read(f).ok()).and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        Fleet { file, hub, saved_at: 0.0, own: None, own_id: own_id.into() }
    }

    pub fn set_hub(&mut self, machines: Vec<Value>, t: f64) {
        // Save at once when a machine or service comes or goes; plain numbers can wait a minute.
        let changed = outline(&machines) != outline(&self.hub.machines);
        self.hub = Saved { fetched_at: t, machines };
        if let Some(f) = self.file.as_ref().filter(|_| changed || t - self.saved_at > SAVE_EVERY_S) {
            self.saved_at = t;
            if let Err(e) = write_atomic(f, &serde_json::to_vec(&self.hub).unwrap_or_default()) {
                eprintln!("rigtower-agent: cannot keep the last view on disk: {e}");
            }
        }
    }

    pub fn set_own(&mut self, r: &Report, t: f64) {
        self.own = Some((t, own_view(r)));
    }

    pub fn view(&self, t: f64) -> Value {
        let age = (t - self.hub.fetched_at).max(0.0);
        let mut machines = self.hub.machines.clone();
        for m in machines.iter_mut() {
            if let Some(s) = m["last_seen_s"].as_f64() {
                let s = s + age;
                m["last_seen_s"] = json!(round1(s));
                m["status"] = json!(if s <= STALE_S { "online" } else { "unknown" });
            }
        }
        if let Some((at, own)) = &self.own {
            let i = machines.iter().position(|m| m["id"] == self.own_id.as_str()).unwrap_or_else(|| {
                machines.push(json!({"id": self.own_id, "name": self.own_id}));
                machines.len() - 1
            });
            if let (Some(dst), Some(src)) = (machines[i].as_object_mut(), own.as_object()) {
                for (k, v) in src {
                    dst.insert(k.clone(), v.clone());
                }
                let s = (t - at).max(0.0);
                dst.insert("last_seen_s".into(), json!(round1(s)));
                dst.insert("status".into(), json!(if s <= STALE_S { "online" } else { "unknown" }));
            }
        }
        let never = self.hub.fetched_at == 0.0;
        json!({
            "asked_on": self.own_id,
            "hub_ok": !never && age <= STALE_S,
            "hub_data_age_s": if never { Value::Null } else { json!(round1(age)) },
            "machines": machines,
        })
    }
}

type Outline = (String, bool, Vec<(String, usize)>);

/// Which machines have reported, with which services and how many models.
fn outline(machines: &[Value]) -> Vec<Outline> {
    let text = |v: &Value| v.as_str().unwrap_or("").to_string();
    machines
        .iter()
        .map(|m| {
            let services = m["registry"].as_array().into_iter().flatten().map(|s| (text(&s["name"]), s["models"].as_array().map_or(0, Vec::len)));
            (text(&m["id"]), m["status"] != "never", services.collect())
        })
        .collect()
}

fn round1(x: f64) -> f64 {
    (x * 10.0).round() / 10.0
}

/// Same field names as the hub's machine view.
fn own_view(r: &Report) -> Value {
    let v = serde_json::to_value(r).unwrap_or(Value::Null);
    let mut o = Map::new();
    for k in ["agent_version", "os", "arch", "hostname", "uptime_s", "disks", "gpus", "services", "registry", "net", "temps"] {
        o.insert(k.into(), v[k].clone());
    }
    o.insert("cpu_pct".into(), json!(round1(r.cpu.usage_pct as f64)));
    o.insert("cores".into(), json!(r.cpu.cores));
    o.insert("load1".into(), json!(r.cpu.load1));
    o.insert("mem_total_b".into(), json!(r.mem.total_b));
    o.insert("mem_available_b".into(), json!(r.mem.available_b));
    o.insert("swap_used_b".into(), json!(r.mem.swap_used_b));
    Value::Object(o)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_from_disk_when_the_hub_is_down() {
        let f = std::env::temp_dir().join(format!("rigtower-fleet-{}.json", std::process::id()));
        let mut a = Fleet::load(Some(f.clone()), "macmini");
        a.set_hub(vec![json!({"id": "gpu5090", "last_seen_s": 2.0, "status": "online", "cpu_pct": 7})], 1000.0);
        let v = a.view(1005.0);
        assert_eq!((v["hub_ok"].clone(), v["machines"][0]["status"].clone()), (json!(true), json!("online")));

        let b = Fleet::load(Some(f.clone()), "macmini"); // probe restarted, hub gone for 10 minutes
        let v = b.view(1600.0);
        assert_eq!(v["hub_ok"], false);
        assert_eq!(v["hub_data_age_s"], 600.0);
        assert_eq!(v["machines"][0]["status"], "unknown");
        assert_eq!(v["machines"][0]["last_seen_s"], 602.0);
        assert_eq!(v["machines"][0]["cpu_pct"], 7);
        std::fs::remove_file(f).unwrap();
    }

    #[test]
    fn new_service_is_saved_at_once() {
        let f = std::env::temp_dir().join(format!("rigtower-fleet-new-{}.json", std::process::id()));
        let mut a = Fleet::load(Some(f.clone()), "macmini");
        a.set_hub(vec![json!({"id": "spark", "status": "never"})], 1000.0);
        a.set_hub(vec![json!({"id": "spark", "status": "online", "registry": [{"name": "ollama", "models": []}]})], 1005.0);
        assert_eq!(Fleet::load(Some(f.clone()), "macmini").view(1006.0)["machines"][0]["registry"][0]["name"], "ollama");
        std::fs::remove_file(f).unwrap();
    }

    #[test]
    fn never_reached_hub() {
        let v = Fleet::load(None, "x").view(1600.0);
        assert_eq!((v["hub_ok"].clone(), v["hub_data_age_s"].clone()), (json!(false), Value::Null));
    }
}
