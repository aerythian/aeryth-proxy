# Architecture du relais (aery-proxy)

> Comment ça marche **à l'intérieur**, pour les contributeurs. C'est le document de conception du relais open source : le principe de découpage, le rôle de chaque module, le cycle d'une requête, et les invariants à respecter quand on touche au code.
>
> Le mode d'emploi utilisateur : [README](../README.md). Les réglages : [CONFIGURATION.md](CONFIGURATION.md). Le modèle de sécurité : [SECURITY.md](SECURITY.md).

Le relais est un proxy **local** en Rust. Il se place entre les outils IA d'un dev (Claude Code, Codex, et plus largement les clients OpenAI, Anthropic, Gemini) et les vraies API. Il transmet la requête telle quelle, et lit au passage **la consommation de tokens** dans la réponse — des métadonnées (modèle, tokens d'entrée/sortie, cache), **jamais le contenu des prompts**. Cette mesure part vers un tableau de bord cloud.

Deux idées tiennent tout le reste :

1. **Un module = une responsabilité.** Chaque fichier a une seule raison de changer.
2. **Ne jamais bloquer le trafic.** Mesurer la conso ne doit jamais ralentir ni casser ce que le client reçoit. Si la mesure échoue, on la perd en silence ; le client, lui, n'a rien remarqué.

---

## 1. Les principes de découpage

1. **Une responsabilité par module (SRP).** Le serveur change si le protocole d'écoute change ; un lecteur de conso change si le format d'un fournisseur change ; l'ingestion change si le contrat serveur change. Jamais les trois pour la même raison.

2. **Ouvert à l'extension, fermé à la modification.** Ajouter un fournisseur d'IA = écrire deux petits fichiers (`providers/<x>.rs` et `usage/<x>.rs`) + une ligne au catalogue. On ne touche à rien d'autre. C'est la couture principale du projet.

3. **Le cœur ne connaît pas le réseau.** Les règles — quel fournisseur, comment lire les tokens, la forme d'une mesure — ne dépendent ni de reqwest, ni de la config. Ce sont des valeurs et des fonctions pures, faciles à tester sans rien lancer.

4. **Chemin chaud / chemin froid séparés.** La réponse renvoyée au client (chaud, sensible à la latence) ne doit jamais attendre la lecture des tokens ni l'envoi au cloud (froid). On sert le client d'abord ; le reste se fait à côté.

5. **« Ne jamais bloquer » est un invariant, pas une option.** Toute erreur dans la mesure ou l'envoi est avalée et loggée, jamais propagée au client. Voir §6.

6. **Tout est assemblé à un seul endroit.** `AppState::from_config` (dans `lib.rs`) construit les composants une fois et les passe au reste. Aucun module ne fabrique ses propres dépendances en cachette : c'est ce qui rend l'ensemble testable avec de faux serveurs.

---

## 2. L'arborescence des modules

Le projet suit le layout Rust standard **bibliothèque + binaire** : toute la logique vit dans la lib (`src/lib.rs` et ses modules), le binaire (`src/main.rs`) ne fait que router la commande. Ce découpage rend la logique testable de bout en bout (les tests dans `tests/` montent un vrai routeur sans ouvrir de socket).

```
src/
  lib.rs             Le point d'assemblage : AppState, le client HTTP, build_router/run (réexportés).
  main.rs            Binaire fin : lit la CLI et route vers run / supervise / setup / install / uninstall / status / service.
  cli.rs             Définition de la ligne de commande (clap).
  config.rs          Réglages : défauts < fichier ~/.aery/config.toml < variables d'environnement. Garde-fous TLS.
  error.rs           Le type d'erreur (thiserror) et sa conversion en réponse HTTP (fail-open).
  telemetry.rs       Les logs (tracing + RUST_LOG), sans aucun secret.
  event.rs           UsageEvent : la forme exacte envoyée au serveur (le contrat, en camelCase).
  forward.rs         Appel amont (reqwest) : envoie la requête, rend la réponse en flux.
  tee.rs             Duplique le flux de réponse : chaque morceau → le client + le lecteur de conso.
  ingest.rs          Envoi au serveur : file bornée + worker de fond (producteur-consommateur), fail-open.
  setup.rs           `aery setup <clé>` : toute l'installation OSS en une commande.
  supervisor.rs      Le watchdog : relance le relais s'il plante ou se fige. Std pur, zéro dépendance.

  server/
    mod.rs           build_router() + run() (écoute sur le port + arrêt propre au Ctrl+C).
    handler.rs       Orchestre UNE requête : route → forward → tee → mesure. Aucune règle métier.

  providers/         Routage + fournisseurs (Strategy + Registry).
    mod.rs           Le trait Provider (+ upstream_url, fourni par défaut).
    catalog.rs       Catalog : construit depuis la config ; route(host, path) → le bon Provider.
    anthropic.rs     Fournisseur Anthropic / Claude (base amont configurable + fabrique du lecteur).
    openai.rs        Fournisseur OpenAI (Chat Completions + Responses, base amont fixe).
    google.rs        Fournisseur Google Gemini (generateContent + streaming, base amont fixe).

  usage/             Lecture des tokens (un lecteur par format).
    mod.rs           La struct Usage (la mesure brute) + le trait UsageParser.
    anthropic.rs     Lecteur Anthropic (SSE + JSON non-stream).
    openai.rs        Lecteur OpenAI (Chat + Responses, SSE + JSON).
    google.rs        Lecteur Gemini (SSE alt=sse + tableau JSON + JSON non-stream).

  install/           `aery install` : brancher les outils sur le relais (Strategy par outil).
    mod.rs           Le trait Tool + le registre (all_tools) + les commandes (status/install/uninstall).
    claude_code.rs   Adaptateur Claude Code (env.ANTHROPIC_BASE_URL dans ~/.claude/settings.json).
    codex.rs         Adaptateur Codex (provider `aery` dans ~/.codex/config.toml, via toml_edit).
    state.rs         Réversibilité : mémorise l'état d'avant (~/.aery/state.json, enum Recorded).

  service/           `aery service` : démarrage auto à l'ouverture de session (Strategy par OS).
    mod.rs           Le trait ServiceManager + les commandes.
    windows.rs       Clé HKCU…\Run → wscript + un .vbs caché → lance `aery supervise`, sans fenêtre, sans admin.
    macos.rs         LaunchAgent (RunAtLoad + KeepAlive).
    linux.rs         Service utilisateur systemd (Restart=always).

tests/
  passthrough.rs     Intégration : requête → relais → faux upstream → mesure livrée au faux serveur (dont un cas gzip).
  install.rs         Intégration : install Claude Code (préserve l'existant + uninstall réversible).

.github/workflows/ci.yml   CI : fmt + clippy (pedantic) + tests (Linux/macOS/Windows) + audit RustSec.
```

> **Ce qui existe vs ce qui est prévu.** Tout ce qui précède existe en code. Le découpage est volontairement prêt à accueillir des fonctions « entreprise » qui **ne sont pas encore écrites** : un *kill-switch* piloté par le serveur (couper le trafic à distance) et une attribution d'identité côté entreprise (rattacher une mesure à un utilisateur d'un annuaire). En OSS, il n'y a ni l'un ni l'autre : l'attribution est portée par la clé locale du compte, et le relais ne fait jamais de blocage. Les coutures (un nouveau module, sans toucher au handler) existent pour les ajouter plus tard sans rien casser.

---

## 3. Chaque brique, sa responsabilité unique

Pour chaque module : **ce qu'il fait**, **ce qu'il ne fait pas** (le garde-fou SRP), **ce dont il dépend**.

### `config`
- **Fait :** lit les réglages selon une priorité claire — valeurs par défaut, recouvertes par le fichier `~/.aery/config.toml`, recouvertes par les variables d'environnement (`PROXY_PORT`, `AERY_UPSTREAM`, `AERY_INGEST_URL`, `AERY_INGEST_KEY`). Produit un `Config` (port, amont par défaut, URL et clé d'ingestion). Contient aussi les garde-fous TLS (`is_tls_safe`) et l'écriture de la config par `aery setup` (`write_ingest`).
- **Ne fait pas :** aucune logique réseau ; ne décide d'aucun routage.
- **Dépend de :** les libs de parsing (`toml_edit`, `dirs`).

### `server`
- **Fait :** tient le socket (`127.0.0.1:<port>`), accepte les requêtes, et appelle `handler::handle` pour chacune. La construction du routeur (`build_router`) est séparée de l'écoute (`run`) pour pouvoir tester hors-réseau. Arrêt propre au Ctrl+C (les requêtes en cours se terminent).
- **Ne fait pas :** ne sait pas ce qu'est un fournisseur ni un token. Juste « écouter et déléguer ». Le routeur utilise un `fallback` : **toute** requête, quel que soit le chemin, passe par le handler.
- **Dépend de :** `handler`.

### `handler` (l'orchestrateur)
- **Fait :** déroule le cycle d'une requête en appelant les autres briques dans l'ordre (§4). Lit le contexte de la mesure (en-têtes `host`, `user-agent`) avant de consommer la requête, mesure la latence au bon endroit, et prépare le petit *callback* de fin (logger + envoyer à l'ingest).
- **Ne fait pas :** **aucune règle métier lui-même** — il ne parse pas, ne route pas, ne calcule rien. Il coordonne. C'est le test décisif du SRP : si on se met à ajouter de la logique ici, c'est qu'elle manque ailleurs.
- **Dépend de :** `catalog`, `forward`, `tee`, `usage`, `event`, `ingest` (tous reçus via `AppState`).

### `providers` (catalog + traits)
- **Fait :** à partir de l'hôte/chemin d'une requête, dit **quel fournisseur** la prend en charge (et son URL amont), ou rien si aucun ne la reconnaît. Chaque fournisseur sait aussi fabriquer **son** lecteur de conso.
- **Ne fait pas :** ne lit pas les tokens lui-même (il fournit le lecteur) ; ne fait aucun I/O réseau.
- **Dépend de :** `usage` (les traits) et `config` (pour construire le catalogue).
- **Détail sécurité :** une requête non reconnue n'est **jamais** transmise « à l'aveugle » à un amont par défaut. Le catalogue rend « aucun fournisseur » et le handler répond une erreur (voir `error`). On ne risque donc pas de relayer une clé API vers un hôte qu'on n'a pas identifié.

### `forward`
- **Fait :** envoie la requête à la vraie IA et rend la **réponse en flux** (statut, en-têtes, corps streamé). Recopie les en-têtes du client en retirant ceux qui se recalculent (`host`, `content-length`, `transfer-encoding`) et `accept-encoding` (voir la décompression, §7).
- **Ne fait pas :** ne lit pas la conso ; ne choisit pas le fournisseur (on lui donne l'URL déjà calculée).
- **Dépend de :** `reqwest`, le type d'erreur.
- **Garde-fou :** le corps de requête lu en mémoire est borné (8 Mo) pour qu'un client local ne puisse pas faire allouer n'importe quoi.

### `tee` (le point délicat, isolé)
- **Fait :** pour chaque morceau du flux amont, le **renvoie au client immédiatement** ET en **donne une copie au lecteur de conso**. La mesure est remise au callback **au plus une fois** : à la fin normale du flux, ou — pour ne rien perdre — au `Drop` si le client coupe avant la fin. Au passage, il recopie les en-têtes de la réponse amont vers le client en retirant les en-têtes « hop-by-hop » (`connection`, `content-length`, `transfer-encoding`, `keep-alive`, `upgrade`), qu'axum recalcule.
- **Ne fait pas :** ne **sait pas** ce que les octets veulent dire (c'est le rôle du lecteur). Il duplique, point. Cette séparation est exactement ce qui garde le chemin chaud rapide : nourrir le lecteur est une lecture passive qui ne peut ni retarder ni casser le morceau renvoyé au client.
- **Dépend de :** `usage` (le trait du lecteur).
- **Garde-fou :** la réponse renvoyée au client est bornée (128 Mo) — anti-« bombe de décompression » d'un amont hostile.

### `usage` (un lecteur par fournisseur)
- **Fait :** `feed(&[u8])` avale les morceaux (les recolle, repère les lignes `data:` en SSE), `usage()` rend la mesure quand elle est prête. Chaque fichier connaît **un seul** format et normalise vers la même struct `Usage` (provider, modèle, tokens in/out, cache). Domaine pur.
- **Ne fait pas :** ne touche pas au réseau ; ne connaît ni le client ni le serveur. Juste « des octets → une `Usage` ».
- **Dépend de :** `serde_json`, rien d'autre. **Testable avec des captures réelles** (chaque lecteur a ses tests, dont le cas « flux coupé en deux » et le cas « pas d'usage »).
- **Détail :** chaque lecteur détecte le format au premier octet utile (`{` = JSON, `[` = tableau JSON pour Gemini, sinon SSE), ignore un éventuel BOM UTF-8, et borne son buffer (16 Mo).

### `event` + `ingest`
- **`event` fait :** définit `UsageEvent`, la forme exacte envoyée au serveur (champs en camelCase via serde, calqués sur le contrat). Valeur pure, construite depuis une `Usage` + le contexte (hôte amont, app source, latence). En OSS, `toolStatus` vaut toujours `"unknown"` (pas de classification approuvé/shadow).
- **`ingest` fait :** prend des `UsageEvent` et les **livre au serveur sans bloquer l'appelant**. Le handler (producteur) dépose dans une file bornée (capacité 1024) ; un worker de fond (consommateur) draine la file et POSTe. File pleine ou worker mort → on abandonne la mesure (fail-open). Timeout court (5 s), **aucun retry** en v1.
- **Ne fait pas :** ne bloque jamais le chemin de la réponse ; ne calcule pas le coût (c'est le serveur). Si l'ingestion n'est pas configurée (`AERY_INGEST_URL` absent), `Ingest` vaut `None` et le relais se contente de logger la mesure.
- **Dépend de :** `reqwest`, `config`, `event`.

### `telemetry`
- **Fait :** configure les logs (`tracing`), avec la verbosité de `RUST_LOG` (défaut `info`).
- **Ne fait pas :** ne logge **jamais** un corps de requête ni un en-tête sensible (`Authorization`, `x-api-key`). Aucune fuite de secret possible par les logs.

### `error`
- **Fait :** un seul type d'erreur (`RelayError`) et sa conversion en réponse HTTP. Amont injoignable ou corps illisible → `502 Bad Gateway` ; requête non routable → `404 Not Found`.
- **Ne fait pas :** ne plante jamais le serveur. Une erreur devient une réponse propre ; le processus continue de tourner.

### `supervisor` (fiabilité — hors du chemin de données)
- **Fait :** lance le relais (`aery run`) en **processus enfant** et le **relance** s'il s'arrête (crash, panic, échec de *bind*) ou cesse de répondre (sonde TCP du port). Entre deux relances, un *backoff* exponentiel borné (1 s → 30 s), remis à zéro dès que le relais a tourné sainement assez longtemps. C'est ce qui rend le relais « increvable » côté Windows **sans droits admin** (détails §5).
- **Ne fait pas :** ne touche **pas** au trafic ; il ignore tout des requêtes. **Std pur, zéro dépendance** — plus il est bête, plus il est fiable.
- **Dépend de :** `config` (le port à sonder). Sur Windows seulement, le crate `win32job` pour le Job Object.

### `setup` (le parcours OSS en une commande)
- **Fait :** `aery setup <clé>` enchaîne tout pour l'utilisateur — décoder la clé du tableau de bord (un jeton `aery_…` qui encode, en base64url, l'URL d'ingestion et le secret), écrire `~/.aery/config.toml`, brancher les outils détectés, activer le démarrage auto, et lancer le relais.
- **Ne fait pas :** rien de plus que d'orchestrer `config`, `install` et `service`. Le jeton est traité comme une **entrée non fiable** : on préfère le lire sur l'entrée standard (`echo <jeton> | aery setup`) ou via la variable `AERY_TOKEN` plutôt qu'en argument (qui reste dans l'historique du shell et est visible des autres processus), et on valide l'URL d'ingestion avant de l'écrire.

### `install` et `service` (à côté du chemin de données)
- **`install` fait :** brancher/débrancher les outils IA de la machine sur le relais, de façon **réversible**. Même structure que les providers (Strategy + Registry) : un adaptateur par outil (`claude_code`, `codex`), qui sait se détecter, dire s'il est branché, et (dé)brancher. Claude Code passe par `env.ANTHROPIC_BASE_URL` dans `~/.claude/settings.json` ; Codex par un provider `aery` (`model_providers.aery`) dans `~/.codex/config.toml`. La réversibilité passe par `state.rs`, qui note l'état d'avant dans `~/.aery/state.json` — l'`uninstall` restaure exactement la config initiale.
- **`service` fait :** enregistrer le démarrage automatique à l'ouverture de session, avec une implémentation par OS (Strategy) : clé Run (Windows), LaunchAgent (macOS), service utilisateur systemd (Linux). Toujours au niveau **utilisateur**, jamais SYSTEM : le relais sert les outils locaux de l'utilisateur et lit SA config.

---

## 4. Le cycle d'une requête

C'est le cœur. Une requête entre, traverse le relais, et ressort vers la vraie IA ; la mesure est lue en chemin, sans jamais ralentir la réponse.

```mermaid
flowchart TB
  client["Outil IA (Claude Code, Codex…)"] -->|requête| server
  server["server\ntient le port"] --> handler

  subgraph hot["Chemin chaud — sensible à la latence"]
    handler["handler\norchestre"]
    catalog["catalog\nquel fournisseur ?"]
    forward["forward\nappelle la vraie IA"]
    tee["tee\nduplique chaque morceau"]
    handler -->|1. route host/path| catalog
    handler -->|2. send| forward
    handler -->|3. wrap la réponse| tee
  end

  forward -->|réponse en flux| tee
  tee -->|chaque morceau, tout de suite| client

  subgraph cold["Chemin froid — best-effort, ne bloque jamais"]
    usage["usage\nlit les tokens"]
    event["event\nUsageEvent"]
    ingest["ingest\nfile + worker"]
    cloud["Tableau de bord cloud"]
    tee -.->|copie de chaque morceau| usage
    usage -.->|mesure prête| event
    event -.->|dépose sans attendre| ingest
    ingest -.->|POST| cloud
  end
```

Étape par étape, côté handler :

1. **Router.** Le catalogue regarde l'hôte et le chemin et rend le `Provider` qui reconnaît la requête. Aucun match → on rejette (404), jamais de forward aveugle.
2. **Transmettre.** `forward` envoie la requête à l'URL amont du fournisseur et rend la réponse en flux. La **latence** est capturée ici (requête → premier octet de réponse), pas à la fin du flux : sinon on mesurerait la durée totale de génération, qui dépend de la taille de la sortie.
3. **Préparer la fin.** Le handler crée un petit callback « quand la mesure est prête » : il loggue la conso et, si l'ingestion est configurée, construit l'`UsageEvent` et le dépose dans la file.
4. **Renvoyer en lisant au passage.** `tee` enveloppe la réponse amont avec le lecteur du fournisseur. Chaque morceau part au client tout de suite ; une copie nourrit le lecteur. À la fin du flux (ou au `Drop` si le client coupe), le callback est appelé une fois.

Le séquencement « qui appelle qui » :

```mermaid
sequenceDiagram
  participant S as server
  participant H as handler
  participant C as catalog
  participant F as forward
  participant T as tee
  participant U as usage (lecteur)
  participant I as ingest
  S->>H: handle(req)
  H->>C: route(host, path) → Provider + URL amont
  H->>F: send(req, URL) → réponse en flux
  Note over H: latence mesurée ici (réponse reçue)
  H->>C: new_parser() → un lecteur de conso neuf
  H->>T: relay_stream(réponse, lecteur, callback)
  Note over T,U: chaque morceau : client d'abord, puis feed(lecteur)
  T-->>S: flux renvoyé au client (chemin chaud)
  U-->>H: usage prête → construit UsageEvent
  H-)I: send(event) (chemin froid, sans bloquer)
```

Chaque acteur fait **son seul job**. Le handler ne fait que les enchaîner — il ne contient ni parsing, ni routage, ni calcul.

---

## 5. Le superviseur et le watchdog

Le relais doit survivre aux crashes et aux gels sans qu'on ait à y penser, et idéalement **sans demander de droits admin**. C'est le rôle de `supervisor`.

`aery supervise` lance `aery run` en processus enfant et le surveille en boucle. Deux pannes sont couvertes :

| Panne | Comment on la détecte | Réaction |
|---|---|---|
| **Arrêt** (crash, panic, échec de *bind*) | `try_wait` voit le processus terminé | relance après *backoff* |
| **Gel** (le processus vit mais n'accepte plus de connexion) | sonde TCP du port : 3 échecs consécutifs | on tue l'enfant (ce qui déclenche une relance propre) |

Entre deux relances, le *backoff* exponentiel borné (1 s, 2 s, 4 s… plafonné à 30 s) évite l'emballement si le relais crashe aussitôt lancé. Il est remis à zéro dès que le relais a tenu sainement (≥ 45 s) : une panne ponctuelle ne pénalise pas les relances suivantes. Un délai de grâce au démarrage (10 s) laisse le temps au relais de se lier au port avant qu'on commence à le sonder. Si le port répond déjà au démarrage, le superviseur ne lance pas de seconde instance (qui échouerait au *bind* en boucle).

### Le Job Object Windows (anti-orphelin)

Un watchdog qui meurt brutalement peut laisser derrière lui un enfant orphelin qui squatte le port — au prochain lancement, le nouveau relais ne pourrait plus se lier. Sur Windows, `supervisor` rattache ses enfants à un **Job Object** configuré en « kill on close » (via le crate `win32job`, un wrapper sûr — pas d'`unsafe` chez nous). Quand le dernier handle du Job se ferme, c'est-à-dire quand le superviseur meurt **même tué de force**, l'OS termine tous les enfants. Pas d'orphelin. Sur Linux et macOS, ce rôle est tenu par le gestionnaire de service (systemd / launchd), qui tue l'arbre de processus.

### Démarrage auto, par OS

`aery service install` enregistre `aery supervise` au démarrage de session :

- **Windows** — une valeur (`AeryRelay`) dans la clé `HKCU\…\Run` (sans élévation : on n'écrit que dans SON propre Registre). Subtilité : `aery` est un binaire **console**, donc le lancer directement ouvrirait une fenêtre de terminal à chaque session. La clé pointe donc sur `wscript.exe` (un hôte **sans console**) qui exécute un petit script `~/.aery/launch-hidden.vbs` lançant le relais (`aery supervise`) avec le style de fenêtre 0 (caché). Aucune fenêtre, aucun flash, sans admin.
- **macOS** — un LaunchAgent (`RunAtLoad` + `KeepAlive` : launchd relance tout seul).
- **Linux** — un service utilisateur systemd (`Restart=always`).

Ce qu'un watchdog utilisateur ne couvre **pas** (et qu'un vrai service SYSTEM couvrirait) : tourner avant l'ouverture de session, et survivre si l'on tue le superviseur lui-même. C'est un choix assumé pour rester sans droits admin.

---

## 6. Où vit l'invariant « ne jamais bloquer »

C'est une propriété **transversale**, posée à des endroits précis :

- **Le flux client vient directement du flux amont** (via `tee`). La branche « lecture de conso » est isolée : nourrir le lecteur est passif et toute erreur dedans est avalée. Elle **ne peut pas** abîmer ni retarder le morceau renvoyé au client.
- **`ingest` est *fire-and-forget*.** Le handler ne `await` jamais le résultat de l'envoi sur le chemin de la réponse. File pleine → mesure abandonnée, jamais d'attente.
- **Si l'amont est injoignable**, le client reçoit l'erreur de l'amont (502), comme s'il avait appelé l'IA en direct. « Fail-open » ici veut dire : **on n'ajoute jamais de panne**, et on n'en masque pas non plus.
- **`tee` remonte la mesure même au `Drop`** : si le client coupe en plein flux, ce qui a déjà été lu (par exemple les tokens d'entrée vus en début de réponse) n'est pas perdu.
- **`error.rs`** : à la frontière du handler, toute erreur interne devient une réponse propre ; le serveur continue de tourner.

---

## 7. La décompression transparente

L'amont (ou un CDN devant lui) peut renvoyer une réponse compressée en gzip, brotli ou deflate. Si le lecteur de conso recevait ces octets bruts, il ne verrait que du binaire : la mesure serait silencieusement perdue.

La solution tient en deux endroits :

1. Dans `forward`, on **retire l'`accept-encoding` du client** avant de transmettre. reqwest gère alors lui-même la négociation (features `gzip`/`brotli`/`deflate` activées sur le client construit dans `lib.rs`).
2. reqwest **décompresse la réponse** de façon transparente et retire les en-têtes `content-encoding` / `content-length` correspondants.

Résultat : le lecteur lit toujours du clair, et le client reçoit une réponse cohérente. C'est testé de bout en bout (`tests/passthrough.rs` : un faux amont renvoie du SSE gzippé, le client le reçoit décompressé et la mesure est bien lue).

---

## 8. Les patterns, et pourquoi

Trois patterns structurent le code. Aucun n'est là pour faire joli : chacun répond à un besoin précis.

### Strategy + Registry — les fournisseurs

Chaque fournisseur implémente le même trait `Provider` (la *strategy*) ; le `Catalog` en tient la liste et choisit le bon pour chaque requête (le *registry*).

```rust
/// Reconnaît un fournisseur, son amont, et fabrique son lecteur de conso.
pub trait Provider: Send + Sync {
    fn id(&self) -> &'static str;                 // "anthropic", "openai", "gemini"
    fn matches(&self, host: &str, path: &str) -> bool;
    fn upstream_base(&self) -> &str;              // "https://api.anthropic.com"
    fn new_parser(&self) -> Box<dyn UsageParser>; // Factory Method (ci-dessous)
    // upstream_url(path) = base (sans / final) + path : méthode fournie par défaut, commune à tous.
}
```

Le handler ne connaît que le trait. Ajouter Gemini n'a rien changé chez lui.

### Factory Method — les lecteurs de conso

Un fournisseur ne lit pas les tokens lui-même : il **fabrique** un lecteur neuf par réponse (`new_parser`). C'est nécessaire parce qu'un lecteur a un état (il accumule les morceaux) ; il en faut un par requête, pas un partagé.

```rust
/// Lit la consommation dans le flux de réponse (un par format).
pub trait UsageParser: Send {
    fn feed(&mut self, chunk: &[u8]);     // appelé pour chaque morceau
    fn usage(&self) -> Option<Usage>;     // la mesure, quand elle est prête
}
```

### Producteur-consommateur — l'ingestion

Le handler (producteur) dépose les events dans une **file bornée** ; un worker dédié (consommateur) les livre au serveur. Avantage par rapport à un `spawn` par event : sous charge, la mémoire et le nombre de tâches restent bornés, et une file pleine fait simplement **tomber la mesure** (backpressure, fail-open) au lieu de gonfler indéfiniment.

```rust
// Producteur (dans le handler, via AppState) :
ingest.send(event);   // dépose sans bloquer ; file pleine → on abandonne

// Consommateur (tâche de fond, lancée au démarrage) :
while let Some(event) = rx.recv().await {
    deliver(&client, &url, &secret, &event).await;  // POST, timeout court, pas de retry
}
```

> Pour ajouter un fournisseur, on touche donc **uniquement** : `usage/<x>.rs` (le lecteur), `providers/<x>.rs` (la *strategy*), et une ligne au `Catalog`. Le handler, le serveur, le `tee`, l'`ingest` : inchangés. C'est l'ouvert/fermé en pratique.

---

## 9. La sécurité, par défaut

Le relais voit passer des clés API en clair (il les relaie vers l'amont) et un secret d'ingestion. Plusieurs garde-fous limitent les dégâts d'une config forgée ou d'un amont hostile :

- **TLS exigé pour tout secret.** `is_tls_safe` n'accepte que `https://`, ou `http://` vers localhost (`localhost`, `127.0.0.1`, `::1`, toléré en dev/tests). L'amont, l'URL d'ingestion et l'URL de relais (à l'install) sont tous vérifiés ; une URL non sûre est refusée (amont, relais) ou ignorée (ingestion) plutôt qu'utilisée. On ne fait jamais partir une clé en clair vers un hôte distant.
- **Pas de redirection suivie.** Le client amont est configuré pour ne **jamais** suivre un `3xx`. reqwest ne retire pas `x-api-key` sur un saut cross-host : un `3xx` hostile rejouerait la requête — clé en clair — vers un autre hôte. On relaie la réponse `3xx` telle quelle au client, qui décidera.
- **Pas de forward à l'aveugle.** Une requête qu'aucun fournisseur ne reconnaît est rejetée (404), pas envoyée vers un amont par défaut.
- **Le jeton `aery setup` est une entrée non fiable.** On valide l'URL d'ingestion qu'il encode avant de l'écrire (sinon un jeton malveillant ferait POSTer les mesures vers un hôte arbitraire — SSRF). On évite aussi de le faire passer en argument de ligne de commande quand on peut (entrée standard ou `AERY_TOKEN`).
- **Bornes mémoire.** Corps de requête (8 Mo), buffer de lecteur (16 Mo), réponse renvoyée au client (128 Mo, anti-bombe de décompression). Plus des timeouts (connexion 10 s, lecture inactive 45 s) sur le client amont.
- **Pas de secret dans les logs.** `telemetry` ne loggue ni corps de requête ni en-tête sensible.
- **Fichiers de config restreints au propriétaire** (Unix : 0600/0700 ; Windows : ACL héritées du profil).
- **Réversibilité de l'install.** Tout changement aux outils est noté et défait exactement par `aery uninstall` ; `--dry-run` montre les changements sans rien écrire.
- **Pas d'`unsafe` dans notre code** (`#![forbid(unsafe_code)]`), y compris pour le Job Object Windows (wrapper sûr).

---

## 10. La testabilité (conséquence du découpage)

Le découpage paie surtout au test : chaque brique se vérifie isolément, sans réseau externe ni clé.

- **Lecteurs de conso** (`usage/*`) : testés seuls sur des captures SSE/JSON réelles, y compris le flux **coupé en deux** au milieu d'une ligne, le BOM en tête, et la réponse **sans usage**. Chaque format a ses cas (Chat vs Responses pour OpenAI ; SSE vs tableau JSON vs non-stream pour Gemini ; cache lu dans les `message_delta` pour Anthropic).
- **catalog** : routage hôte/chemin → fournisseur attendu, et requête inconnue → rejet.
- **install** : `state` (round-trip de l'enum `Recorded`) + les intégrations Claude Code et Codex, qui vérifient que la config existante est **préservée** et que l'uninstall **restaure exactement** l'état d'avant.
- **`tee`** : la mesure remonte **même si le client coupe** en plein flux (test de `Drop`).
- **`supervisor`** : le *backoff* (1 → 30 s, plafonné puis remis à zéro) est testé isolément.
- **Bout-en-bout** (`tests/passthrough.rs`) : requête → relais (`build_router` + `oneshot`) → faux upstream → mesure livrée au faux serveur d'ingestion. Plus le cas réponse **gzippée** décompressée puis mesurée.

Le tout est rejoué en CI sur Linux, macOS et Windows, avec `cargo fmt`, `cargo clippy` (niveau pedantic, sans warning) et un audit de sécurité des dépendances (RustSec).

---

## Pour aller plus loin

- Tous les réglages (config, variables d'env, format du jeton) : [CONFIGURATION.md](CONFIGURATION.md).
- Le modèle de sécurité et ce qui part au serveur (l'`UsageEvent`) : [SECURITY.md](SECURITY.md).
- Les fournisseurs et comment en ajouter un : [PROVIDERS.md](PROVIDERS.md).
- Lancer le relais, brancher les outils, contribuer : [README.md](../README.md) et [CONTRIBUTING.md](../CONTRIBUTING.md).
