# Contribuer à aery-proxy

Merci de vouloir aider. Ce relais est petit, lisible et exigeant sur la qualité : un module = une responsabilité, zéro `unsafe`, et une règle non négociable — **ne jamais bloquer le trafic** de l'utilisateur. Ce document explique comment monter le projet, le standard qu'on tient, et comment proposer un changement.

> Pour comprendre l'architecture avant de coder, lis [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md). Le découpage des modules y est expliqué brique par brique.

---

## Pré-requis

Une seule chose : **Rust** (édition 2021). Installe-le avec [rustup](https://rustup.rs) — ça pose `cargo`, `rustfmt` et `clippy`, qui suffisent pour tout ce qui suit.

La CI tourne sur la toolchain `stable`. Reste dessus : pas besoin de nightly.

---

## Monter le projet

```bash
git clone https://github.com/aerythian/aery-proxy
cd aery-proxy
cargo build          # compile le binaire `aery` (target/debug/aery)
```

Le paquet s'appelle `aery-proxy` mais le binaire s'appelle **`aery`** — c'est la commande qu'on tape partout dans la doc. Pour le lancer en dev :

```bash
cargo run -- run            # lance le relais (écoute sur 127.0.0.1:8080)
cargo run -- status         # liste les outils IA détectés
```

(Le `--` sépare les arguments de `cargo` de ceux d'`aery`.)

---

## Les commandes de dev

Quatre commandes à passer en local. Elles couvrent les **mêmes vérifications que la CI** — `cargo build` n'y est pas une étape à part, mais compiler avant de pousser évite les surprises. **Lance-les toutes avant d'ouvrir une PR.**

```bash
cargo build                                    # compile
cargo test                                     # tests unitaires + intégration
cargo clippy --all-targets -- -D warnings      # lints : le moindre warning échoue
cargo fmt                                       # formate le code
```

Attention : la CI ne lance pas exactement ces formes-là. Elle vérifie le format avec `cargo fmt --all -- --check` (qui refuse si le format n'est pas appliqué, sans rien réécrire) et les tests avec `cargo test --all-targets`. Détail :

| Commande locale | Ce qu'elle vérifie | Forme rejouée par la CI |
|---|---|---|
| `cargo test` | Tous les tests passent (voir [Ajouter des tests](#ajouter-des-tests)). | `cargo test --all-targets` |
| `cargo clippy --all-targets -- -D warnings` | Aucun warning clippy, **y compris dans les tests** (`--all-targets`). Un warning = un échec. | identique |
| `cargo fmt` | Formate selon le style par défaut de `rustfmt`. | `cargo fmt --all -- --check` (vérifie sans réécrire ; échoue si le format n'est pas appliqué). |

> Le projet n'a **pas** de `rustfmt.toml` ni de `clippy.toml` : on suit les réglages par défaut. Le niveau d'exigence clippy vient des attributs en tête de `src/lib.rs` (voir ci-dessous), pas d'un fichier de config.

---

## Le standard de qualité

Ces règles ne sont pas négociables. Elles sont posées en tête de [`src/lib.rs`](src/lib.rs) et tiennent automatiquement pour tout le code :

```rust
#![forbid(unsafe_code)]   // aucun bloc `unsafe` dans notre crate, jamais
#![warn(clippy::pedantic)] // clippy en mode exigeant
```

Concrètement :

- **Zéro `unsafe`.** `#![forbid(unsafe_code)]` fait échouer la compilation au moindre bloc `unsafe`. Si tu as besoin d'une primitive système qui en demande (ex. le Job Object sous Windows), passe par un crate qui l'encapsule proprement (`win32job`), pas par de l'`unsafe` chez nous.
- **Clippy `pedantic`, sans warning.** Le code part propre sous `cargo clippy --all-targets -- -D warnings`.
- **Tous les tests passent**, sur les trois OS (la CI s'en charge, voir [La CI](#la-ci)).

### Les `allow` justifiés

`pedantic` est volontairement tatillon. Deux de ses lints sont désactivés globalement dans `lib.rs`, avec leur raison en commentaire :

```rust
#![allow(clippy::missing_errors_doc)] // app, pas une lib publique : `# Errors` partout = bruit
#![allow(clippy::must_use_candidate)] // `#[must_use]` sur chaque getter = bruit ici
```

Règle pour les `allow` : on **n'éteint pas** un lint pour se simplifier la vie. Si un cas précis le justifie vraiment, mets l'`allow` **au plus près** (sur la fonction ou le bloc concerné), pas en tête de fichier, et **explique pourquoi** en commentaire. Un `allow` sans justification sera refusé en revue.

---

## Le style de code

Le code suit quelques principes simples. Le mieux pour les saisir, c'est de lire un module existant : [`src/usage/anthropic.rs`](src/usage/anthropic.rs) (un lecteur de tokens, bien commenté) ou [`src/ingest.rs`](src/ingest.rs) (l'envoi au serveur, fail-open).

### Une responsabilité par module (SRP)

Chaque fichier a **une seule raison de changer**. Un lecteur de tokens change si le format d'un fournisseur change ; `forward` change si l'appel amont change ; etc. Avant d'ajouter du code dans un module, demande-toi : « est-ce vraiment SA responsabilité ? ». Si la réponse traîne, c'est que le code va ailleurs (souvent dans un module qui manque).

Le test décisif : le `handler` ([`src/server/handler.rs`](src/server/handler.rs)) ne fait que **coordonner** les autres briques. Il ne parse rien, ne route rien, ne calcule rien. Si tu te retrouves à ajouter de la logique métier dans le handler, c'est le signal qu'elle manque dans une brique dédiée.

### Les commentaires disent le POURQUOI, pas le QUOI

On écrit les commentaires **en français**, et ils expliquent **pourquoi** le code est comme ça, pas ce qu'il fait (ça, le code le dit déjà). Exemple tiré de [`src/lib.rs`](src/lib.rs) :

```rust
// Sécurité : ne JAMAIS suivre une redirection nous-mêmes. reqwest ne retire que
// Authorization/Cookie sur un saut cross-host, PAS `x-api-key` (l'auth d'Anthropic) :
// un 3xx hostile rejouerait la requête — clé API en clair — vers un autre hôte.
.redirect(reqwest::redirect::Policy::none())
```

Un commentaire qui paraphrase la ligne suivante (`// incrémente le compteur`) n'apporte rien et sera retiré en revue. Un commentaire qui explique un piège, une contrainte de sécurité ou un choix non évident a toute sa place.

### Pas de `unwrap` / `expect` / `panic!` sur le chemin chaud

Le **chemin chaud**, c'est tout ce qui traite une requête de l'utilisateur : `handler`, `forward`, `tee`, les lecteurs `usage/*`, `ingest`. Là, **on ne panique jamais.** Une réponse malformée, un token manquant, un amont qui coupe : ça se gère, ça ne fait pas tomber le relais. On utilise les outils qui dégradent proprement :

```rust
let text = std::str::from_utf8(&line).unwrap_or("").trim();   // octets invalides → ligne ignorée
let json: Value = serde_json::from_slice(bytes).ok()?;        // JSON cassé → pas de mesure, on continue
let Some(paths) = std::env::var_os("PATH") else { return false; };
```

`unwrap` / `expect` restent acceptables à **deux** endroits seulement :

1. **Au démarrage**, là où échouer tôt est le bon comportement (le relais ne peut pas tourner sans). Ex. dans `lib.rs` : `.build().expect("construction du client HTTP")`.
2. **Dans les tests**, où un `unwrap` qui panique = un test qui échoue, ce qui est exactement ce qu'on veut.

### Fail-open : ne jamais ajouter de panne

C'est l'invariant du projet. Toute erreur dans la mesure ou l'envoi au serveur est **avalée et loggée**, jamais propagée au client. Si l'amont est injoignable, le client reçoit l'erreur de l'amont — comme s'il avait appelé l'IA en direct. On n'ajoute jamais de panne, on n'en masque pas non plus.

Concrètement, ça se traduit par : `ingest` est fire-and-forget (le handler n'attend jamais son résultat), une file d'ingestion pleine fait simplement tomber la mesure, et le flux renvoyé au client est construit directement depuis l'amont — la branche « lecture des tokens » est isolée et ne peut pas l'abîmer. Voir [`src/error.rs`](src/error.rs), [`src/ingest.rs`](src/ingest.rs) et [`src/tee.rs`](src/tee.rs).

### Vie privée : jamais le contenu des prompts

Le relais mesure des **métadonnées** (tokens, modèle, fournisseur) — **jamais** le contenu des requêtes. Les logs masquent les secrets (clés API, `Authorization`). Aucun code ne doit logger un corps de requête. Si ton changement touche aux logs, garde ça en tête.

---

## Ajouter des tests

Deux endroits, selon ce que tu testes :

- **Tests unitaires : à côté du code**, dans un `#[cfg(test)] mod tests` en bas du fichier. C'est le cas le plus courant. Regarde la fin de [`src/usage/anthropic.rs`](src/usage/anthropic.rs) : flux SSE complet, flux **coupé en deux** entre deux morceaux, réponse **sans usage**, JSON avec BOM… Un lecteur de tokens se teste seul, sans réseau, sur des captures réelles. Le test de coupure côté client (`la_mesure_remonte_meme_si_le_client_coupe`) vit, lui, en bas de [`src/tee.rs`](src/tee.rs).
- **Tests d'intégration : dans `tests/`**, un fichier par scénario de bout en bout. [`tests/passthrough.rs`](tests/passthrough.rs) fait passer une requête à travers tout le relais (faux amont + faux serveur d'ingestion, via `build_router` et `Router::oneshot`) et vérifie que la réponse passe intacte au client et que la mesure remonte — y compris quand l'amont compresse en gzip. [`tests/install.rs`](tests/install.rs) vérifie qu'un branchement (Claude Code) préserve la config existante et que le débranchement **restaure exactement** l'état d'avant.

Quelques attentes :

- **Teste les cas tordus, pas que le cas heureux.** Flux coupé au mauvais endroit, réponse vide, entrée malformée, client qui déconnecte en plein milieu : ce sont eux qui attrapent les vrais bugs (un test de réversibilité de branchement en a déjà attrapé un).
- **Pas de réseau externe ni de clé.** Les tests montent de faux serveurs sur `127.0.0.1:0` (port éphémère). Voir les helpers `spawn_*` dans `tests/passthrough.rs`.
- **Si tu corriges un bug, ajoute le test qui l'aurait attrapé.** Si tu ajoutes une fonctionnalité, ajoute les tests qui la couvrent.
- Les noms de tests en français sont les bienvenus (`la_mesure_remonte_meme_si_le_client_coupe`), à l'image de l'existant.

---

## La CI

À chaque push sur `main` et à chaque pull request, [`.github/workflows/ci.yml`](.github/workflows/ci.yml) rejoue tout. Si la CI est rouge, la PR ne passe pas — fais-la verte en local avant.

**Job `check`** — sur une matrice des **trois OS** (`ubuntu-latest`, `macos-latest`, `windows-latest`) :

```bash
cargo fmt --all -- --check          # le format est-il appliqué ?
cargo clippy --all-targets -- -D warnings
cargo test --all-targets
```

Pourquoi les trois OS : le relais a du code spécifique par plateforme (le superviseur Windows et son Job Object, les services systemd/launchd/`HKCU…\Run`, la résolution du PATH). Un changement qui passe sur Linux peut casser ailleurs — la matrice l'attrape.

**Job `audit`** — un scan de sécurité des dépendances ([`rustsec/audit-check`](https://github.com/rustsec/audit-check)). Il tourne à chaque PR **et** une fois par semaine (lundi matin), même sans nouveau commit, pour capter les nouvelles advisories sur des dépendances qu'on n'a pas touchées.

---

## Proposer un changement

Le flux habituel :

1. **Discute d'abord pour un changement non trivial.** Ouvre une issue (ou commente la tienne) avant de te lancer sur une grosse fonctionnalité — autant s'accorder sur l'approche avant d'écrire le code.
2. **Branche** depuis `main` (`git switch -c mon-changement`).
3. **Code**, en respectant le [style](#le-style-de-code) et le [standard de qualité](#le-standard-de-qualité). Un module = une responsabilité ; les commentaires disent le pourquoi.
4. **Ajoute les tests** qui couvrent ton changement (voir [Ajouter des tests](#ajouter-des-tests)).
5. **Passe les quatre commandes en vert** localement : `cargo build`, `cargo test`, `cargo clippy --all-targets -- -D warnings`, `cargo fmt`.
6. **Ouvre la PR.** Décris ce que tu changes et **pourquoi**. Garde la PR ciblée : une intention par PR, c'est plus simple à relire et à fusionner.

### Cas particulier : ajouter un fournisseur d'IA

C'est la couture principale du projet, pensée pour être simple (principe ouvert/fermé : on **ajoute**, on ne modifie pas). Prends un fournisseur existant comme modèle — par exemple OpenAI : [`src/providers/openai.rs`](src/providers/openai.rs) + [`src/usage/openai.rs`](src/usage/openai.rs). En pratique :

1. **Le lecteur de tokens** : crée `src/usage/<x>.rs` qui implémente le trait `UsageParser` (`feed` avale les morceaux, `usage` rend la mesure quand elle est prête). Déclare le module dans [`src/usage/mod.rs`](src/usage/mod.rs).
2. **Le fournisseur** : crée `src/providers/<x>.rs` qui implémente le trait `Provider` (`matches` reconnaît ses requêtes par hôte/chemin, `upstream_base` donne son amont, `new_parser` fabrique son lecteur, `id` l'identifie). Déclare le module dans [`src/providers/mod.rs`](src/providers/mod.rs).
3. **Le catalogue** : ajoute **une ligne** dans `Catalog::from_config` ([`src/providers/catalog.rs`](src/providers/catalog.rs)).

Le `handler`, le `server`, le `tee`, l'`ingest` : **inchangés**. Et tu ajoutes les tests du lecteur (sur des captures SSE/JSON réelles) et du routage, comme pour les fournisseurs déjà là.

---

## Licence

En contribuant, tu acceptes que ton code soit distribué sous la double licence du projet : **MIT OU Apache-2.0** (voir [LICENSE-MIT](LICENSE-MIT) et [LICENSE-APACHE](LICENSE-APACHE)).

Merci, et bon code.
