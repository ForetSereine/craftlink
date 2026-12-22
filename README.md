# craftlink

*[Version française](README.fr.md)*

Send clips from **FilmCraft** to **EffectCraft**, then bring the rendered comp back into the
timeline, with no manual export or import. It is the ArtCraft counterpart of Premiere's
"Replace With After Effects Composition".

craftlink drives both apps through their JSON-lines control channel (`--control <port>`, see
`docs/control-protocol.md` in each repository). The apps need no changes.

## Install

```bash
cargo install --path .
```

## Start the apps

If agents may already use the apps (FilmCraft: Settings › AI Integrations › **Let AI agents use this
window**; EffectCraft: the ArtCraft Launcher's **Let AI agents use Craft apps**), craftlink finds them and
signs in by itself. EffectCraft then only opens and saves files in its agent folder
(`Documents/ArtCraft/Agents/EffectCraft` by default): clips stored elsewhere fail, and renders go there
unless `--out` names another folder it may use.

For clips anywhere, open the control channel instead. FilmCraft requires a secret token shared through the environment (never put it in an argument or a committed file):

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

## Windows (PowerShell)

Install Rust from https://rustup.rs (it also asks for the Visual Studio C++ Build Tools), then:

```powershell
cargo install --git https://github.com/ForetSereine/craftlink
```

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

Upstream FilmCraft Nightly refuses agents and `--control`. `patches/filmcraft-nightly-agents.patch`
lifts that for a build of your own:

- `--control <port>` works when given explicitly, still with a token;
- **Let AI agents use this window** is available, off by default, and kept in the Nightly's own profile.

The **FilmCraft Nightly with agents (Windows)** workflow (Actions tab, *Run workflow*) builds it with
the matching `filmcraft-cli.exe` and leaves both in the run's artifact. The build is unsigned and is not
an ArtCraft release. Copy a project before opening it in a Nightly.

craftlink takes the stable app first, then `--control`, then the Nightly. `--channel nightly` accepts
only a Nightly that lets agents in; for one started with `--control`, give its address with `--fc`.

To drive the Nightly from an MCP client such as Claude, once agents are let in (Windows):

```text
filmcraft-cli.exe mcp --data-dir "%LOCALAPPDATA%\ArtCraft\Nightly\filmcraft" --when-closed error
```

## Usage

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

## License

MIT or Apache-2.0, at your option.
