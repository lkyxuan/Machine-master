//! Commands for people and scripts: `rigtower status|services|which|register|unregister|mcp`.
//! All of them talk to the probe already running on this machine.

use std::time::Duration;

use serde_json::{json, Value};

use crate::{local, mcp, pick};

pub const USAGE: &str = "ask the probe on this machine (add --json for raw data):
  rigtower status                        every machine
  rigtower services [--cap image]        every AI service
  rigtower which [--cap image] [--model wan] [--vram-gb 20]
  rigtower register --name kiki-voice --cap tts [--cap asr] [--port 8790] [--host 172.17.0.2]
                    [--vram-gb 5] [--model name[=GB]]... [--note text]
  rigtower unregister --name kiki-voice
  rigtower mcp                           read-only MCP server on stdio";

struct Args(Vec<(String, String)>);

impl Args {
    fn parse(a: &[String]) -> Result<Self, String> {
        let mut out = Vec::new();
        let mut it = a.iter();
        while let Some(k) = it.next() {
            let k = k.strip_prefix("--").ok_or(format!("unexpected {k}"))?;
            if !["json", "cap", "model", "vram-gb", "name", "port", "host", "note", "local-port"].contains(&k) {
                return Err(format!("unknown option --{k}"));
            }
            let v = if k == "json" { String::new() } else { it.next().ok_or(format!("--{k} needs a value"))?.clone() };
            out.push((k.to_string(), v));
        }
        Ok(Args(out))
    }
    fn get(&self, k: &str) -> Option<&str> {
        self.0.iter().find(|(a, _)| a == k).map(|(_, v)| v.as_str())
    }
    fn all<'a>(&'a self, k: &'a str) -> impl Iterator<Item = &'a str> {
        self.0.iter().filter(move |(a, _)| a == k).map(|(_, v)| v.as_str())
    }
}

fn to_bytes(gb: &str) -> Result<u64, String> {
    match gb.parse::<f64>() {
        Ok(g) if g > 0.0 && g < 1e6 => Ok((g * 1073741824.0) as u64),
        _ => Err(format!("{gb} is not a size in GB")),
    }
}

fn registration(a: &Args) -> Result<Value, String> {
    let name = a.get("name").ok_or("--name is needed")?;
    let mut models = Vec::new();
    for m in a.all("model") {
        models.push(match m.rsplit_once('=') {
            Some((n, g)) => json!({"name": n, "vram_b": to_bytes(g)?}),
            None => json!({"name": m}),
        });
    }
    Ok(json!({
        "name": name,
        "caps": a.all("cap").collect::<Vec<_>>(),
        "port": a.get("port").map(|p| p.parse::<u16>().map_err(|_| format!("bad port {p}"))).transpose()?,
        "host": a.get("host"),
        "vram_b": a.get("vram-gb").map(to_bytes).transpose()?,
        "models": models,
        "note": a.get("note").unwrap_or(""),
    }))
}

struct Probe {
    base: String,
    http: ureq::Agent,
}

impl Probe {
    fn new(port: u16) -> Self {
        let http = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(5))).http_status_as_error(false).build().into();
        Probe { base: format!("http://127.0.0.1:{port}"), http }
    }
    fn read(res: Result<ureq::http::Response<ureq::Body>, ureq::Error>) -> Result<Value, String> {
        let mut r = res.map_err(|e| format!("这台机器的 RigTower 探头没在运行（{e}）"))?;
        let ok = r.status().is_success();
        let v: Value = r.body_mut().read_json().map_err(|e| e.to_string())?;
        if ok { Ok(v) } else { Err(v["error"].as_str().unwrap_or("failed").to_string()) }
    }
    fn fleet(&self) -> Result<Value, String> {
        Self::read(self.http.get(format!("{}/v1/fleet", self.base)).call())
    }
    fn register(&self, r: &Value) -> Result<Value, String> {
        Self::read(self.http.post(format!("{}/v1/registered", self.base)).header("x-rigtower", "1").send_json(r))
    }
    fn unregister(&self, name: &str) -> Result<Value, String> {
        let name: String = name.chars().filter(|c| c.is_ascii_alphanumeric() || "._+-".contains(*c)).collect();
        Self::read(self.http.delete(format!("{}/v1/registered/{name}", self.base)).header("x-rigtower", "1").call())
    }
}

fn gb(v: &Value) -> String {
    v.as_u64().map_or("?".into(), |b| format!("{:.0}G", b as f64 / 1073741824.0))
}

fn words(v: &Value) -> String {
    v.as_array().map(|l| l.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(",")).unwrap_or_default()
}

fn age_line(v: &Value) {
    if v["hub_ok"] != true {
        match v["hub_data_age_s"].as_f64() {
            Some(s) => println!("! 总台连不上，下面其他机器是 {:.0} 分钟前的情况", s / 60.0),
            None => println!("! 还没连上过总台，只知道这台机器"),
        }
    }
}

fn print_status(v: &Value) {
    age_line(v);
    for m in v["machines"].as_array().unwrap_or(&vec![]) {
        println!("{} [{}]  CPU {}%  内存空 {}/{}", m["id"].as_str().unwrap_or("?"), m["status"].as_str().unwrap_or("?"), m["cpu_pct"], gb(&m["mem_available_b"]), gb(&m["mem_total_b"]));
        for g in m["gpus"].as_array().unwrap_or(&vec![]) {
            println!("  显卡 {}  占用 {}%  显存 {}/{}", g["name"].as_str().unwrap_or("?"), g["util_pct"], gb(&g["mem_used_b"]), gb(&g["mem_total_b"]));
        }
        for d in m["disks"].as_array().unwrap_or(&vec![]) {
            println!("  硬盘 {}  空 {}/{}", d["mount"].as_str().unwrap_or("?"), gb(&d["available_b"]), gb(&d["total_b"]));
        }
        for s in m["registry"].as_array().unwrap_or(&vec![]) {
            print_service(s);
        }
    }
}

fn print_service(s: &Value) {
    let ok = match s["ok"].as_bool() {
        Some(true) => "可用",
        Some(false) => "没响应",
        None => "没法检查",
    };
    let queue = if s["running"].is_null() { String::new() } else { format!("  在跑 {} 排队 {}", s["running"], s["pending"]) };
    println!("  服务 {} ({})  {ok}{queue}", s["name"].as_str().unwrap_or("?"), words(&s["caps"]));
}

fn print_services(v: &Value) {
    age_line(v);
    for s in v["services"].as_array().unwrap_or(&vec![]) {
        println!("{}", s["machine"].as_str().unwrap_or("?"));
        print_service(s);
        for m in s["models"].as_array().unwrap_or(&vec![]) {
            println!("    {}  要 {}{}", m["name"].as_str().unwrap_or("?"), gb(&m["vram_b"]), if m["loaded"] == true { "，已加载" } else { "" });
        }
    }
}

fn print_pick(v: &Value) {
    age_line(v);
    println!("推荐：{}", v["best"].as_str().unwrap_or("现在没有合适的"));
    for r in v["ranked"].as_array().unwrap_or(&vec![]) {
        println!("- {} {}：{}", r["machine"].as_str().unwrap_or("?"), r["service"].as_str().unwrap_or(""), words(&r["why"]).replace(',', "；"));
    }
    if let Some(h) = v["hint"].as_str() {
        println!("{h}");
    }
}

fn go(cmd: &str, rest: &[String]) -> Result<(), String> {
    let a = Args::parse(rest)?;
    let port = a.get("local-port").map(|p| p.parse().map_err(|_| "bad --local-port")).transpose()?.unwrap_or(local::DEFAULT_PORT);
    let probe = Probe::new(port);
    let show = |v: Value, f: fn(&Value)| if a.get("json").is_some() { println!("{v:#}") } else { f(&v) };
    match cmd {
        "mcp" => mcp::run(&|| probe.fleet()),
        "status" => show(probe.fleet()?, print_status),
        "services" => show(mcp::services(&probe.fleet()?, a.get("cap"), None), print_services),
        "which" => {
            let ask = pick::Ask { capability: a.get("cap").map(Into::into), model: a.get("model").map(Into::into), vram_b: a.get("vram-gb").map(to_bytes).transpose()? };
            show(pick::pick(&probe.fleet()?, &ask), print_pick)
        }
        "register" => {
            probe.register(&registration(&a)?)?;
            println!("登记好了，几秒后能查到。");
        }
        "unregister" => {
            probe.unregister(a.get("name").ok_or("--name is needed")?)?;
            println!("取消登记了。");
        }
        _ => return Err(format!("unknown command {cmd}\n{USAGE}")),
    }
    Ok(())
}

pub fn run(args: &[String]) -> i32 {
    match go(&args[0], &args[1..]) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("rigtower: {e}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn register_arguments() {
        let a: Vec<String> = ["--name", "voice", "--cap", "tts", "--cap", "asr", "--port", "8790", "--model", "f5:v1=4.5", "--model", "plain"].map(String::from).to_vec();
        let r = registration(&Args::parse(&a).unwrap()).unwrap();
        assert_eq!((r["caps"].clone(), r["port"].clone()), (json!(["tts", "asr"]), json!(8790)));
        assert_eq!((r["models"][0]["name"].clone(), r["models"][0]["vram_b"].clone()), (json!("f5:v1"), json!(4831838208u64)));
        assert!(Args::parse(&["--nope".into()]).is_err());
        assert!(registration(&Args::parse(&["--cap".into(), "x".into()]).unwrap()).is_err());
    }
}
