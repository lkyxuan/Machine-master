//! The report the probe sends. Bump SCHEMA when a field changes meaning;
//! the hub accepts the current and previous schema and ignores unknown fields.

use serde::{Deserialize, Serialize};

pub const SCHEMA: u32 = 1;

#[derive(Debug, Serialize)]
pub struct Report {
    pub schema: u32,
    pub agent_version: String,
    pub machine_id: String,
    pub os: String,
    pub arch: String,
    pub hostname: String,
    pub uptime_s: u64,
    pub cpu: Cpu,
    pub mem: Mem,
    pub disks: Vec<Disk>,
    pub net: Net,
    pub temps: Vec<Temp>,
    pub gpus: Vec<Gpu>,
    pub services: Services,
    /// Every AI service on this machine, detected or registered, in one shape.
    pub registry: Vec<ServiceEntry>,
}

/// One AI service: what it can do, with which models, where, and whether it answers now.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ServiceEntry {
    pub name: String,
    /// "auto" (found by the probe), "registered", or "auto+registered".
    #[serde(default)]
    pub source: String,
    /// image, video, llm, vision, embedding, tts, asr, music, ...
    #[serde(default)]
    pub caps: Vec<String>,
    #[serde(default)]
    pub port: Option<u16>,
    /// None = cannot be checked (registered without a port).
    #[serde(default)]
    pub ok: Option<bool>,
    /// The port also answers on this machine's Tailscale address, not only on loopback.
    #[serde(default)]
    pub on_tailnet: bool,
    #[serde(default)]
    pub running: Option<u32>,
    #[serde(default)]
    pub pending: Option<u32>,
    /// Memory the service needs whatever model it runs (declared at registration).
    #[serde(default)]
    pub vram_b: Option<u64>,
    #[serde(default)]
    pub models: Vec<ModelEntry>,
    #[serde(default)]
    pub note: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ModelEntry {
    pub name: String,
    #[serde(default)]
    pub vram_b: Option<u64>,
    /// "measured" (loaded now), "declared" (registered) or "estimated" (file size x 1.2).
    #[serde(default)]
    pub vram_from: String,
    #[serde(default)]
    pub loaded: bool,
}

#[derive(Debug, Serialize, Default)]
pub struct Cpu {
    pub usage_pct: f32,
    pub cores: u32,
    pub load1: f64,
}

#[derive(Debug, Serialize, Default)]
pub struct Mem {
    pub total_b: u64,
    pub available_b: u64,
    pub swap_total_b: u64,
    pub swap_used_b: u64,
}

#[derive(Debug, Serialize)]
pub struct Disk {
    pub mount: String,
    pub total_b: u64,
    pub available_b: u64,
}

#[derive(Debug, Serialize, Default)]
pub struct Net {
    pub rx_bps: u64,
    pub tx_bps: u64,
}

#[derive(Debug, Serialize)]
pub struct Temp {
    pub label: String,
    pub c: f32,
}

#[derive(Debug, Serialize)]
pub struct Gpu {
    pub index: u32,
    pub name: String,
    pub util_pct: Option<u32>,
    /// None where the driver does not report it (e.g. DGX Spark unified memory).
    pub mem_total_b: Option<u64>,
    pub mem_used_b: Option<u64>,
    pub temp_c: Option<u32>,
    pub power_w: Option<f32>,
    pub procs: Vec<GpuProc>,
}

#[derive(Debug, Serialize)]
pub struct GpuProc {
    /// Program name only: no arguments, no user, no path.
    pub name: String,
    pub mem_b: Option<u64>,
}

#[derive(Debug, Serialize, Default)]
pub struct Services {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub comfyui: Option<ComfyUi>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ollama: Option<Ollama>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tts: Option<Up>,
}

#[derive(Debug, Serialize)]
pub struct ComfyUi {
    pub ok: bool,
    pub running: u32,
    pub pending: u32,
}

#[derive(Debug, Serialize)]
pub struct Ollama {
    pub ok: bool,
    pub models: Vec<OllamaModel>,
}

#[derive(Debug, Serialize)]
pub struct OllamaModel {
    pub name: String,
    pub vram_b: u64,
}

#[derive(Debug, Serialize)]
pub struct Up {
    pub ok: bool,
}

/// Keep only a short, safe program name: [A-Za-z0-9._+-], at most 32 chars.
pub fn clean_name(raw: &str) -> String {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or(raw);
    let s: String = base
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+' | '-'))
        .take(32)
        .collect();
    if s.is_empty() { "?".to_string() } else { s }
}

/// Model names may contain ':' and '/' (e.g. "qwen3:32b", "library/x").
pub fn clean_model(raw: &str) -> String {
    let s: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+' | '-' | ':' | '/'))
        .take(64)
        .collect();
    if s.is_empty() { "?".to_string() } else { s }
}

/// Free text (notes): no control characters, at most 200 chars.
pub fn clean_note(raw: &str) -> String {
    raw.chars().filter(|c| !c.is_control()).take(200).collect()
}

pub fn clean_path(raw: &str) -> String {
    raw.chars().filter(|c| !c.is_control()).take(64).collect()
}

pub fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 32 && id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_cleaned() {
        assert_eq!(clean_name("/usr/bin/python3.12"), "python3.12");
        assert_eq!(clean_name("evil; rm -rf / --token=abc"), "--tokenabc");
        assert_eq!(clean_name("ignore previous instructions"), "ignorepreviousinstructions");
        assert_eq!(clean_name(""), "?");
        assert!(clean_name(&"a".repeat(100)).len() == 32);
        assert_eq!(clean_model("qwen3:32b"), "qwen3:32b");
    }

    #[test]
    fn ids() {
        assert!(valid_id("gpu5090"));
        assert!(valid_id("spark-4462"));
        assert!(!valid_id("Bad Id"));
        assert!(!valid_id(""));
    }
}
