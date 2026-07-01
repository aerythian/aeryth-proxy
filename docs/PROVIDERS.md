# Le multi-IA — fournisseurs supportés et comment en ajouter un

> Le relais ne parle pas qu'à une seule IA. Il reconnaît la requête, la transmet au bon fournisseur, et lit la consommation dans la réponse — **les tokens et le modèle, jamais le contenu**. Ce document explique : quels fournisseurs sont supportés, comment chacun est routé et lu, les deux contrats internes qui portent tout ça, et le pas-à-pas pour en brancher un nouveau.
>
> Conception d'ensemble : [ARCHITECTURE.md](ARCHITECTURE.md). Le code vit sous `src/providers/*` (routage) et `src/usage/*` (lecture des tokens) — ce sont ces chemins qui sont cités tout au long de ce document.

---

## 1. Les fournisseurs supportés

Trois fournisseurs sont codés et testés aujourd'hui :

| Fournisseur | `id` | API couvertes | Base amont | Base configurable ? |
|---|---|---|---|---|
| Anthropic (Claude) | `anthropic` | Messages | `https://api.anthropic.com` | **Oui** (`AERY_UPSTREAM`) |
| OpenAI | `openai` | Chat Completions **et** Responses | `https://api.openai.com` | Non (codée en dur) |
| Google Gemini | `gemini` | Generative Language (`generateContent`) | `https://generativelanguage.googleapis.com` | Non (codée en dur) |

Chaque fournisseur est un fichier dans `src/providers/` (le **routage** : quelle requête lui appartient, vers quel amont) doublé d'un fichier dans `src/usage/` (le **lecteur** : comment lire les tokens dans sa réponse). Les deux sont reliés par le catalogue (`src/providers/catalog.rs`), qui les liste au démarrage.

Une règle vaut pour les trois : **une requête que personne ne reconnaît est rejetée**, jamais transmise à l'aveugle. C'est une mesure de sécurité — on ne forwarde pas une clé API vers un amont qu'on n'a pas identifié. C'est le catalogue qui tranche (voir §4).

---

## 2. Comment chaque fournisseur est routé et lu

Pour chacun : **comment le relais reconnaît la requête** (le routage, par chemin ou par hôte) et **où il lit la consommation** (les champs de tokens, le cache, le streaming).

Le routage regarde deux choses : l'hôte (en-tête `Host`) et le chemin de la requête (avec sa query). En pratique, comme les outils sont branchés sur le relais en local, c'est le plus souvent **le chemin** qui décide.

### Anthropic (`anthropic`)

**Routage** — `src/providers/anthropic.rs`. La requête est pour Anthropic si :

- l'hôte contient `anthropic`, **ou**
- le chemin commence par `/v1/messages`.

C'est le seul fournisseur dont la base amont est **configurable** : par défaut `https://api.anthropic.com`, mais surchargeable par `AERY_UPSTREAM` (pratique en dev et pour les tests, où l'on pointe vers un faux serveur). Anthropic est aussi l'amont « par défaut » du relais au sens de la config — voir [ARCHITECTURE.md](ARCHITECTURE.md).

**Lecture de la conso** — `src/usage/anthropic.rs`. Le lecteur reconnaît tout seul le format au premier octet utile : un `{` → réponse JSON d'un bloc (non-stream) ; autre chose → flux SSE. Un éventuel BOM UTF-8 en tête est ignoré pour ne pas fausser cette détection.

- **En flux (SSE).** Les tokens d'entrée et le modèle arrivent dans l'évènement `message_start`, sous `message.usage` et `message.model`. Les compteurs sont ensuite affinés au fil des évènements `message_delta` : la sortie (`output_tokens`) y est **cumulée** (donc on garde la dernière vue, on n'additionne pas), et le cache (`cache_creation_input_tokens`, `cache_read_input_tokens`) peut y être mis à jour de la même façon. Le marqueur `data: [DONE]` est ignoré.
- **En non-stream (JSON).** Tout le corps est un seul objet ; on lit `usage` et `model` à la fin.

Champs lus, dans les deux cas :

| Notion | Champ Anthropic | Vers la mesure |
|---|---|---|
| Entrée | `input_tokens` | `tokens_in` |
| Sortie | `output_tokens` | `tokens_out` |
| Cache créé | `cache_creation_input_tokens` | `cache_creation` |
| Cache lu | `cache_read_input_tokens` | `cache_read` |
| Modèle | `model` | `model` |

Anthropic est le seul à renseigner `cache_creation` (la création d'un cache de prompt). Claude Code utilise beaucoup le cache, d'où l'importance de remonter ces deux compteurs : ils comptent dans le coût (calculé côté serveur).

### OpenAI (`openai`)

**Routage** — `src/providers/openai.rs`. La requête est pour OpenAI si :

- l'hôte contient `openai`, **ou**
- le chemin commence par `/v1/chat/completions` (API Chat Completions), **ou**
- le chemin commence par `/v1/responses` (API Responses).

Base amont **codée en dur** : `https://api.openai.com`. L'authentification reste celle du client (en-tête `Authorization: Bearer …`), le relais ne fait que la transmettre.

**Lecture de la conso** — `src/usage/openai.rs`. Un **même lecteur sert les deux API** (Chat Completions et Responses) : selon la route appelée, la réponse parle l'un ou l'autre dialecte, et le lecteur tolère les deux jeux de noms. Comme pour Anthropic, il reconnaît JSON vs SSE au premier octet et ignore le BOM.

Les deux API portent les mêmes notions sous des noms différents :

| Notion | Chat Completions | Responses | Vers la mesure |
|---|---|---|---|
| Entrée | `prompt_tokens` | `input_tokens` | `tokens_in` |
| Sortie | `completion_tokens` | `output_tokens` | `tokens_out` |
| Cache lu | `prompt_tokens_details.cached_tokens` | `input_tokens_details.cached_tokens` | `cache_read` |
| Modèle | `model` | `model` | `model` |

Le streaming diffère selon l'API — c'est le point à connaître :

- **Chat Completions en flux.** Les morceaux de contenu portent `usage: null`. Le bloc `usage` n'arrive que sur un **morceau final supplémentaire** (`choices` vide), et **uniquement si le client a demandé** `stream_options.include_usage = true`. Sans cette option, la réponse n'a aucune conso à lire → pas de mesure (c'est normal, pas une panne).
- **Responses en flux.** La conso est portée par l'objet `response` et n'est renseignée que sur l'évènement **terminal** (`response.completed`, ou ses variantes `response.failed` / `response.incomplete`), sous `response.usage`. Les deltas intermédiaires n'ont pas de bloc `usage` exploitable et sont ignorés — on n'additionne jamais.
- **En non-stream (JSON).** Un seul objet, on lit `usage` à la fin (Chat ou Responses, indifféremment).

À noter : `cached_tokens` est **déjà compté** dans l'entrée (`prompt_tokens` / `input_tokens`) — on le remonte pour information, on ne l'ajoute pas. Et OpenAI n'a pas la notion de « cache créé » d'Anthropic : `cache_creation` reste donc toujours vide pour ce fournisseur.

### Google Gemini (`gemini`)

**Routage** — `src/providers/google.rs`. La requête est pour Gemini si :

- le chemin contient `:generateContent` (non-stream), **ou**
- le chemin contient `:streamGenerateContent` (streaming), **ou**
- le chemin commence par `/v1beta/`, **ou**
- l'hôte contient `generativelanguage`.

Base amont **codée en dur** : `https://generativelanguage.googleapis.com`. Particularité de Gemini : la clé API passe le plus souvent **en paramètre de requête** (`?key=…`), pas dans un en-tête. Le relais transmet le chemin **et la query tels quels**, donc ça fonctionne sans réglage particulier.

**Lecture de la conso** — `src/usage/google.rs`. Gemini a **trois formats** de réponse possibles, tous gérés (détection au premier octet) :

- **Flux SSE** (appel avec `alt=sse`) : des lignes `data: {chunk}`. Gemini n'émet que des lignes `data:` (pas de `event:`).
- **Non-stream** : un seul objet JSON à la racine.
- **Flux en tableau JSON** (streaming **sans** `alt=sse`) : le corps entier est un tableau `[ {chunk}, {chunk}, … ]`, parsé en fin de réponse.

Dans tous les cas, le bloc `usageMetadata` est **à la racine** du chunk et porte des **totaux cumulés** ; en streaming il n'apparaît que sur le dernier chunk. On garde donc la **dernière valeur vue**, on ne somme jamais les chunks.

| Notion | Champ Gemini | Vers la mesure |
|---|---|---|
| Entrée | `promptTokenCount` | `tokens_in` |
| Sortie « visible » | `candidatesTokenCount` | (partie de `tokens_out`) |
| Raisonnement | `thoughtsTokenCount` | (partie de `tokens_out`) |
| Cache lu | `cachedContentTokenCount` | `cache_read` |
| Modèle | `modelVersion` | `model` |

Deux subtilités propres à Gemini :

- **La sortie additionne deux compteurs.** `tokens_out = candidatesTokenCount + thoughtsTokenCount` : les tokens de raisonnement (souvent absents) sont facturés en sortie, donc comptés avec. L'addition n'est faite que si au moins un des deux existe (pour ne pas transformer un « inconnu » en zéro), et elle sature au lieu de déborder si un amont renvoyait des compteurs énormes.
- **Le cache est un sous-ensemble de l'entrée.** `cachedContentTokenCount` est déjà compris dans `promptTokenCount` : on le reporte tel quel dans `cache_read`, sans le retrancher de `tokens_in`. Comme OpenAI, Gemini n'a pas de « cache créé » → `cache_creation` reste vide.

---

## 3. Les deux contrats internes : `Provider` et `UsageParser`

Toute l'extensibilité tient sur **deux traits** (deux interfaces). Un fournisseur = une implémentation de chacun.

### Le trait `Provider` — le routage

Défini dans `src/providers/mod.rs`. Son rôle : reconnaître les requêtes d'un fournisseur, dire son amont, et fabriquer son lecteur de conso.

```rust
pub trait Provider: Send + Sync {
    /// Identifiant court ("anthropic", "openai", ...).
    fn id(&self) -> &'static str;

    /// Cette requête est-elle pour ce fournisseur ? (routage par hôte/chemin)
    fn matches(&self, host: &str, path: &str) -> bool;

    /// Base de l'API amont (ex. "https://api.anthropic.com").
    fn upstream_base(&self) -> &str;

    /// Fabrique un lecteur de conso neuf pour une réponse.
    fn new_parser(&self) -> Box<dyn UsageParser>;

    /// URL amont complète = base + chemin. (fournie par défaut, commune à tous)
    fn upstream_url(&self, path: &str) -> String {
        format!("{}{}", self.upstream_base().trim_end_matches('/'), path)
    }
}
```

`upstream_url` est **fournie par défaut** (elle recolle la base — sans `/` final superflu — et le chemin) : un nouveau fournisseur n'a pas à l'écrire.

### Le trait `UsageParser` — la lecture des tokens

Défini dans `src/usage/mod.rs`. Son rôle : avaler les morceaux de la réponse au fil de l'eau, et rendre la mesure quand elle est prête. C'est du **domaine pur** : aucun réseau, aucune connaissance du client ni du serveur. Juste « des octets → une `Usage` ».

```rust
pub trait UsageParser: Send {
    fn feed(&mut self, chunk: &[u8]);   // appelé pour chaque morceau de réponse
    fn usage(&self) -> Option<Usage>;   // la mesure, quand elle est prête
}
```

La mesure produite est la même struct pour tous les fournisseurs (`src/usage/mod.rs`) :

```rust
pub struct Usage {
    pub provider: Option<String>,
    pub model: Option<String>,
    pub tokens_in: Option<u64>,
    pub tokens_out: Option<u64>,
    pub cache_creation: Option<u64>,   // souvent None (seul Anthropic le renseigne)
    pub cache_read: Option<u64>,
}
```

C'est le serveur, pas le relais, qui calcule le coût et le CO₂ à partir de ces compteurs. Le relais se contente de **mesurer** : tokens et modèle, rien d'autre.

### Comment les deux se rejoignent à l'exécution

Le handler (`src/server/handler.rs`) orchestre, mais ne contient aucune règle propre à un fournisseur :

1. `catalog.route(host, path)` → le bon `Provider` (ou rejet si aucun).
2. `provider.upstream_url(path)` → l'URL amont ; `provider.new_parser()` → un lecteur neuf.
3. La requête part vers l'amont (`forward::send`), la réponse revient en flux.
4. Le `tee` (`relay_stream`) renvoie chaque morceau au client **et** en donne une copie au lecteur (`feed`).
5. À la fin du flux, `parser.usage()` donne la mesure ; le handler la logge et, si l'ingestion est configurée, la transforme en évènement envoyé au serveur.

Ajouter un fournisseur ne touche **ni** le handler, **ni** le `tee`, **ni** l'ingestion. C'est tout l'intérêt des deux traits.

---

## 4. Le catalogue : où les fournisseurs sont listés

Le catalogue (`src/providers/catalog.rs`) est la **liste** des fournisseurs connus, construite une fois au démarrage depuis la config :

```rust
let providers: Vec<Box<dyn Provider>> = vec![
    Box::new(Anthropic::new(config.upstream.clone())), // amont configurable
    Box::new(OpenAi::new()),                           // amont fixe
    Box::new(Gemini::new()),                           // amont fixe
];
```

Pour router une requête, il interroge chaque fournisseur dans l'ordre et garde le **premier** dont `matches` répond vrai :

```rust
pub fn route(&self, host: &str, path: &str) -> Option<&dyn Provider> {
    self.providers
        .iter()
        .find(|p| p.matches(host, path))
        .map(std::convert::AsRef::as_ref)
}
```

Si aucun ne reconnaît la requête, `route` rend `None` et le handler répond une erreur (un 404) — **pas de forward aveugle**. L'ordre de la liste n'a d'importance que si deux `matches` se recouvraient ; aujourd'hui ils sont disjoints (chemins et hôtes distincts), donc l'ordre est sans effet.

C'est ce fichier qu'on modifie pour brancher un nouveau fournisseur : **une ligne** dans le `vec!`.

---

## 5. Ajouter un fournisseur (le pas-à-pas)

Trois étapes, trois endroits. Rien d'autre à toucher.

1. **Le lecteur** : `src/usage/<x>.rs` — implémente `UsageParser` (lit les tokens dans la réponse).
2. **Le fournisseur** : `src/providers/<x>.rs` — implémente `Provider` (route + fabrique le lecteur).
3. **Le catalogue** : **une ligne** dans `Catalog::from_config` (`src/providers/catalog.rs`).

Et on déclare les deux nouveaux modules : ajouter `pub mod <x>;` dans `src/usage/mod.rs` et dans `src/providers/mod.rs`.

### Étape 1 — le lecteur de conso

Crée `src/usage/<x>.rs`. Le squelette ci-dessous reprend la structure des lecteurs existants (détection JSON vs SSE au premier octet, recollage des lignes SSE coupées entre deux morceaux, garde-fou mémoire). Adapte les noms de champs au format de ton fournisseur.

```rust
//! Lecteur du format <X>. Lit les tokens dans la réponse (SSE et non-stream),
//! sans jamais bloquer le client.

use super::{Usage, UsageParser};
use serde_json::Value;

/// Garde-fou mémoire : le bloc de conso utile est minuscule, on borne le buffer.
const MAX_BUFFER: usize = 16 * 1024 * 1024;
/// BOM UTF-8 à ignorer en tête (sinon un JSON serait pris pour du SSE).
const BOM: &[u8] = &[0xEF, 0xBB, 0xBF];

#[derive(Default, PartialEq)]
enum Mode { #[default] Unknown, Sse, Raw }

#[derive(Default)]
pub struct XParser {
    buffer: Vec<u8>,
    mode: Mode,
    model: Option<String>,
    tokens_in: Option<u64>,
    tokens_out: Option<u64>,
    // ... ajoute les compteurs de cache si le fournisseur en a.
}

impl XParser {
    /// `{` = JSON non-stream, sinon = SSE.
    fn detect_mode(&mut self) {
        if self.mode != Mode::Unknown { return; }
        let bytes = self.buffer.strip_prefix(BOM).unwrap_or(&self.buffer);
        for &b in bytes {
            match b {
                b' ' | b'\r' | b'\n' | b'\t' => {}
                b'{' => { self.mode = Mode::Raw; return; }
                _ => { self.mode = Mode::Sse; return; }
            }
        }
    }

    /// SSE : traiter les lignes complètes, garder le reliquat partiel.
    fn process_sse_lines(&mut self) {
        while let Some(pos) = self.buffer.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = self.buffer.drain(..=pos).collect();
            let text = std::str::from_utf8(&line).unwrap_or("").trim();
            if let Some(rest) = text.strip_prefix("data:") {
                let rest = rest.trim();
                if rest.is_empty() || rest == "[DONE]" { continue; }
                if let Ok(json) = serde_json::from_str::<Value>(rest) {
                    self.apply_event(&json);
                }
            }
        }
    }

    /// Lit modèle + tokens depuis un objet (chunk SSE ou JSON non-stream).
    /// À ADAPTER : les noms de champs de TON fournisseur.
    fn apply_event(&mut self, json: &Value) {
        if let Some(m) = json.get("model").and_then(Value::as_str) {
            self.model = Some(m.to_string());
        }
        if let Some(u) = json.get("usage") {
            if let Some(v) = u.get("input_tokens").and_then(Value::as_u64) {
                self.tokens_in = Some(v);
            }
            if let Some(v) = u.get("output_tokens").and_then(Value::as_u64) {
                self.tokens_out = Some(v);
            }
        }
    }

    /// Non-stream : un seul objet JSON dans tout le buffer.
    fn parse_raw(&self) -> Option<Usage> {
        let bytes = self.buffer.strip_prefix(BOM).unwrap_or(&self.buffer);
        let json: Value = serde_json::from_slice(bytes).ok()?;
        let u = json.get("usage")?;
        Some(Usage {
            provider: Some("<x>".to_string()),
            model: json.get("model").and_then(Value::as_str).map(str::to_string),
            tokens_in: u.get("input_tokens").and_then(Value::as_u64),
            tokens_out: u.get("output_tokens").and_then(Value::as_u64),
            cache_creation: None,
            cache_read: None,
        })
    }
}

impl UsageParser for XParser {
    fn feed(&mut self, chunk: &[u8]) {
        if self.buffer.len() >= MAX_BUFFER { return; }
        self.buffer.extend_from_slice(chunk);
        self.detect_mode();
        if self.mode == Mode::Sse { self.process_sse_lines(); }
        // En Raw, on parse à la fin, dans usage().
    }

    fn usage(&self) -> Option<Usage> {
        if self.mode == Mode::Raw { return self.parse_raw(); }
        if self.tokens_in.is_none() && self.tokens_out.is_none() { return None; }
        Some(Usage {
            provider: Some("<x>".to_string()),
            model: self.model.clone(),
            tokens_in: self.tokens_in,
            tokens_out: self.tokens_out,
            cache_creation: None,
            cache_read: None,
        })
    }
}
```

Quelques règles tirées des lecteurs existants, à garder en tête :

- **Cumulatif vs additif.** Si le fournisseur envoie des totaux cumulés au fil du flux (cas d'Anthropic et de Gemini), garde la **dernière** valeur, ne somme pas. Si la conso n'arrive que sur un évènement terminal (cas de Responses), ne lis que celui-là.
- **Pas de conso = pas de mesure.** Si la réponse ne contient aucun bloc de tokens (ex. streaming OpenAI sans `include_usage`), `usage()` doit rendre `None`. C'est un cas normal, pas une erreur.
- **Le cache ne se retranche pas de l'entrée.** Quand un fournisseur expose des tokens « servis par le cache », ils sont en général déjà comptés dans l'entrée. On les reporte dans `cache_read` pour information.

### Étape 2 — le fournisseur (routage)

Crée `src/providers/<x>.rs`. Pour un amont fixe (le cas le plus courant), copie le modèle d'OpenAI/Gemini :

```rust
//! Fournisseur <X>. Reconnaît ses requêtes et fabrique son lecteur de conso.

use super::Provider;
use crate::usage::x::XParser;
use crate::usage::UsageParser;

/// Base de l'API <X> (codée en dur).
const UPSTREAM_BASE: &str = "https://api.exemple.com";

#[derive(Default)]
pub struct X;

impl X {
    #[must_use]
    pub fn new() -> Self { Self }
}

impl Provider for X {
    fn id(&self) -> &'static str { "<x>" }

    fn matches(&self, host: &str, path: &str) -> bool {
        host.contains("exemple") || path.starts_with("/v1/votre-endpoint")
    }

    fn upstream_base(&self) -> &str { UPSTREAM_BASE }

    fn new_parser(&self) -> Box<dyn UsageParser> {
        Box::new(XParser::default())
    }
}
```

Si l'amont doit être **configurable** (comme Anthropic), donne au fournisseur un champ `base: String` rempli depuis la config (via `X::new(base)`), et renvoie-le dans `upstream_base`.

Conseil pour `matches` : garde des critères **disjoints** de ceux des autres fournisseurs (chemins ou hôtes qui ne se recouvrent pas), pour ne pas dépendre de l'ordre dans le catalogue.

### Étape 3 — le catalogue (une ligne)

Dans `src/providers/catalog.rs`, ajoute le fournisseur à la liste de `from_config` :

```rust
let providers: Vec<Box<dyn Provider>> = vec![
    Box::new(Anthropic::new(config.upstream.clone())),
    Box::new(OpenAi::new()),
    Box::new(Gemini::new()),
    Box::new(X::new()),   // <-- la seule ligne à ajouter
];
```

Et l'import qui va avec, en haut du fichier (`use super::x::X;`).

C'est tout. Le handler, le `tee`, l'ingestion : **inchangés**.

### Tester son fournisseur

Les lecteurs existants se testent **seuls**, sans réseau, sur des captures de réponses réelles (voir les `mod tests` dans chaque `src/usage/*.rs`). Reprends les mêmes cas pour ton fournisseur :

- une réponse SSE complète ;
- la **même** SSE coupée en deux au milieu (pour vérifier le recollage des lignes) ;
- une réponse non-stream (JSON) ;
- une réponse **sans** conso (doit rendre `None`) ;
- le cas du cache, si le fournisseur en a un.

Côté routage, ajoute un test dans `src/providers/<x>.rs` (ton `matches` reconnaît bien tes chemins/hôtes) et au besoin une assertion dans le test du catalogue (`route` renvoie le bon `id`).

---

## 6. Limites connues

- **Pas de surcharge des bases OpenAI et Gemini.** Leur amont est codé en dur dans le code (constante `UPSTREAM_BASE`). Seul Anthropic accepte `AERY_UPSTREAM`. Conséquence pratique : on **ne peut pas** rediriger OpenAI ou Gemini vers un faux serveur pour un test de bout en bout (comme on le fait pour Anthropic dans `tests/passthrough.rs`). Leurs lecteurs et leur routage restent testés isolément, mais le chemin complet « requête → relais → faux amont → mesure » n'est aujourd'hui couvert que pour Anthropic.
- **Le streaming OpenAI a besoin d'une option côté client.** En Chat Completions, sans `stream_options.include_usage = true` dans la requête de l'outil, la réponse ne contient aucune conso : le relais n'a alors rien à mesurer. Ce n'est pas un défaut du relais, c'est le comportement de l'API OpenAI.
- **La compression amont est décompressée pour la lecture.** Le relais retire l'`accept-encoding` du client (`src/forward.rs`) ; reqwest négocie alors lui-même la compression (client construit avec `gzip`/`brotli`/`deflate` dans `src/lib.rs`) et **décompresse** la réponse, si bien que le lecteur lit toujours du clair. reqwest retire aussi `content-encoding`/`content-length`, donc le client reçoit une réponse décompressée et cohérente. C'est un détail d'implémentation, pas un réglage : il n'y a rien à configurer par fournisseur.
