//! The FilmCraft commands craftlink uses.

use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};

use crate::control::Client;
use crate::time::{Rate, TICKS_PER_SECOND};

pub struct FilmCraft(pub Client);

/// A clip of the active sequence, with what it takes to rebuild it elsewhere.
#[derive(Clone, Debug)]
pub struct Clip {
    pub id: u64,
    pub item: u64,
    pub name: String,
    pub track: String,
    /// 1 for V1 or A1.
    pub track_index: u32,
    /// Position in the sequence, in ticks.
    pub start: i64,
    /// Length in the sequence, in ticks.
    pub duration: i64,
    /// In point in the source media, in ticks.
    pub source_in: i64,
    pub speed: f64,
    pub reverse: bool,
    pub enabled: bool,
    pub gain_db: f64,
    /// Clips of the same number move together (a picture and its sound).
    pub link: Option<u64>,
    /// Its effects by id, the built-in ones (`motion`, `opacity`, `volume`…) included.
    pub effects: Vec<String>,
}

impl Clip {
    pub fn start_s(&self) -> f64 {
        self.start as f64 / TICKS_PER_SECOND as f64
    }
    pub fn duration_s(&self) -> f64 {
        self.duration as f64 / TICKS_PER_SECOND as f64
    }
    pub fn source_in_s(&self) -> f64 {
        self.source_in as f64 / TICKS_PER_SECOND as f64
    }
}

/// A marker of the sequence; times in ticks.
#[derive(Clone, Debug)]
pub struct Marker {
    pub start: i64,
    pub duration: i64,
    pub name: String,
    pub comment: String,
    pub color: String,
}

/// The active sequence as `sequence.inspect` describes it.
pub struct Sequence {
    pub id: u64,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub rate: Rate,
    pub playhead: Option<i64>,
    pub selection: Vec<u64>,
    pub video: Vec<Clip>,
    pub audio: Vec<Clip>,
    pub markers: Vec<Marker>,
    /// Tracks switched off or muted: kind and number.
    pub off: Vec<(&'static str, u32)>,
    pub transitions: usize,
}

impl Sequence {
    pub fn from_json(v: &Value) -> Result<Self> {
        let st = &v["settings"];
        let rate = Rate::from_json(&st["frame_rate"]).ok_or_else(|| anyhow!("FilmCraft: unreadable sequence frame rate"))?;
        let clips = |kind: &str| {
            let mut out = Vec::new();
            for (n, t) in v[kind].as_array().into_iter().flatten().enumerate() {
                let track = t["name"].as_str().unwrap_or("?").to_string();
                for i in t["items"].as_array().into_iter().flatten() {
                    out.push(Clip {
                        id: i["clip"].as_u64().unwrap_or(0),
                        item: i["item"].as_u64().unwrap_or(0),
                        name: i["name"].as_str().unwrap_or("clip").to_string(),
                        track: track.clone(),
                        track_index: n as u32 + 1,
                        start: i["start"].as_i64().unwrap_or(0),
                        duration: i["duration"].as_i64().unwrap_or(0),
                        source_in: i["sourceIn"].as_i64().unwrap_or(0),
                        speed: i["speed"].as_f64().unwrap_or(1.0),
                        reverse: i["reverse"].as_bool().unwrap_or(false),
                        enabled: i["enabled"].as_bool().unwrap_or(true),
                        gain_db: i["gainDb"].as_f64().unwrap_or(0.0),
                        link: i["link"].as_u64(),
                        effects: i["effects"].as_array().into_iter().flatten().filter(|e| e["enabled"] != false).filter_map(|e| e["effect"].as_str()).map(str::to_string).collect(),
                    });
                }
            }
            out
        };
        let tracks = |kind: &'static str| v[kind].as_array().into_iter().flatten().enumerate().map(move |(n, t)| (kind, n as u32 + 1, t));
        let off = tracks("video").chain(tracks("audio")).filter(|(_, _, t)| t["enabled"] == false || t["muted"] == true).map(|(k, n, _)| (k, n)).collect();
        let transitions = tracks("video").chain(tracks("audio")).map(|(_, _, t)| t["transitions"].as_array().map_or(0, Vec::len)).sum();
        Ok(Self {
            off,
            transitions,
            id: v["id"].as_u64().ok_or_else(|| anyhow!("FilmCraft: no active sequence"))?,
            name: v["name"].as_str().unwrap_or("Sequence").to_string(),
            width: st["width"].as_u64().unwrap_or(1920) as u32,
            height: st["height"].as_u64().unwrap_or(1080) as u32,
            rate,
            playhead: v["playhead"].as_i64(),
            selection: v["selection"].as_array().into_iter().flatten().filter_map(Value::as_u64).collect(),
            video: clips("video"),
            audio: clips("audio"),
            markers: v["markers"].as_array().into_iter().flatten().map(|m| {
                let text = |k: &str| m[k].as_str().unwrap_or("").to_string();
                Marker { start: m["start"].as_i64().unwrap_or(0), duration: m["duration"].as_i64().unwrap_or(0), name: text("name"), comment: text("comment"), color: text("color") }
            }).collect(),
        })
    }

    pub fn clip(&self, id: u64) -> Option<&Clip> {
        self.video.iter().find(|c| c.id == id)
    }
}

impl FilmCraft {
    /// Checks that the app answers; returns the project name.
    pub fn ping(&mut self) -> Result<String> {
        let p = self.0.exec("project.inspect", json!({}))?;
        Ok(p["name"].as_str().unwrap_or("?").to_string())
    }

    pub fn sequence(&mut self) -> Result<Sequence> {
        let v = self.0.exec("sequence.inspect", json!({})).context("FilmCraft: open a sequence")?;
        Sequence::from_json(&v)
    }

    /// File path of a project media item (`None` for a nested sequence, a title…).
    pub fn media_path(&mut self, item: u64) -> Result<Option<String>> {
        let v = self.0.exec("media.status", json!({"item": item}))?;
        Ok(v.as_array().and_then(|a| a.first()).and_then(|m| m["path"].as_str()).map(str::to_string))
    }

    /// Writes the active sequence as OTIO, which holds what `sequence.inspect` leaves out.
    pub fn export_otio(&mut self, path: &str) -> Result<()> {
        self.0.exec("file.exportOtio", json!({"path": path})).context("FilmCraft: exporting the sequence").map(drop)
    }

    pub fn import(&mut self, path: &str) -> Result<u64> {
        let r = self.0.exec("file.import", json!({"paths": [path]}))?;
        if let Some(e) = r["errors"].as_array().and_then(|e| e.first()) {
            bail!("FilmCraft could not import the render: {}", e.as_str().unwrap_or(&e.to_string()));
        }
        r["items"].as_array().and_then(|a| a.first()).and_then(Value::as_u64).ok_or_else(|| anyhow!("FilmCraft: import created no item"))
    }

    /// Replaces the media of `clips` with `item` (Replace With Clip ▸ From Bin).
    pub fn replace(&mut self, clips: &[u64], item: u64) -> Result<Value> {
        self.0.exec("clip.replaceFromBin", json!({"clips": clips, "item": item}))
    }

    /// Places `item` (picture only) at `time` ticks — or at the playhead — on `track`
    /// (`"new"` adds a video track above the others).
    pub fn place(&mut self, item: u64, time: Option<i64>, track: &str) -> Result<Vec<u64>> {
        let mut p = json!({"item": item, "track": track, "audio": false});
        if let Some(t) = time {
            p["time"] = json!(t);
        }
        let r = self.0.exec("timeline.place", p)?;
        Ok(r["clips"].as_array().into_iter().flatten().filter_map(Value::as_u64).collect())
    }

    /// Reads files changed on disk again right away (a render written over the old one).
    pub fn refresh_changed(&mut self) -> Result<()> {
        self.0.exec("media.refreshChanged", json!({})).map(drop)
    }
}
