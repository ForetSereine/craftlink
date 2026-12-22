# craftlink

*[Version française](README.fr.md)*

Send clips from **DaVinci Resolve** (free edition included) or **FilmCraft** to **EffectCraft**, add your effects,
then bring the rendered comp back into the timeline, with no manual export or import. It does what
"Replace With After Effects Composition" does in Premiere. With its MCP server, Claude can also edit in Resolve.

| | Send clips | Bring the comp back |
|---|---|---|
| DaVinci Resolve | `craftlink resolve to-ec` | `craftlink resolve from-ec` |
| FilmCraft | `craftlink to-ec` | `craftlink to-fc` |

A whole FilmCraft sequence also goes to Resolve, every clip separate: `craftlink resolve from-fc`.

One Rust program, for Windows, Linux and macOS (not tested on macOS). The apps need no changes. craftlink is not
affiliated with Blackmagic Design or ArtCraft.

## Install

With Rust from https://rustup.rs (on Windows, it also asks for the Visual Studio C++ Build Tools):

```bash
cargo install --git https://github.com/ForetSereine/craftlink
```

Run it again with `--force` to update; close Claude first if it uses the MCP server.

## DaVinci Resolve (free edition included)

The free edition refuses programs from outside, and
since 21.1 runs no Python, but it still runs Lua scripts from its own menu. craftlink adds one there. It uses only
what the free edition offers: no Studio feature is unlocked, and no network port is opened.

```bash
craftlink resolve install
```

Then, once per Resolve session, and after each `install`: open a project, **Workspace > Scripts > craftlink**.
Nothing appears on screen. EffectCraft must run with its control channel open: `effectcraft --control 9877`.

| Command | What it does |
|---|---|
| `craftlink resolve status` | checks that the script answers |
| `craftlink resolve to-ec` | the selected clips (else the one under the playhead) become comps, trimmed and at the same speed; `--one-comp` puts them all in one comp, for effects across cuts |
| `craftlink resolve from-ec` | renders the active comp and lays it above its original clips, on a new track; sent again, the clip already there plays the new render |
| `craftlink resolve from-fc` | the active FilmCraft sequence becomes a new Resolve timeline, then craftlink compares both and lists what differs |
| `craftlink resolve stop` | stops the script |

Each render is a new file (`… v1.mov`, `… v2.mov`); the original clips stay in place.

### MCP server

`craftlink mcp` lets Claude, or another MCP client:

- read the timeline and the media pool, and look at a frame;
- make a timeline, import and place clips or music, add markers for the beats;
- change a clip's speed, zoom, position, opacity or color;
- turn the FilmCraft sequence into a Resolve timeline;
- send clips to EffectCraft, one comp each or all in one, and bring the render back;
- export to MP4 and save the project.

No tool deletes a clip, a timeline or a file. `--allow-lua` adds a tool that runs any Lua inside Resolve.
In Claude Desktop's `claude_desktop_config.json`, with Claude closed:

```json
{ "mcpServers": { "davinci": { "command": "C:\\Users\\you\\.cargo\\bin\\craftlink.exe", "args": ["mcp"] } } }
```

### FilmCraft → Resolve

Each clip of the active sequence is placed on its own in a new Resolve timeline, then takes its speed (reversed too),
zoom, position, rotation, opacity, volume and pan. Markers keep their names and get the closest color. craftlink then
compares both timelines and lists what differs. Existing timelines are never changed; sending again makes another one.

Titles, effects, blend modes, transitions and keyframes stay behind, and are listed: an animated value is kept as it
starts. Render what matters in EffectCraft first. Needs Resolve 21.1 for the speeds.

FilmCraft must let craftlink in (see below). When FilmCraft runs with `--control`, the MCP server needs its token too:
add `"env": { "FILMCRAFT_CONTROL_TOKEN": "…" }` to the block above.

### Limits

- Transitions, titles, effects and speed ramps are not carried over; a clip's zoom and position stay in Resolve.
- Before 21.1 Resolve gives scripts no clip speed: craftlink works it out from the source range, and says so.
- Free 21.1 takes no bit rate from scripts for H.264: the export uses the quality set on the Deliver page (about 16 Mb/s at 1080p60 in our test).
- Tested on Windows with free Resolve 21.1.2.10 and EffectCraft 0.27.0, from the command line and from Claude
  Desktop. On a 2 s round trip, all 120 frames came back in place; a FilmCraft sequence of 100 clips, 55 of them
  slowed, sped up or reversed, arrived the same to the frame. Not tested with a real Resolve on Linux or macOS, nor with Studio.
- Blackmagic does not document what Lua may do in the free edition: an update could change it.

## FilmCraft: start the apps

If agents may already use the apps (FilmCraft: Settings › AI Integrations › **Let AI agents use this
window**; EffectCraft: the ArtCraft Launcher's **Let AI agents use Craft apps**), craftlink finds them and
signs in by itself. EffectCraft then only opens and saves files in its agent folder
(`Documents/ArtCraft/Agents/EffectCraft` by default): clips stored elsewhere fail, and renders go there
unless `--out` names another folder it may use.

For clips anywhere, open their JSON-lines control channel instead (see `docs/control-protocol.md` in each
repository). FilmCraft requires a secret token shared through the environment (never put it in an argument or a committed file):

```bash
export FILMCRAFT_CONTROL_TOKEN="$(openssl rand -hex 32)"
```

```bash
filmcraft --control 9876 &
```

```bash
effectcraft --control 9877 &
```

Run `craftlink` from the same terminal so it inherits `FILMCRAFT_CONTROL_TOKEN`.

```bash
craftlink status
```

### On Windows (PowerShell)

Start both apps from **one** PowerShell window, so craftlink inherits the token:

```powershell
$b = New-Object byte[] 32; [Security.Cryptography.RandomNumberGenerator]::Create().GetBytes($b)
$env:FILMCRAFT_CONTROL_TOKEN = -join ($b | ForEach-Object { '{0:x2}' -f $_ })
$fc = Get-ChildItem "$env:ProgramFiles\ArtCraft", "$env:LOCALAPPDATA\Programs" -Recurse -Filter filmcraft.exe -ErrorAction SilentlyContinue | Select-Object -First 1
$ec = Get-ChildItem "$env:ProgramFiles\ArtCraft", "$env:LOCALAPPDATA\Programs" -Recurse -Filter effectcraft.exe -ErrorAction SilentlyContinue | Select-Object -First 1
Start-Process $fc.FullName -ArgumentList '--control', '9876'
Start-Process $ec.FullName -ArgumentList '--control', '9877'
craftlink status
```

If Windows Firewall asks, the apps only listen on `127.0.0.1`: no access from other machines is needed.

## FilmCraft Nightly

Upstream FilmCraft Nightly refuses agents and `--control`. The [`nightly-agents` branch of my fork](https://github.com/ForetSereine/filmcraft/tree/nightly-agents)
lifts that (`patches/filmcraft-nightly-agents.patch` is the same change alone, for upstream's source):

- `--control <port>` works when given explicitly, still with a token;
- **Let AI agents use this window** is available, off by default, and kept in the Nightly's own profile.

The **FilmCraft Nightly with agents (Windows)** workflow (Actions tab, *Run workflow*) builds that branch with
the matching `filmcraft-cli.exe` and leaves both in the run's artifact. The build is unsigned, unofficial
and carries no ArtCraft logo. Copy a project before opening it in a Nightly.

craftlink takes the stable app first, then `--control`, then the Nightly. `--channel nightly` accepts
only a Nightly that lets agents in; for one started with `--control`, give its address with `--fc`.

To drive the Nightly from an MCP client such as Claude, once agents are let in (Windows):

```text
filmcraft-cli.exe mcp --data-dir "%LOCALAPPDATA%\ArtCraft\Nightly\filmcraft" --when-closed error
```

## FilmCraft: usage

### FilmCraft → EffectCraft

Select one or more video clips in the FilmCraft timeline, then:

```bash
craftlink to-ec
```

Each clip becomes a composition with the sequence's frame size and rate. The source footage is
trimmed as in the timeline: comp frame 0 is the clip's first frame. You can also target clips
directly with `--clip 41 --clip 42`.

### EffectCraft → FilmCraft

Open the comp in EffectCraft, then:

```bash
craftlink to-fc
```

craftlink renders the comp (ProRes 422 HQ by default) to `craftlink/` in your Videos folder,
imports it into FilmCraft, then:

| Situation | What happens |
|---|---|
| Comp made by `to-ec` | the **original clip is replaced** by the render (`clip.replaceFromBin`) |
| Same, but the clip has a speed change or is reversed | the render is placed **above the original clip**: it already holds the speed, which a replaced clip would apply again |
| Comp made in EffectCraft | the render is placed **on a new track, at the playhead** |
| Comp already sent back | the **same file is rewritten** and FilmCraft reads it again (`media.refreshChanged`): no duplicate in the bin |

Useful options:

```text
--comp <id|name>           a comp other than the active one
--mode replace|above|playhead
                           above = new track above the original clip
--alpha                    keep transparency (ProRes 4444)
--format h264|hevc|webm…   a format other than ProRes
--prores-profile lt|hq|4444xq…
--out <folder>             render folder (or CRAFTLINK_RENDER_DIR)
--render-timeout <s>       longest a render may take (default 3600)
```

While rendering, the other items of EffectCraft's render queue are unchecked, then checked
again at the end. craftlink's temporary item is removed from the queue.

### Links

The comp ↔ clip link is kept in `links.json` in the user data folder (`~/.local/share/craftlink/`
on Linux). Pick another file with `--links` or `CRAFTLINK_LINKS`.

```bash
craftlink links
```

## Addresses

craftlink reads the connection each app publishes. Without one, or to choose yourself:

| | default | settings |
|---|---|---|
| FilmCraft | `127.0.0.1:9876` | `--fc`, `CRAFTLINK_FC`, `FILMCRAFT_CONTROL_PORT`; token: `FILMCRAFT_CONTROL_TOKEN` |
| EffectCraft | `127.0.0.1:9877` | `--ec`, `CRAFTLINK_EC`, `EFFECTCRAFT_CONTROL_PORT`; token: read from EffectCraft's settings folder, or `EFFECTCRAFT_CONTROL_TOKEN` |

## Known limits

- A constant speed (1.02% to 10,000%) and reverse are carried into the comp. A reversed clip at an
  uneven fast speed (150%) can be one source frame off.
- A FilmCraft from before the sign-in needs `--legacy-token`, which sends the token itself to the port.
- Portable installs are found only with `FILMCRAFT_DATA_DIR` or `EFFECTCRAFT_CONFIG_DIR` set to their data folder.
- Only clips that play a file can go to EffectCraft (not nested sequences, titles or generators).
- For `replace`, the original sequence must be the active sequence in FilmCraft.
- Tested on Linux with FilmCraft Nightly 0.21.1 (patched) and EffectCraft 0.27.1, frame by frame at 25%, 100%,
  150% and 400%; round trip at 25% also run on Windows with EffectCraft 0.27.0.
- The clip's own effects, position and scale stay in FilmCraft: they are not carried into the comp.

## Tests

```bash
cargo test
```

`tests/roundtrip.rs` runs a full round trip against two mock servers that speak both apps'
protocol.
`tests/resolve.rs` runs the real Lua script in LuaJIT, against a stand-in for free Resolve with the same missing
functions (needs a C compiler).

## License

MIT or Apache-2.0, at your option.
