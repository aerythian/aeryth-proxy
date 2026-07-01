# Configuration

> La référence de tous les réglages du relais. Pour bien démarrer : le [README](../README.md). Pour comprendre l'architecture : [ARCHITECTURE.md](ARCHITECTURE.md).

Le relais se règle de deux façons : un **fichier** `~/.aery/config.toml` et des **variables d'environnement**. La plupart du temps tu n'as rien à régler à la main : la commande `aery setup` écrit le fichier pour toi à partir de la clé de ton tableau de bord.

---

## 1. Le fichier `~/.aery/config.toml`

Format [TOML](https://toml.io). Toutes les clés sont **optionnelles** : ce qui manque retombe sur la valeur par défaut. Une clé inconnue est simplement ignorée.

| Clé | Type | Défaut | Rôle |
|---|---|---|---|
| `port` | entier | `8080` | Port d'écoute du relais (en local, sur `127.0.0.1`). |
| `upstream` | texte | `https://api.anthropic.com` | L'amont **Anthropic** vers qui transmettre. (OpenAI et Gemini ont une adresse fixe et ne se règlent pas ici.) |
| `ingest_url` | texte | *(aucun)* | L'adresse complète où envoyer les mesures (fournie par le tableau de bord). |
| `ingest_key` | texte | *(aucun)* | Le secret qui accompagne les mesures (fourni par le tableau de bord). |

Sans `ingest_url`, le relais fonctionne quand même : il transmet le trafic et écrit les mesures dans ses logs, mais ne les envoie nulle part.

Exemple de fichier complet :

```toml
port = 8080
upstream = "https://api.anthropic.com"
ingest_url = "https://ingest.aery.com/api/v1/w/ws_abc/key_xyz/events"
ingest_key = "sek_..."
```

> `ingest_url` et `ingest_key` sont écrits par `aery setup` ; tu n'as normalement pas à les taper toi-même. Si tu modifies le fichier à la main, le relais **préserve** `port` et `upstream` quand `aery setup` est rejoué (il ne réécrit que les deux clés d'ingestion).

---

## 2. Les variables d'environnement

Une variable d'environnement, si elle est posée, **l'emporte** sur le fichier. Pratique pour un test ponctuel sans toucher au fichier.

| Variable | Réglage visé | Défaut | Rôle |
|---|---|---|---|
| `PROXY_PORT` | `port` | `8080` | Port d'écoute. Une valeur illisible est ignorée (retour au fichier / au défaut). |
| `AERY_UPSTREAM` | `upstream` | `https://api.anthropic.com` | L'amont Anthropic vers qui transmettre. |
| `AERY_INGEST_URL` | `ingest_url` | *(aucun)* | L'adresse d'envoi des mesures. |
| `AERY_INGEST_KEY` | `ingest_key` | *(aucun)* | Le secret d'envoi. |
| `AERY_TOKEN` | *(jeton `aery setup`)* | *(aucun)* | La clé du tableau de bord, lue par `aery setup` (voir §4). |
| `RUST_LOG` | verbosité des logs | `info` | Niveau de détail des logs (`error`, `warn`, `info`, `debug`, `trace`). |

`AERY_TOKEN` ne sert qu'à `aery setup` : ce n'est pas un réglage du relais en marche, mais un moyen de fournir la clé sans la mettre dans la ligne de commande.

`RUST_LOG` suit la syntaxe habituelle de [`EnvFilter`](https://docs.rs/tracing-subscriber/latest/tracing_subscriber/filter/struct.EnvFilter.html) (par exemple `RUST_LOG=debug`, ou `RUST_LOG=aery_proxy=debug` pour ne détailler que le relais). Les logs ne contiennent **jamais** de secret ni de contenu de prompt.

---

## 3. L'ordre de priorité

Du moins fort au plus fort :

```
valeurs par défaut   <   fichier config.toml   <   variables d'environnement
```

Autrement dit : la variable d'environnement gagne si elle est posée ; sinon on prend la valeur du fichier ; sinon le défaut intégré.

Exemple pour le port :

| `PROXY_PORT` | `port` dans le fichier | Port utilisé |
|---|---|---|
| `9000` | `8080` | **9000** (la variable gagne) |
| *(absente)* | `8080` | **8080** (le fichier) |
| *(absente)* | *(absent)* | **8080** (le défaut) |

---

## 4. Le format du jeton `aery setup`

La clé que te donne le tableau de bord est un **jeton opaque** : tu n'as pas à le décoder, tu le passes tel quel à `aery setup`. Voici quand même comment il est fait, pour référence.

Un jeton, c'est :

```
aery_<base64url-sans-padding d'un JSON {url, secret}>
```

- Le préfixe `aery_` est **obligatoire** : un jeton qui ne commence pas par là est refusé.
- Ce qui suit est l'encodage [base64url](https://datatracker.ietf.org/doc/html/rfc4648#section-5) (variante URL, **sans** caractères `=` de remplissage) d'un petit objet JSON à deux champs :

| Champ JSON | Sert à remplir | Rôle |
|---|---|---|
| `url` | `ingest_url` | L'adresse complète où envoyer les mesures. |
| `secret` | `ingest_key` | Le secret qui accompagne les mesures. |

Exemple. Le JSON suivant :

```json
{"url":"https://ingest.aery.com/api/v1/w/ws1/key1/events","secret":"sek_abc"}
```

une fois encodé en base64url-sans-padding et préfixé, donne un jeton de la forme :

```
aery_eyJ1cmwiOiJodHRwczovL2luZ2VzdC5hZXJ5LmNvbS9hcGkvdjEvdy93czEva2V5MS9ldmVudHMiLCJzZWNyZXQiOiJzZWtfYWJjIn0
```

Au moment de `aery setup`, le relais décode ce jeton et en tire `url` et `secret`, qu'il écrit dans `config.toml` sous `ingest_url` et `ingest_key`.

### Comment fournir le jeton

Trois façons, de la plus sûre à la moins sûre :

```bash
echo <jeton> | aery setup      # recommandé : par l'entrée standard
AERY_TOKEN=<jeton> aery setup  # via la variable d'environnement
aery setup <jeton>             # en argument — déconseillé
```

Le jeton en **argument** reste dans l'historique du shell et est visible des autres processus : le relais affiche d'ailleurs un avertissement si tu fais comme ça. Préfère l'entrée standard.

> Note : si plusieurs sources sont présentes en même temps, c'est l'**argument** qui est lu en premier, puis `AERY_TOKEN`, puis l'entrée standard. L'ordre ci-dessus classe les méthodes par sûreté, pas par priorité.

---

## 5. Les emplacements de fichiers

Tout vit dans le dossier `~/.aery/` (sous Windows : `%USERPROFILE%\.aery\`).

| Fichier | Écrit par | Contient |
|---|---|---|
| `~/.aery/config.toml` | `aery setup` (ou toi à la main) | Les réglages (§1). Contient le secret d'ingestion → accès restreint au propriétaire. |
| `~/.aery/state.json` | `aery install` | Ce que l'installation a changé chez chaque outil, pour pouvoir le défaire à l'identique (`aery uninstall`). |
| `~/.aery/launch-hidden.vbs` | `aery service install` (Windows uniquement) | Un petit lanceur sans fenêtre qui démarre le relais au login. Créé et supprimé avec le démarrage auto. |

À propos des permissions : sous Linux et macOS, `config.toml` est restreint au seul propriétaire (`0600`, et le dossier en `0700`) parce qu'il contient le secret. Sous Windows, le fichier hérite des droits du profil utilisateur, déjà restreint à ton compte.

À propos de `state.json` : c'est un dictionnaire `"<outil>.<clé>" → ancienne valeur`, où `null` veut dire « cette clé n'existait pas avant ». C'est ce qui permet à `aery uninstall` de remettre exactement l'état d'avant.

Le lanceur `launch-hidden.vbs` n'existe **que sous Windows**. Sous Linux et macOS, le démarrage auto passe par systemd et launchd, sans fichier dans `~/.aery/`.

---

## 6. Les validations appliquées

Le relais transmet des secrets sensibles (la clé API de tes outils vers l'IA, et le secret d'ingestion vers le cloud). Pour ne jamais les laisser partir en clair, il impose une règle simple sur les adresses : **https obligatoire, sauf vers localhost**.

Une URL est jugée sûre si :

- elle commence par `https://`, **ou**
- elle commence par `http://` **et** vise `localhost` ou `127.0.0.1` (toléré pour le développement et les tests).

Tout le reste est refusé : un `http://` vers un hôte distant, ou un schéma autre que http/https.

> En clair, pour le loopback en `http://`, utilise `localhost` ou `127.0.0.1`. Les formes IPv6 (`::1`, `[::1]`) ne sont **pas** reconnues par cette vérification — une URL qui les emploie est refusée comme un hôte distant.

Cette règle s'applique à deux endroits :

| Réglage | Quand c'est refusé | Ce qui se passe |
|---|---|---|
| `upstream` (l'IA amont) | URL non sûre | Le relais **refuse de démarrer** avec un message d'erreur : sinon la clé API transiterait en clair. |
| `ingest_url` (envoi des mesures) — depuis le fichier ou une variable d'env | URL non sûre | L'envoi est **désactivé** (avertissement dans les logs) ; le relais continue de tourner et de transmettre le trafic. |
| `ingest_url` — au moment de `aery setup` | URL non sûre dans le jeton | `aery setup` **s'arrête** avec une erreur et n'écrit pas la config : un jeton ne peut pas faire envoyer tes mesures vers un hôte arbitraire. |

La même contrainte s'applique à l'URL passée à `aery install --url …` (et à celle déduite par `aery setup`) : seul du loopback (`http://127.0.0.1:…`) ou du `https://` est accepté, sinon la commande est refusée.
