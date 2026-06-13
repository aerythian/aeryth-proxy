import http from "node:http";
import https from "node:https";
import net from "node:net";
import tls from "node:tls";
import { randomUUID } from "node:crypto";
import type { Config } from "./config.js";
import { logger } from "./logger.js";
import { type Ca, certForHost } from "./tls/ca.js";
import { matchHost, type Match } from "./providers/catalog.js";
import { parseUsageFromJson, SseUsageAccumulator, type UsageMetadata } from "./providers/usageParser.js";
import { extractWebPrompt } from "./providers/webPromptExtractor.js";
import { IngestClient, type UsageEvent } from "./ingest.js";
import { ModeController } from "./modeController.js";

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

  private recordShadow(host: string): void {
    const event: UsageEvent = {
      userId: null,
      appSource: null,
      provider: null,
      toolStatus: "shadow",
      model: null,
      tokensIn: null,
      tokensOut: null,
      latencyMs: 0,
      host,
      ts: new Date().toISOString(),
    };
    this.ingest.sendEvent(event);
    logger.info({ host }, "shadow AI tool detected");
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
        SNICallback: (_servername, cb) => {
          const ctx = tls.createSecureContext({ key, cert });
          cb(null, ctx);
        },
      },
      (creq, cres) => this.handleInterceptedRequest(creq, cres, host, port, match),
    );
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

    const userId = (creq.headers["x-user-id"] as string | undefined) ?? null;
    const appSource = (creq.headers["x-app-source"] as string | undefined) ?? null;

    // Shadow: ne s'intéresse au contenu que sur l'endpoint de conversation connu.
    const reqPath = creq.url ?? "";
    const isConversation =
      match.kind === "shadow" && match.provider.conversationPath?.test(reqPath) === true;

    // Capture du body requête:
    //  - API en mode full → pour /classify
    //  - Shadow sur endpoint conversation en mode full → pour extraire le prompt web
    const wantBody = captureContent && (isApi || isConversation);
    const reqChunks: Buffer[] = [];
    if (wantBody) {
      creq.on("data", (c: Buffer) => reqChunks.push(c));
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
            this.recordShadowOnce(host);
            if (isConversation && wantBody && reqChunks.length > 0) {
              const prompt = extractWebPrompt(host, Buffer.concat(reqChunks).toString("utf8"));
              if (prompt) {
                this.ingest.sendContent({ eventRef, userId, provider: null, model: host, requestBody: prompt });
                logger.info({ host }, "web prompt capté (full)");
              }
            }
          });
          upstreamRes.on("error", () => cres.destroy());
          return;
        }

        // API: parsing usage (JSON ou SSE) comme avant.
        const contentType = String(upstreamRes.headers["content-type"] ?? "");
        const isSse = contentType.includes("text/event-stream");
        const done = (usage: UsageMetadata): void =>
          this.finish(usage, { eventRef, provider: provider!, userId, appSource, host, start, status, captureContent, reqChunks, creq });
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

  /** Émet l'event shadow une seule fois par host et par fenêtre (évite le spam d'assets). */
  private readonly shadowSeen = new Map<string, number>();
  private recordShadowOnce(host: string): void {
    const now = Date.now();
    const last = this.shadowSeen.get(host) ?? 0;
    if (now - last < 10_000) return; // throttle 10s
    this.shadowSeen.set(host, now);
    this.recordShadow(host);
  }

  /** Tee d'une réponse JSON: forward au client immédiatement + copie pour parsing. */
  private teeJson(
    upstreamRes: http.IncomingMessage,
    cres: http.ServerResponse,
    provider: import("./providers/catalog.js").ProviderId,
    done: (usage: UsageMetadata) => void,
  ): void {
    const chunks: Buffer[] = [];
    upstreamRes.on("data", (c: Buffer) => {
      cres.write(c); // client d'abord, latence minimale
      chunks.push(c);
    });
    upstreamRes.on("end", () => {
      cres.end();
      let usage: UsageMetadata = { model: null, tokensIn: null, tokensOut: null };
      try {
        usage = parseUsageFromJson(provider, JSON.parse(Buffer.concat(chunks).toString("utf8")));
      } catch {
        /* corps non-JSON ou erreur → usage vide, on logge quand même l'event */
      }
      done(usage);
    });
    upstreamRes.on("error", () => cres.destroy());
  }

  /** Tee d'un flux SSE: forward chaque chunk immédiatement + accumulation de l'usage. */
  private teeSse(
    upstreamRes: http.IncomingMessage,
    cres: http.ServerResponse,
    provider: import("./providers/catalog.js").ProviderId,
    done: (usage: UsageMetadata) => void,
  ): void {
    const acc = new SseUsageAccumulator(provider);
    upstreamRes.on("data", (c: Buffer) => {
      cres.write(c); // forward sans délai — le flux client n'est jamais retardé
      acc.push(c.toString("utf8"));
    });
    upstreamRes.on("end", () => {
      cres.end();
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
      reqChunks: Buffer[];
      creq: http.IncomingMessage;
    },
  ): void {
    const event: UsageEvent = {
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

    // Mode full: on envoie le prompt complet au backend (→ Pinecone embedding + Postgres chiffré).
    // En mode rgpd, reqChunks est vide (jamais bufferisé) → rien ne part.
    if (ctx.captureContent && ctx.reqChunks.length > 0) {
      this.ingest.sendContent({
        eventRef: ctx.eventRef,
        userId: ctx.userId,
        provider: ctx.provider,
        model: usage.model,
        requestBody: Buffer.concat(ctx.reqChunks).toString("utf8"),
      });
    }
  }
}
