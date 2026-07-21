import http from "node:http";
import https from "node:https";
import net from "node:net";
import tls from "node:tls";
import { randomUUID, createHash } from "node:crypto";
import { gunzipSync, brotliDecompressSync, inflateSync } from "node:zlib";
import type { Config } from "./config.js";
import { logger } from "./logger.js";
import { type Ca, certForHost } from "./tls/ca.js";
import { matchHost, type Match } from "./providers/catalog.js";
import { parseUsageFromJson, SseUsageAccumulator, type UsageMetadata } from "./providers/usageParser.js";
import { extractWebPrompt, extractGeminiPrompt } from "./providers/webPromptExtractor.js";
import { IngestClient, type UsageEvent } from "./ingest.js";
import { ModeController } from "./modeController.js";

/**
 * Accumulateur borné: copie des chunks pour analyse, mais arrête de bufferiser
 * au-delà de `max` octets (anti-OOM). `truncated` indique qu'on a dépassé le plafond
 * → la copie est incomplète et ne doit pas être utilisée (prompt/usage non fiables).
 * Le trafic réel n'est JAMAIS affecté: seule la copie en mémoire est plafonnée.
 */
class BoundedBuffer {
  private readonly chunks: Buffer[] = [];
  private size = 0;
  truncated = false;
  constructor(private readonly max: number) {}
  push(c: Buffer): void {
    if (this.truncated) return;
    if (this.size + c.length > this.max) {
      this.truncated = true;
      this.chunks.length = 0; // libère la mémoire déjà accumulée
      this.size = 0;
      return;
    }
    this.chunks.push(c);
    this.size += c.length;
  }
  concat(): Buffer {
    return Buffer.concat(this.chunks);
  }
  get length(): number {
    return this.chunks.length;
  }
}

/** Extrait la clé API d'une requête (Authorization: Bearer, ou x-api-key). null sinon. */
function extractApiKey(headers: http.IncomingHttpHeaders): string | null {
  const auth = headers["authorization"];
  if (typeof auth === "string" && auth.toLowerCase().startsWith("bearer ")) {
    return auth.slice(7).trim() || null;
  }
  const xkey = headers["x-api-key"];
  if (typeof xkey === "string" && xkey.trim()) return xkey.trim();
  return null;
}

/**
 * Forward proxy MITM.
 *
 * Flux:
 *  1. Client envoie CONNECT host:443 → on répond 200, on prend la main sur le socket TLS.
 *  2. On termine le TLS côté client avec un cert signé par notre CA (cert-per-host).
 *  3. On classe le host (api LLM / shadow / passthrough).
 *  4. On forward la requête au vrai provider, on tee la réponse pour extraire l'usage.
 *  5. On POST l'event metadata (toujours) + le contenu (mode `full` seulement).
 *
 * Invariant absolu (fail-open): le trafic LLM n'est JAMAIS bloqué par une erreur de notre côté.
 */
export class MitmProxy {
  private readonly server: http.Server;
  private readonly ingest: IngestClient;

  constructor(
    private readonly cfg: Config,
    private readonly ca: Ca,
    private readonly modeCtrl: ModeController,
  ) {
    this.ingest = new IngestClient(cfg);
    this.server = http.createServer((req, res) => this.handlePlainHttp(req, res));
    this.server.on("connect", (req, socket, head) => this.handleConnect(req, socket as net.Socket, head));
  }

  listen(): void {
    this.server.listen(this.cfg.port, () => {
      logger.info({ port: this.cfg.port, mode: this.modeCtrl.mode }, "proxy listening");
    });
  }

  close(): void {
    this.server.close();
  }

  /** HTTP en clair (rare pour LLM, mais on passe-through proprement). */
  private handlePlainHttp(req: http.IncomingMessage, res: http.ServerResponse): void {
    const url = new URL(req.url ?? "", `http://${req.headers.host}`);
    const proxyReq = http.request(
      { hostname: url.hostname, port: url.port || 80, path: url.pathname + url.search, method: req.method, headers: req.headers },
      (proxyRes) => {
        res.writeHead(proxyRes.statusCode ?? 502, proxyRes.headers);
        proxyRes.pipe(res);
      },
    );
    proxyReq.on("error", () => res.destroy());
    req.pipe(proxyReq);
  }

  /** CONNECT (HTTPS): MITM si host IA connu, sinon tunnel TCP brut (passthrough). */
  private handleConnect(req: http.IncomingMessage, clientSocket: net.Socket, head: Buffer): void {
    const [host, portStr] = (req.url ?? "").split(":");
    const port = Number(portStr) || 443;
    if (!host) {
      clientSocket.destroy();
      return;
    }

    const match = matchHost(host);

    // Passthrough: on ne touche pas au trafic non-IA → tunnel TCP transparent.
    if (match.kind === "passthrough") {
      this.tunnel(clientSocket, head, host, port);
      return;
    }

    // Shadow AI (chatgpt.com, claude.ai...): MITM aussi. On émet toujours l'event shadow
    // (usage). Le CONTENU n'est capté QUE si le mode est `full` ET que l'endpoint matche
    // une conversation connue. Sinon: rien d'autre que l'usage (proportionnalité RGPD).
    if (match.kind === "shadow") {
      this.mitm(clientSocket, head, host, port, match);
      return;
    }

    // API LLM connue → MITM pour extraire l'usage.
    this.mitm(clientSocket, head, host, port, match);
  }

  private recordShadow(host: string, label: string | null = null, userId: string | null = null): void {
    const event: UsageEvent = {
      eventRef: randomUUID(),
      userId,
      appSource: "web",
      provider: label,
      toolStatus: "shadow",
      // Web = pas de modèle exposé. On affiche le label outil (ex: "ChatGPT (web)")
      // comme "modèle" pour que l'usage soit comptabilisé côté dashboard plutôt que
      // "NO MODEL DATA". Fallback sur le host si pas de label.
      model: label ?? host,
      tokensIn: null,
      tokensOut: null,
      latencyMs: 0,
      host,
      ts: new Date().toISOString(),
    };
    this.ingest.sendEvent(event);
    logger.info({ host, userId, label }, "shadow AI tool detected");
  }

  /**
   * Tunnelise une requête Upgrade (WebSocket) interceptée vers l'upstream en TLS.
   * On reconstruit la requête HTTP brute (ligne + headers) et on pipe les deux sens.
   * Aucune inspection du flux WS (pas de capture de contenu sur les WebSockets).
   */
  private tunnelUpgrade(
    ureq: http.IncomingMessage,
    clientSock: net.Socket,
    head: Buffer,
    host: string,
    port: number,
  ): void {
    const upstream = tls.connect({ host, port, servername: host }, () => {
      const lines = [`${ureq.method} ${ureq.url} HTTP/1.1`];
      const h = ureq.rawHeaders;
      for (let i = 0; i < h.length; i += 2) lines.push(`${h[i]}: ${h[i + 1]}`);
      upstream.write(lines.join("\r\n") + "\r\n\r\n");
      if (head.length) upstream.write(head);
      upstream.pipe(clientSock);
      clientSock.pipe(upstream);
    });
    upstream.on("error", (err) => {
      logger.debug({ err: err.message, host }, "ws upstream error");
      clientSock.destroy();
    });
    clientSock.on("error", () => upstream.destroy());
  }

  /** Tunnel TCP transparent (aucune inspection). */
  private tunnel(clientSocket: net.Socket, head: Buffer, host: string, port: number): void {
    const upstream = net.connect(port, host, () => {
      clientSocket.write("HTTP/1.1 200 Connection Established\r\n\r\n");
      if (head.length) upstream.write(head);
      upstream.pipe(clientSocket);
      clientSocket.pipe(upstream);
    });
    upstream.on("error", () => clientSocket.destroy());
    clientSocket.on("error", () => upstream.destroy());
  }

  /**
   * Intercepte le TLS client, déchiffre, forward au provider, extrait l'usage.
   *
   * On laisse `https.Server` faire LUI-MÊME le handshake TLS sur le socket TCP brut
   * (key/cert résolus par SNICallback). Pré-wrapper en TLSSocket ici provoquerait un
   * double TLS et casserait le handshake — d'où l'usage de `emit("connection", rawSocket)`.
   */
  private mitm(clientSocket: net.Socket, head: Buffer, host: string, port: number, match: Exclude<Match, { kind: "passthrough" }>): void {
    clientSocket.write("HTTP/1.1 200 Connection Established\r\n\r\n");
    if (head.length) clientSocket.unshift(head);

    const httpsServer = this.getOrCreateTlsServer(host, port, match);
    clientSocket.on("error", (err) => logger.debug({ err: err.message, host }, "client socket error"));
    httpsServer.emit("connection", clientSocket);
  }

  private readonly tlsServers = new Map<string, https.Server>();

  /** Un https.Server par host (réutilisé), avec son cert signé par la CA. */
  private getOrCreateTlsServer(host: string, port: number, match: Exclude<Match, { kind: "passthrough" }>): https.Server {
    const existing = this.tlsServers.get(host);
    if (existing) return existing;

    const { key, cert } = certForHost(this.ca, host);
    const server = https.createServer(
      {
        key,
        cert,
        // Force HTTP/1.1: le parser d'usage/SSE suppose h1. En annonçant uniquement
        // http/1.1 via ALPN, un client qui négocierait h2 (navigateurs) retombe en h1.
        ALPNProtocols: ["http/1.1"],
        SNICallback: (_servername, cb) => {
          const ctx = tls.createSecureContext({ key, cert });
          cb(null, ctx);
        },
      },
      (creq, cres) => this.handleInterceptedRequest(creq, cres, host, port, match),
    );
    // WebSocket / Upgrade (ex: ChatGPT realtime). On ne parse pas le flux WS:
    // on rétablit une connexion TLS upstream et on tunnelise les bytes bruts.
    // Sans ce handler, l'Upgrade resterait sans réponse et casserait le client.
    server.on("upgrade", (ureq, usock, uhead) => this.tunnelUpgrade(ureq, usock as net.Socket, uhead, host, port));
    server.on("clientError", (err, sock) => {
      logger.debug({ err: err.message, host }, "tls clientError");
      sock.destroy();
    });
    this.tlsServers.set(host, server);
    return server;
  }

  /**
   * Une requête HTTPS interceptée vers un provider LLM.
   * - Capture le body requête SI mode `full` (sinon on ne le bufferise pas).
   * - Forward au provider, tee la réponse pour parser l'usage (JSON ou SSE).
   */
  private handleInterceptedRequest(
    creq: http.IncomingMessage,
    cres: http.ServerResponse,
    host: string,
    port: number,
    match: Exclude<Match, { kind: "passthrough" }>,
  ): void {
    const start = Date.now();
    const eventRef = randomUUID();
    const captureContent = this.modeCtrl.isContentCaptureEnabled();
    const isApi = match.kind === "api";
    const provider = isApi ? match.provider.id : null;

    const headerUserId = (creq.headers["x-user-id"] as string | undefined) ?? null;
    const appSource = (creq.headers["x-app-source"] as string | undefined) ?? null;

    // Chaîne d'identification (priorité décroissante):
    //  1. header X-User-Id (auth réseau amont)
    //  2. clé API (SHA-256) → employé   (clés par-employé)
    //  3. IP source → poste              (table devices)
    //  4. IP brute                        (fallback traçable)
    const srcIp = (creq.socket.remoteAddress ?? "").replace(/^::ffff:/, "") || null;
    const apiKey = extractApiKey(creq.headers);
    const userIdP: Promise<string | null> = this.resolveIdentity(headerUserId, apiKey, srcIp);

    // Shadow: ne s'intéresse au contenu que sur l'endpoint de conversation connu.
    const reqPath = creq.url ?? "";
    const isConversation =
      match.kind === "shadow" && match.provider.conversationPath?.test(reqPath) === true;

    // Capture du body requête:
    //  - API en mode full → pour /classify
    //  - Shadow sur endpoint conversation en mode full → pour extraire le prompt web
    const wantBody = captureContent && (isApi || isConversation);
    const reqBuf = new BoundedBuffer(this.cfg.maxBufferBytes);
    if (wantBody) {
      creq.on("data", (c: Buffer) => reqBuf.push(c));
    }

    const upstreamReq = https.request(
      {
        host,
        port,
        path: creq.url,
        method: creq.method,
        headers: { ...creq.headers, host },
        servername: host,
      },
      (upstreamRes) => {
        cres.writeHead(upstreamRes.statusCode ?? 502, upstreamRes.headers);
        const status = upstreamRes.statusCode ?? 0;

        // Shadow: on ne parse pas l'usage tokens (pas l'API). On émet l'event shadow
        // une fois (à la 1re requête du host) + contenu si conversation+full. On laisse
        // passer la réponse sans tee de parsing.
        if (match.kind === "shadow") {
          upstreamRes.on("data", (c: Buffer) => cres.write(c));
          upstreamRes.on("end", () => {
            cres.end();
            const label = match.kind === "shadow" ? match.provider.displayName : null;
            // Une requête de conversation (prompt réel, ex: POST /backend-api/conversation)
            // = 1 prompt → on compte CHAQUE prompt (pas de throttle). Les autres requêtes
            // (assets, polling) ne déclenchent que le ping "outil vu", throttlé 10s/host.
            if (isConversation) {
              void userIdP.then((userId) => this.recordShadow(host, label, userId));
            } else {
              void userIdP.then((userId) => this.recordShadowOnce(host, label, userId));
            }
            if (isConversation && wantBody && reqBuf.length > 0 && !reqBuf.truncated) {
              // Le body REQUÊTE peut être compressé (content-encoding) → décompresser.
              const raw = this.decode(reqBuf.concat(), creq.headers["content-encoding"]).toString("utf8");
              // Gemini = payload batchexecute (URL-encodé, pas JSON) → extracteur dédié.
              const isGemini = host.includes("google.com");
              const prompt = isGemini ? extractGeminiPrompt(raw) : extractWebPrompt(host, raw);
              if (prompt) {
                void userIdP.then((userId) => {
                  this.ingest.sendContent({ eventRef, userId, provider: label, model: host, requestBody: prompt });
                });
                logger.info({ host }, "web prompt capté (full)");
              } else {
                // Format inconnu → log debug du body (tronqué) pour ajuster l'extracteur d'un nouvel outil.
                logger.debug({ host, bodyStart: raw.slice(0, 400) }, "conversation non extraite");
              }
            }
          });
          upstreamRes.on("error", () => cres.destroy());
          return;
        }

        // API: on ne compte QUE les endpoints de génération (completionPath).
        // Les autres endpoints du même host (count_tokens, /v1/mcp, télémétrie…)
        // ne sont pas des prompts → on forward sans émettre d'event (sinon: flood
        // d'events vides sans model/tokens, ex. le 1er event capté en onboarding).
        const completionPath = match.kind === "api" ? match.provider.completionPath : undefined;
        const isCompletion = !completionPath || completionPath.test(reqPath);
        if (!isCompletion) {
          upstreamRes.on("data", (c: Buffer) => cres.write(c));
          upstreamRes.on("end", () => cres.end());
          upstreamRes.on("error", () => cres.destroy());
          return;
        }

        // API: parsing usage (JSON ou SSE) comme avant.
        const contentType = String(upstreamRes.headers["content-type"] ?? "");
        const isSse = contentType.includes("text/event-stream");
        const done = (usage: UsageMetadata): void => {
          void userIdP.then((userId) =>
            this.finish(usage, { eventRef, provider: provider!, userId, appSource, host, start, status, captureContent, reqBuf, creq }),
          );
        };
        if (isSse) this.teeSse(upstreamRes, cres, provider!, done);
        else this.teeJson(upstreamRes, cres, provider!, done);
      },
    );

    upstreamReq.on("error", (err) => {
      logger.warn({ err: err.message, host }, "upstream error");
      if (!cres.headersSent) cres.writeHead(502);
      cres.end();
    });

    creq.pipe(upstreamReq);
  }

  /**
   * Résout l'identité selon la priorité: header → clé API (hash) → IP → IP brute.
   * Tout est fail-open (fallback vers le niveau suivant si une résolution échoue).
   */
  private async resolveIdentity(headerUserId: string | null, apiKey: string | null, srcIp: string | null): Promise<string | null> {
    if (headerUserId) return headerUserId;
    if (apiKey) {
      const hash = createHash("sha256").update(apiKey).digest("hex");
      const byKey = await this.ingest.resolveKeyUserId(hash);
      if (byKey) return byKey;
    }
    return this.ingest.resolveUserId(srcIp);
  }

  /** Émet l'event shadow une seule fois par host et par fenêtre (évite le spam d'assets). */
  private readonly shadowSeen = new Map<string, number>();
  private recordShadowOnce(host: string, label: string | null = null, userId: string | null = null): void {
    const now = Date.now();
    const last = this.shadowSeen.get(host) ?? 0;
    if (now - last < 10_000) return; // throttle 10s
    this.shadowSeen.set(host, now);
    this.recordShadow(host, label, userId);
  }

  /**
   * Décompresse un body selon Content-Encoding. Renvoie le buffer brut si pas
   * d'encodage ou si la décompression échoue (best-effort, jamais throw).
   */
  private decode(buf: Buffer, encoding: string | undefined): Buffer {
    const enc = (encoding ?? "").toLowerCase().trim();
    try {
      if (enc === "gzip") return gunzipSync(buf);
      if (enc === "br") return brotliDecompressSync(buf);
      if (enc === "deflate") return inflateSync(buf);
    } catch {
      /* décompression ratée → on retombe sur le brut */
    }
    return buf;
  }

  /** Tee d'une réponse JSON: forward au client immédiatement + copie pour parsing. */
  private teeJson(
    upstreamRes: http.IncomingMessage,
    cres: http.ServerResponse,
    provider: import("./providers/catalog.js").ProviderId,
    done: (usage: UsageMetadata) => void,
  ): void {
    const buf = new BoundedBuffer(this.cfg.maxBufferBytes);
    const encoding = upstreamRes.headers["content-encoding"] as string | undefined;
    upstreamRes.on("data", (c: Buffer) => {
      cres.write(c); // client d'abord, latence minimale (bytes bruts, encodage intact)
      buf.push(c);
    });
    upstreamRes.on("end", () => {
      cres.end();
      let usage: UsageMetadata = { model: null, tokensIn: null, tokensOut: null };
      if (buf.truncated) {
        done(usage); // réponse trop grosse: pas d'usage parsé, event quand même émis
        return;
      }
      try {
        const body = this.decode(buf.concat(), encoding).toString("utf8");
        usage = parseUsageFromJson(provider, JSON.parse(body));
      } catch {
        /* corps non-JSON ou erreur → usage vide, on logge quand même l'event */
      }
      done(usage);
    });
    upstreamRes.on("error", () => cres.destroy());
  }

  /**
   * Tee d'un flux SSE: forward chaque chunk immédiatement au client (bytes bruts).
   * Si la réponse est compressée (content-encoding), on ne peut pas parser le SSE
   * en streaming → on bufferise la copie, décompresse à la fin, puis parse d'un coup.
   * Sinon, parsing incrémental classique.
   */
  private teeSse(
    upstreamRes: http.IncomingMessage,
    cres: http.ServerResponse,
    provider: import("./providers/catalog.js").ProviderId,
    done: (usage: UsageMetadata) => void,
  ): void {
    const encoding = (upstreamRes.headers["content-encoding"] as string | undefined) ?? "";
    const compressed = ["gzip", "br", "deflate"].includes(encoding.toLowerCase().trim());
    const acc = new SseUsageAccumulator(provider);
    const buf = new BoundedBuffer(this.cfg.maxBufferBytes);
    upstreamRes.on("data", (c: Buffer) => {
      cres.write(c); // forward sans délai — le flux client n'est jamais retardé
      if (compressed) buf.push(c);
      else acc.push(c.toString("utf8"));
    });
    upstreamRes.on("end", () => {
      cres.end();
      if (compressed && !buf.truncated) acc.push(this.decode(buf.concat(), encoding).toString("utf8"));
      done(acc.result());
    });
    upstreamRes.on("error", () => cres.destroy());
  }

  /** Émet l'event metadata + (mode full) le contenu. */
  private finish(
    usage: UsageMetadata,
    ctx: {
      eventRef: string;
      provider: import("./providers/catalog.js").ProviderId;
      userId: string | null;
      appSource: string | null;
      host: string;
      start: number;
      status: number;
      captureContent: boolean;
      reqBuf: BoundedBuffer;
      creq: http.IncomingMessage;
    },
  ): void {
    const event: UsageEvent = {
      eventRef: ctx.eventRef,
      userId: ctx.userId,
      appSource: ctx.appSource,
      provider: ctx.provider,
      toolStatus: "approved",
      model: usage.model,
      tokensIn: usage.tokensIn,
      tokensOut: usage.tokensOut,
      latencyMs: Date.now() - ctx.start,
      host: ctx.host,
      ts: new Date().toISOString(),
    };
    this.ingest.sendEvent(event);

    // Anomalie: réponse 200 mais aucun token parsé → format provider peut-être changé.
    if (ctx.status === 200 && usage.tokensIn === null && usage.tokensOut === null) {
      logger.warn({ provider: ctx.provider, host: ctx.host }, "usage non parsé sur 200 (format changé?)");
    }

    // Mode full: on envoie le prompt complet au backend (→ embedding + Postgres chiffré).
    // En mode rgpd, reqBuf est vide (jamais bufferisé) → rien ne part.
    // Si tronqué (body > maxBufferBytes), on n'envoie pas un prompt partiel/corrompu.
    if (ctx.captureContent && ctx.reqBuf.length > 0 && !ctx.reqBuf.truncated) {
      this.ingest.sendContent({
        eventRef: ctx.eventRef,
        userId: ctx.userId,
        provider: ctx.provider,
        model: usage.model,
        requestBody: this.decode(ctx.reqBuf.concat(), ctx.creq.headers["content-encoding"]).toString("utf8"),
      });
    } else if (ctx.captureContent && ctx.reqBuf.truncated) {
      logger.warn({ host: ctx.host }, "body requête > maxBufferBytes, contenu non capté");
    }
  }
}
