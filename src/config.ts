import { z } from "zod";

/**
 * Mode de traitement du proxy.
 * - rgpd: metadata-only. Le body des prompts/réponses n'est JAMAIS lu ni copié.
 *         Seules les métadonnées d'usage (tokens, modèle, coût, latence) sortent.
 * - full: content-analysis. Le body est capturé et envoyé au backend pour
 *         classification RAG (perso/pro, sensibilité...). Encadré RGPD (DPIA, CSE...).
 *
 * Défaut: rgpd. Le passage en `full` doit être un choix explicite et gaté côté backend.
 * FR13 (PRD): kill switch — repasser en rgpd coupe TOUTE capture de contenu immédiatement.
 */
export const ProcessingMode = z.enum(["rgpd", "full"]);
export type ProcessingMode = z.infer<typeof ProcessingMode>;

const ConfigSchema = z.object({
  /** Port d'écoute du proxy (HTTP CONNECT). */
  port: z.coerce.number().int().positive().default(8080),

  /** Mode initial. Le mode effectif peut être surchargé à chaud via le backend (voir modeController). */
  mode: ProcessingMode.default("rgpd"),

  /** Backend NestJS: endpoint d'ingestion des events metadata. */
  backendEventsUrl: z.string().url().default("http://backend:3000/api/analytics/events"),

  /** Backend NestJS: endpoint d'analyse de contenu (mode full uniquement). */
  backendClassifyUrl: z.string().url().default("http://backend:3000/api/content/classify"),

  /** Backend NestJS: résolution IP source → identifiant de poste. */
  backendDevicesUrl: z.string().url().default("http://backend:3000/api/devices/resolve"),

  /** Backend NestJS: résolution empreinte clé API → employé. */
  backendKeyUrl: z.string().url().default("http://backend:3000/api/devices/resolve-key"),

  /**
   * Endpoint pour récupérer le mode effectif à chaud (kill switch FR13).
   * Le proxy poll cet endpoint; si null, le mode est figé à `mode`.
   */
  backendModeUrl: z.string().url().optional(),

  /** Intervalle de poll du mode effectif (ms). */
  modePollIntervalMs: z.coerce.number().int().positive().default(5000),

  /** Token d'auth pour les appels proxy -> backend. */
  ingestToken: z.string().default("dev-ingest-token"),

  /** Chemins des certificats CA (MITM). */
  caKeyPath: z.string().default("./certs/ca-key.pem"),
  caCertPath: z.string().default("./certs/ca-cert.pem"),

  /** Timeout des appels d'ingestion vers le backend (ms). Fire-and-forget, ne bloque jamais le forward. */
  ingestTimeoutMs: z.coerce.number().int().positive().default(2000),

  /**
   * Plafond (octets) de body copié EN MÉMOIRE pour analyse (prompt requête + réponse parsée).
   * Au-delà, on arrête de bufferiser la copie (le trafic continue de passer intact vers le
   * client). Protège contre un OOM sur gros upload base64/doc. Défaut: 8 Mo.
   */
  maxBufferBytes: z.coerce.number().int().positive().default(8 * 1024 * 1024),

  logLevel: z.string().default("info"),
});

export type Config = z.infer<typeof ConfigSchema>;

export function loadConfig(): Config {
  return ConfigSchema.parse({
    port: process.env.PROXY_PORT,
    mode: process.env.PROXY_MODE,
    backendEventsUrl: process.env.BACKEND_EVENTS_URL,
    backendClassifyUrl: process.env.BACKEND_CLASSIFY_URL,
    backendDevicesUrl: process.env.BACKEND_DEVICES_URL,
    backendKeyUrl: process.env.BACKEND_KEY_URL,
    backendModeUrl: process.env.BACKEND_MODE_URL,
    modePollIntervalMs: process.env.MODE_POLL_INTERVAL_MS,
    ingestToken: process.env.INGEST_TOKEN,
    caKeyPath: process.env.CA_KEY_PATH,
    caCertPath: process.env.CA_CERT_PATH,
    ingestTimeoutMs: process.env.INGEST_TIMEOUT_MS,
    maxBufferBytes: process.env.MAX_BUFFER_BYTES,
    logLevel: process.env.LOG_LEVEL,
  });
}
