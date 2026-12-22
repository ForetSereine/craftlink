//! FilmCraft → Resolve: the whole sequence, clip by clip.
//!
//! Resolve does import FCPXML, but misreads FilmCraft's: retimed clips lose their file and play the
//! wrong part, small ones sit off center, muted pictures get their sound back. So each clip is
//! placed on its own, then its speed and look are set, and the timeline is compared with the sequence.

use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use serde::Serialize;
use serde_json::{Map, Value, json};

use crate::filmcraft::{Clip, FilmCraft, Sequence};
use crate::push::{same_path, sanitize};
use crate::resolve::Resolve;
use crate::resolve_push::new_file;
use crate::time::TICKS_PER_SECOND;

const LONG: Duration = Duration::from_secs(900);

#[derive(Debug, Serialize)]
pub struct Sent {
    pub sequence: String,
    /// The timeline made in Resolve; an existing one is never touched.
    pub timeline: String,
    /// Clips found in Resolve at their place, out of those FilmCraft has.
    pub video: Count,
    pub audio: Count,
    /// What has no way through: effects, titles, keyframes, transitions.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub left_behind: Vec<String>,
    /// Clips that are missing or not the same in Resolve.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub differences: Vec<String>,
}

#[derive(Debug, Default, PartialEq, Serialize)]
pub struct Count {
    pub same: usize,
    pub of: usize,
}

/// Sends the active sequence. `name`: the timeline's name (default: the sequence's; numbered if taken).
/// `out`: where FilmCraft may write the file craftlink reads the details from, then removes.
pub fn to_resolve(fc: &mut FilmCraft, rs: &Resolve, name: Option<&str>, out: &Path) -> Result<Sent> {
    let seq = fc.sequence()?;
    if seq.video.is_empty() && seq.audio.is_empty() {
        bail!("the FilmCraft sequence \"{}\" is empty", seq.name);
    }
    if rs.call("status", json!({}))?["project"].is_null() {
        bail!("no project is open in Resolve");
    }
    std::fs::create_dir_all(out).with_context(|| format!("creating {}", out.display()))?;
    let file = new_file(out, &sanitize(&seq.name), "otio");
    fc.export_otio(&file.to_string_lossy())?;
    let otio = std::fs::read(&file).with_context(|| format!("reading {}", file.display()));
    let _ = std::fs::remove_file(&file);
    let otio = serde_json::from_slice(&otio?).context("FilmCraft: unreadable OTIO")?;
    let details = details(&seq, &otio);

    let mut paths = HashMap::new();
    for c in seq.video.iter().chain(&seq.audio) {
        if let std::collections::hash_map::Entry::Vacant(e) = paths.entry(c.item) {
            e.insert(fc.media_path(c.item)?);
        }
    }

    let mut left_behind = Vec::new();
    let mut clips: Vec<(&Clip, Value)> = Vec::new();
    for (kind, list) in [("video", &seq.video), ("audio", &seq.audio)] {
        for c in list {
            let Some(path) = paths.get(&c.item).and_then(Option::as_deref) else { continue };
            let (look, lost) = look(&seq, c, details.get(&c.id).copied(), kind == "audio");
            if !lost.is_empty() {
                left_behind.push(format!("{}: {}", label(c), lost.join(", ")));
            }
            clips.push((c, json!({"path": path, "audio": kind == "audio", "track": c.track_index, "at": c.start_s(), "duration": c.duration_s(), "in": c.source_in_s(),
                "speed": if c.reverse { -c.speed } else { c.speed }, "properties": look, "enabled": c.enabled, "link": c.link})));
        }
    }
    if clips.is_empty() {
        bail!("no clip of \"{}\" comes from a file: nothing to send", seq.name);
    }
    if seq.transitions > 0 {
        left_behind.push(format!("{} transition(s): add them in Resolve", seq.transitions));
    }
    clips.sort_by_key(|(c, _)| c.start);
    let fps = seq.rate.fps();
    let made = rs.call_for("build", json!({"name": name.unwrap_or(&seq.name), "bin": "FilmCraft", "width": seq.width, "height": seq.height, "fps": fps,
        "clips": clips.iter().map(|(_, v)| v).collect::<Vec<_>>(), "off": seq.off.iter().map(|(k, n)| json!({"kind": k, "track": n})).collect::<Vec<_>>()}), LONG)?;
    let mut differences = Vec::new();
    for p in made["problems"].as_array().into_iter().flatten() {
        let c = p["clip"].as_u64().and_then(|i| clips.get(i as usize - 1)).map_or_else(String::new, |(c, _)| label(c));
        let refused: Vec<_> = p["refused"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
        differences.push(p["error"].as_str().map_or_else(|| format!("{c}: Resolve refused {}", refused.join(", ")), |e| format!("{c}: {e}")));
    }

    let seconds = |t: i64| t as f64 / TICKS_PER_SECOND as f64;
    let markers: Vec<Value> = seq.markers.iter().map(|m| json!({"at": seconds(m.start), "duration": seconds(m.duration), "name": m.name, "note": m.comment, "color": marker_color(&m.color)})).collect();
    if !markers.is_empty() {
        for at in rs.call("markers", json!({"markers": markers}))?["refused_at"].as_array().into_iter().flatten().filter_map(Value::as_f64) {
            differences.push(format!("the marker at {at:.2} s was refused"));
        }
    }

    let got = rs.call_for("timeline", json!({"audio": true}), LONG)?;
    let their_fps = got["fps"].as_f64().ok_or_else(|| anyhow!("Resolve: no timeline frame rate"))?;
    if (their_fps - fps).abs() > 0.01 {
        differences.push(format!("the timeline runs at {their_fps:.2} fps, the sequence at {fps:.2}"));
    }
    if (got["width"].as_u64(), got["height"].as_u64()) != (Some(seq.width.into()), Some(seq.height.into())) {
        differences.push(format!("the timeline is {}x{}, the sequence {}x{}", got["width"], got["height"], seq.width, seq.height));
    }
    let mut check = |clips: &[Clip], kind: &str| {
        let theirs: Vec<&Value> = got["clips"].as_array().into_iter().flatten().filter(|c| c["kind"] == kind).collect();
        compare(clips, &theirs, &paths, fps, kind == "video", &mut differences)
    };
    let (video, audio) = (check(&seq.video, "video"), check(&seq.audio, "audio"));
    Ok(Sent { sequence: seq.name, timeline: made["name"].as_str().unwrap_or("?").to_string(), video, audio, left_behind, differences })
}

fn label(c: &Clip) -> String {
    format!("\"{}\" ({}, {:.2} s)", c.name, c.track, c.start_s())
}

/// Each clip's OTIO element, by clip id. OTIO has no ids, but keeps tracks and clips in order.
fn details<'a>(seq: &Sequence, otio: &'a Value) -> HashMap<u64, &'a Value> {
    let mut out = HashMap::new();
    for (kind, list) in [("Video", &seq.video), ("Audio", &seq.audio)] {
        for (n, t) in otio["tracks"]["children"].as_array().into_iter().flatten().filter(|t| t["kind"] == kind).enumerate() {
            let theirs = t["children"].as_array().into_iter().flatten().filter(|c| c["metadata"]["filmcraft"]["source_in_ticks"].is_i64());
            for (c, v) in list.iter().filter(|c| c.track_index as usize == n + 1).zip(theirs) {
                if v["metadata"]["filmcraft"]["source_in_ticks"] == json!(c.source_in) && v["name"] == json!(c.name) {
                    out.insert(c.id, v);
                }
            }
        }
    }
    out
}

/// The clip's look (or sound) as Resolve properties, and what they cannot say.
fn look(seq: &Sequence, c: &Clip, detail: Option<&Value>, audio: bool) -> (Value, Vec<String>) {
    const BUILT_IN: [&str; 6] = ["motion", "opacity", "time_remap", "volume", "channel_volume", "panner"];
    let mut lost: Vec<String> = c.effects.iter().filter(|e| !BUILT_IN.contains(&e.as_str())).map(|e| format!("effect {e}")).collect();
    let mut p = Map::new();
    let Some(d) = detail else {
        lost.push("size, position and volume not read".into());
        return (p.into(), lost);
    };
    let meta = &d["metadata"]["filmcraft"];
    let mut animated = Vec::new();
    // An animated value counts as it starts.
    let mut value = |effect: &str, param: &str| -> Value {
        let e = meta["effects"].as_array().into_iter().flatten().find(|e| e["effect"] == effect && e["enabled"] != false);
        let Some(v) = e.map(|e| &e["params"][param]) else { return Value::Null };
        let first = &v["keyframes"][0];
        if !first.is_null() {
            animated.push(format!("{effect} {param}"));
        }
        let v = if first["value"].is_null() { &v["value"] } else { &first["value"] };
        // {"Float": 1.0}, {"Vec2": {"x": …}}…
        v.as_object().and_then(|o| o.values().next()).cloned().unwrap_or_default()
    };
    if audio {
        let db = value("volume", "level").as_f64().unwrap_or(0.0) + c.gain_db;
        if db != 0.0 {
            p.insert("AudioVolume".into(), json!(db.clamp(-100.0, 30.0)));
        }
        let pan = value("panner", "balance").as_f64().unwrap_or(0.0);
        if pan != 0.0 {
            p.insert("AudioPan".into(), json!(pan.clamp(-100.0, 100.0)));
        }
    } else {
        let opacity = value("opacity", "opacity").as_f64().unwrap_or(100.0);
        if opacity != 100.0 {
            p.insert("Opacity".into(), json!(opacity));
        }
        if value("opacity", "blend").as_i64().unwrap_or(0) != 0 {
            lost.push("blend mode".into());
        }
        let video = &d["media_references"][d["active_media_reference_key"].as_str().unwrap_or("DEFAULT_MEDIA")]["metadata"]["filmcraft"]["info"]["video"];
        if let (Some(w), Some(h)) = (video["width"].as_f64(), video["height"].as_f64()) {
            let (sw, sh) = (f64::from(seq.width), f64::from(seq.height));
            // Resolve: 1 keeps the clip's own pixels, 2 fits it in the frame, whatever the project says.
            let fitted = meta["scale_to_frame"] == true;
            let fit = if fitted { (sw / w).min(sh / h) } else { 1.0 };
            p.insert("Scaling".into(), json!(if fitted { 2 } else { 1 }));
            let xy = |v: Value, or: (f64, f64)| (v["x"].as_f64().unwrap_or(or.0), v["y"].as_f64().unwrap_or(or.1));
            let (pos, anchor) = (xy(value("motion", "position"), (sw / 2.0, sh / 2.0)), xy(value("motion", "anchor"), (w / 2.0, h / 2.0)));
            let zy = value("motion", "scale").as_f64().unwrap_or(100.0) / 100.0;
            let zx = if value("motion", "uniform_scale") == false { value("motion", "scale_width").as_f64().unwrap_or(100.0) / 100.0 } else { zy };
            let turn = value("motion", "rotation").as_f64().unwrap_or(0.0);
            // FilmCraft turns and scales around the anchor, Resolve around the middle: where does the middle land?
            let (sin, cos) = turn.to_radians().sin_cos();
            let (x, y) = ((w / 2.0 - anchor.0) * fit * zx, (h / 2.0 - anchor.1) * fit * zy);
            let (x, y) = (pos.0 + x * cos - y * sin - sw / 2.0, pos.1 + x * sin + y * cos - sh / 2.0);
            // Resolve counts Pan and Tilt in frames of the clip as shown before the zoom, and Tilt upwards.
            for (k, v, plain) in [("ZoomX", zx, 1.0), ("ZoomY", zy, 1.0), ("Pan", x * sw / (w * fit), 0.0), ("Tilt", -y * sh / (h * fit), 0.0), ("RotationAngle", -turn % 360.0, 0.0)] {
                if (v - plain).abs() > 1e-6 {
                    p.insert(k.into(), json!(v));
                }
            }
        }
        let _ = value("time_remap", "speed");
    }
    if !animated.is_empty() {
        lost.push(format!("animated {} (kept as at the start)", animated.join(", ")));
    }
    (p.into(), lost)
}

/// The Resolve marker color closest to a FilmCraft one (a preset's name, or `#rrggbb`).
fn marker_color(name: &str) -> &'static str {
    match name {
        "Violet" | "Purple" => "Purple",
        "Iris" | "Blue" => "Blue",
        "Caribbean" | "Forest" | "Green" => "Green",
        "Lavender" => "Lavender",
        "Cerulean" => "Sky",
        "Rose" => "Red",
        "Mango" => "Sand",
        "Teal" => "Cyan",
        "Magenta" => "Fuchsia",
        "Tan" => "Cream",
        "Brown" => "Cocoa",
        "Yellow" => "Yellow",
        custom => {
            let Some(n) = custom.strip_prefix('#').filter(|h| h.len() == 6).and_then(|h| i64::from_str_radix(h, 16).ok()) else { return "Blue" };
            let far = |c: i64| (0..3).map(|i| ((n >> (8 * i) & 255) - (c >> (8 * i) & 255)).pow(2)).sum::<i64>();
            [(0x0000ff, "Blue"), (0x00ffff, "Cyan"), (0x00ff00, "Green"), (0xffff00, "Yellow"), (0xff0000, "Red"), (0xff80c0, "Pink"), (0x8000ff, "Purple"), (0xff00ff, "Fuchsia"), (0xffffff, "Cream")]
                .into_iter().min_by_key(|(c, _)| far(*c)).map_or("Blue", |(_, n)| n)
        }
    }
}

/// Pairs each clip with the one of the same file nearest in time, and notes what is not the same.
fn compare(ours: &[Clip], theirs: &[&Value], paths: &HashMap<u64, Option<String>>, fps: f64, picture: bool, notes: &mut Vec<String>) -> Count {
    let mut left = theirs.to_vec();
    let mut count = Count { same: 0, of: ours.len() };
    for c in ours {
        let (start, frames) = ((c.start_s() * fps).round() as i64, ((c.start_s() + c.duration_s()) * fps).round() as i64 - (c.start_s() * fps).round() as i64);
        let what = label(c);
        let Some(path) = paths.get(&c.item).and_then(Option::as_deref) else {
            notes.push(format!("{what} does not come from a file (title, nested sequence, color…): check it in Resolve"));
            continue;
        };
        let off = |v: &Value| (v["start_frame"].as_i64().unwrap_or(i64::MAX / 2) - start).abs();
        let near = left.iter().enumerate().filter(|(_, v)| v["path"].as_str().is_some_and(|p| same_path(p, path)))
            // Under a transition, or on another track at the same time: the closest length wins.
            .min_by_key(|(_, v)| (off(v), (v["frames"].as_i64().unwrap_or(0) - frames).abs()));
        // A clip a second away is another one.
        let Some((i, _)) = near.filter(|(_, v)| off(v) as f64 <= fps) else {
            notes.push(format!("{what} is missing in Resolve, or its file was not found"));
            continue;
        };
        let v = left.swap_remove(i);
        let mut wrong = Vec::new();
        if off(v) > 0 {
            wrong.push(format!("starts {} frames off", v["start_frame"].as_i64().unwrap_or(0) - start));
        }
        if v["frames"] != json!(frames) {
            wrong.push(format!("lasts {} frames instead of {frames}", v["frames"]));
        }
        if picture {
            let (speed, reverse) = (v["speed"].as_f64().unwrap_or(1.0), v["reverse"] == true);
            if (speed - c.speed).abs() > 0.01 * c.speed.max(1.0) || reverse != c.reverse {
                let say = |s: f64, r: bool| format!("{:.0}%{}", s * 100.0, if r { " reversed" } else { "" });
                wrong.push(format!("plays at {} instead of {}", say(speed, reverse), say(c.speed, c.reverse)));
            }
            // Within a frame of either: both round to whole source frames, each its own way.
            let frame = 1.0 / v["source_fps"].as_f64().unwrap_or(fps).min(fps);
            let from = v["source_in"].as_f64().unwrap_or(0.0);
            if (from - c.source_in_s()).abs() > 1.01 * frame {
                wrong.push(format!("starts at {from:.2} s of its file instead of {:.2} s", c.source_in_s()));
            }
        }
        if wrong.is_empty() { count.same += 1 } else { notes.push(format!("{what} {}", wrong.join(", "))) }
    }
    count
}

#[cfg(test)]
mod tests {
    #[test]
    fn marker_color() {
        assert_eq!(["Rose", "Mango", "#fe1000", "#10f0ee", "?"].map(super::marker_color), ["Red", "Sand", "Red", "Cyan", "Blue"]);
    }
}
