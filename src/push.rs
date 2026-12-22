//! Both push directions.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Result, bail};

use crate::effectcraft::{EffectCraft, RenderOptions};
use crate::filmcraft::FilmCraft;
use crate::links::{Link, Links};

/// Where the render goes in FilmCraft.
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum Mode {
    /// Replace the media of the original clip (comp sent from FilmCraft).
    Replace,
    /// Place the render on a new track, above the original clip.
    Above,
    /// Place the render on a new track, at the playhead.
    Playhead,
}

/// What `to_effectcraft` made for one clip.
#[derive(Debug)]
pub struct Sent {
    pub clip: u64,
    pub clip_name: String,
    pub comp: u64,
    pub comp_name: String,
    pub warnings: Vec<String>,
}

/// FilmCraft → EffectCraft: each video clip becomes a composition with the sequence's frame
/// size and rate, holding the footage trimmed exactly as in the timeline.
pub fn to_effectcraft(fc: &mut FilmCraft, ec: &mut EffectCraft, links: &mut Links, clips: &[u64]) -> Result<Vec<Sent>> {
    let seq = fc.sequence()?;
    let ids: Vec<u64> = if clips.is_empty() { seq.selection.iter().copied().filter(|c| seq.clip(*c).is_some()).collect() } else { clips.to_vec() };
    if ids.is_empty() {
        bail!("No video clip selected in the FilmCraft timeline (select one, or pass --clip <id>).");
    }

    let project = ec.project_path()?;
    let mut sent = Vec::new();
    for id in ids {
        let Some(clip) = seq.clip(id).cloned() else { bail!("Clip {id} is not a video clip of sequence \"{}\".", seq.name) };
        let Some(path) = fc.media_path(clip.item)? else {
            bail!("\"{}\" does not come from a file (nested sequence, title, generator…): nothing to send.", clip.name);
        };
        let mut warnings = Vec::new();
        // EffectCraft stretches a layer from 1% to 9900%.
        let (mut speed, mut reverse) = (clip.speed, clip.reverse);
        if !(1.0 / 99.0..=100.0).contains(&speed) {
            warnings.push(format!("{:.2}% speed is out of EffectCraft's range: the comp plays the footage at 100%", speed * 100.0));
            (speed, reverse) = (1.0, false);
        }

        let item = ec.import(&path)?;
        let comp_name = format!("{} (FilmCraft {})", clip.name, clip.id);
        let comp = ec.new_comp(&comp_name, seq.width, seq.height, seq.rate.fps(), clip.duration_s())?;
        ec.add_trimmed_layer(comp, item, clip.source_in_s(), clip.duration_s(), speed, reverse, seq.rate.fps())?;

        links.upsert(Link {
            ec_project: project.clone(),
            ec_comp: comp,
            ec_comp_name: comp_name.clone(),
            fc_sequence: Some(seq.id),
            fc_clip: Some(clip.id),
            fc_start: Some(clip.start),
            fc_retimed: (clip.speed - 1.0).abs() > 1e-9 || clip.reverse,
            source: Some(path),
            render: None,
            fc_item: None,
        });
        links.save()?;
        sent.push(Sent { clip: clip.id, clip_name: clip.name, comp, comp_name, warnings });
    }
    Ok(sent)
}

/// What `to_filmcraft` did.
#[derive(Debug, PartialEq)]
pub enum Placed {
    /// The original clip now plays the render.
    Replaced { clip: u64 },
    /// New clip(s) placed on a new track.
    Placed { clips: Vec<u64> },
    /// The render was written over the file FilmCraft already uses, and FilmCraft read it again.
    Refreshed { item: u64 },
}

#[derive(Debug)]
pub struct Delivered {
    pub comp_name: String,
    pub render: String,
    pub placed: Placed,
}

/// EffectCraft → FilmCraft: renders the comp, imports the file into FilmCraft and places it.
/// Pushing the same comp again rewrites the same file: FilmCraft reads it again, no re-import.
#[allow(clippy::too_many_arguments)]
pub fn to_filmcraft(
    fc: &mut FilmCraft,
    ec: &mut EffectCraft,
    links: &mut Links,
    comp: Option<&str>,
    mode: Option<Mode>,
    opts: &RenderOptions,
    out_dir: &Path,
    progress: impl FnMut(f64),
) -> Result<Delivered> {
    let info = ec.comp(comp)?;
    let project = ec.project_path()?;
    let mut link = links.find(project.as_deref(), info.id, &info.name).cloned().unwrap_or_else(|| Link {
        ec_project: project.clone(),
        ec_comp: info.id,
        ec_comp_name: info.name.clone(),
        ..Link::default()
    });

    // The same file on every push (as long as the format doesn't change).
    let output = match &link.render {
        Some(r) if Path::new(r).extension().and_then(|e| e.to_str()) == Some(opts.extension()) => PathBuf::from(r),
        _ => out_dir.join(format!("{}-{}.{}", sanitize(&info.name), unix_time(), opts.extension())),
    };
    std::fs::create_dir_all(out_dir)?;
    let rendered = ec.render(info.id, &output.to_string_lossy(), opts, progress)?;

    // Already imported and still read by the same item: FilmCraft only has to read the file again.
    if mode.is_none()
        && let Some(item) = link.fc_item
        && matches!(fc.media_path(item), Ok(Some(p)) if same_path(&p, &rendered))
    {
        fc.refresh_changed()?;
        link.render = Some(rendered.clone());
        links.upsert(link);
        links.save()?;
        return Ok(Delivered { comp_name: info.name, render: rendered, placed: Placed::Refreshed { item } });
    }

    let item = fc.import(&rendered)?;
    // Replacing the media keeps the clip's own speed, which the render of a retimed clip already
    // holds: it goes above the clip instead, at normal speed.
    let mode = mode.unwrap_or(match link.fc_clip {
        Some(_) if link.fc_retimed => Mode::Above,
        Some(_) => Mode::Replace,
        None => Mode::Playhead,
    });
    let placed = match mode {
        Mode::Replace if link.fc_retimed => {
            bail!("The original clip has a speed change, which would apply a second time to the render; use --mode above (the render is imported: {rendered}).")
        }
        Mode::Replace => {
            let Some(clip) = link.fc_clip else {
                bail!("\"{}\" was not sent from FilmCraft: there is no original clip to replace (use --mode playhead).", info.name)
            };
            let seq = fc.sequence()?;
            if Some(seq.id) != link.fc_sequence {
                bail!("Open the sequence clip {clip} comes from in FilmCraft, then run again (the render is imported: {rendered}).");
            }
            if seq.clip(clip).is_none() {
                bail!("The original clip {clip} is no longer in the sequence; run again with --mode above or --mode playhead.");
            }
            fc.replace(&[clip], item)?;
            Placed::Replaced { clip }
        }
        Mode::Above => {
            let time = match link.fc_start {
                Some(t) if fc.sequence()?.id == link.fc_sequence.unwrap_or(u64::MAX) => Some(t),
                _ => None,
            };
            Placed::Placed { clips: fc.place(item, time, "new")? }
        }
        Mode::Playhead => Placed::Placed { clips: fc.place(item, None, "new")? },
    };

    link.render = Some(rendered.clone());
    link.fc_item = Some(item);
    links.upsert(link);
    links.save()?;
    Ok(Delivered { comp_name: info.name, render: rendered, placed })
}

/// Where `app` (EffectCraft, FilmCraft) may write by default when it lets agents in.
pub fn agent_dir(app: &str) -> Option<PathBuf> {
    Some(dirs::document_dir()?.join("ArtCraft").join("Agents").join(app).join("craftlink"))
}

pub fn default_render_dir() -> PathBuf {
    dirs::video_dir().or_else(dirs::data_dir).unwrap_or_else(std::env::temp_dir).join("craftlink")
}

/// Whether two paths name the same file, as each app may spell it differently
/// (on Windows: `\\` or `/`, any letter case, a `\\?\\` prefix).
pub(crate) fn same_path(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    if let (Ok(x), Ok(y)) = (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        return x == y;
    }
    cfg!(windows) && a.replace('/', "\\").eq_ignore_ascii_case(&b.replace('/', "\\"))
}

/// A file name that is safe on all three systems.
pub(crate) fn sanitize(name: &str) -> String {
    let s: String = name.chars().map(|c| if c.is_alphanumeric() || matches!(c, '-' | '_' | ' ') { c } else { '_' }).collect();
    let s = s.trim().replace(' ', "_");
    if s.is_empty() { "comp".into() } else { s.chars().take(60).collect() }
}

fn unix_time() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    #[test]
    fn sanitize() {
        assert_eq!(super::sanitize("Title: intro/v2 "), "Title__intro_v2");
        assert_eq!(super::sanitize("***"), "___");
        assert_eq!(super::sanitize(""), "comp");
    }

    #[test]
    fn same_path() {
        assert!(super::same_path("/r/a.mov", "/r/a.mov"));
        assert!(!super::same_path("/r/a.mov", "/r/b.mov"));
        assert_eq!(super::same_path("C:/R/A.mov", "c:\\r\\a.mov"), cfg!(windows));
    }
}
