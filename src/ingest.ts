import type { Config } from "./config.js";
import type { ProviderId } from "./providers/catalog.js";
import { logger } from "./logger.js";

/** Event metadata envoyé au backend (toujours, dans les deux modes). */
export interface UsageEvent {
  /** Stable proxy correlation reference; enables backend and connector idempotency. */
  eventRef: string;
  userId: string | null;
  appSource: string | null;
  provider: ProviderId | string | null;
  toolStatus: "approved" | "shadow" | "unknown";
  model: string | null;
  tokensIn: number | null;
  tokensOut: number | null;
  latencyMs: number;
  host: string;
  ts: string;
}

/**
 * Payload de contenu (mode `full` UNIQUEMENT). Le prompt complet part vers le backend,
 * qui décide de l'embedder (Pinecone) et de stocker le brut chiffré (Postgres).
 * En mode `rgpd`, cette fonction n'est jamais appelée.
 */
export interface ContentPayload {
  eventRef: string; // corrélation avec l'event metadata
  userId: string | null;
  // ProviderId pour une API connue, ou label shadow (ex: "ChatGPT (web)").
  provider: ProviderId | string | null;
  model: string | null;
  requestBody: string; // prompt complet
}

/**
 * Fire-and-forget: ne bloque JAMAIS le forward du trafic LLM (fail-open, PRD §FR1/NFR).
 * Si le backend est down ou lent, on drop et on logge — le client a déjà sa réponse.
 */
export class IngestClient {
  constructor(private readonly cfg: Config) {}

  // Cache IP → userId (évite un appel backend par requête). TTL court (5s) : un
  // re-bind (proxy-env.sh avec une autre clé / nouvel utilisateur en onboarding)
  // doit prendre effet quasi immédiatement, sinon le trafic reste attribué à
  // l'ancien membre pendant toute la fenêtre de cache → misattribution.
  private static readonly DEVICE_TTL_MS = 5_000;
  private readonly deviceCache = new Map<string, { userId: string; at: number }>();

  /**
   * Résout une IP source → identifiant de poste via le backend (table devices).
   * Cache court (DEVICE_TTL_MS). Fallback: l'IP elle-même si le backend ne répond pas.
   */
  async resolveUserId(ip: string | null): Promise<string | null> {
    if (!ip) return null;
    const cached = this.deviceCache.get(ip);
    if (cached && Date.now() - cached.at < IngestClient.DEVICE_TTL_MS) return cached.userId;
    try {
      const url = `${this.cfg.backendDevicesUrl}?ip=${encodeURIComponent(ip)}`;
      const res = await fetch(url, {
        headers: { authorization: `Bearer ${this.cfg.ingestToken}` },
        signal: AbortSignal.timeout(this.cfg.ingestTimeoutMs),
      });
      if (res.ok) {
        const data = (await res.json()) as { userId?: string };
        const userId = data.userId ?? ip;
        this.deviceCache.set(ip, { userId, at: Date.now() });
        return userId;
      }
    } catch {
      /* fail-open: fallback IP */
    }
    return ip;
  }

  // Cache hash → userId.
  private readonly keyCache = new Map<string, { userId: string | null; at: number }>();

  /** Résout une empreinte SHA-256 de clé API → employé. null si inconnue. Cache 60s. */
  async resolveKeyUserId(keySha256: string): Promise<string | null> {
    const cached = this.keyCache.get(keySha256);
    if (cached && Date.now() - cached.at < 60_000) return cached.userId;
    try {
      const url = `${this.cfg.backendKeyUrl}?hash=${keySha256}`;
      const res = await fetch(url, {
        headers: { authorization: `Bearer ${this.cfg.ingestToken}` },
        signal: AbortSignal.timeout(this.cfg.ingestTimeoutMs),
      });
      if (res.ok) {
        const data = (await res.json()) as { userId?: string | null };
        const userId = data.userId ?? null;
        this.keyCache.set(keySha256, { userId, at: Date.now() });
        return userId;
      }
    } catch {
      /* fail-open */
    }
    return null;
  }

  sendEvent(event: UsageEvent): void {
    void this.post(this.cfg.backendEventsUrl, event, "event");
  }

  sendContent(payload: ContentPayload): void {
    void this.post(this.cfg.backendClassifyUrl, payload, "content");
  }

  private async post(url: string, body: unknown, kind: string): Promise<void> {
    try {
      const res = await fetch(url, {
        method: "POST",
        headers: {
          "content-type": "application/json",
          authorization: `Bearer ${this.cfg.ingestToken}`,
        },
        body: JSON.stringify(body),
        signal: AbortSignal.timeout(this.cfg.ingestTimeoutMs),
      });
      if (!res.ok) {
        logger.warn({ kind, status: res.status }, "ingest non-ok, dropping");
      }
    } catch (err) {
      // Fail-open: on n'interrompt rien. On perd l'event, jamais le trafic.
      logger.warn({ kind, err: (err as Error).message }, "ingest failed, dropping");
    }
  }
}
