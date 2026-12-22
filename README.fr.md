# craftlink

*[English version](README.md)*

Envoie des clips de **DaVinci Resolve** (version gratuite comprise) ou de **FilmCraft** vers **EffectCraft** pour y
ajouter des effets, puis ramène la compo rendue dans la timeline, sans export ni import à la main. C'est
l'équivalent du « Remplacer par une composition After Effects » de Premiere. Avec son serveur MCP, Claude peut
aussi monter dans Resolve.

| | Envoyer des clips | Ramener la compo |
|---|---|---|
| DaVinci Resolve | `craftlink resolve to-ec` | `craftlink resolve from-ec` |
| FilmCraft | `craftlink to-ec` | `craftlink to-fc` |

Une séquence FilmCraft entière peut aussi partir dans Resolve, clips séparés : `craftlink resolve from-fc`.

Un seul programme en Rust, pour Windows, Linux et macOS (pas testé sous macOS). Les applis n'ont besoin d'aucune
modification. craftlink n'est lié ni à Blackmagic Design ni à ArtCraft.

## Installation

Avec Rust, depuis https://rustup.rs (sous Windows, il demande aussi les Visual Studio C++ Build Tools) :

```bash
cargo install --git https://github.com/ForetSereine/craftlink
```

Pour mettre à jour, relancez la commande avec `--force` ; fermez d'abord Claude s'il utilise le serveur MCP.

## DaVinci Resolve (version gratuite comprise)

La version gratuite refuse les programmes extérieurs et,
depuis la 21.1, n'exécute plus de Python, mais elle lance encore les scripts Lua de son propre menu. craftlink en
ajoute un. Il n'utilise que ce que la version gratuite propose : aucune fonction de Studio n'est débloquée, aucun
port réseau n'est ouvert.

```bash
craftlink resolve install
```

Puis, une fois par session de Resolve et après chaque `install` : ouvrez un projet, **Workspace > Scripts >
craftlink**. Rien ne s'affiche à l'écran. EffectCraft doit être lancé avec son canal de contrôle ouvert :
`effectcraft --control 9877`.

| Commande | Ce qu'elle fait |
|---|---|
| `craftlink resolve status` | vérifie que le script répond |
| `craftlink resolve to-ec` | les clips sélectionnés (sinon celui sous la tête de lecture) deviennent des compos, coupés pareil et à la même vitesse ; `--one-comp` les met tous dans une seule compo, pour des effets à cheval sur les coupes |
| `craftlink resolve from-ec` | rend la compo active et la pose au-dessus de ses clips d'origine, sur une nouvelle piste ; renvoyée, le clip déjà posé lit le nouveau rendu |
| `craftlink resolve from-fc` | la séquence FilmCraft active devient une nouvelle timeline Resolve, puis craftlink compare les deux et liste ce qui diffère |
| `craftlink resolve stop` | arrête le script |

Chaque rendu est un nouveau fichier (`… v1.mov`, `… v2.mov`) ; les clips d'origine restent en place.

### Serveur MCP

`craftlink mcp` permet à Claude, ou à un autre client MCP, de :

- lire la timeline et les médias, et regarder une image ;
- créer une timeline, importer et poser des clips ou de la musique, ajouter des repères sur les temps ;
- changer la vitesse, le zoom, la position, l'opacité ou la couleur d'un clip ;
- transformer la séquence FilmCraft en timeline Resolve ;
- envoyer des clips à EffectCraft, une compo chacun ou tous dans une seule, et ramener le rendu ;
- exporter en MP4 et enregistrer le projet.

Aucun outil ne supprime un clip, une timeline ou un fichier. `--allow-lua` ajoute un outil qui exécute n'importe
quel Lua dans Resolve. Dans le `claude_desktop_config.json` de Claude Desktop, Claude fermé :

```json
{ "mcpServers": { "davinci": { "command": "C:\\Users\\vous\\.cargo\\bin\\craftlink.exe", "args": ["mcp"] } } }
```

### FilmCraft → Resolve

Chaque clip de la séquence active est posé séparément dans une nouvelle timeline Resolve, puis reçoit sa vitesse
(inversée comprise), son zoom, sa position, sa rotation, son opacité, son volume et sa balance. Les repères gardent
leur nom et prennent la couleur la plus proche. craftlink compare ensuite les deux timelines et liste ce qui diffère.
Les timelines existantes ne sont jamais modifiées ; un nouvel envoi en crée une autre.

Les titres, les effets, les modes de fusion, les transitions et les images clés ne suivent pas, et sont listés : une
valeur animée garde celle du début. Faites d'abord un rendu de l'essentiel dans EffectCraft. Il faut Resolve 21.1 pour
les vitesses.

FilmCraft doit laisser entrer craftlink (voir plus bas). S'il est lancé avec `--control`, le serveur MCP a aussi
besoin de son jeton : ajoutez `"env": { "FILMCRAFT_CONTROL_TOKEN": "…" }` au bloc ci-dessus.

### Limites

- Les transitions, titres, effets et rampes de vitesse ne passent pas ; le zoom et la position d'un clip restent dans Resolve.
- Avant la 21.1, Resolve ne donne pas la vitesse des clips aux scripts : craftlink la déduit de la plage source, et le signale.
- La 21.1 gratuite n'accepte pas de débit donné par un script en H.264 : l'export suit la qualité réglée sur la page Deliver (environ 16 Mb/s en 1080p60 dans notre essai).
- Testé sous Windows avec Resolve gratuit 21.1.2.10 et EffectCraft 0.27.0, en ligne de commande et depuis Claude
  Desktop. Sur un aller-retour de 2 s, les 120 images sont revenues à leur place ; une séquence FilmCraft de 100
  clips, dont 55 ralentis, accélérés ou inversés, est arrivée identique à l'image près. Pas testé avec un vrai Resolve
  sous Linux ou macOS, ni avec Studio.
- Blackmagic ne documente pas ce que Lua peut faire dans la version gratuite : une mise à jour pourrait le changer.

## FilmCraft : lancer les applis

Si les agents ont déjà accès aux applis (FilmCraft : Settings › AI Integrations › **Let AI agents use this
window** ; EffectCraft : **Let AI agents use Craft apps** dans l'ArtCraft Launcher), craftlink les trouve et
s'authentifie tout seul. EffectCraft n'ouvre et n'enregistre alors que dans son dossier d'agents
(`Documents/ArtCraft/Agents/EffectCraft` par défaut) : les clips rangés ailleurs échouent, et les rendus vont
là, sauf si `--out` indique un autre dossier autorisé.

Pour des clips rangés n'importe où, ouvrez plutôt leur canal de contrôle JSON-lines (voir `docs/control-protocol.md`
dans chaque dépôt). FilmCraft exige un jeton secret partagé par l'environnement (ne le mettez jamais en argument ni dans un fichier commité) :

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

### Sous Windows (PowerShell)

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

## FilmCraft Nightly

La Nightly officielle de FilmCraft refuse les agents et `--control`. La [branche `nightly-agents` de mon fork](https://github.com/ForetSereine/filmcraft/tree/nightly-agents)
lève ce blocage (`patches/filmcraft-nightly-agents.patch` contient la même modification seule, pour les sources d'origine) :

- `--control <port>` marche s'il est donné explicitement, toujours avec un jeton ;
- **Let AI agents use this window** est disponible, désactivé par défaut, et rangé dans le profil propre à la Nightly.

Le workflow **FilmCraft Nightly with agents (Windows)** (onglet Actions, *Run workflow*) compile cette branche avec
le `filmcraft-cli.exe` correspondant et laisse les deux dans l'artefact du run. Cette version n'est ni signée ni
officielle, et ne contient aucun logo ArtCraft. Copiez un projet avant de l'ouvrir dans une Nightly.

craftlink prend d'abord la version stable, puis `--control`, puis la Nightly. `--channel nightly` n'accepte
qu'une Nightly ouverte aux agents ; si elle est lancée avec `--control`, donnez son adresse avec `--fc`.

Pour piloter la Nightly depuis un client MCP comme Claude, une fois les agents autorisés (Windows) :

```text
filmcraft-cli.exe mcp --data-dir "%LOCALAPPDATA%\ArtCraft\Nightly\filmcraft" --when-closed error
```

## FilmCraft : utilisation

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
| Pareil, mais le clip a une vitesse modifiée ou est inversé | le rendu est posé **au-dessus du clip d'origine** : il contient déjà la vitesse, qu'un clip remplacé appliquerait une deuxième fois |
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

craftlink lit la connexion que chaque appli publie. Sans elle, ou pour choisir vous-même :

| | défaut | variables |
|---|---|---|
| FilmCraft | `127.0.0.1:9876` | `--fc`, `CRAFTLINK_FC`, `FILMCRAFT_CONTROL_PORT` ; jeton : `FILMCRAFT_CONTROL_TOKEN` |
| EffectCraft | `127.0.0.1:9877` | `--ec`, `CRAFTLINK_EC`, `EFFECTCRAFT_CONTROL_PORT` ; jeton : lu dans le dossier de réglages d'EffectCraft, ou `EFFECTCRAFT_CONTROL_TOKEN` |

## Limites connues

- Une vitesse constante (de 1,02 % à 10 000 %) et l'inversion sont reportées dans la compo. Un clip inversé à
  une vitesse rapide non ronde (150 %) peut être décalé d'une image source.
- Une version de FilmCraft d'avant l'authentification demande `--legacy-token`, qui envoie le jeton lui-même au port.
- Les versions portables ne sont trouvées qu'avec `FILMCRAFT_DATA_DIR` ou `EFFECTCRAFT_CONFIG_DIR` pointant sur leur dossier de données.
- Seuls les clips qui lisent un fichier peuvent partir vers EffectCraft (pas les séquences
  imbriquées, titres ni générateurs).
- Pour `replace`, la séquence d'origine doit être la séquence active dans FilmCraft.
- Testé sous Linux avec FilmCraft Nightly 0.21.1 (modifiée) et EffectCraft 0.27.1, image par image à 25 %,
  100 %, 150 % et 400 % ; aller-retour à 25 % fait aussi sous Windows avec EffectCraft 0.27.0.
- Les effets, la position et l'échelle du clip restent dans FilmCraft : ils ne sont pas reportés dans la compo.

## Tests

```bash
cargo test
```

Le test `tests/roundtrip.rs` fait un aller-retour complet contre deux faux serveurs qui parlent
le protocole des deux applis.
`tests/resolve.rs` exécute le vrai script Lua dans LuaJIT, face à un faux Resolve gratuit privé des mêmes fonctions
(demande un compilateur C).

## Licence

MIT ou Apache-2.0, au choix.
