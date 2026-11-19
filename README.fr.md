# craftlink

*[English version](README.md)*

Envoie des clips de **FilmCraft** vers **EffectCraft**, puis renvoie la compo rendue dans la
timeline, sans export ni import à la main. C'est l'équivalent du « Remplacer par une composition
After Effects » de Premiere, pour les deux applis ArtCraft.

craftlink pilote les deux applis par leur canal de contrôle JSON-lines (`--control <port>`,
voir `docs/control-protocol.md` dans chaque dépôt). Il n'a besoin d'aucune modification des applis.

## Installation

```bash
cargo install --path .
```

## Lancer les applis

FilmCraft exige un jeton secret partagé par l'environnement (ne le mettez jamais en argument ni dans un fichier commité) :

```bash
export FILMCRAFT_CONTROL_TOKEN="$(openssl rand -hex 32)"
```

```bash
filmcraft --control 9876 &
```

```bash
effectcraft --control 9877 &
```

Lancez `craftlink` depuis le même terminal, pour qu'il hérite de `FILMCRAFT_CONTROL_TOKEN`.

```bash
craftlink status
```

## Windows (PowerShell)

Installez Rust depuis https://rustup.rs (il demande aussi les Visual Studio C++ Build Tools), puis :

```powershell
cargo install --git https://github.com/ForetSereine/craftlink
```

Lancez les deux applis depuis **une seule** fenêtre PowerShell, pour que craftlink hérite du jeton :

```powershell
$b = New-Object byte[] 32; [Security.Cryptography.RandomNumberGenerator]::Create().GetBytes($b)
$env:FILMCRAFT_CONTROL_TOKEN = -join ($b | ForEach-Object { '{0:x2}' -f $_ })
$fc = Get-ChildItem "$env:ProgramFiles\ArtCraft", "$env:LOCALAPPDATA\Programs" -Recurse -Filter filmcraft.exe -ErrorAction SilentlyContinue | Select-Object -First 1
$ec = Get-ChildItem "$env:ProgramFiles\ArtCraft", "$env:LOCALAPPDATA\Programs" -Recurse -Filter effectcraft.exe -ErrorAction SilentlyContinue | Select-Object -First 1
Start-Process $fc.FullName -ArgumentList '--control', '9876'
Start-Process $ec.FullName -ArgumentList '--control', '9877'
craftlink status
```

Si le pare-feu Windows pose la question, les applis n'écoutent que sur `127.0.0.1` : aucun accès depuis d'autres machines n'est nécessaire.

## Utilisation

### FilmCraft → EffectCraft

Sélectionnez un ou plusieurs clips vidéo dans la timeline FilmCraft, puis :

```bash
craftlink to-ec
```

Chaque clip devient une composition de la taille et de la cadence de la séquence. Le métrage
source y est coupé comme dans la timeline : l'image 0 de la compo correspond à la première image du clip.
Vous pouvez aussi viser des clips précis avec `--clip 41 --clip 42`.

### EffectCraft → FilmCraft

Ouvrez la compo dans EffectCraft, puis :

```bash
craftlink to-fc
```

craftlink rend la compo (ProRes 422 HQ par défaut) dans `craftlink/` sous votre dossier Vidéos, l'importe dans
FilmCraft, puis :

| Situation | Ce qui se passe |
|---|---|
| Compo venue de `to-ec` | le **clip d'origine est remplacé** par le rendu (`clip.replaceFromBin`) |
| Compo créée dans EffectCraft | le rendu est posé **sur une nouvelle piste, à la tête de lecture** |
| Compo déjà renvoyée | le **même fichier est réécrit**, FilmCraft le relit (`media.refreshChanged`) : pas de doublon dans le chutier |

Options utiles :

```text
--comp <id|nom>            une autre compo que la compo active
--mode replace|above|playhead
                           above = nouvelle piste au-dessus du clip d'origine
--alpha                    garde la transparence (ProRes 4444)
--format h264|hevc|webm…   un autre format que ProRes
--prores-profile lt|hq|4444xq…
--out <dossier>            dossier des rendus (ou CRAFTLINK_RENDER_DIR)
--render-timeout <s>       durée maximale du rendu (3600 par défaut)
```

Pendant le rendu, les autres éléments de la file de rendu d'EffectCraft sont décochés, puis
recochés à la fin. L'élément temporaire de craftlink est retiré de la file.

### Les liens

Le lien compo ↔ clip est gardé dans `links.json`, dans le dossier de données de l'utilisateur
(`~/.local/share/craftlink/` sous Linux). Vous pouvez en choisir un autre avec `--links` ou `CRAFTLINK_LINKS`.

```bash
craftlink links
```

## Adresses

| | défaut | variables |
|---|---|---|
| FilmCraft | `127.0.0.1:9876` | `--fc`, `CRAFTLINK_FC`, `FILMCRAFT_CONTROL_PORT` |
| EffectCraft | `127.0.0.1:9877` | `--ec`, `CRAFTLINK_EC`, `EFFECTCRAFT_CONTROL_PORT` |

## Limites connues

- La vitesse et l'inversion d'un clip FilmCraft ne sont pas reportées dans la compo (un
  avertissement le signale).
- Seuls les clips qui lisent un fichier peuvent partir vers EffectCraft (pas les séquences
  imbriquées, titres ni générateurs).
- Pour `replace`, la séquence d'origine doit être la séquence active dans FilmCraft.
- Le canal de contrôle d'EffectCraft n'a pas d'authentification : ne l'ouvrez que pendant que vous l'utilisez.
- Testé contre des faux serveurs qui suivent le protocole documenté, pas encore contre les vraies applis.

## Tests

```bash
cargo test
```

Le test `tests/roundtrip.rs` fait un aller-retour complet contre deux faux serveurs qui parlent
le protocole des deux applis.

## Licence

MIT ou Apache-2.0, au choix.
