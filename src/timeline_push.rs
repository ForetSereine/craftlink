//! FilmCraft → Resolve: the whole sequence, clip by clip.
//!
//! FilmCraft writes the sequence as FCPXML and Resolve imports it as a new timeline. Resolve reads
//! such a file as best it can and says nothing of what it dropped, so the timeline it made is then
//! compared with the sequence, clip by clip.

use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use serde::Serialize;
use serde_json::{Value, json};

use crate::filmcraft::{Clip, FilmCraft};
use crate::push::{same_path, sanitize};
use crate::resolve::Resolve;
use crate::resolve_push::new_file;
use crate::time::TICKS_PER_SECOND;

#[derive(Debug, Serialize)]
pub struct Sent {
    pub sequence: String,
    /// The timeline made in Resolve; an existing one is never touched.
    pub timeline: String,
    pub file: String,
    /// Clips found in Resolve at their place, out of those FilmCraft has.
    pub video: Count,
    pub audio: Count,
    /// What FilmCraft could not write, in its own words.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub not_written: Vec<String>,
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
pub fn to_resolve(fc: &mut FilmCraft, rs: &Resolve, name: Option<&str>, out: &Path) -> Result<Sent> {
    let seq = fc.sequence()?;
    if seq.video.is_empty() && seq.audio.is_empty() {
        bail!("the FilmCraft sequence \"{}\" is empty", seq.name);
    }
    // Before writing anything: is a project open in Resolve?
    if rs.call("status", json!({}))?["project"].is_null() {
        bail!("no project is open in Resolve");
    }
    std::fs::create_dir_all(out).with_context(|| format!("creating {}", out.display()))?;
    let file = new_file(out, &sanitize(&seq.name), "fcpxml").to_string_lossy().to_string();
    let not_written = fc.export_fcpxml(&file)?;

    let made = rs.call_for("import_timeline", json!({"path": file, "name": name.unwrap_or(&seq.name), "bin": "FilmCraft"}), Duration::from_secs(300))?;
    let timeline = made["name"].as_str().unwrap_or("?").to_string();
    // FCPXML drops their colors, and ties them to clips: they are laid on the timeline itself.
    let seconds = |t: i64| t as f64 / TICKS_PER_SECOND as f64;
    let markers: Vec<Value> = seq.markers.iter().map(|m| json!({"at": seconds(m.start), "duration": seconds(m.duration), "name": m.name, "note": m.comment, "color": marker_color(&m.color)})).collect();
    let refused = if markers.is_empty() { Value::Null } else { rs.call("markers", json!({"markers": markers}))?["refused_at"].clone() };
    let got = rs.call_for("timeline", json!({"audio": true}), Duration::from_secs(300))?;
    let fps = seq.rate.fps();
    let mut differences = Vec::new();
    let their_fps = got["fps"].as_f64().ok_or_else(|| anyhow!("Resolve: no timeline frame rate"))?;
    if (their_fps - fps).abs() > 0.01 {
        differences.push(format!("the timeline runs at {their_fps:.2} fps, the sequence at {fps:.2}"));
    }
    if (got["width"].as_u64(), got["height"].as_u64()) != (Some(seq.width.into()), Some(seq.height.into())) {
        differences.push(format!("the timeline is {}x{}, the sequence {}x{}", got["width"], got["height"], seq.width, seq.height));
    }

    for at in refused.as_array().into_iter().flatten().filter_map(Value::as_f64) {
        differences.push(format!("the marker at {at:.2} s was refused (another one is already on that frame?)"));
    }

    let mut paths = HashMap::new();
    for c in seq.video.iter().chain(&seq.audio) {
        if let std::collections::hash_map::Entry::Vacant(e) = paths.entry(c.item) {
            e.insert(fc.media_path(c.item)?);
        }
    }
    let mut check = |clips: &[Clip], kind: &str| {
        let theirs: Vec<&Value> = got["clips"].as_array().into_iter().flatten().filter(|c| c["kind"] == kind).collect();
        compare(clips, &theirs, &paths, fps, kind == "video", &mut differences)
    };
    let (video, audio) = (check(&seq.video, "video"), check(&seq.audio, "audio"));
    Ok(Sent { sequence: seq.name, timeline, file, video, audio, not_written, differences })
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
        let what = format!("\"{}\" ({}, {:.2} s)", c.name, c.track, c.start_s());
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
