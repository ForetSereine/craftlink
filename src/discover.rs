//! Where each app listens and which token it takes, without the user copying either.
//!
//! Tried in order: an address given by hand, the app's own `agent-connection.json` (its Settings ▸
//! AI page), then the usual `--control` port. FilmCraft Nightly keeps its file in its own profile and
//! comes last.

use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::auth::is_hex256;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, clap::ValueEnum)]
pub enum Channel {
    /// Whichever is open: stable, then `--control`, then Nightly.
    #[default]
    Auto,
    Stable,
    Nightly,
}

/// How to reach one app.
#[derive(Clone, Debug, PartialEq)]
pub struct Target {
    pub addr: String,
    pub token: Option<String>,
    /// Read from the app's own connection file.
    pub published: bool,
    /// What was found, for `craftlink status`.
    pub label: String,
}

/// `agent-connection.json`, written by a Craft app while it lets agents in.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Connection {
    version: u32,
    port: u16,
    token_file: PathBuf,
    #[serde(default)]
    app: String,
}

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

fn read_token(path: &Path) -> Option<String> {
    let t = std::fs::read_to_string(path).ok()?.trim().to_string();
    is_hex256(&t).then_some(t)
}

/// The connection an app published in `dir`. A file naming a port nothing listens on (a crashed
/// app) is skipped.
pub fn published(dir: &Path) -> Option<Target> {
    let c: Connection = serde_json::from_str(&std::fs::read_to_string(dir.join("agent-connection.json")).ok()?).ok()?;
    if c.version != 1 {
        return None;
    }
    let file = if c.token_file.is_absolute() { c.token_file } else { dir.join(c.token_file) };
    let token = read_token(&file)?;
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], c.port));
    if !listening(&addr.to_string()) {
        return None;
    }
    Some(Target { addr: addr.to_string(), token: Some(token), published: true, label: c.app })
}

/// FilmCraft's data folder on this system.
pub fn filmcraft_dir() -> Option<PathBuf> {
    env("FILMCRAFT_DATA_DIR").map(PathBuf::from).or_else(|| Some(if cfg!(windows) { dirs::config_dir()?.join("FilmCraft") } else if cfg!(target_os = "macos") { dirs::data_dir()?.join("FilmCraft") } else { dirs::data_dir()?.join("filmcraft") }))
}

/// FilmCraft Nightly's own profile.
pub fn nightly_dir() -> Option<PathBuf> {
    if cfg!(windows) { Some(dirs::data_local_dir()?.join("ArtCraft").join("Nightly").join("filmcraft")) } else { Some(dirs::data_dir()?.join("ai.storyteller.filmcraft.nightly")) }
}

/// EffectCraft's settings folder.
pub fn effectcraft_dir() -> Option<PathBuf> {
    env("EFFECTCRAFT_CONFIG_DIR").map(PathBuf::from).or_else(|| Some(if cfg!(any(windows, target_os = "macos")) { dirs::config_dir()?.join("EffectCraft") } else { dirs::config_dir()?.join("effectcraft") }))
}

pub fn filmcraft(addr: Option<&str>, channel: Channel) -> anyhow::Result<Target> {
    let token = env("FILMCRAFT_CONTROL_TOKEN").or_else(|| read_token(Path::new(&env("FILMCRAFT_CONTROL_TOKEN_FILE")?)));
    let stable = || published(&filmcraft_dir()?);
    let nightly = || published(&nightly_dir()?);
    if let Some(a) = addr {
        // An agent port given by hand takes the token its app published.
        let known = stable().into_iter().chain(nightly()).find(|t| t.addr == a);
        return Ok(known.unwrap_or_else(|| Target { addr: a.into(), token, published: false, label: "given address".into() }));
    }
    let control = Target { addr: port_addr("FILMCRAFT_CONTROL_PORT", 9876), token, published: false, label: "--control".into() };
    Ok(match channel {
        Channel::Stable => stable().unwrap_or(control),
        // Never the usual port: stable may be the one listening there.
        Channel::Nightly => nightly().ok_or_else(|| {
            anyhow::anyhow!("no FilmCraft Nightly lets agents in: turn on its Settings › AI Integrations › Let AI agents use this window, or give the port of its --control with --fc 127.0.0.1:<port>")
        })?,
        Channel::Auto => match stable() {
            Some(t) => t,
            None if control.token.is_some() && listening(&control.addr) => control,
            None => nightly().unwrap_or(control),
        },
    })
}

fn listening(addr: &str) -> bool {
    addr.parse().is_ok_and(|a| std::net::TcpStream::connect_timeout(&a, std::time::Duration::from_millis(500)).is_ok())
}

pub fn effectcraft(addr: Option<&str>) -> Target {
    let dir = effectcraft_dir();
    if let Some(t) = dir.as_deref().and_then(published).filter(|t| addr.is_none_or(|a| a == t.addr)) {
        return t;
    }
    let addr = addr.map_or_else(|| port_addr("EFFECTCRAFT_CONTROL_PORT", 9877), str::to_string);
    // `effectcraft --control` writes a fresh token for each launch in `control/<port>.token`.
    let control = env("EFFECTCRAFT_CONTROL_DIR").map(PathBuf::from).or_else(|| Some(dir?.join("control")));
    let token = env("EFFECTCRAFT_CONTROL_TOKEN").or_else(|| read_token(&control?.join(format!("{}.token", addr.rsplit(':').next()?))));
    Target { addr, token, published: false, label: "--control".into() }
}

fn port_addr(var: &str, port: u16) -> String {
    format!("127.0.0.1:{}", env(var).and_then(|p| p.parse::<u16>().ok()).unwrap_or(port))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_published_connection_is_read_and_a_dead_one_skipped() {
        let dir = std::env::temp_dir().join(format!("craftlink-discover-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(published(&dir), None);
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        std::fs::write(dir.join("agent-token"), format!("{}\n", "ab".repeat(32))).unwrap();
        let file = serde_json::json!({"version": 1, "pid": 1, "port": port, "tokenFile": dir.join("agent-token"), "app": "FilmCraft Nightly 0.21.1"});
        std::fs::write(dir.join("agent-connection.json"), file.to_string()).unwrap();
        let t = published(&dir).unwrap();
        assert_eq!((t.addr, t.token, t.label.as_str()), (format!("127.0.0.1:{port}"), Some("ab".repeat(32)), "FilmCraft Nightly 0.21.1"));
        drop(l);
        assert_eq!(published(&dir), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
