//! Read-only status of local AI services. Each is off unless set in the config.
//! Only status endpoints are read; nothing is ever submitted, unloaded or changed.

use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::time::Duration;

use serde::Deserialize;

use crate::report::{clean_model, ComfyUi, Ollama, OllamaModel, Services as Out, Up};

#[derive(Debug, Deserialize, Default)]
pub struct ServicesConfig {
    /// e.g. "http://127.0.0.1:8188"
    pub comfyui_url: Option<String>,
    /// e.g. "http://127.0.0.1:11434"
    pub ollama_url: Option<String>,
    /// e.g. "127.0.0.1:8790" (only checks the port answers)
    pub tts_addr: Option<String>,
}

pub struct Services {
    cfg: ServicesConfig,
    http: ureq::Agent,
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

impl Services {
    pub fn new(cfg: ServicesConfig) -> Self {
        let http: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_millis(1500)))
            .build()
            .into();
        Services { cfg, http }
    }

    pub fn read(&self) -> Out {
        Out {
            comfyui: self.cfg.comfyui_url.as_deref().map(|u| self.comfyui(u)),
            ollama: self.cfg.ollama_url.as_deref().map(|u| self.ollama(u)),
            tts: self.cfg.tts_addr.as_deref().map(|a| Up { ok: port_open(a) }),
        }
    }

    fn comfyui(&self, base: &str) -> ComfyUi {
        let url = format!("{}/queue", base.trim_end_matches('/'));
        match self.http.get(&url).call().and_then(|mut r| r.body_mut().read_json::<ComfyQueue>()) {
            // Only counts: the queue items contain prompts/workflows and are never forwarded.
            Ok(q) => ComfyUi { ok: true, running: q.queue_running.len() as u32, pending: q.queue_pending.len() as u32 },
            Err(_) => ComfyUi { ok: false, running: 0, pending: 0 },
        }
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
}

fn port_open(addr: &str) -> bool {
    let addrs: Vec<SocketAddr> = match addr.to_socket_addrs() {
        Ok(a) => a.collect(),
        Err(_) => return false,
    };
    addrs.iter().any(|a| TcpStream::connect_timeout(a, Duration::from_millis(800)).is_ok())
}
