//! MCP server on stdin/stdout: DaVinci Resolve and its exchanges with FilmCraft and EffectCraft, for Claude and
//! other MCP clients. Nothing here deletes a clip, a timeline or a file.

use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};

use crate::control::Client;
use crate::discover::{self, Channel};
use crate::effectcraft::{EffectCraft, RenderOptions};
use crate::filmcraft::FilmCraft;
use crate::push::{agent_dir, default_render_dir, sanitize};
use crate::resolve::Resolve;
use crate::resolve_push::{self, Links};
use crate::timeline_push;

/// A tool answers before clients give up on it; longer work goes on in the background.
const ANSWER_WITHIN: Duration = Duration::from_secs(40);

const INSTRUCTIONS: &str = "Drives DaVinci Resolve (free edition too) and passes clips between it, FilmCraft and EffectCraft. \
Times are in seconds from the start of the timeline. The person starts the link in Resolve once per session: Workspace > Scripts > craftlink. \
filmcraft_to_resolve turns the FilmCraft sequence into a new Resolve timeline. Read resolve_timeline before changing anything: the person also edits by hand. For effects, send clips with resolve_to_effectcraft, work there with the \
EffectCraft tools, then effectcraft_to_resolve. Check the result with resolve_view_frame.";

/// Which FilmCraft to talk to, as given on the command line.
pub struct FilmCraftAt {
    pub addr: Option<String>,
    pub channel: Channel,
    pub legacy_token: bool,
}

pub struct Server {
    rs: Arc<Resolve>,
    fc: FilmCraftAt,
    ec: Option<String>,
    out: Option<PathBuf>,
    links: PathBuf,
    allow_lua: bool,
    job: Arc<Mutex<Option<Job>>>,
}

/// The render on its way from EffectCraft to Resolve.
struct Job {
    percent: f64,
    end: Option<std::result::Result<Value, String>>,
}

enum Reply {
    Json(Value),
    Image(Vec<u8>, &'static str),
}

fn tool(name: &str, read_only: bool, description: &str, properties: Value, required: &[&str]) -> Value {
    json!({"name": name, "description": description, "annotations": {"readOnlyHint": read_only, "destructiveHint": false, "openWorldHint": false},
        "inputSchema": {"type": "object", "properties": properties, "required": required, "additionalProperties": false}})
}

impl Server {
    pub fn new(rs: Resolve, fc: FilmCraftAt, ec: Option<String>, out: Option<PathBuf>, links: PathBuf, allow_lua: bool) -> Self {
        Self { rs: Arc::new(rs), fc, ec, out, links, allow_lua, job: Arc::default() }
    }

    fn tools(&self) -> Vec<Value> {
        let ids = json!({"type": "array", "items": {"type": "string"}, "minItems": 1, "description": "Clip ids from resolve_timeline"});
        let mut t = vec![
            tool("resolve_status", true, "Are Resolve, FilmCraft and EffectCraft reachable: versions, open project, its timelines, the current one. Says what to do if not.", json!({}), &[]),
            tool("resolve_timeline", true, "The current timeline: size, frame rate, tracks, playhead, markers, and each clip's id, track, start, duration, source file, source in point and speed.",
                json!({"from": {"type": "number"}, "to": {"type": "number"}, "track": {"type": "integer", "minimum": 1}, "audio": {"type": "boolean", "description": "Also list audio clips"}}), &[]),
            tool("resolve_media", true, "Clips of the media pool with their bin, file, frame rate and length.",
                json!({"search": {"type": "string", "description": "Part of a bin or clip name"}, "limit": {"type": "integer", "minimum": 1, "maximum": 500}}), &[]),
            tool("resolve_view_frame", true, "Shows the timeline's image, at a given time or at the playhead (moves the playhead).", json!({"at": {"type": "number"}}), &[]),
            tool("resolve_import", false, "Imports files into the media pool; a file already there is not imported twice.",
                json!({"paths": {"type": "array", "items": {"type": "string"}, "minItems": 1}, "bin": {"type": "string", "description": "Bin, made if missing, e.g. Clips/Asuna"}}), &["paths"]),
            tool("resolve_new_timeline", false, "Makes and opens an empty timeline.",
                json!({"name": {"type": "string"}, "width": {"type": "integer", "default": 1920}, "height": {"type": "integer", "default": 1080}, "fps": {"type": "number", "default": 60}}), &["name"]),
            tool("resolve_open_timeline", false, "Opens a timeline of the project by name.", json!({"name": {"type": "string"}}), &["name"]),
            tool("resolve_place", false, "Places clips or music on the current timeline. Refuses to cover an existing clip. Several clips at once: each gets its own result.",
                json!({"bin": {"type": "string"}, "clips": {"type": "array", "minItems": 1, "items": {"type": "object", "additionalProperties": false, "properties": {
                    "path": {"type": "string"}, "media_id": {"type": "string"},
                    "at": {"type": "number", "description": "Start in the timeline; default: the playhead"},
                    "in": {"type": "number", "description": "Start in the source file, default 0"},
                    "duration": {"type": "number", "description": "Default: to the end of the file"},
                    "track": {"description": "Track number (made if missing) or \"new\"; default 1", "anyOf": [{"type": "integer", "minimum": 1, "maximum": 60}, {"const": "new"}]},
                    "audio": {"type": "boolean", "description": "Place the sound instead of the picture"}}}}}), &["clips"]),
            tool("resolve_edit_clips", false, "Changes clips: properties (ZoomX, ZoomY, Pan, Tilt, RotationAngle, Opacity, CropLeft, FlipX…), on/off, color, and speed when this version of Resolve lets scripts set it.",
                json!({"ids": ids, "properties": {"type": "object"}, "enabled": {"type": "boolean"}, "color": {"type": "string", "description": "Orange, Violet, Teal…"}, "speed": {"type": "number", "description": "1 = 100%"}}), &["ids"]),
            tool("resolve_markers", false, "Adds timeline markers (beats, drop, sections). `replace` first removes the ones craftlink added, never the person's own.",
                json!({"replace": {"type": "boolean"}, "markers": {"type": "array", "items": {"type": "object", "additionalProperties": false, "required": ["at"], "properties": {
                    "at": {"type": "number"}, "color": {"type": "string", "description": "Blue, Cyan, Green, Yellow, Red, Pink, Purple…"}, "name": {"type": "string"}, "note": {"type": "string"}, "duration": {"type": "number"}}}}}), &["markers"]),
            tool("resolve_save", false, "Saves the Resolve project.", json!({}), &[]),
            tool("resolve_render", false, "Exports the current timeline to H.264 MP4 (new file, never overwrites). Returns a job for resolve_render_status.",
                json!({"name": {"type": "string"}, "folder": {"type": "string", "description": "Default: craftlink in the Videos folder"}, "mbps": {"type": "number", "default": 25}, "from": {"type": "number"}, "to": {"type": "number"}}), &["name"]),
            tool("resolve_render_status", true, "Progress of a resolve_render job.", json!({"job": {"type": "string"}}), &["job"]),
            tool("resolve_to_effectcraft", false, "Sends timeline clips to EffectCraft as comps, trimmed and at the same speed. Without ids: the selection, else the clip under the playhead.",
                json!({"ids": ids, "one_comp": {"type": "boolean", "description": "All clips in one comp, each at its place, for effects across cuts"}}), &[]),
            tool("effectcraft_to_resolve", false, "Renders an EffectCraft comp and lays it above its original clips in Resolve, on a new track; sent again, the clip already there plays the new render. Long renders go on in the background: follow with transfer_status.",
                json!({"comp": {"type": "string", "description": "Name or id; default: the active comp"}, "at": {"type": "number", "description": "Another position"}, "alpha": {"type": "boolean", "description": "Keep transparency"}}), &[]),
            tool("filmcraft_to_resolve", false, "Sends the active FilmCraft sequence to Resolve as a new timeline, every clip separate (cuts, speed, zoom, position, rotation, opacity, volume, markers), then compares both and lists what differs. Existing timelines are left alone. Titles, effects, keyframes and transitions stay behind and are listed.",
                json!({"name": {"type": "string", "description": "Timeline name; default: the sequence's"}}), &[]),
            tool("transfer_status", true, "Progress or result of the last effectcraft_to_resolve.", json!({}), &[]),
        ];
        if self.allow_lua {
            t.push(tool("resolve_lua", false, "Runs Lua inside Resolve with the `resolve` object, for what the other tools do not cover. `return` a value. Ask before deleting or overwriting anything.", json!({"code": {"type": "string"}}), &["code"]));
        }
        t
    }

    fn effectcraft(&self) -> (EffectCraft, bool) {
        let t = discover::effectcraft(self.ec.as_deref());
        (EffectCraft(Client::new("EffectCraft", t.addr, t.token)), t.published)
    }

    fn filmcraft(&self) -> Result<(FilmCraft, bool)> {
        let t = discover::filmcraft(self.fc.addr.as_deref(), self.fc.channel)?;
        let c = Client::new("FilmCraft", t.addr, t.token);
        Ok((FilmCraft(if self.fc.legacy_token { c.legacy_token() } else { c }), t.published))
    }

    fn call(&self, name: &str, a: &Value) -> Result<Reply> {
        let rs = &self.rs;
        let str_of = |k: &str| a[k].as_str().ok_or_else(|| anyhow!("`{k}` is missing"));
        Ok(Reply::Json(match name {
            "resolve_status" => {
                let resolve = rs.call("status", json!({})).unwrap_or_else(|e| json!({"error": format!("{e:#}")}));
                let ec = self.effectcraft().0.ping().map_or_else(|e| json!({"error": format!("{e:#}")}), |p| json!({"project": p}));
                let fc = self.filmcraft().and_then(|(mut f, _)| f.ping()).map_or_else(|e| json!({"error": format!("{e:#}")}), |p| json!({"project": p}));
                json!({"craftlink": env!("CARGO_PKG_VERSION"), "resolve": resolve, "filmcraft": fc, "effectcraft": ec})
            }
            "resolve_timeline" => rs.call("timeline", a.clone())?,
            "resolve_media" => rs.call("media", a.clone())?,
            "resolve_import" => rs.call_for("import", a.clone(), Duration::from_secs(300))?,
            "resolve_open_timeline" => rs.call("open_timeline", a.clone())?,
            "resolve_new_timeline" => rs.call("new_timeline", json!({"name": str_of("name")?, "width": a["width"].as_u64().unwrap_or(1920), "height": a["height"].as_u64().unwrap_or(1080), "fps": a["fps"].as_f64().unwrap_or(60.0)}))?,
            "resolve_place" => rs.call_for("place", a.clone(), Duration::from_secs(300))?,
            "resolve_edit_clips" => rs.call("edit", a.clone())?,
            "resolve_markers" => rs.call("markers", a.clone())?,
            "resolve_save" => rs.call("save", json!({}))?,
            "resolve_view_frame" => return self.view_frame(a),
            "resolve_render" => {
                let dir = a["folder"].as_str().map_or_else(|| self.out.clone().unwrap_or_else(default_render_dir), PathBuf::from);
                std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
                if a["from"].is_number() != a["to"].is_number() {
                    bail!("give both `from` and `to`, or neither");
                }
                let file = resolve_push::new_file(&dir, &sanitize(str_of("name")?), "mp4");
                let stem = file.file_stem().unwrap_or_default().to_string_lossy().to_string();
                let mut r = rs.call("render", json!({"dir": dir, "name": stem, "format": "mp4", "codecs": ["H264_NVIDIA", "H264_AMD", "H264_INTEL", "H264"], "audio_codec": "aac",
                    "kbps": (a["mbps"].as_f64().unwrap_or(25.0) * 1000.0).round(), "from": a["from"], "to": a["to"]}))?;
                r["file"] = json!(file);
                r
            }
            "resolve_render_status" => rs.call("render_status", json!({"job": str_of("job")?}))?,
            "resolve_to_effectcraft" => {
                let ids: Vec<String> = serde_json::from_value(a["ids"].clone()).unwrap_or_default();
                let sent = resolve_push::to_effectcraft(rs, &mut self.effectcraft().0, &mut Links::load(&self.links)?, &ids, a["one_comp"] == true)?;
                json!({"comps": sent})
            }
            "filmcraft_to_resolve" => {
                let (mut fc, agent) = self.filmcraft()?;
                let out = self.out.clone().or_else(|| agent_dir("FilmCraft").filter(|_| agent)).unwrap_or_else(default_render_dir);
                json!(timeline_push::to_resolve(&mut fc, rs, a["name"].as_str(), &out)?)
            }
            "effectcraft_to_resolve" => self.start_transfer(a)?,
            "transfer_status" => self.transfer(Duration::from_secs(20))?,
            "resolve_lua" if self.allow_lua => rs.call("lua", json!({"code": str_of("code")?}))?,
            _ => bail!("unknown tool {name}"),
        }))
    }

    fn view_frame(&self, a: &Value) -> Result<Reply> {
        let path = self.rs.dir().join("frame.jpg");
        let _ = std::fs::remove_file(&path);
        self.rs.call("frame", json!({"path": path, "at": a["at"]}))?;
        let t0 = Instant::now();
        loop {
            let b = std::fs::read(&path).unwrap_or_default();
            if b.ends_with(&[0xFF, 0xD9]) {
                return Ok(Reply::Image(b, "image/jpeg"));
            }
            if t0.elapsed() > Duration::from_secs(10) {
                bail!("Resolve did not write the image");
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn start_transfer(&self, a: &Value) -> Result<Value> {
        {
            let mut job = self.job.lock().unwrap_or_else(|e| e.into_inner());
            if job.as_ref().is_some_and(|j| j.end.is_none()) {
                bail!("a render is already on its way to Resolve (transfer_status)");
            }
            *job = Some(Job { percent: 0.0, end: None });
        }
        let (mut ec, agent) = self.effectcraft();
        let out = self.out.clone().or_else(|| agent_dir("EffectCraft").filter(|_| agent)).unwrap_or_else(default_render_dir);
        let (rs, links, job) = (self.rs.clone(), self.links.clone(), self.job.clone());
        // An id given as a number works too.
        let comp = a["comp"].as_str().map(str::to_string).or_else(|| a["comp"].as_u64().map(|n| n.to_string()));
        let (at, alpha) = (a["at"].as_f64(), a["alpha"] == true);
        std::thread::spawn(move || {
            let opts = RenderOptions { format: "prores".into(), prores_profile: None, alpha, timeout: Duration::from_secs(3 * 3600) };
            let set = |f: &dyn Fn(&mut Job)| {
                if let Some(j) = job.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
                    f(j);
                }
            };
            let r = Links::load(&links).and_then(|mut l| resolve_push::to_resolve(&rs, &mut ec, &mut l, comp.as_deref(), at, &opts, &out, |p| set(&|j| j.percent = (p * 100.0).round())));
            let end = r.map(|d| json!(d)).map_err(|e| format!("{e:#}"));
            set(&|j| j.end = Some(end.clone()));
        });
        self.transfer(ANSWER_WITHIN)
    }

    /// The transfer's result, waited for a little while.
    fn transfer(&self, wait: Duration) -> Result<Value> {
        let t0 = Instant::now();
        loop {
            match self.job.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
                None => return Ok(json!({"state": "nothing sent yet"})),
                Some(Job { end: Some(Ok(v)), .. }) => return Ok(json!({"state": "done", "result": v})),
                Some(Job { end: Some(Err(e)), .. }) => bail!("{e}"),
                Some(j) if t0.elapsed() > wait => return Ok(json!({"state": "rendering in EffectCraft", "percent": j.percent, "next": "call transfer_status"})),
                Some(_) => {}
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    fn answer(&self, req: &Value) -> Option<Value> {
        let id = req.get("id").filter(|i| !i.is_null())?;
        let p = &req["params"];
        let ok = |r: Value| Some(json!({"jsonrpc": "2.0", "id": id, "result": r}));
        match req["method"].as_str().unwrap_or("") {
            "initialize" => ok(json!({"protocolVersion": p["protocolVersion"].as_str().unwrap_or("2025-06-18"), "capabilities": {"tools": {}},
                "serverInfo": {"name": "craftlink", "version": env!("CARGO_PKG_VERSION")}, "instructions": INSTRUCTIONS})),
            "ping" => ok(json!({})),
            "tools/list" => ok(json!({"tools": self.tools()})),
            "tools/call" => {
                let args = p.get("arguments").filter(|a| a.is_object()).cloned().unwrap_or_else(|| json!({}));
                ok(match self.call(p["name"].as_str().unwrap_or(""), &args) {
                    Ok(Reply::Json(v)) => json!({"content": [{"type": "text", "text": v.to_string()}]}),
                    Ok(Reply::Image(b, mime)) => json!({"content": [{"type": "image", "data": base64(&b), "mimeType": mime}]}),
                    Err(e) => json!({"content": [{"type": "text", "text": format!("{e:#}")}], "isError": true}),
                })
            }
            m => Some(json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": format!("unknown method {m}")}})),
        }
    }

    /// Serves until the client closes its end.
    pub fn serve(self) -> Result<()> {
        let mut out = std::io::stdout();
        for line in std::io::stdin().lock().lines() {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            let reply = match serde_json::from_str::<Value>(&line) {
                Ok(req) => self.answer(&req),
                Err(e) => Some(json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": e.to_string()}})),
            };
            if let Some(r) = reply {
                writeln!(out, "{r}")?;
                out.flush()?;
            }
        }
        Ok(())
    }
}

fn base64(b: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut o = String::with_capacity(b.len().div_ceil(3) * 4);
    for c in b.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            o.push(if i <= c.len() { A[(n >> (18 - 6 * i) & 63) as usize] as char } else { '=' });
        }
    }
    o
}

#[cfg(test)]
mod tests {
    #[test]
    fn base64() {
        assert_eq!(["", "f", "fo", "foo", "foob"].map(|s| super::base64(s.as_bytes())), ["", "Zg==", "Zm8=", "Zm9v", "Zm9vYg=="]);
    }
}
