//! EffectCraft comp ↔ FilmCraft clip links, kept in a small JSON file so a second push updates
//! the same clip instead of adding another one.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Link {
    /// EffectCraft project (`None` until it is saved).
    pub ec_project: Option<String>,
    pub ec_comp: u64,
    pub ec_comp_name: String,
    /// Original FilmCraft sequence and clip (absent for a comp made in EffectCraft).
    pub fc_sequence: Option<u64>,
    pub fc_clip: Option<u64>,
    /// Position of the original clip in the sequence, in ticks.
    pub fc_start: Option<i64>,
    /// The clip had a speed change or played backward: the render already holds it.
    #[serde(default)]
    pub fc_retimed: bool,
    /// Source file of the original clip.
    pub source: Option<String>,
    /// Last render sent to FilmCraft, and the FilmCraft project item that reads it.
    pub render: Option<String>,
    pub fc_item: Option<u64>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Links {
    #[serde(skip)]
    path: PathBuf,
    pub links: Vec<Link>,
}

impl Links {
    pub fn default_path() -> PathBuf {
        dirs::data_dir().unwrap_or_else(std::env::temp_dir).join("craftlink").join("links.json")
    }

    pub fn load(path: &Path) -> Result<Self> {
        let mut l: Links = match std::fs::read_to_string(path) {
            Ok(t) => serde_json::from_str(&t).with_context(|| format!("unreadable links file: {}", path.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Links::default(),
            Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
        };
        l.path = path.to_path_buf();
        Ok(l)
    }

    pub fn save(&self) -> Result<()> {
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        // Atomic write: a half-written file would lose every link.
        let tmp = self.path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(self)?)?;
        std::fs::rename(&tmp, &self.path).with_context(|| format!("writing {}", self.path.display()))
    }

    pub fn find(&self, project: Option<&str>, comp: u64, name: &str) -> Option<&Link> {
        self.links.iter().rev().find(|l| l.ec_project.as_deref() == project && l.ec_comp == comp && l.ec_comp_name == name)
    }

    /// Adds `link`, or replaces the one for the same comp.
    pub fn upsert(&mut self, link: Link) {
        self.links.retain(|l| !(l.ec_project == link.ec_project && l.ec_comp == link.ec_comp && l.ec_comp_name == link.ec_comp_name));
        self.links.push(link);
    }
}
