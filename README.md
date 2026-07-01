# aery-proxy

Le **relais** d'Aery (édition open source). C'est un petit programme qui tourne **sur ta machine**.
Il se place entre tes outils IA (Claude Code, Codex, OpenAI, Gemini) et les vrais fournisseurs,
**mesure ce que tu consommes** (nombre de tokens, modèle, fournisseur) et envoie ces chiffres à ton
tableau de bord. Il **ne lit jamais le contenu de tes prompts** : il ne mesure que des métadonnées.

> Conception détaillée : [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

## Ce qu'il promet sur ta vie privée

Trois garanties, et elles sont dans le code :

- **Métadonnées seulement, jamais le contenu.** Le relais recopie ta requête vers le fournisseur
  telle quelle, sans la lire. Ce qu'il regarde au passage, c'est uniquement le **décompte de tokens**
  renvoyé par le fournisseur (entrée, sortie, cache), le **modèle** et le **fournisseur**. Le texte de
  tes prompts et les réponses ne sont **jamais** extraits ni envoyés au tableau de bord.
- **Ta clé API ne fuit pas.** Le relais refuse d'envoyer ta clé ailleurs que vers un amont en
  `https` (le `http` n'est toléré que vers `localhost`, pour le développement) — sinon il s'arrête au
  démarrage. Il ne suit jamais de redirection lui-même, et il rejette toute requête dont il ne
  reconnaît pas le fournisseur — pas de renvoi à l'aveugle vers un amont inconnu.
- **Aucun secret dans les logs.** Les en-têtes d'authentification (`Authorization`, `x-api-key`) et le
  corps des requêtes ne sont **jamais** écrits dans les journaux : on ne logge que le fournisseur, le
  modèle et les compteurs de tokens.

## Installation

Pré-requis : [Rust](https://rustup.rs).

```bash
# Compiler le binaire (il s'appelle `aery`) :
cargo build --release          # binaire : target/release/aery

# …ou l'installer dans ton PATH :
cargo install --path .         # pose la commande `aery`
```

> Le paquet s'appelle `aery-proxy` mais le binaire s'appelle **`aery`** (c'est la commande que tu
> tapes partout dans cette doc).

## Démarrer en une commande

Une fois `aery` installé, tu n'as besoin que de **la clé de ton tableau de bord** (elle commence par
`aery_`). Cette seule commande écrit la config, branche les outils IA détectés, active le démarrage
automatique et lance le relais :

```bash
# Le mieux : passer la clé sur l'entrée standard (elle ne reste pas dans l'historique du shell)
echo "aery_xxxxx" | aery setup

# …ou via la variable d'environnement AERY_TOKEN
AERY_TOKEN="aery_xxxxx" aery setup
```

> Tu **peux** passer la clé en argument (`aery setup aery_xxxxx`), mais c'est déconseillé : un argument
> reste dans l'historique du shell et est visible des autres processus. Le relais t'avertit si tu le fais.

C'est tout. Lance tes outils IA normalement — ta consommation remonte au tableau de bord.
Pour tout retirer : `aery uninstall` puis `aery service uninstall`.

## Les commandes

| Commande | Ce qu'elle fait |
|---|---|
| `aery run` | Lance le relais (comportement par défaut). Il écoute sur `127.0.0.1:8080`. |
| `aery supervise` | Lance le relais sous surveillance et le relance s'il plante ou se fige. Tourne en avant-plan ; Ctrl+C arrête tout. |
| `aery setup` | Tout en une fois depuis la clé du tableau de bord : config, branchement des outils, démarrage auto, lancement. |
| `aery install` | Branche tes outils IA sur le relais (choix interactif, ou `--tool claude-code --tool codex`). |
| `aery uninstall` | Débranche tes outils et restaure l'état d'avant. |
| `aery status` | Liste les outils IA détectés et lesquels sont branchés. |
| `aery service install` | Active le démarrage automatique à l'ouverture de session (en fond, sans fenêtre, relance auto, sans droits admin). `aery service uninstall` le retire, `aery service status` l'affiche. |

`aery install` et `aery uninstall` acceptent `--dry-run` : ils montrent les changements sans rien écrire.
Tout est **réversible** et **non destructif** — la config existante de tes outils est préservée.

Les deux outils branchés à ce jour :

- **Claude Code** — via `env.ANTHROPIC_BASE_URL` dans `~/.claude/settings.json`.
- **Codex** — via un fournisseur `aery` dans `~/.codex/config.toml`.

## Réglages

Le relais marche sans configuration. Pour l'ajuster, l'ordre est : valeurs par défaut, puis le fichier
`~/.aery/config.toml`, puis les variables d'environnement (la dernière source l'emporte).

| Variable | Défaut | Rôle |
|---|---|---|
| `PROXY_PORT` | `8080` | Port d'écoute du relais. |
| `AERY_UPSTREAM` | `https://api.anthropic.com` | Amont Anthropic par défaut (surtout utile en développement). OpenAI et Gemini ont une base fixe. |
| `AERY_INGEST_URL` / `AERY_INGEST_KEY` | — | Serveur d'ingestion et clé. Normalement posés par `aery setup`. |
| `RUST_LOG` | `info` | Verbosité des logs. |

Le même nom de réglage est accepté dans `~/.aery/config.toml` sans le préfixe : `port`, `upstream`,
`ingest_url`, `ingest_key`.

Si l'envoi au serveur n'est pas configuré (pas d'`AERY_INGEST_URL`), le relais fonctionne quand même :
il se contente de **logger** les mesures. Une URL d'amont ou d'ingestion non sécurisée (http vers un
hôte distant) est refusée : l'amont fait échouer le démarrage, l'ingestion est simplement désactivée.

## Architecture en bref

Le code est découpé en une bibliothèque (`src/lib.rs`, toute la logique) et un binaire fin
(`src/main.rs`). Règle de base : **un module, une responsabilité**, et **ne jamais bloquer le trafic**.
Le chemin d'une requête : `server`/`handler` (l'écoute) → `providers` (quel fournisseur) → `forward`
(l'appel au vrai fournisseur) → `tee` (duplique le flux de réponse) → `usage` (lit les tokens) →
`ingest` (envoie la mesure au serveur, sans bloquer la réponse). À côté du trafic : `install` (brancher
les outils), `service` (démarrage auto) et `supervisor` (le watchdog de relance). Toute erreur dans la
mesure ou l'envoi est avalée et loggée, jamais renvoyée au client.

Pour les détails : [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

## Les fournisseurs reconnus

| Fournisseur | Reconnu sur | Mesure les tokens en flux (SSE) et en JSON |
|---|---|---|
| Anthropic | `/v1/messages`, hôte contenant `anthropic` | oui |
| OpenAI | `/v1/chat/completions`, `/v1/responses`, hôte contenant `openai` | oui |
| Google Gemini | `:generateContent`, `:streamGenerateContent`, `/v1beta/`, hôte contenant `generativelanguage` | oui |

Ajouter un fournisseur = écrire un fichier de lecture (`src/providers/<x>.rs` + son lecteur dans
`src/usage/`) et une ligne au catalogue (`src/providers/catalog.rs`), sans toucher au reste.

## Développement

```bash
cargo test --all-targets            # tests unitaires + intégration
cargo clippy --all-targets          # lints (pedantic, sans warning)
cargo fmt                           # format
```

La CI (`.github/workflows/ci.yml`) rejoue fmt + clippy + tests sur Linux/macOS/Windows à chaque push
sur `main` et sur chaque pull request, plus un audit de sécurité des dépendances (relancé aussi une
fois par semaine pour attraper les nouvelles alertes).

## Documentation

- [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) — comment le relais marche à l'intérieur (modules, cycle d'une requête, patterns, superviseur).
- [docs/CONFIGURATION.md](docs/CONFIGURATION.md) — tous les réglages : fichier de config, variables d'environnement, format du jeton.
- [docs/SECURITY.md](docs/SECURITY.md) — modèle de menace, ce qui est protégé, ce qui part (métadonnées seulement), comment signaler une faille.
- [docs/PROVIDERS.md](docs/PROVIDERS.md) — les fournisseurs reconnus et comment en ajouter un.
- [CONTRIBUTING.md](CONTRIBUTING.md) — monter le projet, lancer les tests, le style de code.

## Licence

Au choix : [MIT](LICENSE-MIT) **OU** [Apache-2.0](LICENSE-APACHE).
