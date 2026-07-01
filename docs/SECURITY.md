# Sécurité

> Le relais aery-proxy tourne **sur ta machine**, voit passer tes requêtes vers les IA, et lit ta clé API pour les transmettre. Autant être clair sur ce qu'il fait, ce qu'il ne fait pas, et ce qui reste à durcir. Conception : [ARCHITECTURE.md](ARCHITECTURE.md). Les réglages et le format du jeton : [CONFIGURATION.md](CONFIGURATION.md).

---

## La promesse

Le relais mesure ta consommation. Il ne lit pas tes prompts.

Concrètement, **seules des métadonnées numériques** quittent ta machine : combien de tokens, quel modèle, quel fournisseur, combien de temps a mis la réponse. **Jamais** le contenu de tes prompts, **jamais** le contenu des réponses, **jamais** ta clé API.

Cet invariant n'est pas qu'une intention : il a été **vérifié dans le code** (voir [le modèle de menace](#le-modèle-de-menace) et [l'audit](#ce-qui-a-été-audité)). La clé API n'est ni écrite dans les logs, ni renvoyée au client : elle ne part **que** vers la vraie IA, exactement comme si ton outil l'appelait en direct.

---

## Ce qui est mesuré, exactement

Le relais lit la réponse de l'IA **au passage** pour en extraire les compteurs de tokens, puis construit une mesure (`UsageEvent`) qu'il envoie au serveur. Voici **tous** les champs de cette mesure — il n'y en a pas d'autres (source : `src/event.rs`) :

| Champ | Type | Ce que c'est |
|---|---|---|
| `ts` | nombre | date de la mesure (millisecondes depuis epoch) |
| `host` | texte court | l'hôte de l'**amont** réellement appelé (ex. `api.anthropic.com`) — déduit du fournisseur routé, pas de l'en-tête `Host` envoyé par l'outil |
| `toolStatus` | texte court | toujours `"unknown"` en OSS (pas de classification approuvé/shadow) |
| `provider` | texte court | le fournisseur (`anthropic`, `openai`, `gemini`) |
| `model` | texte court | le modèle (ex. `claude-3-5-sonnet-20241022`) |
| `tokensIn` | nombre | tokens en entrée |
| `tokensOut` | nombre | tokens en sortie |
| `cacheCreation` | nombre | tokens écrits dans le cache |
| `cacheRead` | nombre | tokens lus depuis le cache |
| `latencyMs` | nombre | temps entre la requête et le **début** de la réponse de l'IA |
| `appSource` | texte court | l'outil qui a émis la requête, lu dans son en-tête `User-Agent` (ex. `claude-code`) |

C'est tout. Que des nombres et de courtes étiquettes techniques. Le lecteur de conso (`src/usage/`) ne sait extraire **que** ces compteurs : il repère les blocs `usage` / `usageMetadata` dans la réponse et ignore le reste. Aucun texte de prompt ou de réponse n'est conservé ni transmis. Le coût et le CO₂ ne sont **pas** calculés ici — ça se fait côté serveur, à partir de ces seules métadonnées.

> `appSource` est repris **tel quel** du `User-Agent` de l'outil, pas de toi : c'est l'étiquette que met l'outil (par exemple `claude-code`, `codex`) — pas un identifiant personnel. Le relais ne la modifie pas et n'en fabrique pas.

---

## Le modèle de menace

Le relais s'intercale entre tes outils et les vraies API. On l'a pensé en partant du principe que **plusieurs des choses autour de lui peuvent être hostiles**. Voici les surfaces que l'on prend au sérieux.

### 1. L'amont hostile ou usurpé

Tu crois parler à `api.anthropic.com`, mais un DNS empoisonné, un proxy d'entreprise mal intentionné ou une attaque réseau te branche ailleurs. Cet « amont » peut alors :

- renvoyer une réponse qui ne se termine jamais (slowloris) pour geler ton outil ;
- renvoyer une **bombe de décompression** (un petit corps compressé qui explose en plusieurs Go) pour saturer ta mémoire ;
- renvoyer des compteurs de tokens absurdes pour faire planter le relais ou corrompre la mesure.

C'est pourquoi le relais **exige du TLS** vers l'amont (sauf localhost en dev) : sans `https://`, le relais refuse de démarrer, et ta clé ne part jamais en clair.

### 2. Un autre processus local sur ta machine

Le relais écoute sur `127.0.0.1` (la boucle locale). Il n'est **pas** exposé au réseau — un attaquant distant ne peut pas l'atteindre. Mais **un autre programme tournant sous ton compte**, lui, le peut. On considère donc qu'un processus local non privilégié peut :

- ouvrir des connexions vers le relais ;
- tenter de lire les secrets que le relais pose sur le disque ;
- tenter de lire les arguments des commandes que tu lances.

### 3. Un jeton `aery setup` malveillant

L'installation se fait avec un jeton fourni par le tableau de bord. Ce jeton encode **deux choses** : l'URL où envoyer les mesures, et le secret pour s'y authentifier. On traite ce jeton comme une **entrée non fiable** : si quelqu'un te refile un faux jeton, il ne doit **pas** pouvoir détourner le relais pour qu'il envoie tes métadonnées **en clair**, ni s'en servir pour atteindre, en `http://`, des services internes à ta machine ou ton réseau (SSRF — y compris les adresses de métadonnées cloud type `169.254.169.254`).

> Limite honnête : la validation impose **du TLS**, pas une liste blanche d'hôtes. Une URL d'ingestion en `https://` vers un hôte **arbitraire** passerait donc le contrôle. Le verrou actuel empêche l'exfiltration *en clair* et le SSRF *en `http://`* vers l'interne ; il ne restreint pas encore la destination HTTPS à notre seul domaine. C'est noté dans les [risques résiduels](#les-risques-résiduels-connus).

### 4. La chaîne d'approvisionnement

Le relais est un binaire qui voit ta clé API. Si une dépendance est compromise, ou si le binaire distribué diffère de celui qui a été audité, le risque est réel. C'est un point que l'on **n'a pas encore entièrement verrouillé** (voir [les risques résiduels](#les-risques-résiduels-connus)).

---

## Les protections en place

Toutes les protections ci-dessous **existent dans le code aujourd'hui**.

### Autour de ta clé API

- **TLS exigé vers l'amont.** L'URL amont doit être en `https://` (ou `http://` vers localhost seulement — `localhost`, `127.0.0.1`, `::1` — pour le dev). Sinon le relais refuse de démarrer. Ta clé ne transite donc jamais en clair sur le réseau. (`src/config.rs`, fonction `is_tls_safe`, appelée dans `Config::load`)
- **Aucun suivi de redirection.** Le relais ne suit **jamais** lui-même une redirection (`redirect::Policy::none()`). Un `3xx` hostile pourrait rejouer ta requête — clé API comprise — vers un autre hôte, car la bibliothèque HTTP ne retire que `Authorization`/`Cookie` sur un saut entre hôtes, **pas** l'en-tête `x-api-key` (l'auth d'Anthropic). On relaie la réponse `3xx` telle quelle au client, qui décidera. (`src/lib.rs`, fonction `http_client`)
- **Jamais de forward aveugle.** Une requête vers un hôte/chemin que le relais ne reconnaît pas est **rejetée** (404), pas transmise. On n'envoie jamais une clé vers un amont qu'on n'a pas identifié. (`src/providers/catalog.rs`, `src/server/handler.rs`, `src/error.rs`)
- **La clé n'est ni loggée ni renvoyée.** Les logs n'écrivent jamais d'en-tête sensible ni de corps de requête. La clé ne part que vers l'amont. (`src/telemetry.rs`)

### Autour du jeton et du secret d'ingestion

- **Validation TLS de l'URL d'ingestion (anti-exfiltration en clair, anti-SSRF en `http://`).** L'URL contenue dans le jeton est validée **deux fois** — au moment du `aery setup` avant d'être écrite sur le disque, **et** à chaque chargement de la config — avec la même exigence TLS que l'amont. Une URL en `http://` vers un hôte distant (ou vers une adresse de métadonnées cloud…) est refusée à l'écriture, et ignorée au chargement (l'ingestion est alors simplement désactivée, avec un avertissement dans les logs). (`src/config.rs`, fonctions `write_ingest` et `Config::load`) — *la restriction porte sur le TLS, pas sur une liste d'hôtes autorisés : voir les [risques résiduels](#les-risques-résiduels-connus).*
- **Jeton lu hors de la ligne de commande.** Le jeton n'a **pas** à être tapé en argument (où il resterait dans l'historique du shell et serait visible des autres processus). Le relais le lit en priorité sur l'entrée standard (`echo <jeton> | aery setup`), puis via la variable `AERY_TOKEN`, et seulement en dernier recours en argument — auquel cas il **avertit** que le jeton est désormais dans l'historique. (`src/setup.rs`, fonction `resolve_token`)
- **Fichier de config restreint au propriétaire (Unix).** Le fichier `~/.aery/config.toml` contient le secret d'ingestion ; il est écrit avec les permissions `0600` (et le dossier `0700`) sur Linux et macOS — lisible par ton seul compte. Sur Windows, le fichier hérite des ACL de ton profil utilisateur. (`src/config.rs`, fonction `restrict_to_owner`)

### Autour de la robustesse (ne jamais casser tes outils, ne jamais faire tomber ta machine)

- **Read-timeout vers l'amont.** Une réponse amont **inactive** (en-têtes envoyés puis plus rien) est coupée au bout de 45 s, sans casser un long flux SSE qui émet régulièrement. Sans ça, une connexion gelée immobiliserait une tâche et un descripteur de fichier indéfiniment. (`src/lib.rs`)
- **Plafond anti-bombe de décompression.** La réponse renvoyée au client est coupée au-delà de **128 Mo** (`MAX_RESPONSE`). La décompression `gzip`/`brotli`/`deflate` est transparente pour que le lecteur de conso lise toujours du clair ; ce plafond évite qu'un petit corps compressé hostile ne matérialise des Go en mémoire. (`src/tee.rs`)
- **Plafond mémoire sur le corps de requête.** Le corps d'une requête entrante est borné à **8 Mo** (`MAX_BODY`) — large pour des prompts réels, mais borné. (`src/forward.rs`)
- **Saturation plutôt que débordement.** Les compteurs de tokens lus dans la réponse sont additionnés avec saturation (`saturating_add`) là où c'est nécessaire (sortie = candidats + raisonnement chez Gemini) : un amont qui renvoie des nombres proches du maximum ne fait ni planter le relais (en debug) ni produire une valeur fausse (en release). (`src/usage/google.rs`)
- **Job Object sous Windows.** Le relais supervisé est rattaché à un Job Object « kill on close » : si le superviseur meurt, l'enfant meurt avec lui (pas de processus orphelin). (`win32job`, `src/supervisor.rs`)
- **Lanceur Windows échappé.** Le script `.vbs` qui démarre le relais sans fenêtre échappe le chemin de l'exécutable (un guillemet dans le chemin ne peut pas injecter de code exécuté à l'ouverture de session). (`src/service/windows.rs`, fonction `vbs_escape`)

### Au niveau du code

- **`#![forbid(unsafe_code)]`** sur le crate du relais : aucun bloc `unsafe` dans notre propre code. (`src/lib.rs`) — voir la nuance dans les [risques résiduels](#les-risques-résiduels-connus).
- **L'objet de config ne dérive pas `Debug`** : pas de risque d'imprimer le secret par mégarde dans un log.
- **Tests ciblés sur les invariants** (la mesure remonte même si le client coupe, le routage rejette l'inconnu, l'install est réversible…) et **clippy `pedantic`** activé sur le crate (`#![warn(clippy::pedantic)]`), la CI traitant tout warning clippy comme une erreur (`cargo clippy --all-targets -- -D warnings`), rejoué sur Linux, macOS et Windows.

---

## Ce qui a été audité

L'invariant central — **aucune donnée sensible ne quitte ta machine, hormis des métadonnées numériques** — repose sur des points précis du code, tous couverts par des tests automatiques (`src/…` et `tests/`) :

- la mesure ne contient que les champs listés plus haut (`src/event.rs`, `src/usage/`) ;
- la clé API n'est ni loggée ni renvoyée (`src/telemetry.rs`, `src/forward.rs`) ;
- une requête vers un amont inconnu est rejetée plutôt que forwardée (`tests/` → routage, `src/providers/catalog.rs`) ;
- la mesure remonte même si le client coupe en plein flux (`src/tee.rs`) ;
- une réponse compressée est bien décompressée puis mesurée sans fuite (`tests/passthrough.rs`) ;
- l'installation des outils est **réversible** et préserve la config existante (`tests/install.rs`).

La CI rejoue ces tests sur les trois OS à chaque changement, et un audit des dépendances (`cargo-audit` via `rustsec/audit-check`) tourne à chaque PR **et** une fois par semaine pour attraper les nouvelles advisories RustSec.

---

## Les risques résiduels connus

On préfère être honnête sur ce qui n'est **pas** encore en place. Aucun de ces points ne touche la confidentialité de ta clé API ni de tes prompts — l'invariant central tient. Mais ils restent à traiter pour atteindre un niveau « entreprise ».

- **La validation d'URL impose le TLS, pas une liste blanche d'hôtes.** `is_tls_safe` accepte n'importe quelle URL `https://`. Un jeton malveillant ne peut donc pas faire partir tes métadonnées **en clair**, ni viser un service interne en `http://` — mais il pourrait, en théorie, pointer vers un hôte HTTPS arbitraire. Restreindre la destination à notre domaine d'ingestion est un durcissement prévu. (`src/config.rs`)
- **Pas de limite de connexions concurrentes entrantes.** Le serveur accepte les connexions sans plafond global. Le relais étant lié à `127.0.0.1`, ce n'est exploitable que par un **processus local** (pas depuis le réseau) ; mais un programme local en boucle — ou un outil bogué — pourrait empiler des connexions, consommer de la mémoire et des descripteurs de fichiers, et **amplifier** le trafic vers l'API amont en réutilisant ta clé. Une limite de concurrence globale est prévue. (`src/server/mod.rs`)
- **Chaîne d'approvisionnement à verrouiller.** Aujourd'hui : le `Cargo.lock` n'est pas figé en build (la CI ne construit pas en `--locked`), il n'y a pas de `cargo-deny`, la version de la toolchain n'est pas épinglée (la CI prend `stable`, sans `rust-toolchain.toml`), et la bibliothèque HTTP utilise encore `native-tls` (le passage à `rustls` pour le binaire de distribution est prévu — c'est noté dans `Cargo.toml`). Il existe déjà un audit des advisories (`cargo-audit`), mais ça ne garantit pas la **reproductibilité** du binaire. Conséquence : le binaire distribué pourrait, en théorie, embarquer des versions de dépendances différentes de celles auditées. Pour un binaire qui voit ta clé API, c'est un chantier à fermer.
- **`forbid(unsafe_code)` ne couvre que notre crate.** Notre code n'a pas d'`unsafe`, mais les dépendances (`reqwest`/`hyper`, `tokio`, `win32job`…) en contiennent pour le parsing réseau, le TLS et le Job Object. Toute la surface mémoire critique est donc **déléguée** à des bibliothèques éprouvées — c'est le bon arbitrage, mais ce n'est pas « zéro unsafe dans tout l'arbre ».
- **Le plafond mémoire du lecteur ne borne que le lecteur.** Le garde-fou de 16 Mo (`MAX_BUFFER`) dans `src/usage/` limite le buffer interne du **lecteur de conso**, pas la réponse renvoyée au client. La vraie borne mémoire côté client, c'est le plafond de 128 Mo dans `src/tee.rs`.
- **Les unités de service Unix n'échappent pas le chemin de l'exécutable.** Le `.plist` (macOS) et l'unité systemd (Linux) interpolent le chemin sans échappement — même classe de problème que le lanceur Windows, mais corrigé seulement côté Windows pour l'instant. Impact réel limité (le chemin vient des dossiers d'installation standards), mais c'est une faille latente. (`src/service/macos.rs`, `src/service/linux.rs`)
- **Métadonnées perdues sous forte charge (par conception).** L'envoi des mesures passe par une file bornée (1024) avec un seul worker ; si le serveur d'ingestion est lent ou injoignable, la file se remplit et les mesures suivantes sont **abandonnées** (`fail-open`). C'est **voulu** : la mesure ne doit jamais bloquer ni ralentir ta réponse. Ce n'est pas une faille — juste une perte silencieuse de métadonnées dans ce cas, sans aucun impact sur tes outils. (`src/ingest.rs`)

> L'état détaillé de ces points (et leur évolution) suit l'audit de sécurité interne ; cette liste sera mise à jour à mesure qu'ils sont traités.

---

## Signaler une faille

Si tu penses avoir trouvé une vulnérabilité, **merci de ne pas ouvrir d'issue publique**. On pratique la divulgation responsable.

Écris-nous à **security@aery.dev** *(adresse de contact à confirmer)* avec, si possible :

- une description du problème et de son impact ;
- les étapes pour le reproduire (ou un exemple minimal) ;
- la version du relais concernée (`aery --version`, ou le commit) ;
- ton environnement (OS, outils branchés).

Ce qu'on s'engage à faire :

- **accuser réception** de ton signalement rapidement ;
- te tenir au courant de l'avancement du correctif ;
- te **créditer** publiquement quand le correctif est publié, si tu le souhaites.

Merci de nous laisser un délai raisonnable pour corriger avant toute divulgation publique. On ne mène **aucune** action en justice contre une recherche de sécurité menée de bonne foi (pas d'accès à des données qui ne t'appartiennent pas, pas de dégradation de service, pas d'exfiltration).
