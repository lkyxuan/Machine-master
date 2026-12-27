//! The local door, on 127.0.0.1 only: ask this machine about all machines, and register
//! services that run here. Other machines cannot reach it; web pages cannot use it (the Host
//! must be loopback, writes need a custom header, no CORS).

use std::net::IpAddr;
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};
use tiny_http::{Header, Method, Request, Response, Server};

use crate::fleet::{now, Fleet};
use crate::registry::{Registration, Registry};

pub const DEFAULT_PORT: u16 = 8786;

pub struct Shared {
    pub fleet: Fleet,
    pub registry: Registry,
    pub own_ip: Option<IpAddr>,
}

fn header<'a>(r: &'a Request, name: &str) -> Option<&'a str> {
    r.headers().iter().find(|h| h.field.as_str().as_str().eq_ignore_ascii_case(name)).map(|h| h.value.as_str())
}

fn allowed_host(host: Option<&str>, port: u16) -> bool {
    host.is_some_and(|h| h == format!("127.0.0.1:{port}") || h == format!("localhost:{port}"))
}

fn answer(req: &mut Request, port: u16, st: &Mutex<Shared>) -> (u16, Value) {
    if !allowed_host(header(req, "host"), port) {
        return (403, json!({"error": "loopback only"}));
    }
    let path = req.url().split('?').next().unwrap_or("").to_string();
    let write = *req.method() != Method::Get;
    if write && header(req, "x-rigtower") != Some("1") {
        return (403, json!({"error": "missing x-rigtower header"}));
    }
    let lock = || st.lock().unwrap_or_else(|e| e.into_inner());
    match (req.method().clone(), path.as_str()) {
        (Method::Get, "/v1/fleet") => (200, lock().fleet.view(now())),
        (Method::Get, "/v1/registered") => (200, json!({"services": lock().registry.list})),
        (Method::Post, "/v1/registered") => {
            let mut body = String::new();
            use std::io::Read;
            if req.as_reader().take(64 * 1024).read_to_string(&mut body).is_err() {
                return (422, json!({"error": "bad body"}));
            }
            match serde_json::from_str::<Registration>(&body) {
                Ok(r) => match lock().registry.put(r) {
                    Ok(()) => (200, json!({"ok": true})),
                    Err(e) => (422, json!({"error": e})),
                },
                Err(e) => (422, json!({"error": e.to_string()})),
            }
        }
        (Method::Delete, p) if p.starts_with("/v1/registered/") => match lock().registry.remove(&p["/v1/registered/".len()..]) {
            Ok(true) => (200, json!({"ok": true})),
            Ok(false) => (404, json!({"error": "no registered service with that name"})),
            Err(e) => (500, json!({"error": e})),
        },
        _ => (404, json!({"error": "not found"})),
    }
}

pub fn serve(port: u16, st: Arc<Mutex<Shared>>) {
    let server = match Server::http(("127.0.0.1", port)) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("rigtower-agent: cannot listen on 127.0.0.1:{port}: {e}; local questions are off, reporting goes on");
            return;
        }
    };
    std::thread::spawn(move || {
        for mut req in server.incoming_requests() {
            let (code, body) = answer(&mut req, port, &st);
            let json = Header::from_bytes("content-type", "application/json; charset=utf-8").expect("static header");
            let _ = req.respond(Response::from_string(body.to_string()).with_status_code(code).with_header(json));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_door() {
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let dir = std::env::temp_dir().join(format!("rigtower-local-{port}"));
        std::fs::create_dir_all(&dir).unwrap();
        let st = Arc::new(Mutex::new(Shared { fleet: Fleet::load(None, "me"), registry: Registry::load(Some(dir.join("services.json"))), own_ip: None }));
        serve(port, st);
        let http: ureq::Agent = ureq::Agent::config_builder().http_status_as_error(false).build().into();
        let base = format!("http://127.0.0.1:{port}");
        assert_eq!(http.get(format!("{base}/v1/fleet")).call().unwrap().status(), 200);
        assert_eq!(http.get(format!("{base}/v1/fleet")).header("Host", "evil.example").call().unwrap().status(), 403);
        let reg = json!({"name": "voice", "caps": ["tts"], "port": 8790});
        assert_eq!(http.post(format!("{base}/v1/registered")).send_json(&reg).unwrap().status(), 403);
        assert_eq!(http.post(format!("{base}/v1/registered")).header("x-rigtower", "1").send_json(&reg).unwrap().status(), 200);
        let mut r = http.get(format!("{base}/v1/registered")).call().unwrap();
        assert_eq!(r.body_mut().read_json::<Value>().unwrap()["services"][0]["name"], "voice");
        assert_eq!(http.delete(format!("{base}/v1/registered/voice")).header("x-rigtower", "1").call().unwrap().status(), 200);
        assert_eq!(http.delete(format!("{base}/v1/registered/voice")).header("x-rigtower", "1").call().unwrap().status(), 404);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
