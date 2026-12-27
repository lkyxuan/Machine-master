//! Status of local AI services. ComfyUI and Ollama are found by themselves; others are
//! registered (see registry.rs). Only status endpoints are read; nothing is ever submitted,
//! unloaded or changed.

use std::net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

use serde::Deserialize;

use crate::report::{clean_model, ComfyUi, ModelEntry, Ollama, OllamaModel, ServiceEntry, Services as Out, Up};

#[derive(Debug, Deserialize)]
pub struct ServicesConfig {
    /// Also look for ComfyUI and Ollama on their default local ports; a service found this
    /// way is reported only while it answers (explicitly set URLs are always reported).
    #[serde(default = "yes")]
    pub auto: bool,
    /// e.g. "http://127.0.0.1:8188"
    pub comfyui_url: Option<String>,
    /// e.g. "http://127.0.0.1:11434"
    pub ollama_url: Option<String>,
    /// e.g. "127.0.0.1:8790" (only checks the port answers)
    pub tts_addr: Option<String>,
}

fn yes() -> bool {
    true
}

impl Default for ServicesConfig {
    fn default() -> Self {
        ServicesConfig { auto: true, comfyui_url: None, ollama_url: None, tts_addr: None }
    }
}

const COMFYUI_DEFAULT: &str = "http://127.0.0.1:8188";
const OLLAMA_DEFAULT: &str = "http://127.0.0.1:11434";
/// Installed models rarely change, so they are listed less often than status is read.
const MODELS_EVERY: Duration = Duration::from_secs(120);
const MAX_MODELS: usize = 64;

pub struct Services {
    cfg: ServicesConfig,
    http: ureq::Agent,
    comfy_models: Cached,
    ollama_models: Cached,
}

#[derive(Default)]
struct Cached {
    at: Option<Instant>,
    models: Vec<ModelEntry>,
    caps: Vec<String>,
}

impl Cached {
    fn stale(&self) -> bool {
        self.at.is_none_or(|t| t.elapsed() > MODELS_EVERY)
    }
}

#[derive(Deserialize)]
struct ComfyQueue {
    #[serde(default)]
    queue_running: Vec<serde_json::Value>,
    #[serde(default)]
    queue_pending: Vec<serde_json::Value>,
}

#[derive(Deserialize)]
struct OllamaPs {
    #[serde(default)]
    models: Vec<OllamaPsModel>,
}

#[derive(Deserialize)]
struct OllamaPsModel {
    #[serde(default)]
    name: String,
    #[serde(default)]
    size_vram: u64,
}

#[derive(Deserialize)]
struct OllamaTags {
    #[serde(default)]
    models: Vec<OllamaTag>,
}

#[derive(Deserialize)]
struct OllamaTag {
    #[serde(default)]
    name: String,
    #[serde(default)]
    size: u64,
    #[serde(default)]
    capabilities: Vec<String>,
}

#[derive(Deserialize)]
struct ComfyFile {
    name: String,
    #[serde(default)]
    size: u64,
}

/// Rough memory need when only the file size is known.
pub fn estimate(size: u64) -> Option<u64> {
    (size > 0).then(|| size / 10 * 12)
}

fn is_video_model(name: &str) -> bool {
    let n = name.to_lowercase();
    ["wan2", "wan_", "hunyuan_video", "hunyuanvideo", "ltx", "video", "vace", "i2v", "t2v"].iter().any(|k| n.contains(k))
}

fn comfy_caps(models: &[ModelEntry]) -> Vec<String> {
    let video = models.iter().any(|m| is_video_model(&m.name));
    let image = models.is_empty() || models.iter().any(|m| !is_video_model(&m.name));
    [("image", image), ("video", video)].iter().filter(|(_, on)| *on).map(|(c, _)| c.to_string()).collect()
}

fn url_port(url: &str) -> Option<u16> {
    url.trim_end_matches('/').rsplit(':').next()?.parse().ok()
}

impl Services {
    pub fn new(cfg: ServicesConfig) -> Self {
        let http: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_millis(1500)))
            .build()
            .into();
        Services { cfg, http, comfy_models: Cached::default(), ollama_models: Cached::default() }
    }

    /// Short status (old shape, still shown on the hub page) and the detected services.
    pub fn read(&mut self, own_ip: Option<IpAddr>) -> (Out, Vec<ServiceEntry>) {
        let mut found = Vec::new();
        let comfy_url = self.cfg.comfyui_url.clone().unwrap_or_else(|| COMFYUI_DEFAULT.into());
        let comfyui = if self.cfg.comfyui_url.is_some() || self.cfg.auto {
            Some(self.comfyui(&comfy_url)).filter(|c| c.ok || self.cfg.comfyui_url.is_some())
        } else {
            None
        };
        if let Some(c) = &comfyui {
            if c.ok && self.comfy_models.stale() {
                self.comfy_models = self.list_comfy(&comfy_url);
            }
            let port = url_port(&comfy_url);
            found.push(ServiceEntry {
                name: "comfyui".into(),
                source: "auto".into(),
                caps: if self.comfy_models.caps.is_empty() { vec!["image".into()] } else { self.comfy_models.caps.clone() },
                port,
                ok: Some(c.ok),
                on_tailnet: c.ok && on_ip(own_ip, port),
                running: c.ok.then_some(c.running),
                pending: c.ok.then_some(c.pending),
                models: self.comfy_models.models.clone(),
                ..Default::default()
            });
        }

        let ollama_url = self.cfg.ollama_url.clone().unwrap_or_else(|| OLLAMA_DEFAULT.into());
        let ollama = if self.cfg.ollama_url.is_some() || self.cfg.auto {
            Some(self.ollama(&ollama_url)).filter(|o| o.ok || self.cfg.ollama_url.is_some())
        } else {
            None
        };
        if let Some(o) = &ollama {
            if o.ok && self.ollama_models.stale() {
                self.ollama_models = self.list_ollama(&ollama_url);
            }
            let mut models = self.ollama_models.models.clone();
            for l in &o.models {
                let measured = ModelEntry { name: l.name.clone(), vram_b: Some(l.vram_b), vram_from: "measured".into(), loaded: true };
                match models.iter_mut().find(|m| m.name == l.name) {
                    Some(m) => *m = measured,
                    None => models.push(measured),
                }
            }
            let port = url_port(&ollama_url);
            found.push(ServiceEntry {
                name: "ollama".into(),
                source: "auto".into(),
                caps: if self.ollama_models.caps.is_empty() { vec!["llm".into()] } else { self.ollama_models.caps.clone() },
                port,
                ok: Some(o.ok),
                on_tailnet: o.ok && on_ip(own_ip, port),
                models,
                ..Default::default()
            });
        }
        let tts = self.cfg.tts_addr.as_deref().map(|a| Up { ok: port_open(a) });
        (Out { comfyui, ollama, tts }, found)
    }

    fn comfyui(&self, base: &str) -> ComfyUi {
        let url = format!("{}/queue", base.trim_end_matches('/'));
        match self.http.get(&url).call().and_then(|mut r| r.body_mut().read_json::<ComfyQueue>()) {
            // Only counts: the queue items contain prompts/workflows and are never forwarded.
            Ok(q) => ComfyUi { ok: true, running: q.queue_running.len() as u32, pending: q.queue_pending.len() as u32 },
            Err(_) => ComfyUi { ok: false, running: 0, pending: 0 },
        }
    }

    fn list_comfy(&self, base: &str) -> Cached {
        let base = base.trim_end_matches('/');
        let mut models: Vec<ModelEntry> = Vec::new();
        for folder in ["checkpoints", "diffusion_models"] {
            // Newer ComfyUI also gives file sizes; older ones only names.
            let sized = self
                .http
                .get(format!("{base}/experiment/models/{folder}"))
                .call()
                .and_then(|mut r| r.body_mut().read_json::<Vec<ComfyFile>>());
            let files = match sized {
                Ok(f) => f,
                Err(_) => self
                    .http
                    .get(format!("{base}/models/{folder}"))
                    .call()
                    .and_then(|mut r| r.body_mut().read_json::<Vec<String>>())
                    .unwrap_or_default()
                    .into_iter()
                    .map(|name| ComfyFile { name, size: 0 })
                    .collect(),
            };
            for f in files {
                let name = clean_model(f.name.trim_end_matches(".safetensors"));
                if models.len() < MAX_MODELS && !models.iter().any(|m| m.name == name) {
                    let vram_b = estimate(f.size);
                    models.push(ModelEntry { name, vram_b, vram_from: if vram_b.is_some() { "estimated".into() } else { String::new() }, loaded: false });
                }
            }
        }
        let caps = comfy_caps(&models);
        Cached { at: Some(Instant::now()), models, caps }
    }

    fn ollama(&self, base: &str) -> Ollama {
        let url = format!("{}/api/ps", base.trim_end_matches('/'));
        match self.http.get(&url).call().and_then(|mut r| r.body_mut().read_json::<OllamaPs>()) {
            Ok(ps) => Ollama {
                ok: true,
                models: ps.models.into_iter().take(16).map(|m| OllamaModel { name: clean_model(&m.name), vram_b: m.size_vram }).collect(),
            },
            Err(_) => Ollama { ok: false, models: vec![] },
        }
    }

    fn list_ollama(&self, base: &str) -> Cached {
        let url = format!("{}/api/tags", base.trim_end_matches('/'));
        let tags = self
            .http
            .get(&url)
            .call()
            .and_then(|mut r| r.body_mut().read_json::<OllamaTags>())
            .map(|t| t.models)
            .unwrap_or_default();
        let has = |c: &str| tags.iter().any(|t| t.capabilities.iter().any(|x| x == c));
        let mut caps = Vec::new();
        if tags.is_empty() || has("completion") || tags.iter().any(|t| t.capabilities.is_empty()) {
            caps.push("llm".to_string());
        }
        for c in ["vision", "embedding"] {
            if has(c) {
                caps.push(c.to_string());
            }
        }
        let models = tags
            .iter()
            .take(MAX_MODELS)
            .map(|t| ModelEntry { name: clean_model(&t.name), vram_b: estimate(t.size), vram_from: "estimated".into(), loaded: false })
            .collect();
        Cached { at: Some(Instant::now()), models, caps }
    }
}

pub fn port_open(addr: &str) -> bool {
    let addrs: Vec<SocketAddr> = match addr.to_socket_addrs() {
        Ok(a) => a.collect(),
        Err(_) => return false,
    };
    addrs.iter().any(|a| TcpStream::connect_timeout(a, Duration::from_millis(800)).is_ok())
}

/// Does this port answer on the address other machines use?
pub fn on_ip(ip: Option<IpAddr>, port: Option<u16>) -> bool {
    match (ip, port) {
        (Some(ip), Some(p)) => TcpStream::connect_timeout(&SocketAddr::new(ip, p), Duration::from_millis(500)).is_ok(),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(n: &str) -> ModelEntry {
        ModelEntry { name: n.into(), ..Default::default() }
    }

    #[test]
    fn comfy_capabilities_from_model_names() {
        assert_eq!(comfy_caps(&[m("Illustrious-XL-v2.0"), m("wan2.2_i2v_high_noise_14B")]), ["image", "video"]);
        assert_eq!(comfy_caps(&[m("wan2.2_t2v")]), ["video"]);
        assert_eq!(comfy_caps(&[]), ["image"]);
    }

    #[test]
    fn ports_and_estimates() {
        assert_eq!(url_port("http://127.0.0.1:8188/"), Some(8188));
        assert_eq!(url_port("http://localhost"), None);
        assert_eq!(estimate(0), None);
        assert_eq!(estimate(10), Some(12));
    }
}
