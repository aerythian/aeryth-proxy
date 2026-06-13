/** Métadonnées d'usage extraites d'une réponse LLM (jamais le contenu). */
export interface UsageMetadata {
  model: string | null;
  tokensIn: number | null;
  tokensOut: number | null;
}

const EMPTY: UsageMetadata = { model: null, tokensIn: null, tokensOut: null };

function num(v: unknown): number | null {
  return typeof v === "number" && Number.isFinite(v) ? v : null;
}
function str(v: unknown): string | null {
  return typeof v === "string" && v.length > 0 ? v : null;
}

/**
 * Parse l'usage depuis une réponse JSON NON streamée.
 * Les schémas diffèrent par provider — d'où le switch.
 */
export function parseUsageFromJson(provider: string, body: unknown): UsageMetadata {
  if (body === null || typeof body !== "object") return EMPTY;
  const b = body as Record<string, unknown>;

  switch (provider) {
    case "anthropic": {
      const u = (b.usage ?? {}) as Record<string, unknown>;
      return { model: str(b.model), tokensIn: num(u.input_tokens), tokensOut: num(u.output_tokens) };
    }
    case "openai":
    case "azure":
    case "openrouter": {
      const u = (b.usage ?? {}) as Record<string, unknown>;
      return { model: str(b.model), tokensIn: num(u.prompt_tokens), tokensOut: num(u.completion_tokens) };
    }
    case "google": {
      const u = (b.usageMetadata ?? {}) as Record<string, unknown>;
      return {
        model: str(b.modelVersion) ?? str(b.model),
        tokensIn: num(u.promptTokenCount),
        tokensOut: num(u.candidatesTokenCount),
      };
    }
    default:
      return EMPTY; // provider inconnu (ajouté dynamiquement, format non géré) → pas de parsing
  }
}

/**
 * Parse l'usage depuis un flux SSE (streaming). On accumule les lignes `data:` et on
 * cherche le bloc usage final. Renvoie le meilleur état connu à tout instant.
 *
 * Anthropic: `message_start` (input_tokens) + `message_delta` (output_tokens cumulés).
 * OpenAI: dernier chunk avec `usage` (si stream_options.include_usage=true).
 * Google: chaque chunk peut porter `usageMetadata`; on garde le dernier.
 */
export class SseUsageAccumulator {
  private model: string | null = null;
  private tokensIn: number | null = null;
  private tokensOut: number | null = null;
  private buffer = "";

  constructor(private readonly provider: string) {}

  /** Alimente avec un morceau brut du flux SSE. Ne stocke pas le contenu, extrait l'usage. */
  push(chunk: string): void {
    this.buffer += chunk;
    const parts = this.buffer.split("\n");
    this.buffer = parts.pop() ?? ""; // ligne incomplète conservée
    for (const line of parts) {
      const trimmed = line.trim();
      if (!trimmed.startsWith("data:")) continue;
      const payload = trimmed.slice(5).trim();
      if (payload === "" || payload === "[DONE]") continue;
      let json: unknown;
      try {
        json = JSON.parse(payload);
      } catch {
        continue; // chunk non-JSON, on ignore
      }
      this.consume(json);
    }
  }

  private consume(json: unknown): void {
    if (json === null || typeof json !== "object") return;
    const j = json as Record<string, unknown>;

    switch (this.provider) {
      case "anthropic": {
        if (j.type === "message_start") {
          const msg = (j.message ?? {}) as Record<string, unknown>;
          this.model ??= str(msg.model);
          const u = (msg.usage ?? {}) as Record<string, unknown>;
          this.tokensIn = num(u.input_tokens) ?? this.tokensIn;
        }
        if (j.type === "message_delta") {
          const u = (j.usage ?? {}) as Record<string, unknown>;
          this.tokensOut = num(u.output_tokens) ?? this.tokensOut;
        }
        break;
      }
      case "openai":
      case "azure":
      case "openrouter": {
        this.model ??= str(j.model);
        const u = (j.usage ?? null) as Record<string, unknown> | null;
        if (u) {
          this.tokensIn = num(u.prompt_tokens) ?? this.tokensIn;
          this.tokensOut = num(u.completion_tokens) ?? this.tokensOut;
        }
        break;
      }
      case "google": {
        this.model ??= str(j.modelVersion);
        const u = (j.usageMetadata ?? null) as Record<string, unknown> | null;
        if (u) {
          this.tokensIn = num(u.promptTokenCount) ?? this.tokensIn;
          this.tokensOut = num(u.candidatesTokenCount) ?? this.tokensOut;
        }
        break;
      }
    }
  }

  result(): UsageMetadata {
    return { model: this.model, tokensIn: this.tokensIn, tokensOut: this.tokensOut };
  }
}
