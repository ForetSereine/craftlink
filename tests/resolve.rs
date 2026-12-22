//! The real Lua script, run by LuaJIT against a stand-in for free Resolve (`fake_resolve.lua`),
//! driven by the real client, the exchanges with a mock EffectCraft, and the MCP server.

use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use craftlink::control::Client;
use craftlink::effectcraft::{EffectCraft, RenderOptions};
use craftlink::resolve::Resolve;
use craftlink::resolve_push::{self, Links};
use craftlink::filmcraft::FilmCraft;
use craftlink::timeline_push::{self, Count};
use mlua::Lua;
use serde_json::{Value, json};

mod common;
use common::*;

struct Fake {
    dir: PathBuf,
    rs: Resolve,
    lua: Option<std::thread::JoinHandle<()>>,
}

impl Fake {
    fn start(name: &str, setup: &'static str) -> Self {
        let dir = std::env::temp_dir().join(format!("craftlink-resolve-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let rs = Resolve::new(dir.join("shared é"));
        let script = rs.install(&dir.join("Scripts")).unwrap();
        assert!(rs.call("status", json!({})).unwrap_err().to_string().contains("never ran"));
        let script = std::fs::read_to_string(script).unwrap();
        let lua = std::thread::spawn(move || {
            let lua = unsafe { Lua::unsafe_new() };
            let bmd = lua.create_table().unwrap();
            bmd.set("wait", lua.create_function(|_, s: f64| { std::thread::sleep(Duration::from_secs_f64(s / 10.0)); Ok(()) }).unwrap()).unwrap();
            lua.globals().set("bmd", bmd).unwrap();
            lua.load(setup).exec().unwrap();
            lua.load(include_str!("fake_resolve.lua")).exec().unwrap();
            lua.load(script).exec().unwrap();
        });
        let t0 = Instant::now();
        while rs.check().is_err() {
            assert!(t0.elapsed() < Duration::from_secs(5), "the script did not start");
            std::thread::sleep(Duration::from_millis(20));
        }
        Self { dir, rs, lua: Some(lua) }
    }

    fn stop(mut self) {
        self.rs.call("stop", json!({})).unwrap();
        self.lua.take().unwrap().join().unwrap();
        assert!(self.rs.check().unwrap_err().to_string().contains("not running"));
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

const AT_60: &str = "FPS, ZERO, INCLUSIVE, SPEED_API = 60, 216000, true, true";

#[test]
fn reads_the_timeline_and_text_survives() {
    let f = Fake::start("read", AT_60);
    let s = f.rs.call("status", json!({})).unwrap();
    assert_eq!((s["project"].as_str(), s["studio"].as_bool(), s["files"].as_str()), (Some("Édit 🎬"), Some(false), Some("fusion")));
    let t = f.rs.call("timeline", json!({})).unwrap();
    assert_eq!((t["fps"].as_f64(), t["width"].as_u64(), t["playhead_frame"].as_i64()), (Some(60.0), Some(1920), Some(120)));
    let a = &t["clips"][0];
    assert_eq!((a["start"].as_f64(), a["duration"].as_f64(), a["source_in"].as_f64(), a["speed"].as_f64()), (Some(1.0), Some(2.0), Some(1.0), Some(0.25)));
    assert_eq!(t["clips"].as_array().unwrap().len(), 2);
    assert_eq!(f.rs.call("timeline", json!({"to": 0})).unwrap()["clips"], json!([]));
    assert!(f.rs.call("nope", json!({})).unwrap_err().to_string().contains("unknown operation"));
    f.stop();
}

/// Without the 21.1 speed functions, the speed comes from the source range.
#[test]
fn works_out_the_speed_on_older_versions() {
    let f = Fake::start("speed", "FPS, ZERO, INCLUSIVE, SPEED_API = 60, 216000, true, false");
    let t = f.rs.call("timeline", json!({})).unwrap();
    assert_eq!((t["clips"][0]["speed"].as_f64(), t["clips"][0]["speed_from"].as_str()), (Some(0.25), Some("estimated")));
    assert_eq!(t["clips"][1]["speed"].as_f64(), Some(1.0)); // 59 frames apart for 60 shown
    let e = f.rs.call("edit", json!({"ids": ["clip-a"], "speed": 0.5, "enabled": false, "properties": {"ZoomX": 1.2, "Nope": 1}})).unwrap();
    assert_eq!(e["clips"][0]["enabled"], false);
    assert_eq!(e["clips"][0]["refused"].as_array().unwrap().len(), 2);
    f.stop();
}

fn places(name: &str, setup: &'static str) {
    let f = Fake::start(name, setup);
    let r = f.rs.call("place", json!({"bin": "Clips/Asuna", "clips": [
        {"path": "/media/x.mp4", "at": 10.0, "in": 0.5, "duration": 1.5, "track": 4},
        {"path": "/media/x.mp4", "at": 11.5, "duration": 0.5, "track": 4},
        {"path": "/media/x.mp4", "at": 11.0, "duration": 1.0, "track": 4},
        {"path": "/media/missing.mp4", "at": 30.0},
        {"path": "/media/x.mp4", "at": 40.0, "in": 1000.0, "duration": 5.0},
    ]})).unwrap();
    let c = r["clips"].as_array().unwrap();
    for (i, want) in [(0, (10.0, 1.5, 4)), (1, (11.5, 0.5, 4))] {
        assert_eq!((c[i]["start"].as_f64().unwrap(), c[i]["duration"].as_f64().unwrap(), c[i]["track"].as_i64().unwrap()), want, "{}", c[i]);
        assert!(c[i]["warning"].is_null());
    }
    assert_eq!(c[0]["source_in"], 0.5);
    assert!(c[2]["error"].as_str().unwrap().contains("already holds"), "{}", c[2]);
    assert!(c[3]["error"].as_str().unwrap().contains("did not import"));
    assert!(c[4]["error"].as_str().unwrap().contains("too short"));
    let m = f.rs.call("media", json!({"search": "asuna/x"})).unwrap();
    assert_eq!(m["clips"].as_array().unwrap().len(), 1, "imported once: {m}");
    f.stop();
}

/// Whether Resolve counts endFrame is found out on the first clip.
#[test]
fn places_exact_lengths_whichever_way_resolve_counts() {
    places("incl", AT_60);
    places("excl", "FPS, ZERO, INCLUSIVE, SPEED_API = 60, 216000, false, true");
}

#[test]
fn markers_keep_the_persons_own() {
    let f = Fake::start("markers", AT_60);
    for beats in [vec![1.0, 1.5, 2.0], vec![0.5, 3.0]] {
        let list: Vec<Value> = beats.iter().map(|b| json!({"at": b, "color": "Cyan"})).collect();
        f.rs.call("markers", json!({"replace": true, "markers": list})).unwrap();
    }
    let t = f.rs.call("timeline", json!({})).unwrap();
    // 0.5 s is frame 30, where the person's own marker already is.
    let got: Vec<_> = t["markers"].as_array().unwrap().iter().map(|m| (m["at"].as_f64().unwrap(), m["mine"] == true)).collect();
    assert_eq!(got, [(0.5, false), (3.0, true)]);
    f.stop();
}

#[test]
fn round_trip_with_effectcraft() {
    let f = Fake::start("trip", AT_60);
    let (addr, log) = fake_effectcraft();
    let mut ec = EffectCraft(Client::new("EffectCraft", addr, Some(EC_TOKEN.into())));
    let links = f.dir.join("links.json");

    // Both clips in one comp: the first at 25%, the second 2 s later.
    let ids = ["clip-a".to_string(), "clip-b".to_string()];
    let s = resolve_push::to_effectcraft(&f.rs, &mut ec, &mut Links::load(&links).unwrap(), &ids, true).unwrap();
    assert_eq!((s.len(), s[0].at, s[0].duration), (1, 1.0, 3.0));
    let new = &calls(&log, "comp.new")[0];
    assert_eq!((new["width"].as_u64(), new["frameRate"].as_f64(), new["duration"].as_f64()), (Some(1920), Some(60.0), Some(3.0)));
    assert_eq!(calls(&log, "layer.timeStretch")[0]["percent"], 400.0);
    let t = &calls(&log, "layer.timing")[0];
    assert_eq!((t["start"].as_f64(), t["in"].as_f64(), t["out"].as_f64()), (Some(-4.0), Some(0.0), Some(2.0)));
    let b = calls(&log, "layer.addItem").pop().unwrap();
    assert_eq!((b["time"].as_f64(), b["in"].as_f64(), b["out"].as_f64()), (Some(2.0), Some(2.0), Some(3.0)));

    // Back: the mock's comp 12 has another name, so tie it as `to_effectcraft` would.
    let mut l = Links::load(&links).unwrap();
    l.links[0].ec_comp_name = "plan.mov (FilmCraft 41)".into();
    let opts = RenderOptions { format: "prores".into(), prores_profile: None, alpha: false, timeout: Duration::from_secs(10) };
    let out = f.dir.join("renders");
    let d = resolve_push::to_resolve(&f.rs, &mut ec, &mut l, None, None, &opts, &out, |_| {}).unwrap();
    let c = d.clip.unwrap();
    assert_eq!((d.done, c["start"].as_f64(), c["track"].as_i64()), ("placed", Some(1.0), Some(3)));
    let again = resolve_push::to_resolve(&f.rs, &mut ec, &mut Links::load(&links).unwrap(), None, None, &opts, &out, |_| {}).unwrap();
    assert_eq!(again.done, "updated");
    assert_ne!(again.render, d.render);
    let t = f.rs.call("timeline", json!({"track": 3})).unwrap();
    assert_eq!((t["clips"].as_array().unwrap().len(), t["clips"][0]["path"].as_str()), (1, Some(again.render.as_str())));
    f.stop();
}

/// The sequence arrives as a new timeline, and what does not go through is told, not passed over.
#[test]
fn filmcraft_sequence_becomes_a_timeline() {
    let f = Fake::start("fromfc", AT_60);
    let t = |s: f64| (s * TPS as f64) as i64;
    let clip = |id: u64, item: u64, name: &str, at: [f64; 3], speed: f64, more: Value| {
        let mut c = json!({"clip": id, "item": item, "name": name, "start": t(at[0]), "duration": t(at[1]), "sourceIn": t(at[2]), "speed": speed, "reverse": false, "enabled": true, "gainDb": 0.0, "effects": []});
        c.as_object_mut().unwrap().extend(more.as_object().cloned().unwrap_or_default());
        c
    };
    // (clip, size, scale to frame, effect values): the same clips for sequence.inspect and for the OTIO.
    let v1 = [
        (clip(1, 10, "a", [0.0, 2.0, 1.0], 1.0, json!({"link": 9})), [1920, 1080], false, json!([])),
        (clip(2, 11, "rife short", [2.0, 1.0, 0.25], 0.25, json!({"effects": [{"effect": "gaussian_blur", "enabled": true}]})), [1280, 720], true, json!([])),
        (clip(3, 10, "back", [4.0, 1.0, 3.0], 1.0, json!({"reverse": true})), [1920, 1080], false, json!([])),
        (clip(8, 10, "slow back", [5.0, 0.5, 3.0], 0.3, json!({"reverse": true})), [1920, 1080], false, json!([])),
        (clip(4, 14, "lost", [30.0, 1.0, 0.0], 1.0, json!({})), [1920, 1080], false, json!([])),
    ];
    // A quarter turn around the top left corner of a 576 x 576 picture, at 200%.
    let motion = json!([{"effect": "motion", "enabled": true, "params": {"position": {"keyframes": [], "value": {"Vec2": {"x": 960.0, "y": 540.0}}}, "anchor": {"keyframes": [], "value": {"Vec2": {"x": 0.0, "y": 0.0}}},
        "scale": {"keyframes": [{"time": 0, "value": {"Float": 200.0}}, {"time": 9, "value": {"Float": 300.0}}], "value": {"Float": 100.0}}, "rotation": {"keyframes": [], "value": {"Float": 90.0}}, "uniform_scale": {"keyframes": [], "value": {"Bool": true}}}},
        {"effect": "opacity", "enabled": true, "params": {"opacity": {"keyframes": [], "value": {"Float": 40.0}}, "blend": {"keyframes": [], "value": {"Choice": 8}}}}]);
    let v2 = [(clip(5, 12, "Titre", [0.0, 1.0, 0.0], 1.0, json!({})), [1920, 1080], false, json!([])), (clip(6, 10, "turned", [1.5, 7.0, 0.0], 1.0, json!({})), [576, 576], false, motion)];
    let a1 = [(clip(7, 10, "a", [0.0, 2.0, 1.0], 1.0, json!({"link": 9, "gainDb": -3.0})), [0, 0], false, json!([{"effect": "volume", "enabled": true, "params": {"level": {"keyframes": [], "value": {"Float": -3.0}}}}, {"effect": "panner", "enabled": true, "params": {"balance": {"keyframes": [], "value": {"Float": 20.0}}}}]))];
    let items = |l: &[(Value, [i32; 2], bool, Value)]| l.iter().map(|c| c.0.clone()).collect::<Vec<_>>();
    let seq = json!({"id": 3, "name": "Montage", "settings": {"width": 1920, "height": 1080, "frame_rate": {"num": 60, "den": 1}},
        "video": [{"name": "V1", "items": items(&v1), "transitions": [{}]}, {"name": "V2", "items": items(&v2), "enabled": false}], "audio": [{"name": "A1", "items": items(&a1)}],
        "markers": [{"start": TPS, "duration": 0, "name": "drop", "comment": "", "color": "Rose"}]});
    let track = |kind: &str, l: &[(Value, [i32; 2], bool, Value)]| {
        let mut c = vec![json!({"OTIO_SCHEMA": "Gap.1", "metadata": {}})];
        c.extend(l.iter().map(|(c, [w, h], fit, fx)| json!({"OTIO_SCHEMA": "Clip.2", "name": c["name"], "active_media_reference_key": "DEFAULT_MEDIA",
            "media_references": {"DEFAULT_MEDIA": {"metadata": {"filmcraft": {"info": {"video": {"width": w, "height": h}}}}}}, "metadata": {"filmcraft": {"source_in_ticks": c["sourceIn"], "scale_to_frame": fit, "effects": fx}}})));
        json!({"kind": kind, "children": c})
    };
    let otio = json!({"tracks": {"children": [track("Video", &v1), track("Video", &v2), track("Audio", &a1)]}}).to_string();
    let (addr, _) = serve(Auth::Handshake(TOKEN), move |cmd, p| match cmd {
        "sequence.inspect" => Ok(seq.clone()),
        "media.status" => Ok(json!([{"path": match p["item"].as_u64() { Some(10) => json!("/media/a.mp4"), Some(11) => json!("/media/short rife.mp4"), Some(14) => json!("/media/missing.mp4"), _ => Value::Null }}])),
        "file.exportOtio" => std::fs::write(p["path"].as_str().unwrap(), &otio).map(|_| json!({"report": []})).map_err(|e| e.to_string()),
        other => Err(format!("unknown command {other}")),
    });
    let mut fc = FilmCraft(Client::new("FilmCraft", addr, Some(TOKEN.into())));
    let out = f.dir.join("otio");
    let s = timeline_push::to_resolve(&mut fc, &f.rs, None, &out).unwrap();
    // The project already has a "Montage".
    assert_eq!((s.sequence.as_str(), s.timeline.as_str()), ("Montage", "Montage 2"));
    // The short clip had 0.25 s left in its file, stretched to the 1 s it lasts.
    assert_eq!((&s.video, &s.audio), (&Count { same: 5, of: 7 }, &Count { same: 1, of: 1 }), "{s:?}");
    for want in ["gaussian_blur", "\"turned\" (V2, 1.50 s): blend mode, animated motion scale", "1 transition(s)"] {
        assert!(s.left_behind.iter().any(|l| l.contains(want)), "{want}: {:?}", s.left_behind);
    }
    for want in ["\"lost\" (V1, 30.00 s): Resolve did not import", "\"lost\" (V1, 30.00 s) is missing", "\"Titre\" (V2, 0.00 s) does not come from a file", "\"a\" (A1, 0.00 s): Resolve refused AudioPan"] {
        assert!(s.differences.iter().any(|l| l.contains(want)), "{want}: {:?}", s.differences);
    }
    let log = f.rs.call("lua", json!({"code": "return table.concat(resolve.LOG, ' ')"})).unwrap()["result"].as_str().unwrap().to_string();
    // Its middle lands 576 px left of and below the anchor; Pan and Tilt count in frames of the clip.
    for want in ["ZoomX=2 ", "Pan=-1920 ", "Tilt=-1080 ", "RotationAngle=-90 ", "Opacity=40 ", "AudioVolume=-6", "Scaling=2", "link 2", "track video2false"] {
        assert!(log.contains(want), "{want}: {log}");
    }
    let m = &f.rs.call("timeline", json!({})).unwrap()["markers"];
    assert_eq!((m[0]["at"].as_f64(), m[0]["color"].as_str(), m[0]["name"].as_str(), m.as_array().unwrap().len()), (Some(1.0), Some("Red"), Some("drop"), 1));
    // Again: another timeline, and no file left.
    assert_eq!(timeline_push::to_resolve(&mut fc, &f.rs, Some("Essai"), &out).unwrap().timeline, "Essai");
    assert_eq!(std::fs::read_dir(&out).unwrap().count(), 0);
    assert_eq!(f.rs.call("status", json!({})).unwrap()["timelines"], json!(["Montage", "Montage 2", "Essai"]));
    f.stop();
}

/// Started as Claude Desktop does: the program, its pipes, one JSON message per line.
#[test]
fn mcp_over_stdio() {
    let f = Fake::start("mcp", AT_60);
    let mut p = Command::new(env!("CARGO_BIN_EXE_craftlink")).args(["--ec", "127.0.0.1:1", "mcp", "--out"]).arg(f.dir.join("out"))
        .env("CRAFTLINK_RESOLVE_DIR", f.rs.dir()).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let (mut i, mut o) = (p.stdin.take().unwrap(), BufReader::new(p.stdout.take().unwrap()));
    let mut ask = |id: u64, method: &str, params: Value| -> Value {
        writeln!(i, "{}", json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})).unwrap();
        let mut l = String::new();
        o.read_line(&mut l).unwrap();
        let v: Value = serde_json::from_str(&l).unwrap();
        assert_eq!(v["id"], id);
        v["result"].clone()
    };
    assert_eq!(ask(1, "initialize", json!({"protocolVersion": "2025-06-18"}))["serverInfo"]["name"], "craftlink");
    let tools = ask(2, "tools/list", json!({}));
    let names: Vec<_> = tools["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().to_string()).collect();
    assert!(names.contains(&"resolve_place".into()) && !names.contains(&"resolve_lua".into()));
    let mut call = |id, name: &str, args: Value| ask(id, "tools/call", json!({"name": name, "arguments": args}));
    let s: Value = serde_json::from_str(call(3, "resolve_status", json!({}))["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(s["resolve"]["version"], "21.1.0.17");
    assert!(s["effectcraft"]["error"].is_string());
    let img = call(4, "resolve_view_frame", json!({"at": 1.5}));
    assert_eq!((img["content"][0]["mimeType"].as_str(), img["content"][0]["data"].as_str()), (Some("image/jpeg"), Some("/9hqcGVn/9k=")));
    let r: Value = serde_json::from_str(call(5, "resolve_render", json!({"name": "Édit final", "from": 1, "to": 3}))["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!((r["codec"].as_str(), r["job"].as_str()), (Some("H264"), Some("job-1")));
    assert!(r["warning"].as_str().unwrap().contains("bit rate"));
    assert!(r["file"].as_str().unwrap().ends_with("Édit_final v1.mp4"));
    assert_eq!(call(6, "effectcraft_to_resolve", json!({}))["isError"], true);
    assert_eq!(call(7, "resolve_lua", json!({"code": "return 1"}))["isError"], true);
    drop(i);
    assert!(p.wait().unwrap().success());
    f.stop();
}
