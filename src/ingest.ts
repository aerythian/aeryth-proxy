import type { Config } from "./config.js";
import type { ProviderId } from "./providers/catalog.js";
import { logger } from "./logger.js";

/** Event metadata envoyé au backend (toujours, dans les deux modes). */
export interface UsageEvent {
  userId: string | null;
  appSource: string | null;
  provider: ProviderId | null;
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
  provider: ProviderId | null;
  model: string | null;
  requestBody: string; // prompt complet
}

/**
 * Fire-and-forget: ne bloque JAMAIS le forward du trafic LLM (fail-open, PRD §FR1/NFR).
 * Si le backend est down ou lent, on drop et on logge — le client a déjà sa réponse.
 */
export class IngestClient {
  constructor(private readonly cfg: Config) {}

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
