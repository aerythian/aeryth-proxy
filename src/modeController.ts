import type { Config, ProcessingMode } from "./config.js";
import { logger } from "./logger.js";

/**
 * Source de vérité du mode effectif (FR13 — kill switch RGPD).
 *
 * Le mode peut être surchargé à chaud par le backend: le proxy poll `backendModeUrl`.
 * Repasser en `rgpd` coupe TOUTE capture de contenu en < intervalle de poll.
 * Si `backendModeUrl` n'est pas configuré, le mode reste figé à la config initiale.
 *
 * Garde-fou: en cas d'échec du fetch, on RESTE sur le dernier mode connu MAIS on ne
 * "remonte" jamais vers `full` par défaut — `rgpd` est le mode sûr de repli au démarrage.
 */
export class ModeController {
  private current: ProcessingMode;
  private timer: NodeJS.Timeout | null = null;

  constructor(private readonly cfg: Config) {
    this.current = cfg.mode;
  }

  get mode(): ProcessingMode {
    return this.current;
  }

  isContentCaptureEnabled(): boolean {
    return this.current === "full";
  }

  start(): void {
    if (!this.cfg.backendModeUrl) {
      logger.info({ mode: this.current }, "mode figé (pas de backendModeUrl)");
      return;
    }
    const poll = async (): Promise<void> => {
      try {
        const res = await fetch(this.cfg.backendModeUrl!, {
          headers: { authorization: `Bearer ${this.cfg.ingestToken}` },
          signal: AbortSignal.timeout(2000),
        });
        if (!res.ok) return;
        const data = (await res.json()) as { mode?: string };
        if (data.mode === "rgpd" || data.mode === "full") {
          if (data.mode !== this.current) {
            logger.warn({ from: this.current, to: data.mode }, "MODE CHANGÉ (kill switch FR13)");
            this.current = data.mode;
          }
        }
      } catch (err) {
        logger.debug({ err: (err as Error).message }, "mode poll failed, keeping current");
      }
    };
    void poll();
    this.timer = setInterval(() => void poll(), this.cfg.modePollIntervalMs);
  }

  stop(): void {
    if (this.timer) clearInterval(this.timer);
  }
}
