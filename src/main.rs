use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use clap::{Parser, Subcommand};
use craftlink::control::Client;
use craftlink::discover::{self, Channel, Target};
use craftlink::effectcraft::{EffectCraft, RenderOptions};
use craftlink::filmcraft::FilmCraft;
use craftlink::links::Links;
use craftlink::push::{self, Mode, Placed};
use craftlink::resolve::{self, Resolve};
use craftlink::{resolve_push, timeline_push};

/// Sends clips from FilmCraft or DaVinci Resolve to EffectCraft, and EffectCraft comps back.
///
/// Both apps must be open and let agents in: turn it on in their settings, or start them with
///   FILMCRAFT_CONTROL_TOKEN=<64 hex> filmcraft --control 9876
///   effectcraft --control 9877
/// craftlink then finds them, FilmCraft Nightly included. For DaVinci Resolve: `craftlink resolve install`.
#[derive(Parser)]
#[command(version, verbatim_doc_comment)]
struct Cli {
    /// Address of FilmCraft's control channel (default: found by itself).
    #[arg(long, global = true, env = "CRAFTLINK_FC")]
    fc: Option<String>,
    /// Address of EffectCraft's control channel (default: found by itself).
    #[arg(long, global = true, env = "CRAFTLINK_EC")]
    ec: Option<String>,
    /// Which FilmCraft to use.
    #[arg(long, global = true, env = "CRAFTLINK_CHANNEL", value_enum, default_value_t)]
    channel: Channel,
    /// For a FilmCraft from before the sign-in: sends the token itself with each request, to whatever
    /// program listens on the port.
    #[arg(long, global = true)]
    legacy_token: bool,
    /// File holding the comp ↔ clip links.
    #[arg(long, global = true, env = "CRAFTLINK_LINKS")]
    links: Option<PathBuf>,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Checks that both apps answer.
    Status,
    /// FilmCraft → EffectCraft: each selected video clip becomes a composition.
    #[command(visible_alias = "fc2ec")]
    ToEc {
        /// FilmCraft clip id to send (repeatable; default: the timeline selection).
        #[arg(long = "clip")]
        clips: Vec<u64>,
    },
    /// EffectCraft → FilmCraft: renders the comp and places it in the sequence.
    #[command(visible_alias = "ec2fc")]
    ToFc {
        /// Comp (id or name); default: the active comp.
        #[arg(long)]
        comp: Option<String>,
        /// Where the render goes. Default: `replace` for a comp sent from FilmCraft (`above` when
        /// that clip has a speed change), `playhead` otherwise; and just a file refresh when the render was already sent.
        #[arg(long, value_enum)]
        mode: Option<Mode>,
        /// Render format (prores, h264, hevc, webm, …).
        #[arg(long, default_value = "prores")]
        format: String,
        /// ProRes profile (proxy, lt, standard, hq, 4444, 4444xq). Default hq, or 4444 with --alpha.
        #[arg(long)]
        prores_profile: Option<String>,
        /// Keep transparency (ProRes 4444 or WebM).
        #[arg(long)]
        alpha: bool,
        /// Folder for the renders.
        #[arg(long, env = "CRAFTLINK_RENDER_DIR")]
        out: Option<PathBuf>,
        /// Longest the render may take, in seconds.
        #[arg(long, default_value_t = 3600)]
        render_timeout: u64,
    },
    /// Lists the saved comp ↔ clip links.
    Links,
    /// DaVinci Resolve, free edition included, and its exchanges with FilmCraft and EffectCraft.
    #[command(subcommand)]
    Resolve(ResolveCmd),
    /// MCP server (stdin/stdout) for Claude and others: Resolve and its exchanges with FilmCraft and EffectCraft.
    Mcp {
        /// Also offer a tool that runs any Lua inside Resolve.
        #[arg(long)]
        allow_lua: bool,
        /// Folder for the renders.
        #[arg(long, env = "CRAFTLINK_RENDER_DIR")]
        out: Option<PathBuf>,
    },
}

#[derive(Subcommand)]
enum ResolveCmd {
    /// Puts the craftlink script in Resolve's Workspace > Scripts menu.
    Install {
        /// Scripts folder, if Resolve uses another one than usual.
        #[arg(long)]
        scripts: Option<PathBuf>,
    },
    /// Checks that the script answers.
    Status,
    /// Stops the script in Resolve.
    Stop,
    /// Resolve → EffectCraft: the selected clips (else the one under the playhead) become comps.
    ToEc {
        /// Clip id to send (repeatable).
        #[arg(long = "clip")]
        clips: Vec<String>,
        /// One comp holding every clip at its place.
        #[arg(long)]
        one_comp: bool,
    },
    /// FilmCraft → Resolve: the active sequence becomes a new timeline, clip by clip.
    FromFc {
        /// Name of the timeline (default: the sequence's).
        #[arg(long)]
        name: Option<String>,
        /// Folder FilmCraft may write in, for a file craftlink reads then removes.
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// EffectCraft → Resolve: renders the comp and lays it over its original clips.
    FromEc {
        /// Comp (id or name); default: the active comp.
        #[arg(long)]
        comp: Option<String>,
        /// Position in seconds, instead of where the comp comes from.
        #[arg(long)]
        at: Option<f64>,
        /// Keep transparency (ProRes 4444).
        #[arg(long)]
        alpha: bool,
        /// Folder for the renders.
        #[arg(long, env = "CRAFTLINK_RENDER_DIR")]
        out: Option<PathBuf>,
    },
}

/// Folder shared with the Resolve script, and the links file beside it.
fn resolve_places() -> (Resolve, PathBuf) {
    let dir = std::env::var_os("CRAFTLINK_RESOLVE_DIR").filter(|d| !d.is_empty()).map_or_else(resolve::default_dir, PathBuf::from);
    let links = dir.join("links.json");
    (Resolve::new(dir), links)
}

fn progress_line() -> impl FnMut(f64) {
    let mut last = -1i64;
    move |f: f64| {
        let pct = (f * 100.0).round() as i64;
        if pct != last {
            last = pct;
            eprint!("\rrendering… {pct:>3}%");
            let _ = std::io::stderr().flush();
        }
    }
}

fn run_resolve(cmd: ResolveCmd, ec: &Target, fc: impl FnOnce() -> anyhow::Result<(FilmCraft, bool)>) -> anyhow::Result<()> {
    let (rs, links) = resolve_places();
    match cmd {
        ResolveCmd::Install { scripts } => {
            let to = rs.install(&scripts.map_or_else(resolve::scripts_dir, Ok)?)?;
            println!("✓ {}", to.display());
            println!("In DaVinci Resolve, open a project, then Workspace > Scripts > craftlink (once per session). If it is not listed, restart Resolve.");
        }
        ResolveCmd::Status => {
            let s = rs.call("status", serde_json::json!({}))?;
            let text = |k: &str| s[k].as_str().unwrap_or("-").to_string();
            println!("{} {}  ✓ project \"{}\", timeline \"{}\"", text("product"), text("version"), text("project"), text("timeline"));
        }
        ResolveCmd::Stop => {
            rs.call("stop", serde_json::json!({}))?;
            println!("✓ stopped");
        }
        ResolveCmd::ToEc { clips, one_comp } => {
            for s in resolve_push::to_effectcraft(&rs, &mut effectcraft(ec), &mut resolve_push::Links::load(&links)?, &clips, one_comp)? {
                println!("✓ {} → comp {} \"{}\"", s.clips.join(", "), s.comp, s.comp_name);
                for w in s.warnings {
                    println!("  warning: {w}");
                }
            }
            println!("Work on the comp in EffectCraft, then: craftlink resolve from-ec");
        }
        ResolveCmd::FromFc { name, out } => {
            let (mut fc, agent) = fc()?;
            let out = out.or_else(|| push::agent_dir("FilmCraft").filter(|_| agent)).unwrap_or_else(push::default_render_dir);
            let s = timeline_push::to_resolve(&mut fc, &rs, name.as_deref(), &out)?;
            println!("✓ \"{}\" → Resolve timeline \"{}\"", s.sequence, s.timeline);
            println!("  the same in both: {} of {} video clips, {} of {} audio clips", s.video.same, s.video.of, s.audio.same, s.audio.of);
            for d in s.differences {
                println!("  different: {d}");
            }
            for w in s.left_behind {
                println!("  left behind: {w}");
            }
        }
        ResolveCmd::FromEc { comp, at, alpha, out } => {
            let opts = RenderOptions { format: "prores".into(), prores_profile: None, alpha, timeout: Duration::from_secs(3 * 3600) };
            let out = out.or_else(|| push::agent_dir("EffectCraft").filter(|_| ec.published)).unwrap_or_else(push::default_render_dir);
            let d = resolve_push::to_resolve(&rs, &mut effectcraft(ec), &mut resolve_push::Links::load(&links)?, comp.as_deref(), at, &opts, &out, progress_line())?;
            eprintln!();
            println!("✓ \"{}\" {} in Resolve: {}", d.comp_name, d.done, d.render);
        }
    }
    Ok(())
}

fn filmcraft(t: &Target, legacy: bool) -> FilmCraft {
    let c = Client::new("FilmCraft", t.addr.clone(), t.token.clone());
    FilmCraft(if legacy { c.legacy_token() } else { c })
}

fn effectcraft(t: &Target) -> EffectCraft {
    EffectCraft(Client::new("EffectCraft", t.addr.clone(), t.token.clone()))
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli) -> anyhow::Result<()> {
    if let Cmd::Mcp { allow_lua, out } = cli.cmd {
        let (rs, links) = resolve_places();
        let fc = craftlink::mcp::FilmCraftAt { addr: cli.fc, channel: cli.channel, legacy_token: cli.legacy_token };
        return craftlink::mcp::Server::new(rs, fc, cli.ec, out, links, allow_lua).serve();
    }
    if let Cmd::Resolve(cmd) = cli.cmd {
        return run_resolve(cmd, &discover::effectcraft(cli.ec.as_deref()), || {
            let t = discover::filmcraft(cli.fc.as_deref(), cli.channel)?;
            Ok((filmcraft(&t, cli.legacy_token), t.published))
        });
    }
    let links_path = cli.links.clone().unwrap_or_else(Links::default_path);
    let (fc, ec) = (discover::filmcraft(cli.fc.as_deref(), cli.channel)?, discover::effectcraft(cli.ec.as_deref()));
    match cli.cmd {
        Cmd::Status => {
            let mut ok = true;
            match filmcraft(&fc, cli.legacy_token).ping() {
                Ok(p) => println!("FilmCraft   {}  ✓ project \"{p}\"  [{}]", fc.addr, fc.label),
                Err(e) => {
                    ok = false;
                    println!("FilmCraft   {}  ✗ {e:#}", fc.addr);
                    if fc.token.is_none() {
                        println!("            No token: turn on Settings › AI Integrations › Let AI agents use this window, or set FILMCRAFT_CONTROL_TOKEN to the value given to --control.");
                    }
                }
            }
            match effectcraft(&ec).ping() {
                Ok(p) => println!("EffectCraft {}  ✓ {p}  [{}]", ec.addr, ec.label),
                Err(e) => {
                    ok = false;
                    println!("EffectCraft {}  ✗ {e:#}", ec.addr);
                }
            }
            println!("Links       {}", links_path.display());
            if !ok {
                anyhow::bail!("one of the apps is not answering");
            }
        }
        Cmd::ToEc { clips } => {
            let mut links = Links::load(&links_path)?;
            let sent = push::to_effectcraft(&mut filmcraft(&fc, cli.legacy_token), &mut effectcraft(&ec), &mut links, &clips)?;
            for s in sent {
                println!("✓ clip {} \"{}\" → comp {} \"{}\"", s.clip, s.clip_name, s.comp, s.comp_name);
                for w in s.warnings {
                    println!("  warning: {w}");
                }
            }
            println!("Work on the comp in EffectCraft, then: craftlink to-fc");
        }
        Cmd::ToFc { comp, mode, format, prores_profile, alpha, out, render_timeout } => {
            let mut links = Links::load(&links_path)?;
            let opts = RenderOptions { format, prores_profile, alpha, timeout: Duration::from_secs(render_timeout) };
            let out = out.or_else(|| push::agent_dir("EffectCraft").filter(|_| ec.published)).unwrap_or_else(push::default_render_dir);
            let progress = progress_line();
            let d = push::to_filmcraft(&mut filmcraft(&fc, cli.legacy_token), &mut effectcraft(&ec), &mut links, comp.as_deref(), mode, &opts, &out, progress)?;
            eprintln!();
            println!("✓ \"{}\" rendered: {}", d.comp_name, d.render);
            match d.placed {
                Placed::Replaced { clip } => println!("✓ clip {clip} now plays the render"),
                Placed::Placed { clips } => println!("✓ placed in FilmCraft on a new track (clip {clips:?})"),
                Placed::Refreshed { item } => println!("✓ FilmCraft read the file again (item {item}): every clip using it is up to date"),
            }
        }
        Cmd::Resolve(_) | Cmd::Mcp { .. } => unreachable!("handled above"),
        Cmd::Links => {
            let links = Links::load(&links_path)?;
            if links.links.is_empty() {
                println!("No links ({}).", links_path.display());
            }
            for l in &links.links {
                let from = match l.fc_clip {
                    Some(c) => format!("FilmCraft clip {c} (sequence {})", l.fc_sequence.map_or("?".into(), |s| s.to_string())),
                    None => "made in EffectCraft".into(),
                };
                println!("comp {} \"{}\" ← {from}", l.ec_comp, l.ec_comp_name);
                if let Some(r) = &l.render {
                    println!("    render: {r}");
                }
            }
        }
    }
    Ok(())
}
