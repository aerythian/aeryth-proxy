# AI-Gov Proxy

Forward MITM proxy (TypeScript) qui intercepte le trafic egress LLM, extrait les
métadonnées d'usage (tokens, modèle, coût, latence) et les envoie au backend.
Cœur du pilier Analytics + Shadow AI du [PRD](../PRD.md).

## Deux modes (PRD §5, FR13)

| Mode | Contenu du prompt | Ce qui sort | Défaut |
|------|-------------------|-------------|--------|
| **rgpd** | jamais lu ni bufferisé | metadata uniquement | ✅ |
| **full** | capturé en mémoire | metadata + prompt complet → backend (Pinecone + Postgres) | opt-in |

**Kill switch (FR13):** le mode effectif est poll depuis le backend (`BACKEND_MODE_URL`).
Repasser en `rgpd` coupe TOUTE capture de contenu en < intervalle de poll. Au démarrage,
le repli sûr est toujours `rgpd`.

## Architecture

```
client --CONNECT--> proxy --TLS MITM--> provider LLM
                      |  (host LLM connu → déchiffre, parse usage)
                      |  (host shadow   → tunnel + event shadow, PAS de déchiffrement contenu)
                      |  (autre         → tunnel TCP transparent)
                      └--> backend: POST /events (toujours) + POST /classify (mode full)
```

Invariant **fail-open**: une erreur côté proxy/backend ne bloque JAMAIS le trafic LLM.
L'ingestion est fire-and-forget; si le backend est down, l'event est droppé, pas la requête.

- `src/providers/catalog.ts` — classement host (api / shadow / passthrough)
- `src/providers/usageParser.ts` — parsing usage JSON + SSE par provider (Anthropic/OpenAI/Google/Azure)
- `src/tls/ca.ts` — CA + cert-per-host (node-forge)
- `src/proxy.ts` — CONNECT handler, MITM, tee JSON/SSE
- `src/modeController.ts` — kill switch (poll du mode effectif)
- `src/ingest.ts` — envoi fire-and-forget vers le backend

## Démo (docker-compose)

Depuis la racine du repo:

```bash
docker compose up --build -d
docker compose logs backend -f   # voir les events captés
```

Stack de démo: `mock-client` → `proxy` → `mock-llm` (aliasé `api.anthropic.com`),
events vers `mock-backend`. Aucune vraie clé API requise.

Tester le kill switch:

```bash
# passer en full → le prompt complet remonte
curl -X POST localhost:3000/api/v1/mode -H 'content-type: application/json' -d '{"mode":"full"}'
# revenir en rgpd → capture contenu coupée
curl -X POST localhost:3000/api/v1/mode -H 'content-type: application/json' -d '{"mode":"rgpd"}'
curl localhost:3000/api/v1/stats   # contentCount cesse d'augmenter
```

## Dev local

```bash
npm install
npm run gen-ca       # génère ./certs (CA de confiance à installer sur les clients)
npm run dev
```

## Identification utilisateur

Le proxy lit `X-User-Id` / `X-App-Source` sur la requête (injectés par l'auth réseau amont).
Fallback IP/host documenté dans le PRD (§FR3).

## Prod vs démo

- Retirer `NODE_TLS_REJECT_UNAUTHORIZED=0` (présent uniquement parce que le mock-llm est auto-signé).
- Remplacer `mock-backend` par le vrai NestJS; retirer `mock-llm`/`mock-client`.
- Distribuer la CA (`/ca-cert.pem` servi sur le port admin) aux clients comme CA de confiance.
