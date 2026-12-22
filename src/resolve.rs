//! DaVinci Resolve, free edition included, through the Lua script craftlink puts in its Scripts menu.
//!
//! The free edition refuses programs from outside, and since 21.1 runs no Python; a Lua script
//! started from Workspace › Scripts still gets the `resolve` object. That script (`lua/craftlink.lua`)
//! and this client pass requests and replies as files in one folder: no port, nothing on the network.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail};
use serde::Deserialize;
use serde_json::{Value, json};

const SCRIPT: &str = include_str!("../lua/craftlink.lua");
const FILES: [&str; 3] = ["request.lua", "reply.json", "state.json"];
/// The script signals itself every second, except while Resolve works on a request.
const FRESH: u64 = 6;

/// What the script last said about itself.
#[derive(Clone, Debug, Deserialize)]
pub struct State {
    pub session: String,
    pub time: u64,
    pub active: bool,
    pub bridge: String,
    #[serde(default)]
    pub resolve: String,
}

pub struct Resolve {
    dir: PathBuf,
}

/// A clip of the Resolve timeline; times in seconds from the start of the timeline.
#[derive(Clone, Debug, Deserialize)]
pub struct Clip {
    pub id: String,
    #[serde(default)]
    pub name: String,
    pub track: u32,
    pub start: f64,
    pub duration: f64,
    pub path: Option<String>,
    pub source_fps: Option<f64>,
    pub source_in: Option<f64>,
    #[serde(default = "one")]
    pub speed: f64,
    #[serde(default)]
    pub reverse: bool,
    pub speed_from: Option<String>,
    pub media_id: Option<String>,
}

fn one() -> f64 {
    1.0
}

/// Folder shared with the script. In the home folder on purpose: Windows gives programs started by
/// a Store app (Claude Desktop) their own private copy of AppData, which Resolve would not see.
pub fn default_dir() -> PathBuf {
    dirs::home_dir().unwrap_or_else(std::env::temp_dir).join(".craftlink").join("resolve")
}

/// Where Resolve lists the user's scripts.
pub fn scripts_dir() -> Result<PathBuf> {
    let base = if cfg!(windows) {
        dirs::config_dir().map(|d| d.join("Blackmagic Design").join("DaVinci Resolve").join("Support"))
    } else if cfg!(target_os = "macos") {
        dirs::data_dir().map(|d| d.join("Blackmagic Design").join("DaVinci Resolve"))
    } else {
        dirs::data_dir().map(|d| d.join("DaVinciResolve"))
    };
    Ok(base.ok_or_else(|| anyhow!("no home folder"))?.join("Fusion").join("Scripts").join("Utility"))
}

impl Resolve {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The script as installed: it carries the folder it shares with craftlink.
    pub fn script(&self) -> String {
        SCRIPT.replace("@@DIR@@", &self.dir.to_string_lossy().replace('\\', "/")).replace("@@VERSION@@", env!("CARGO_PKG_VERSION"))
    }

    /// Writes the script in Resolve's Scripts menu and prepares the shared folder.
    pub fn install(&self, scripts: &Path) -> Result<PathBuf> {
        std::fs::create_dir_all(&self.dir).with_context(|| format!("creating {}", self.dir.display()))?;
        for f in FILES {
            let p = self.dir.join(f);
            if !p.exists() {
                std::fs::write(&p, "\n")?;
            }
        }
        std::fs::create_dir_all(scripts).with_context(|| format!("creating {}", scripts.display()))?;
        let to = scripts.join("craftlink.lua");
        std::fs::write(&to, self.script()).with_context(|| format!("writing {}", to.display()))?;
        Ok(to)
    }

    pub fn state(&self) -> Option<State> {
        serde_json::from_str(&std::fs::read_to_string(self.dir.join("state.json")).ok()?).ok()
    }

    /// Fails with what to do when the script is not running.
    pub fn check(&self) -> Result<State> {
        const START: &str = "In DaVinci Resolve, open a project, then Workspace > Scripts > craftlink.";
        let Some(s) = self.state() else {
            bail!("the craftlink script never ran in DaVinci Resolve. Run `craftlink resolve install` once. {START}");
        };
        if !s.active || unix_time().saturating_sub(s.time) > FRESH {
            bail!("the craftlink script is not running in DaVinci Resolve. {START}");
        }
        if s.bridge != env!("CARGO_PKG_VERSION") {
            bail!("the script in Resolve is version {}, craftlink is {}: run `craftlink resolve install`. {START}", s.bridge, env!("CARGO_PKG_VERSION"));
        }
        Ok(s)
    }

    pub fn call(&self, op: &str, params: Value) -> Result<Value> {
        self.call_for(op, params, Duration::from_secs(90))
    }

    pub fn call_for(&self, op: &str, params: Value, timeout: Duration) -> Result<Value> {
        if self.state().is_none() {
            self.check()?;
        }
        // One request at a time, whichever craftlink sends it (the command line, or an MCP server).
        let lock = std::fs::File::create(self.dir.join("lock")).context("craftlink's folder for Resolve")?;
        lock.lock()?;
        // Right after a long request, the script may need a moment to signal itself again.
        let t0 = Instant::now();
        let state = loop {
            match self.check() {
                Err(_) if t0.elapsed() < Duration::from_millis(1500) => std::thread::sleep(Duration::from_millis(100)),
                r => break r?,
            }
        };
        let id = format!("{}-{}", std::process::id(), SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos());
        let request = format!("return {}\n", lua(&json!({"id": id, "op": op, "params": params})));
        replace_file(&self.dir.join("request.lua"), &request)?;

        let (t0, reply) = (Instant::now(), self.dir.join("reply.json"));
        loop {
            // A half-written reply does not parse: read it again.
            if let Some(v) = std::fs::read_to_string(&reply).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok())
                && v["id"] == json!(id)
            {
                return if v["ok"] == true { Ok(v["result"].clone()) } else { Err(anyhow!("Resolve: {}", v["error"].as_str().unwrap_or("unknown error"))) };
            }
            let now = self.state();
            if now.as_ref().is_some_and(|s| s.session != state.session || !s.active) {
                bail!("the craftlink script stopped in Resolve before answering `{op}`: check the timeline before trying again");
            }
            if t0.elapsed() > timeout {
                bail!("Resolve has not answered `{op}` after {} s (a dialog open in Resolve?). It may still do it: check the timeline before trying again", timeout.as_secs());
            }
            std::thread::sleep(Duration::from_millis(15));
        }
    }

    pub fn clips(&self, ids: &[String]) -> Result<Vec<Clip>> {
        let v = if ids.is_empty() { self.call("selection", json!({}))? } else { self.call("timeline", json!({}))? };
        let mut all: Vec<Clip> = serde_json::from_value(v["clips"].clone()).context("Resolve: unreadable clip list")?;
        if ids.is_empty() {
            if all.is_empty() {
                bail!("no video clip selected in Resolve, nor under the playhead");
            }
            return Ok(all);
        }
        for id in ids {
            if !all.iter().any(|c| &c.id == id) {
                bail!("clip {id} is not a video clip of the current Resolve timeline");
            }
        }
        all.retain(|c| ids.contains(&c.id));
        Ok(all)
    }
}

/// Renames over the old file; Windows refuses while the script reads it.
fn replace_file(path: &Path, text: &str) -> Result<()> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, text)?;
    let t0 = Instant::now();
    loop {
        match std::fs::rename(&tmp, path) {
            Ok(()) => return Ok(()),
            Err(_) if t0.elapsed() < Duration::from_secs(3) => std::thread::sleep(Duration::from_millis(10)),
            Err(e) => return Err(e).with_context(|| format!("writing {}", path.display())),
        }
    }
}

/// `v` as a Lua table, in ASCII, with short lines.
fn lua(v: &Value) -> String {
    match v {
        Value::Null => "nil".into(),
        Value::Bool(_) | Value::Number(_) => v.to_string(),
        Value::String(s) => {
            let mut o = String::from("\"");
            for b in s.bytes() {
                match b {
                    b' '..=b'~' if b != b'"' && b != b'\\' => o.push(b as char),
                    _ => _ = write!(o, "\\{b:03}"),
                }
            }
            o + "\""
        }
        Value::Array(a) => format!("{{{}}}", a.iter().map(lua).collect::<Vec<_>>().join(",\n")),
        Value::Object(m) => format!("{{{}}}", m.iter().map(|(k, v)| format!("[{}]={}", lua(&json!(k)), lua(v))).collect::<Vec<_>>().join(",\n")),
    }
}

fn unix_time() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_are_plain_ascii_lua() {
        assert_eq!(lua(&json!({"a": ["é\"\n", 1.5, true, null]})), "{[\"a\"]={\"\\195\\169\\034\\010\",\n1.5,\ntrue,\nnil}}");
    }
}
