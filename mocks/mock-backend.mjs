// Mock backend pour la démo proxy: capte les events/contenus, expose le toggle de mode (FR13).
// Remplacé par le vrai NestJS en prod. Aucune dépendance (node:http natif).
import http from "node:http";

let mode = process.env.INITIAL_MODE ?? "rgpd";
const events = [];
const contents = [];

const server = http.createServer(async (req, res) => {
  const json = (code, obj) => {
    res.writeHead(code, { "content-type": "application/json" });
    res.end(JSON.stringify(obj));
  };
  const body = async () => {
    const chunks = [];
    for await (const c of req) chunks.push(c);
    return chunks.length ? JSON.parse(Buffer.concat(chunks).toString()) : {};
  };

  if (req.method === "POST" && req.url === "/api/v1/events") {
    const e = await body();
    events.push(e);
    console.log(`[event] ${e.toolStatus} ${e.provider ?? e.host} model=${e.model} in=${e.tokensIn} out=${e.tokensOut} ${e.latencyMs}ms`);
    return json(202, { ok: true });
  }
  if (req.method === "POST" && req.url === "/api/v1/classify") {
    const c = await body();
    contents.push(c);
    // En mode full, le prompt complet arrive ici → irait vers Pinecone + Postgres chiffré.
    console.log(`[content] FULL MODE — prompt reçu (${c.requestBody?.length ?? 0} chars) user=${c.userId}`);
    return json(202, { ok: true });
  }
  if (req.method === "GET" && req.url === "/api/v1/mode") {
    return json(200, { mode });
  }
  if (req.method === "POST" && req.url === "/api/v1/mode") {
    const b = await body();
    if (b.mode === "rgpd" || b.mode === "full") {
      mode = b.mode;
      console.log(`[MODE] kill switch → ${mode}`);
    }
    return json(200, { mode });
  }
  if (req.method === "GET" && req.url === "/api/v1/stats") {
    return json(200, { mode, eventCount: events.length, contentCount: contents.length, events: events.slice(-20) });
  }
  res.writeHead(404);
  res.end();
});

server.listen(3000, () => console.log("mock-backend on :3000 (mode=" + mode + ")"));
