//! "Which machine suits this job?" Plain rules over the fleet view, with the reasons, so the
//! AI (or person) asking can judge. Nothing is reserved or started.

use serde_json::{json, Value};

const GB: f64 = 1073741824.0;

#[derive(Default, Debug)]
pub struct Ask {
    pub capability: Option<String>,
    pub model: Option<String>,
    pub vram_b: Option<u64>,
}

fn gb(b: u64) -> String {
    format!("{:.1} GB", b as f64 / GB)
}

/// (total, free, kind) of the memory models run in.
fn model_memory(m: &Value) -> Option<(u64, u64, &'static str)> {
    let gpus = m["gpus"].as_array().map(Vec::as_slice).unwrap_or(&[]);
    let card = gpus
        .iter()
        .filter_map(|g| Some((g["mem_total_b"].as_u64()?, g["mem_used_b"].as_u64().unwrap_or(0))))
        .max_by_key(|(t, u)| t.saturating_sub(*u));
    if let Some((t, u)) = card {
        return Some((t, t.saturating_sub(u), "显存"));
    }
    let unified = !gpus.is_empty() || (m["os"] == "macos" && m["arch"] == "aarch64");
    unified.then(|| Some((m["mem_total_b"].as_u64()?, m["mem_available_b"].as_u64()?, "统一内存"))).flatten()
}

fn judge(m: &Value, svc: Option<&Value>, ask: &Ask) -> Option<(i64, Value)> {
    let mut why: Vec<String> = Vec::new();
    let mut score: i64 = 0;
    let mut can = "yes";
    let mut block = |why: &mut Vec<String>, s: String| {
        why.push(s);
        can = "no";
    };

    let mut need = ask.vram_b.map(|v| (v, "你给的".to_string()));
    let mut model_name = Value::Null;
    let mut loaded = false;
    if let Some(s) = svc {
        if let Some(q) = &ask.model {
            let q = q.to_lowercase();
            let hit = s["models"].as_array()?.iter().find(|x| x["name"].as_str().unwrap_or("").to_lowercase().contains(&q))?;
            model_name = hit["name"].clone();
            loaded = hit["loaded"] == true;
            if let (None, Some(v)) = (&need, hit["vram_b"].as_u64()) {
                let from = match hit["vram_from"].as_str() {
                    Some("measured") => "实测",
                    Some("declared") => "登记的",
                    _ => "按文件大小估的",
                };
                need = Some((v, from.into()));
            }
        }
        if let (None, Some(v)) = (&need, s["vram_b"].as_u64()) {
            need = Some((v, "登记的".into()));
        }
        match s["ok"].as_bool() {
            Some(true) => score += 40,
            Some(false) => block(&mut why, "服务现在没有响应".into()),
            None => why.push("服务状态没法自动检查".into()),
        }
        if s["on_tailnet"] != true {
            why.push("只在它本机能访问，别的机器连不上这个端口".into());
            score -= 10;
        }
        let (run, wait) = (s["running"].as_u64().unwrap_or(0), s["pending"].as_u64().unwrap_or(0));
        if run + wait > 0 {
            why.push(format!("在跑 {run} 个，排队 {wait} 个"));
            score -= 15 + 5 * wait.min(10) as i64;
        }
    }

    match m["status"].as_str() {
        Some("online") => score += 100,
        _ => block(&mut why, match m["last_seen_s"].as_f64() {
            Some(s) => format!("{:.0} 分钟没有上报，可能不在线", s / 60.0),
            None => "从来没有上报过".into(),
        }),
    }
    if m["dispatch"] == "readonly" {
        why.push("这台设成了只看，不派活".into());
        score -= 60;
    }

    match (model_memory(m), &need) {
        (Some((total, free, kind)), Some((n, from))) => {
            if loaded {
                why.push(format!("模型已经加载在{kind}里"));
                score += 30;
            } else if *n > total {
                block(&mut why, format!("要 {}（{from}），总共只有 {} {kind}", gb(*n), gb(total)));
            } else if *n > free {
                why.push(format!("要 {}（{from}），现在只空 {} {kind}，要先腾", gb(*n), gb(free)));
                score -= 25;
            } else {
                why.push(format!("要 {}（{from}），现在空 {} {kind}", gb(*n), gb(free)));
                score += 20;
            }
        }
        (Some((total, free, kind)), None) => why.push(format!("不知道要多少显存；{kind}空 {} / 共 {}", gb(free), gb(total))),
        (None, Some((n, _))) => block(&mut why, format!("要 {}，这台没有能跑模型的显卡", gb(*n))),
        (None, None) => {}
    }
    if let Some(u) = m["gpus"].as_array().and_then(|g| g.iter().filter_map(|g| g["util_pct"].as_i64()).max()) {
        why.push(format!("显卡占用 {u}%"));
        score -= u / 5;
    }
    if can == "no" {
        score -= 1000;
    }

    let mut out = json!({"machine": m["id"], "name": m["name"], "can_run_now": can, "good_at": m["good_at"], "why": why});
    if m["dispatch"] == "readonly" {
        out["look_only"] = json!(true);
    }
    if let Some(s) = svc {
        out["service"] = s["name"].clone();
        out["model"] = model_name;
        if s["note"].as_str().is_some_and(|n| !n.is_empty()) {
            out["note"] = s["note"].clone();
        }
        if let (true, Some(ip), Some(p)) = (s["on_tailnet"] == true, m["address"].as_str(), s["port"].as_u64()) {
            out["url"] = json!(if ip.contains(':') { format!("http://[{ip}]:{p}") } else { format!("http://{ip}:{p}") });
        }
    }
    Some((score, out))
}

pub fn pick(view: &Value, ask: &Ask) -> Value {
    let empty = vec![];
    let machines = view["machines"].as_array().unwrap_or(&empty);
    let cap = ask.capability.as_ref().map(|c| c.trim().to_lowercase()).filter(|c| !c.is_empty());
    let by_service = cap.is_some() || ask.model.is_some();
    let mut ranked: Vec<(i64, Value)> = Vec::new();
    let mut others: Vec<(i64, Value)> = Vec::new();
    for m in machines {
        let mut has = false;
        if by_service {
            for s in m["registry"].as_array().unwrap_or(&empty) {
                let fits = cap.as_ref().is_none_or(|c| s["caps"].as_array().is_some_and(|l| l.iter().any(|x| x == c.as_str())));
                if let Some(r) = fits.then(|| judge(m, Some(s), ask)).flatten() {
                    has = true;
                    ranked.push(r);
                }
            }
        }
        if !has && (!by_service || ask.vram_b.is_some()) {
            let hw = judge(m, None, ask);
            if by_service { others.extend(hw) } else { ranked.extend(hw) }
        }
    }
    let sorted = |mut v: Vec<(i64, Value)>| {
        v.sort_by_key(|(s, _)| -s);
        v.into_iter().map(|(_, x)| x).collect::<Vec<_>>()
    };
    let ranked = sorted(ranked);
    let best = ranked.iter().find(|x| x["can_run_now"] == "yes" && x["look_only"] != true).map(|x| x["machine"].clone());
    let mut out = json!({"best": best, "ranked": ranked, "hub_ok": view["hub_ok"], "hub_data_age_s": view["hub_data_age_s"]});
    if by_service && ask.vram_b.is_some() {
        out["no_such_service_but_hardware"] = json!(sorted(others));
    }
    if by_service && out["ranked"].as_array().is_some_and(Vec::is_empty) {
        out["hint"] = json!("没有机器登记过这样的服务或模型。用 services 看看都登记了什么。");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const G: u64 = 1 << 30;

    fn view(used: u64, pending: u64) -> Value {
        json!({"hub_ok": true, "hub_data_age_s": 1.0, "machines": [
            {"id": "gpu5090", "name": "5090", "address": "100.64.0.2", "status": "online", "last_seen_s": 1.0, "dispatch": "ok",
             "os": "linux", "arch": "x86_64", "mem_total_b": 128*G, "mem_available_b": 120*G,
             "gpus": [{"mem_total_b": 32*G, "mem_used_b": used, "util_pct": 0}],
             "registry": [{"name": "comfyui", "caps": ["image", "video"], "ok": true, "on_tailnet": true, "port": 8188, "running": pending.min(1), "pending": pending,
                           "models": [{"name": "wan2.2_i2v", "vram_b": 17*G, "vram_from": "estimated", "loaded": false}]}]},
            {"id": "spark", "name": "Spark", "address": "100.64.0.3", "status": "online", "last_seen_s": 1.0, "dispatch": "ok",
             "os": "linux", "arch": "aarch64", "mem_total_b": 121*G, "mem_available_b": 112*G,
             "gpus": [{"mem_total_b": null, "mem_used_b": null, "util_pct": 0}],
             "registry": [{"name": "comfyui", "caps": ["image"], "ok": true, "on_tailnet": true, "port": 8188, "running": 0, "pending": 0, "models": []}]},
        ]})
    }

    fn ask(c: Option<&str>, m: Option<&str>, v: Option<u64>) -> Ask {
        Ask { capability: c.map(Into::into), model: m.map(Into::into), vram_b: v }
    }

    #[test]
    fn busy_machine_loses_and_idle_wins() {
        assert_eq!(pick(&view(29 * G, 4), &ask(Some("image"), None, None))["best"], "spark");
        let r = pick(&view(0, 0), &ask(Some("video"), Some("WAN2.2"), None));
        assert_eq!((r["best"].clone(), r["ranked"][0]["url"].clone()), (json!("gpu5090"), json!("http://100.64.0.2:8188")));
        assert_eq!(r["ranked"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn too_big_for_the_card_goes_to_unified_memory() {
        let r = pick(&view(0, 0), &ask(None, None, Some(60 * G)));
        assert_eq!(r["best"], "spark");
        assert_eq!(r["ranked"][1]["can_run_now"], "no");
    }

    #[test]
    fn offline_is_never_best_and_unknown_service_says_so() {
        let mut v = view(0, 0);
        v["machines"][0]["status"] = json!("unknown");
        v["machines"][0]["last_seen_s"] = json!(600);
        let r = pick(&v, &ask(Some("video"), None, None));
        assert_eq!(r["best"], Value::Null);
        assert_eq!(r["ranked"][0]["can_run_now"], "no");
        assert!(pick(&v, &ask(Some("music"), None, None))["hint"].is_string());
    }

    #[test]
    fn look_only_machine_is_listed_but_never_best() {
        let mut v = view(0, 0);
        v["machines"][0]["dispatch"] = json!("readonly");
        let r = pick(&v, &ask(Some("video"), None, None));
        assert_eq!((r["best"].clone(), r["ranked"][0]["machine"].clone()), (Value::Null, json!("gpu5090")));
    }

    #[test]
    fn machine_without_the_service_is_offered_as_hardware() {
        let r = pick(&view(0, 0), &ask(Some("video"), None, Some(20 * G)));
        assert_eq!(r["no_such_service_but_hardware"][0]["machine"], "spark");
    }
}
