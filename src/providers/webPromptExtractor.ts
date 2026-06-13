/**
 * Extraction du prompt utilisateur depuis le body des endpoints de conversation WEB
 * (chatgpt.com, claude.ai). Formats internes, non documentés — best-effort, peut casser
 * si OpenAI/Anthropic changent leur schéma. Retourne null si rien d'exploitable.
 *
 * On extrait UNIQUEMENT le dernier message utilisateur (le prompt tapé), pas tout l'historique.
 */
export function extractWebPrompt(host: string, body: string): string | null {
  let json: unknown;
  try {
    json = JSON.parse(body);
  } catch {
    return null;
  }
  if (json === null || typeof json !== "object") return null;
  const b = json as Record<string, unknown>;

  // ChatGPT web: { messages: [{ author:{role}, content:{ parts:[...] } }] }
  if (host.includes("chatgpt.com") || host.includes("openai.com")) {
    const messages = b.messages;
    if (Array.isArray(messages)) {
      for (let i = messages.length - 1; i >= 0; i--) {
        const m = messages[i] as Record<string, unknown> | null;
        const author = (m?.author ?? {}) as Record<string, unknown>;
        if (author.role === "user") {
          const content = (m?.content ?? {}) as Record<string, unknown>;
          const parts = content.parts;
          if (Array.isArray(parts)) {
            const text = parts.filter((p) => typeof p === "string").join("\n").trim();
            if (text) return text;
          }
        }
      }
    }
  }

  // Claude web: { prompt: "..." } ou { messages: [{ role:"user", content }] }
  if (host.includes("claude.ai")) {
    if (typeof b.prompt === "string" && b.prompt.trim()) return b.prompt.trim();
    const messages = b.messages;
    if (Array.isArray(messages)) {
      for (let i = messages.length - 1; i >= 0; i--) {
        const m = messages[i] as Record<string, unknown> | null;
        if (m?.role === "user") {
          const c = m.content;
          if (typeof c === "string" && c.trim()) return c.trim();
          if (Array.isArray(c)) {
            const text = c
              .map((x) => (x && typeof x === "object" ? (x as Record<string, unknown>).text : null))
              .filter((t): t is string => typeof t === "string")
              .join("\n")
              .trim();
            if (text) return text;
          }
        }
      }
    }
  }

  // Mistral web (/api/chat): { chatId, messageInput: [{ type:"text", text:"..." }] }.
  if (host.includes("mistral.ai")) {
    // messageInput peut être un tableau de blocs {type:"text", text} ou une string.
    if (Array.isArray(b.messageInput)) {
      const text = b.messageInput
        .map((x) => (x && typeof x === "object" ? (x as Record<string, unknown>).text : x))
        .filter((t): t is string => typeof t === "string")
        .join("\n")
        .trim();
      if (text) return text;
    }
    if (typeof b.messageInput === "string" && b.messageInput.trim()) return b.messageInput.trim();
    if (typeof b.message === "string" && b.message.trim()) return b.message.trim();
    const messages = b.messages;
    if (Array.isArray(messages)) {
      for (let i = messages.length - 1; i >= 0; i--) {
        const m = messages[i] as Record<string, unknown> | null;
        if (m?.role === "user") {
          const c = m.content;
          if (typeof c === "string" && c.trim()) return c.trim();
          if (Array.isArray(c)) {
            const text = c
              .map((x) => (x && typeof x === "object" ? (x as Record<string, unknown>).text : x))
              .filter((t): t is string => typeof t === "string")
              .join("\n")
              .trim();
            if (text) return text;
          }
        }
      }
    }
  }

  // Perplexity web: body JSON {params:{query_str:"..."}} ou {query_str:"..."}.
  if (host.includes("perplexity.ai")) {
    const params = (b.params ?? {}) as Record<string, unknown>;
    if (typeof params.query_str === "string" && params.query_str.trim()) return params.query_str.trim();
    if (typeof b.query_str === "string" && b.query_str.trim()) return b.query_str.trim();
    if (typeof b.q === "string" && b.q.trim()) return b.q.trim();
    if (Array.isArray(b.messages)) {
      const last = lastUserText(b.messages);
      if (last) return last;
    }
  }

  // Copilot web (sydney.bing.com / copilot.microsoft.com): l'essentiel passe par
  // WebSocket (non parsable ici). Si une requête HTTP porte le texte, on tente.
  if (host.includes("copilot.microsoft.com") || host.includes("sydney.bing.com")) {
    if (typeof b.prompt === "string" && b.prompt.trim()) return b.prompt.trim();
    if (typeof b.text === "string" && b.text.trim()) return b.text.trim();
    if (Array.isArray(b.messages)) {
      const last = lastUserText(b.messages);
      if (last) return last;
    }
  }

  return null;
}

/**
 * Gemini web ne poste PAS du JSON: c'est un payload "batchexecute" Google RPC,
 * URL-encodé avec un champ `f.req` contenant du JSON imbriqué (tableaux dans tableaux).
 * Le prompt utilisateur est une string profondément nichée. JSON.parse strict échouerait
 * → on traite ce cas à part, sur le body BRUT (appelé en amont, avant extractWebPrompt).
 *
 * Best-effort: décode f.req, parse le JSON imbriqué, remonte la 1re string "humaine"
 * plausible (le prompt). null si rien d'exploitable.
 */
export function extractGeminiPrompt(rawBody: string): string | null {
  try {
    const params = new URLSearchParams(rawBody);
    const freq = params.get("f.req");
    if (!freq) return null;
    const inner = findInnerPayload(JSON.parse(freq) as unknown);
    if (!inner) return null;
    const data = JSON.parse(inner) as unknown;
    // Structure StreamGenerate: le prompt est à data[0][0] (string).
    if (Array.isArray(data) && Array.isArray(data[0]) && typeof data[0][0] === "string") {
      const s = (data[0][0] as string).trim();
      if (isHumanPrompt(s)) return s;
    }
    // Fallback: scan avec filtre strict (évite ids/flags techniques).
    return firstPromptString(data);
  } catch {
    return null;
  }
}

/**
 * Filtre anti-bruit: rejette les strings techniques de batchexecute
 * (ids `r_xxx`, flags `image_generation_soft:2`, tokens opaques, clés snake_case seules).
 * Garde ce qui ressemble à du langage humain.
 */
function isHumanPrompt(s: string): boolean {
  if (s.length < 2) return false;
  if (/^r_[0-9a-f]+$/i.test(s)) return false; // id de requête
  if (/^[a-z0-9_]+:[0-9]+$/i.test(s)) return false; // flag type "image_generation_soft:2"
  if (/^[a-z0-9_-]{16,}$/i.test(s)) return false; // token/clé opaque
  if (!/[a-zà-ÿ]/i.test(s)) return false; // pas de lettre → pas du texte
  // Doit contenir un espace OU au moins 2 mots OU ponctuation de phrase.
  return /\s/.test(s) || /[.?!,]/.test(s) || s.length >= 4;
}

/** Trouve la string JSON-encodée (payload) dans la structure f.req. */
function findInnerPayload(node: unknown): string | null {
  if (typeof node === "string" && node.trim().startsWith("[")) return node;
  if (Array.isArray(node)) {
    for (const el of node) {
      const r = findInnerPayload(el);
      if (r) return r;
    }
  }
  return null;
}

/** Remonte la 1re string "texte humain" plausible d'une structure imbriquée. */
function firstPromptString(node: unknown): string | null {
  if (typeof node === "string") {
    const s = node.trim();
    if (isHumanPrompt(s)) return s;
    return null;
  }
  if (Array.isArray(node)) {
    for (const el of node) {
      const r = firstPromptString(el);
      if (r) return r;
    }
  }
  return null;
}

/** Dernier message author/role=user dans un tableau messages (string ou blocs). */
function lastUserText(messages: unknown[]): string | null {
  for (let i = messages.length - 1; i >= 0; i--) {
    const m = messages[i] as Record<string, unknown> | null;
    const role = m?.role ?? (m?.author as Record<string, unknown> | undefined)?.role;
    if (role === "user") {
      const c = m?.content;
      if (typeof c === "string" && c.trim()) return c.trim();
      if (Array.isArray(c)) {
        const text = c
          .map((x) => (x && typeof x === "object" ? (x as Record<string, unknown>).text : x))
          .filter((t): t is string => typeof t === "string")
          .join("\n")
          .trim();
        if (text) return text;
      }
    }
  }
  return null;
}
