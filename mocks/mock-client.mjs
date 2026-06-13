// Client de démo: envoie périodiquement des appels LLM À TRAVERS le proxy.
// Prouve l'interception bout-en-bout. Alterne JSON / SSE.
import https from "node:https";

const PROXY_HOST = process.env.PROXY_HOST ?? "proxy";
const PROXY_PORT = Number(process.env.PROXY_PORT ?? 8080);

// On fait confiance à la CA du proxy (montée via NODE_EXTRA_CA_CERTS) + au mock-llm.
// En démo on désactive la vérif stricte pour simplifier (NODE_TLS_REJECT_UNAUTHORIZED=0 en env).

function callViaProxy(stream) {
  // Établir un CONNECT vers le proxy, puis parler HTTPS à api.anthropic.com au travers.
  const connectReq = https.request({
    host: PROXY_HOST,
    port: PROXY_PORT,
    method: "CONNECT",
    path: "api.anthropic.com:443",
    // le CONNECT lui-même est en clair vers le proxy
  });
  // Note: pour un vrai CONNECT il faut l'agent proxy; ici on simplifie via fetch + dispatcher.
  connectReq.end();
}

// Simplification démo: utiliser fetch avec un proxy agent natif (undici).
import { ProxyAgent, request } from "undici";

const dispatcher = new ProxyAgent(`http://${PROXY_HOST}:${PROXY_PORT}`);

async function tick() {
  const stream = Math.random() > 0.5;
  const url = `https://api.anthropic.com/v1/messages${stream ? "?stream=1" : ""}`;
  try {
    const { statusCode, body } = await request(url, {
      method: "POST",
      dispatcher,
      headers: { "content-type": "application/json", "x-user-id": "alice", "x-app-source": "demo-app" },
      body: JSON.stringify({ model: "claude-sonnet-4-6", messages: [{ role: "user", content: "Résume ce ticket de support." }] }),
    });
    let text = "";
    for await (const c of body) text += c;
    console.log(`[client] ${stream ? "SSE" : "JSON"} status=${statusCode} bytes=${text.length}`);
  } catch (e) {
    console.log(`[client] error: ${e.message}`);
  }
}

console.log(`mock-client → proxy ${PROXY_HOST}:${PROXY_PORT}`);
setInterval(tick, 4000);
