//! The EffectCraft commands craftlink uses.

use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, bail};
use serde_json::{Value, json};

use crate::control::Client;

pub struct EffectCraft(pub Client);

/// Settings of the render sent to FilmCraft.
#[derive(Clone, Debug)]
pub struct RenderOptions {
    /// `prores`, `h264`, `hevc`, `webm`…
    pub format: String,
    /// ProRes profile (`hq`, `4444`…); ignored by the other formats.
    pub prores_profile: Option<String>,
    /// Keep the alpha channel (ProRes 4444 / WebM).
    pub alpha: bool,
    pub timeout: Duration,
}

impl RenderOptions {
    pub fn extension(&self) -> &'static str {
        match self.format.as_str() {
            "prores" | "uncompressed" => "mov",
            "webm" => "webm",
            "gif" => "gif",
            _ => "mp4",
        }
    }
}

#[derive(Clone, Debug)]
pub struct CompInfo {
    pub id: u64,
    pub name: String,
    pub duration: f64,
}

impl EffectCraft {
    /// Checks that the app answers; returns the project path (or "untitled").
    pub fn ping(&mut self) -> Result<String> {
        let s = self.0.exec("project.summary", json!({}))?;
        Ok(s["path"].as_str().unwrap_or("(untitled project)").to_string())
    }

    pub fn project_path(&mut self) -> Result<Option<String>> {
        Ok(self.0.exec("project.summary", json!({}))?["path"].as_str().map(str::to_string))
    }

    /// The named comp (id or name), or the active comp.
    pub fn comp(&mut self, comp: Option<&str>) -> Result<CompInfo> {
        let p = match comp {
            Some(c) => match c.parse::<u64>() {
                Ok(id) => json!({"comp": id}),
                Err(_) => json!({"comp": c}),
            },
            None => json!({}),
        };
        let v = self.0.exec("comp.info", p).map_err(|e| anyhow!("{e:#}\nOpen a composition in EffectCraft or pass --comp."))?;
        Ok(CompInfo {
            id: v["id"].as_u64().ok_or_else(|| anyhow!("EffectCraft: comp.info returned no id"))?,
            name: v["name"].as_str().unwrap_or("Comp").to_string(),
            duration: v["duration"].as_f64().unwrap_or(0.0),
        })
    }

    pub fn import(&mut self, path: &str) -> Result<u64> {
        let r = self.0.exec("file.import", json!({"paths": [path]}))?;
        r["items"].as_array().and_then(|a| a.first()).and_then(Value::as_u64).ok_or_else(|| anyhow!("EffectCraft imported nothing from {path}"))
    }

    pub fn new_comp(&mut self, name: &str, width: u32, height: u32, fps: f64, duration: f64) -> Result<u64> {
        let r = self.0.exec("comp.new", json!({"name": name, "width": width, "height": height, "frameRate": fps, "duration": duration}))?;
        r["comp"].as_u64().ok_or_else(|| anyhow!("EffectCraft: comp.new returned no id"))
    }

    /// Adds footage `item` to `comp` so that comp frame 0 is frame `source_in` of the file,
    /// trimmed to `duration` seconds. `speed` (1 = 100%) and `reverse` play it as FilmCraft does.
    #[allow(clippy::too_many_arguments)]
    pub fn add_trimmed_layer(&mut self, comp: u64, item: u64, source_in: f64, duration: f64, speed: f64, reverse: bool, fps: f64) -> Result<u64> {
        self.add_layer_at(comp, item, 0.0, source_in, duration, speed, reverse, fps)
    }

    /// Same, but the footage starts `at` seconds into the comp (a whole number of frames).
    #[allow(clippy::too_many_arguments)]
    pub fn add_layer_at(&mut self, comp: u64, item: u64, at: f64, source_in: f64, duration: f64, speed: f64, reverse: bool, fps: f64) -> Result<u64> {
        if (speed - 1.0).abs() > 1e-9 || reverse {
            return self.add_retimed_layer(comp, item, at, source_in, duration, speed, reverse, fps);
        }
        let r = self.0.exec("layer.addItem", json!({"comp": comp, "item": item, "time": at - source_in, "in": at, "out": at + duration}))?;
        r["layer"].as_u64().ok_or_else(|| anyhow!("EffectCraft: layer.addItem returned no id"))
    }

    /// The layer shows source time `(t - start) * speed` at comp time `t` (backward when reversed), so
    /// `start` puts the clip's first shown frame on comp frame 0. EffectCraft rounds a given `start` to
    /// a comp frame, which is `speed` source frames: a fast clip is placed at 100% first, then stretched.
    #[allow(clippy::too_many_arguments)]
    fn add_retimed_layer(&mut self, comp: u64, item: u64, at: f64, source_in: f64, duration: f64, speed: f64, reverse: bool, fps: f64) -> Result<u64> {
        let r = self.0.exec("layer.addItem", json!({"comp": comp, "item": item, "time": 0.0}))?;
        let layer = r["layer"].as_u64().ok_or_else(|| anyhow!("EffectCraft: layer.addItem returned no id"))?;
        let stretch = json!({"comp": comp, "layers": [layer], "percent": if reverse { -100.0 / speed } else { 100.0 / speed }, "hold": "in"});
        if speed > 1.0 {
            let first = if reverse { source_in + duration * speed - 1.0 / fps } else { source_in };
            self.0.exec("layer.timing", json!({"comp": comp, "layers": [layer], "start": at - first, "in": at, "out": at + duration}))?;
            self.0.exec("layer.timeStretch", stretch)?;
            self.0.exec("layer.timing", json!({"comp": comp, "layers": [layer], "in": at, "out": at + duration}))?;
        } else {
            let start = if reverse { source_in / speed + duration - 1.0 / fps } else { -source_in / speed };
            self.0.exec("layer.timeStretch", stretch)?;
            self.0.exec("layer.timing", json!({"comp": comp, "layers": [layer], "start": at + start, "in": at, "out": at + duration}))?;
        }
        Ok(layer)
    }

    /// Renders `comp` to `output` through the render queue, leaving the queue's other items
    /// alone (they are unchecked for the render, then checked again).
    pub fn render(&mut self, comp: u64, output: &str, opts: &RenderOptions, mut progress: impl FnMut(f64)) -> Result<String> {
        let mut add = json!({"comp": comp, "format": opts.format, "output": output, "timeSpan": "comp"});
        if opts.format == "prores" {
            let profile = opts.prores_profile.clone().unwrap_or_else(|| if opts.alpha { "4444".into() } else { "hq".into() });
            add["proresProfile"] = json!(profile);
        }
        if opts.alpha {
            add["channels"] = json!("rgba");
        }

        // Items already queued would render too: set them aside.
        let before = self.0.exec("renderQueue.list", json!({}))?;
        if before["rendering"].as_bool() == Some(true) {
            bail!("EffectCraft is already rendering; wait for the current render to finish.");
        }
        let parked: Vec<u64> = before["items"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|i| i["statusLabel"].as_str() == Some("Queued"))
            .filter_map(|i| i["id"].as_u64())
            .collect();
        for id in &parked {
            self.0.exec("renderQueue.setRender", json!({"item": id, "render": false}))?;
        }

        let result = self.render_one(add, opts.timeout, &mut progress);

        for id in &parked {
            if let Err(e) = self.0.exec("renderQueue.setRender", json!({"item": id, "render": true})) {
                eprintln!("warning: could not check render queue item {id} again: {e:#}");
            }
        }
        result
    }

    fn render_one(&mut self, add: Value, timeout: Duration, progress: &mut impl FnMut(f64)) -> Result<String> {
        let item = self.0.exec("renderQueue.add", add)?["item"].as_u64().ok_or_else(|| anyhow!("EffectCraft: renderQueue.add returned no id"))?;
        // `wait: false`: a control request times out after 60 s, a long render doesn't. Poll the queue.
        let started = self.0.exec("renderQueue.render", json!({"wait": false}));
        let outcome = started.and_then(|_| self.wait(item, timeout, progress));
        // The temporary item doesn't belong in the user's queue.
        if let Err(e) = self.0.exec("renderQueue.remove", json!({"item": item})) {
            eprintln!("warning: item {item} left in the render queue: {e:#}");
        }
        outcome
    }

    fn wait(&mut self, item: u64, timeout: Duration, progress: &mut impl FnMut(f64)) -> Result<String> {
        let t0 = Instant::now();
        loop {
            let list = self.0.exec("renderQueue.list", json!({}))?;
            let it = list["items"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|i| i["id"].as_u64() == Some(item))
                .cloned()
                .ok_or_else(|| anyhow!("EffectCraft: render item {item} disappeared from the queue"))?;
            match it["statusLabel"].as_str().unwrap_or("") {
                "Done" => {
                    progress(1.0);
                    return it["outputPath"].as_str().map(str::to_string).ok_or_else(|| anyhow!("EffectCraft: render finished without an output path"));
                }
                "Failed" => bail!("EffectCraft: the render failed: {}", it["status"]["Failed"].as_str().unwrap_or("unknown reason")),
                "User Stopped" => bail!("EffectCraft: the render was stopped by the user"),
                "Needs Output" => bail!("EffectCraft: the render has no output file"),
                _ => {}
            }
            if let Some(p) = progress_of(&list["progress"]) {
                progress(p);
            }
            if t0.elapsed() > timeout {
                let _ = self.0.exec("renderQueue.stop", json!({}));
                bail!("EffectCraft: render stopped after {} s (see --render-timeout)", timeout.as_secs());
            }
            std::thread::sleep(Duration::from_millis(400));
        }
    }
}

/// `progress` of `renderQueue.list`: a number 0–1, or an object `{done, total}` / `{fraction}`.
fn progress_of(v: &Value) -> Option<f64> {
    if let Some(f) = v.as_f64() {
        return Some(f);
    }
    if let Some(f) = v.get("fraction").and_then(Value::as_f64) {
        return Some(f);
    }
    let done = v.get("done").or(v.get("frame")).and_then(Value::as_f64)?;
    let total = v.get("total").or(v.get("frames")).and_then(Value::as_f64)?;
    (total > 0.0).then(|| done / total)
}
