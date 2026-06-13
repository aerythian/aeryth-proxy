/**
 * Catalogue des destinations IA. DYNAMIQUE: alimenté par le backend (GET /catalog) via
 * CatalogController, avec fallback sur DEFAULT_CATALOG (ci-dessous) si le backend est KO.
 *
 * - kind `api`    : endpoint API LLM → MITM, parsing usage. `approved` = sanctionné.
 * - kind `shadow` : outil IA grand public (claude.ai…) → détecté par host, tunnelé.
 */

export interface CatalogProvider {
  providerId: string;
  displayName: string;
  kind: "api" | "shadow";
  hosts: string[];
  approved: boolean;
}

export interface CatalogModel {
  name: string;
  providerId: string | null;
  approved: boolean;
}

export interface CatalogData {
  providers: CatalogProvider[];
  models: CatalogModel[];
}

export type Match =
  | { kind: "api"; providerId: string; hosts: string[] }
  | { kind: "shadow"; providerId: string; displayName: string }
  | { kind: "passthrough" };

/** Fallback hardcodé — identique au seed backend (CatalogService.DEFAULT_PROVIDERS). */
export const DEFAULT_CATALOG: CatalogData = {
  providers: [
    { providerId: "anthropic", displayName: "Anthropic", kind: "api", hosts: ["api.anthropic.com"], approved: true },
    { providerId: "openai", displayName: "OpenAI", kind: "api", hosts: ["api.openai.com"], approved: true },
    { providerId: "google", displayName: "Google", kind: "api", hosts: ["generativelanguage.googleapis.com"], approved: true },
    { providerId: "azure", displayName: "Azure OpenAI", kind: "api", hosts: ["openai.azure.com"], approved: true },
    { providerId: "openrouter", displayName: "OpenRouter", kind: "api", hosts: ["openrouter.ai"], approved: true },
    { providerId: "claude-web", displayName: "Claude (web)", kind: "shadow", hosts: ["claude.ai"], approved: false },
    { providerId: "chatgpt-web", displayName: "ChatGPT (web)", kind: "shadow", hosts: ["chatgpt.com", "chat.openai.com"], approved: false },
    { providerId: "gemini-web", displayName: "Gemini (web)", kind: "shadow", hosts: ["gemini.google.com"], approved: false },
    { providerId: "perplexity", displayName: "Perplexity", kind: "shadow", hosts: ["perplexity.ai", "www.perplexity.ai"], approved: false },
    { providerId: "copilot", displayName: "Microsoft Copilot", kind: "shadow", hosts: ["copilot.microsoft.com"], approved: false },
    { providerId: "mistral-web", displayName: "Mistral (web)", kind: "shadow", hosts: ["chat.mistral.ai"], approved: false },
  ],
  models: [],
};

function hostMatches(host: string, patterns: string[]): boolean {
  const h = host.toLowerCase();
  return patterns.some((p) => h === p || h.endsWith("." + p) || h.endsWith(p));
}

/** Classe un hostname egress contre un catalogue donné (api d'abord, puis shadow). */
export function matchInCatalog(catalog: CatalogData, host: string): Match {
  for (const p of catalog.providers) {
    if (p.kind === "api" && hostMatches(host, p.hosts)) {
      return { kind: "api", providerId: p.providerId, hosts: p.hosts };
    }
  }
  for (const p of catalog.providers) {
    if (p.kind === "shadow" && hostMatches(host, p.hosts)) {
      return { kind: "shadow", providerId: p.providerId, displayName: p.displayName };
    }
  }
  return { kind: "passthrough" };
}
