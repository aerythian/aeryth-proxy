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

  return null;
}
