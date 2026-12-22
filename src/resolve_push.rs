//! Resolve ↔ EffectCraft, both ways.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::effectcraft::{EffectCraft, RenderOptions};
use crate::push::sanitize;
use crate::resolve::{Clip, Resolve};

/// Which place of which Resolve timeline a comp comes from, and its last render there.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Link {
    pub ec_project: Option<String>,
    pub ec_comp: u64,
    pub ec_comp_name: String,
    pub timeline: Option<String>,
    /// Start of the comp in that timeline, in seconds.
    pub at: Option<f64>,
    pub render: Option<String>,
    pub media_id: Option<String>,
}

/// The links file, next to the folder shared with the script.
pub struct Links {
    path: PathBuf,
    pub links: Vec<Link>,
}

impl Links {
    pub fn load(path: &Path) -> Result<Self> {
        let links = match std::fs::read_to_string(path) {
            Ok(t) => serde_json::from_str(&t).with_context(|| format!("unreadable links file: {}", path.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
        };
        Ok(Self { path: path.to_path_buf(), links })
    }

    /// The comp's link; one made before the EffectCraft project was first saved still counts.
    fn find(&self, project: Option<&str>, comp: u64, name: &str) -> Option<Link> {
        let same = |l: &&Link| l.ec_comp == comp && l.ec_comp_name == name;
        let known = self.links.iter().rev().filter(same);
        known.clone().find(|l| l.ec_project.as_deref() == project).or_else(|| known.clone().find(|l| l.ec_project.is_none())).cloned()
    }

    fn put(&mut self, link: Link) -> Result<()> {
        self.links.retain(|l| !(l.ec_comp == link.ec_comp && l.ec_comp_name == link.ec_comp_name && (l.ec_project == link.ec_project || l.ec_project.is_none())));
        self.links.push(link);
        if let Some(d) = self.path.parent() {
            std::fs::create_dir_all(d)?;
        }
        let tmp = self.path.with_extension("tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(&self.links)?)?;
        std::fs::rename(&tmp, &self.path).with_context(|| format!("writing {}", self.path.display()))
    }
}

#[derive(Debug, Serialize)]
pub struct Sent {
    pub comp: u64,
    pub comp_name: String,
    pub clips: Vec<String>,
    pub at: f64,
    pub duration: f64,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

/// Resolve → EffectCraft: one comp per clip, or a single comp (`one_comp`) holding every clip at its
/// place, for effects that run across the cuts. `ids` empty: the selection, else the clip under the playhead.
pub fn to_effectcraft(rs: &Resolve, ec: &mut EffectCraft, links: &mut Links, ids: &[String], one_comp: bool) -> Result<Vec<Sent>> {
    let mut clips = rs.clips(ids)?;
    // Lower tracks first: each layer added goes on top.
    clips.sort_by(|a, b| a.track.cmp(&b.track).then(a.start.total_cmp(&b.start)));
    if let Some(c) = clips.iter().find(|c| c.path.as_deref().unwrap_or("").is_empty()) {
        bail!("\"{}\" does not come from a file (title, generator, compound clip…): nothing to send", c.name);
    }
    let tl = rs.call("timeline", json!({"to": 0}))?;
    let (w, h, fps) = (tl["width"].as_u64().unwrap_or(1920) as u32, tl["height"].as_u64().unwrap_or(1080) as u32, tl["fps"].as_f64().ok_or_else(|| anyhow!("Resolve: no timeline frame rate"))?);
    let timeline = tl["id"].as_str().map(str::to_string);
    let project = ec.project_path()?;

    let groups: Vec<Vec<Clip>> = if one_comp { vec![clips] } else { clips.into_iter().map(|c| vec![c]).collect() };
    let mut sent = Vec::new();
    for g in groups {
        let at = g.iter().map(|c| c.start).fold(f64::INFINITY, f64::min);
        let end = g.iter().map(|c| c.start + c.duration).fold(0.0, f64::max);
        let what = if g.len() == 1 { g[0].name.clone() } else { format!("{} clips", g.len()) };
        let name = format!("{what} (Resolve {:.2} s)", at);
        let mut warnings = Vec::new();
        let comp = ec.new_comp(&name, w, h, fps, end - at)?;
        for c in &g {
            let (mut speed, mut reverse) = (c.speed, c.reverse);
            if !(1.0 / 99.0..=100.0).contains(&speed) {
                warnings.push(format!("\"{}\": {:.2}% speed is out of EffectCraft's range, played at 100%", c.name, speed * 100.0));
                (speed, reverse) = (1.0, false);
            } else if c.speed_from.is_some() && (speed != 1.0 || reverse) {
                warnings.push(format!("\"{}\": speed worked out as {:.1}%{}; a speed ramp is not carried over", c.name, speed * 100.0, if reverse { ", reversed" } else { "" }));
            }
            let item = ec.import(c.path.as_deref().unwrap_or(""))?;
            ec.add_layer_at(comp, item, c.start - at, c.source_in.unwrap_or(0.0), c.duration, speed, reverse, fps)?;
        }
        links.put(Link { ec_project: project.clone(), ec_comp: comp, ec_comp_name: name.clone(), timeline: timeline.clone(), at: Some(at), render: None, media_id: None })?;
        sent.push(Sent { comp, comp_name: name, clips: g.into_iter().map(|c| c.name).collect(), at, duration: end - at, warnings });
    }
    Ok(sent)
}

#[derive(Clone, Debug, Serialize)]
pub struct Delivered {
    pub comp_name: String,
    pub render: String,
    /// `placed`: on a new track; `updated`: the clip already there plays the new render.
    pub done: &'static str,
    pub clip: Option<Value>,
}

/// EffectCraft → Resolve: renders the comp and lays it over the place it comes from, on a new track;
/// the original clips stay below. A comp already sent keeps its clip, which then plays the new render.
/// Each render is a new file: nothing is overwritten.
#[allow(clippy::too_many_arguments)]
pub fn to_resolve(rs: &Resolve, ec: &mut EffectCraft, links: &mut Links, comp: Option<&str>, at: Option<f64>, opts: &RenderOptions, out: &Path, progress: impl FnMut(f64)) -> Result<Delivered> {
    // Before a render that may take minutes: is Resolve there, on the right timeline?
    let open = rs.call("timeline", json!({"to": 0}))?;
    let info = ec.comp(comp)?;
    let project = ec.project_path()?;
    let mut link = links.find(project.as_deref(), info.id, &info.name).unwrap_or_default();
    (link.ec_project, link.ec_comp, link.ec_comp_name) = (project, info.id, info.name.clone());
    if link.timeline.is_some() && link.timeline.as_deref() != open["id"].as_str() && at.is_none() {
        bail!("\"{}\" comes from another Resolve timeline than \"{}\": open that one, or give a position", info.name, open["name"].as_str().unwrap_or("?"));
    }

    std::fs::create_dir_all(out).with_context(|| format!("creating {}", out.display()))?;
    let file = new_file(out, &sanitize(&info.name), opts.extension());
    let render = ec.render(info.id, &file.to_string_lossy(), opts, progress)?;

    if at.is_none()
        && let Some(id) = &link.media_id
    {
        let r = rs.call("replace_media", json!({"media_id": id, "path": render}))?;
        if r["replaced"] == true {
            link.render = Some(render.clone());
            links.put(link)?;
            return Ok(Delivered { comp_name: info.name, render, done: "updated", clip: None });
        }
    }
    let r = rs.call("place", json!({"clips": [{"path": render, "at": at.or(link.at), "track": "new"}], "bin": "EffectCraft"}))?;
    let clip = r["clips"][0].clone();
    if let Some(e) = clip["error"].as_str() {
        bail!("the render is done ({render}) but was not placed: {e}");
    }
    link.timeline = open["id"].as_str().map(str::to_string);
    link.at = clip["start"].as_f64();
    link.media_id = clip["media_id"].as_str().map(str::to_string);
    link.render = Some(render.clone());
    links.put(link)?;
    Ok(Delivered { comp_name: info.name, render, done: "placed", clip: Some(clip) })
}

/// `name v1.ext`, `name v2.ext`…: the first that does not exist.
pub fn new_file(dir: &Path, name: &str, ext: &str) -> PathBuf {
    (1..).map(|n| dir.join(format!("{name} v{n}.{ext}"))).find(|p| !p.exists()).unwrap_or_default()
}
