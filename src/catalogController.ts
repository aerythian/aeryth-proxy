import type { Config } from "./config.js";
import { logger } from "./logger.js";
import { DEFAULT_CATALOG, matchInCatalog, type CatalogData, type Match } from "./providers/catalog.js";

/**
 * Source de vérité du catalogue providers/modèles (dynamique). Mirroir de ModeController:
 * le proxy poll `backendCatalogUrl`, met en cache, et applique les changements à chaud
 * (ajout/retrait/coche/décoche de providers et modèles côté backend).
 *
 * Garde-fou: en cas d'échec du fetch, on GARDE le dernier catalogue connu (au démarrage,
 * le hardcode DEFAULT_CATALOG) — jamais d'interruption du trafic.
 */
export class CatalogController {
  private catalog: CatalogData = DEFAULT_CATALOG;
  private timer: NodeJS.Timeout | null = null;

  constructor(private readonly cfg: Config) {}

  /** Classe un host (api/shadow/passthrough) selon le catalogue courant. */
  match(host: string): Match {
    return matchInCatalog(this.catalog, host);
  }

  /**
   * approved | unapproved pour un flux API. Provider non listé / non approuvé → unapproved.
   * Modèle explicitement décoché (approved=false) → unapproved. Sinon approved.
   */
  classify(providerId: string, model: string | null): "approved" | "unapproved" {
    const p = this.catalog.providers.find((x) => x.providerId === providerId);
    if (!p || p.kind !== "api" || !p.approved) return "unapproved";
    if (model) {
      const m = this.catalog.models.find(
        (x) => x.name === model && (x.providerId === providerId || x.providerId == null),
      );
      if (m && !m.approved) return "unapproved";
    }
    return "approved";
  }

  start(): void {
    if (!this.cfg.backendCatalogUrl) {
      logger.info("catalogue figé (pas de backendCatalogUrl, fallback hardcodé)");
      return;
    }
    const poll = async (): Promise<void> => {
      try {
        const res = await fetch(this.cfg.backendCatalogUrl!, {
          headers: { authorization: `Bearer ${this.cfg.ingestToken}` },
          signal: AbortSignal.timeout(2000),
        });
        if (!res.ok) return;
        const data = (await res.json()) as Partial<CatalogData>;
        if (Array.isArray(data.providers)) {
          this.catalog = { providers: data.providers, models: data.models ?? [] };
        }
      } catch (err) {
        logger.debug({ err: (err as Error).message }, "catalog poll failed, keeping current");
      }
    };
    void poll();
    this.timer = setInterval(() => void poll(), this.cfg.catalogPollIntervalMs);
  }

  stop(): void {
    if (this.timer) clearInterval(this.timer);
  }
}
