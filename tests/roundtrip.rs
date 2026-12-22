//! Full round trip against two mock servers that speak the control protocol
//! (one JSON request per line, one reply per line), with the replies the apps document.

use std::time::Duration;

use craftlink::control::Client;
use craftlink::effectcraft::{EffectCraft, RenderOptions};
use craftlink::filmcraft::FilmCraft;
use craftlink::links::Links;
use craftlink::push::{self, Placed};
use serde_json::json;

mod common;
use common::*;

fn fake_filmcraft() -> (String, Log) {
    fake_filmcraft_with(Auth::Handshake(TOKEN), 1.0, false)
}

fn fake_filmcraft_with(auth: Auth, speed: f64, reverse: bool) -> (String, Log) {
    let mut next_item = 100;
    let mut media: Vec<(u64, String)> = vec![(7, "/media/plan.mov".into())];
    serve(auth, move |cmd, p| match cmd {
        "project.inspect" => Ok(json!({"name": "Short film"})),
        "sequence.inspect" => Ok(json!({
            "id": 3, "name": "Montage", "playhead": 0,
            "settings": {"width": 1920, "height": 1080, "frame_rate": {"num": 25, "den": 1}},
            "selection": [41, 90],
            "video": [{"id": 1, "name": "V1", "items": [
                {"clip": 41, "item": 7, "name": "plan.mov", "start": 10 * TPS, "duration": 4 * TPS, "sourceIn": 2 * TPS, "speed": speed, "reverse": reverse}
            ]}],
            "audio": [{"id": 2, "name": "A1", "items": [{"clip": 90, "item": 7}]}],
        })),
        "media.status" => {
            let it = p["item"].as_u64().unwrap();
            Ok(json!(media.iter().filter(|(i, _)| *i == it).map(|(i, path)| json!({"item": i, "path": path, "status": "online"})).collect::<Vec<_>>()))
        }
        "file.import" => {
            next_item += 1;
            media.push((next_item, p["paths"][0].as_str().unwrap().to_string()));
            Ok(json!({"items": [next_item], "errors": []}))
        }
        "clip.replaceFromBin" => Ok(json!({"clips": p["clips"], "item": p["item"], "short": []})),
        "timeline.place" => Ok(json!({"clips": [500]})),
        "media.refreshChanged" => Ok(json!({"refreshed": []})),
        other => Err(format!("unknown command {other}")),
    })
}

#[test]
fn round_trip_filmcraft_effectcraft() {
    let dir = std::env::temp_dir().join(format!("craftlink-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let (fc_addr, fc_log) = fake_filmcraft();
    let (ec_addr, ec_log) = fake_effectcraft();
    let mut fc = FilmCraft(Client::new("FilmCraft", fc_addr, Some(TOKEN.into())));
    let mut ec = EffectCraft(Client::new("EffectCraft", ec_addr, Some(EC_TOKEN.into())));
    let mut links = Links::load(&dir.join("links.json")).unwrap();

    // 1. FilmCraft → EffectCraft: only the selected video clip goes (not audio clip 90).
    let sent = push::to_effectcraft(&mut fc, &mut ec, &mut links, &[]).unwrap();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].clip, 41);
    assert_eq!(calls(&ec_log, "file.import")[0], json!({"paths": ["/media/plan.mov"]}));
    assert_eq!(
        calls(&ec_log, "comp.new")[0],
        json!({"name": "plan.mov (FilmCraft 41)", "width": 1920, "height": 1080, "frameRate": 25.0, "duration": 4.0})
    );
    // Comp frame 0 = the file's frame at 2 s, for 4 s.
    assert_eq!(calls(&ec_log, "layer.addItem")[0], json!({"comp": 12, "item": 5, "time": -2.0, "in": 0.0, "out": 4.0}));

    // 2. EffectCraft → FilmCraft: render, import, replace the original clip.
    let opts = RenderOptions { format: "prores".into(), prores_profile: None, alpha: false, timeout: Duration::from_secs(10) };
    let mut seen = vec![];
    let d = push::to_filmcraft(&mut fc, &mut ec, &mut links, None, None, &opts, &dir, |f| seen.push(f)).unwrap();
    assert_eq!(d.placed, Placed::Replaced { clip: 41 });
    assert!(d.render.ends_with(".mov") && std::path::Path::new(&d.render).exists());
    assert!(seen.contains(&0.5) && seen.contains(&1.0), "progress: {seen:?}");
    let add = &calls(&ec_log, "renderQueue.add")[0];
    assert_eq!((add["format"].as_str(), add["proresProfile"].as_str(), add["timeSpan"].as_str()), (Some("prores"), Some("hq"), Some("comp")));
    assert_eq!(calls(&fc_log, "clip.replaceFromBin")[0], json!({"clips": [41], "item": 101}));
    // The user's item is checked again, craftlink's is removed.
    let set = calls(&ec_log, "renderQueue.setRender");
    assert_eq!(set, vec![json!({"item": 1, "render": false}), json!({"item": 1, "render": true})]);
    assert_eq!(calls(&ec_log, "renderQueue.remove"), vec![json!({"item": 2})]);

    // 3. Second push: same file rewritten, FilmCraft reads it again, no new import.
    let d2 = push::to_filmcraft(&mut fc, &mut ec, &mut links, None, None, &opts, &dir, |_| {}).unwrap();
    assert_eq!(d2.render, d.render);
    assert_eq!(d2.placed, Placed::Refreshed { item: 101 });
    assert_eq!(calls(&fc_log, "file.import").len(), 1);
    assert_eq!(calls(&fc_log, "media.refreshChanged").len(), 1);

    // Links survive a restart of the tool.
    let reloaded = Links::load(&dir.join("links.json")).unwrap();
    assert_eq!(reloaded.links.len(), 1);
    assert_eq!(reloaded.links[0].fc_item, Some(101));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn wrong_filmcraft_token() {
    let (fc_addr, log) = fake_filmcraft();
    let mut fc = FilmCraft(Client::new("FilmCraft", fc_addr, Some(EC_TOKEN.into())));
    let e = fc.ping().unwrap_err();
    assert!(format!("{e:#}").contains("does not hold the token"), "{e:#}");
    assert!(log.lock().unwrap().is_empty());
}

/// FilmCraft before the handshake: the token goes with each request, only when asked for.
#[test]
fn older_filmcraft() {
    let (addr, _) = fake_filmcraft_with(Auth::PerRequest(TOKEN), 1.0, false);
    let client = || Client::new("FilmCraft", addr.clone(), Some(TOKEN.into()));
    let mut fc = FilmCraft(client().legacy_token());
    assert_eq!(fc.ping().unwrap(), "Short film");
    assert_eq!(fc.ping().unwrap(), "Short film");
    drop(fc); // the mock serves one connection at a time
    let e = format!("{:#}", FilmCraft(client()).ping().unwrap_err());
    assert!(e.contains("--legacy-token"), "{e}");
}

/// A fast clip is placed at 100%, where a comp frame is a source frame, then stretched.
#[test]
fn a_fast_clip_is_placed_before_it_is_stretched() {
    let dir = std::env::temp_dir().join(format!("craftlink-fast-{}", std::process::id()));
    for (reverse, percent, first) in [(false, 25.0, 2.0), (true, -25.0, 2.0 + 4.0 * 4.0 - 1.0 / 25.0)] {
        let (fc_addr, _) = fake_filmcraft_with(Auth::Handshake(TOKEN), 4.0, reverse);
        let (ec_addr, ec_log) = fake_effectcraft();
        let mut fc = FilmCraft(Client::new("FilmCraft", fc_addr, Some(TOKEN.into())));
        let mut ec = EffectCraft(Client::new("EffectCraft", ec_addr, Some(EC_TOKEN.into())));
        let mut links = Links::load(&dir.join(format!("links-{reverse}.json"))).unwrap();
        push::to_effectcraft(&mut fc, &mut ec, &mut links, &[]).unwrap();
        assert_eq!(calls(&ec_log, "layer.timeStretch")[0]["percent"], json!(percent));
        let timing = calls(&ec_log, "layer.timing");
        assert_eq!(timing[0], json!({"comp": 12, "layers": [1], "start": -first, "in": 0.0, "out": 4.0}));
        assert_eq!(timing[1], json!({"comp": 12, "layers": [1], "in": 0.0, "out": 4.0}));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A clip at 25% reversed: the layer is stretched to 400% backward, and the render goes above the
/// clip, whose own speed would apply again.
#[test]
fn a_retimed_clip_keeps_its_speed() {
    let dir = std::env::temp_dir().join(format!("craftlink-speed-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for (reverse, percent, start) in [(false, 400.0, -8.0), (true, -400.0, 8.0 + 4.0 - 1.0 / 25.0)] {
        let (fc_addr, fc_log) = fake_filmcraft_with(Auth::Handshake(TOKEN), 0.25, reverse);
        let (ec_addr, ec_log) = fake_effectcraft();
        let mut fc = FilmCraft(Client::new("FilmCraft", fc_addr, Some(TOKEN.into())));
        let mut ec = EffectCraft(Client::new("EffectCraft", ec_addr, Some(EC_TOKEN.into())));
        let mut links = Links::load(&dir.join(format!("links-{reverse}.json"))).unwrap();
        let sent = push::to_effectcraft(&mut fc, &mut ec, &mut links, &[]).unwrap();
        assert!(sent[0].warnings.is_empty());
        assert_eq!(calls(&ec_log, "layer.timeStretch")[0], json!({"comp": 12, "layers": [1], "percent": percent, "hold": "in"}));
        assert_eq!(calls(&ec_log, "layer.timing")[0], json!({"comp": 12, "layers": [1], "start": start, "in": 0.0, "out": 4.0}));

        let opts = RenderOptions { format: "prores".into(), prores_profile: None, alpha: false, timeout: Duration::from_secs(10) };
        let d = push::to_filmcraft(&mut fc, &mut ec, &mut links, None, None, &opts, &dir, |_| {}).unwrap();
        assert_eq!(d.placed, Placed::Placed { clips: vec![500] });
        assert_eq!(calls(&fc_log, "timeline.place")[0]["time"], json!(10 * TPS));
        assert!(calls(&fc_log, "clip.replaceFromBin").is_empty());
        let e = push::to_filmcraft(&mut fc, &mut ec, &mut links, None, Some(push::Mode::Replace), &opts, &dir, |_| {}).unwrap_err();
        assert!(format!("{e:#}").contains("--mode above"), "{e:#}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn app_not_running() {
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let mut ec = EffectCraft(Client::new("EffectCraft", format!("127.0.0.1:{port}"), None));
    let e = format!("{:#}", ec.ping().unwrap_err());
    assert!(e.contains("--control"), "{e}");
}
