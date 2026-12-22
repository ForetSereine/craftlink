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

/// Sends clips from FilmCraft to EffectCraft, and EffectCraft comps back to FilmCraft.
///
/// Both apps must be open and let agents in: turn it on in their settings, or start them with
///   FILMCRAFT_CONTROL_TOKEN=<64 hex> filmcraft --control 9876
///   effectcraft --control 9877
/// craftlink then finds them, FilmCraft Nightly included.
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
            let out = out.or_else(|| push::agent_render_dir().filter(|_| ec.published)).unwrap_or_else(push::default_render_dir);
            let mut last = -1i64;
            let progress = |f: f64| {
                let pct = (f * 100.0).round() as i64;
                if pct != last {
                    last = pct;
                    eprint!("\rrendering… {pct:>3}%");
                    let _ = std::io::stderr().flush();
                }
            };
            let d = push::to_filmcraft(&mut filmcraft(&fc, cli.legacy_token), &mut effectcraft(&ec), &mut links, comp.as_deref(), mode, &opts, &out, progress)?;
            eprintln!();
            println!("✓ \"{}\" rendered: {}", d.comp_name, d.render);
            match d.placed {
                Placed::Replaced { clip } => println!("✓ clip {clip} now plays the render"),
                Placed::Placed { clips } => println!("✓ placed in FilmCraft on a new track (clip {clips:?})"),
                Placed::Refreshed { item } => println!("✓ FilmCraft read the file again (item {item}): every clip using it is up to date"),
            }
        }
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
