//! Mock servers that speak the control protocol, shared by the tests.
#![allow(dead_code)]

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

use craftlink::auth;
use serde_json::{Value, json};

pub const TPS: i64 = 254_016_000_000;
pub const TOKEN: &str = "abababababababababababababababababababababababababababababababab";
pub const EC_TOKEN: &str = "cdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcd";

pub type Log = Arc<Mutex<Vec<(String, Value)>>>;

/// How a mock server lets clients in.
#[derive(Clone, Copy, PartialEq)]
pub enum Auth {
    /// The challenge handshake (current apps).
    Handshake(&'static str),
    /// The token in each request (FilmCraft before the handshake).
    PerRequest(&'static str),
}

/// Starts a mock server; `handle(command, params)` answers each `engine.execute`.
pub fn serve(auth: Auth, mut handle: impl FnMut(&str, &Value) -> Result<Value, String> + Send + 'static) -> (String, Log) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap().to_string();
    let log: Log = Arc::default();
    let log2 = log.clone();
    std::thread::spawn(move || {
        for stream in l.incoming() {
            let mut s = stream.unwrap();
            let mut r = BufReader::new(s.try_clone().unwrap());
            let mut line = String::new();
            let (mut nonces, mut signed_in) = (None, false);
            while r.read_line(&mut line).unwrap_or(0) > 0 {
                let req: Value = serde_json::from_str(&line).unwrap();
                line.clear();
                let id = req["id"].clone();
                if let Auth::Handshake(t) = auth
                    && !signed_in
                {
                    let p = &req["params"];
                    let reply = match (req["method"].as_str(), nonces.take()) {
                        (Some("auth.challenge"), None) => {
                            let (c, n) = (p["clientNonce"].as_str().unwrap().to_string(), auth::nonce().unwrap());
                            let proof = auth::server_proof(t, &c, &n).unwrap();
                            let r = json!({"serverNonce": n, "serverProof": proof});
                            nonces = Some((c, n));
                            Some(r)
                        }
                        (Some("auth"), Some((c, n))) if p["proof"].as_str() == Some(&auth::client_proof(t, &c, &n).unwrap()) => {
                            signed_in = true;
                            Some(json!({"authenticated": true}))
                        }
                        _ => None,
                    };
                    let Some(r) = reply else {
                        writeln!(s, "{}", json!({"id": id, "ok": false, "error": "authentication required"})).unwrap();
                        break;
                    };
                    writeln!(s, "{}", json!({"id": id, "ok": true, "result": r})).unwrap();
                    continue;
                }
                if let Auth::PerRequest(t) = auth
                    && req["token"].as_str() != Some(t)
                {
                    writeln!(s, "{}", json!({"id": id, "ok": false, "error": "bad token, closing the connection"})).unwrap();
                    break;
                }
                assert_eq!(req["method"], "engine.execute");
                let cmd = req["params"]["command"].as_str().unwrap().to_string();
                let p = req["params"]["params"].clone();
                log2.lock().unwrap().push((cmd.clone(), p.clone()));
                let reply = match handle(&cmd, &p) {
                    Ok(v) => json!({"id": id, "ok": true, "result": v}),
                    Err(e) => json!({"id": id, "ok": false, "error": e}),
                };
                writeln!(s, "{reply}").unwrap();
            }
        }
    });
    (addr, log)
}

pub fn calls(log: &Log, cmd: &str) -> Vec<Value> {
    log.lock().unwrap().iter().filter(|(c, _)| c == cmd).map(|(_, p)| p.clone()).collect()
}

pub fn fake_effectcraft() -> (String, Log) {
    let mut queue: Vec<Value> = vec![json!({"id": 1, "statusLabel": "Queued", "outputPath": "/autre.mov"})];
    let mut polls = 0;
    serve(Auth::Handshake(EC_TOKEN), move |cmd, p| match cmd {
        "project.summary" => Ok(json!({"path": "/projets/fx.ecproj", "activeComp": 12})),
        "comp.info" => Ok(json!({"id": 12, "name": "plan.mov (FilmCraft 41)", "duration": 4.0})),
        "file.import" => Ok(json!({"items": [5]})),
        "comp.new" => Ok(json!({"comp": 12})),
        "layer.addItem" => Ok(json!({"layer": 1})),
        "layer.timeStretch" | "layer.timing" => Ok(Value::Null),
        "renderQueue.list" => {
            // The render goes through "Rendering" before "Done".
            if queue.iter().any(|i| i["statusLabel"] == "Rendering") {
                polls += 1;
                if polls >= 2 {
                    for i in queue.iter_mut().filter(|i| i["statusLabel"] == "Rendering") {
                        std::fs::write(i["outputPath"].as_str().unwrap(), b"mov").unwrap();
                        i["statusLabel"] = json!("Done");
                    }
                    return Ok(json!({"items": queue, "rendering": false, "progress": null}));
                }
                return Ok(json!({"items": queue, "rendering": true, "progress": {"done": 50, "total": 100}}));
            }
            Ok(json!({"items": queue, "rendering": false, "progress": null}))
        }
        "renderQueue.setRender" => {
            let id = p["item"].as_u64();
            for i in queue.iter_mut().filter(|i| i["id"].as_u64() == id) {
                i["statusLabel"] = json!(if p["render"] == true { "Queued" } else { "Unqueued" });
            }
            Ok(json!({}))
        }
        "renderQueue.add" => {
            queue.push(json!({"id": 2, "statusLabel": "Queued", "outputPath": p["output"]}));
            Ok(json!({"item": 2}))
        }
        "renderQueue.render" => {
            polls = 0;
            for i in queue.iter_mut().filter(|i| i["statusLabel"] == "Queued") {
                assert_eq!(i["id"], 2, "only craftlink's item may render");
                i["statusLabel"] = json!("Rendering");
            }
            Ok(json!({"rendering": true, "items": []}))
        }
        "renderQueue.remove" => {
            queue.retain(|i| i["id"] != p["item"]);
            Ok(json!({}))
        }
        other => Err(format!("unknown command {other}")),
    })
}
