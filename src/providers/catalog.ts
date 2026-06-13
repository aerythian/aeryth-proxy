/**
 * Catalogue des destinations IA connues.
 * - `api`: endpoints API LLM (on parse l'usage: tokens, modèle).
 * - `shadow`: outils IA grand public / SaaS (claude.ai, chatgpt.com...) → Shadow AI detection.
 *
 * Tout flux vers un host non listé mais "IA-like" peut être marqué `unknown` en amont.
 */

export type ProviderKind = "api" | "shadow";
export type ProviderId = "anthropic" | "openai" | "google" | "azure" | "openrouter";

export interface ApiProvider {
  kind: "api";
  id: ProviderId;
  /** Hostnames exacts ou suffixes matchés sur le SNI/Host. */
  hosts: string[];
}

export interface ShadowProvider {
  kind: "shadow";
  /** Nom affiché dans l'inventaire Shadow AI. */
  displayName: string;
  hosts: string[];
  /**
   * Endpoint(s) de conversation à inspecter pour capter le prompt (mode full).
   * Si absent: shadow detection seulement (usage, pas de contenu).
   * Le path de la requête doit matcher ce regex pour qu'on tente d'extraire le prompt.
   */
  conversationPath?: RegExp;
}

export const API_PROVIDERS: ApiProvider[] = [
  { kind: "api", id: "anthropic", hosts: ["api.anthropic.com"] },
  { kind: "api", id: "openai", hosts: ["api.openai.com"] },
  { kind: "api", id: "google", hosts: ["generativelanguage.googleapis.com"] },
  { kind: "api", id: "azure", hosts: ["openai.azure.com"] }, // suffixe: *.openai.azure.com
  // OpenRouter: passerelle multi-modèles, format OpenAI. Pratique pour tester avec des
  // modèles gratuits (:free) sans payer un provider direct.
  { kind: "api", id: "openrouter", hosts: ["openrouter.ai"] },
];

export const SHADOW_PROVIDERS: ShadowProvider[] = [
  { kind: "shadow", displayName: "Claude (web)", hosts: ["claude.ai"], conversationPath: /\/completion|\/chat_conversations\// },
  { kind: "shadow", displayName: "ChatGPT (web)", hosts: ["chatgpt.com", "chat.openai.com"], conversationPath: /\/backend-(api|anon)\/(f\/)?conversation$/ },
  { kind: "shadow", displayName: "Gemini (web)", hosts: ["gemini.google.com"] },
  { kind: "shadow", displayName: "Perplexity", hosts: ["perplexity.ai", "www.perplexity.ai"] },
  { kind: "shadow", displayName: "Microsoft Copilot", hosts: ["copilot.microsoft.com"] },
  { kind: "shadow", displayName: "Mistral (web)", hosts: ["chat.mistral.ai", "mistral.ai", "api.mistral.ai"], conversationPath: /\/api\/chat$/ },
];

export type Match =
  | { kind: "api"; provider: ApiProvider }
  | { kind: "shadow"; provider: ShadowProvider }
  | { kind: "passthrough" };

function hostMatches(host: string, patterns: string[]): boolean {
  const h = host.toLowerCase();
  return patterns.some((p) => h === p || h.endsWith("." + p) || h.endsWith(p));
}

/** Classe un hostname egress. */
export function matchHost(host: string): Match {
  for (const p of API_PROVIDERS) {
    if (hostMatches(host, p.hosts)) return { kind: "api", provider: p };
  }
  for (const p of SHADOW_PROVIDERS) {
    if (hostMatches(host, p.hosts)) return { kind: "shadow", provider: p };
  }
  return { kind: "passthrough" };
}
