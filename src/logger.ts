import pino from "pino";
import { loadConfig } from "./config.js";

/**
 * Logger structuré. Règle dure (PRD §13): JAMAIS de body de prompt/réponse,
 * JAMAIS de clé API provider dans les logs. On ne logge que des métadonnées techniques.
 */
export const logger = pino({
  level: process.env.LOG_LEVEL ?? loadConfig().logLevel,
  redact: {
    paths: ["req.headers.authorization", "req.headers['x-api-key']", "headers.authorization"],
    censor: "[REDACTED]",
  },
});
