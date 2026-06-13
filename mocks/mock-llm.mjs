// Mock provider LLM (simule api.anthropic.com) en HTTPS, pour démo sans vraie clé API.
// Renvoie un bloc usage façon Anthropic, en JSON ou en SSE selon ?stream.
import https from "node:https";
import forge from "node-forge";

// Cert auto-signé pour le SAN "api.anthropic.com" (le proxy fait le MITM par-dessus en démo;
// ici on sert juste un endpoint TLS que le proxy contacte en upstream).
const keys = forge.pki.rsa.generateKeyPair(2048);
const cert = forge.pki.createCertificate();
cert.publicKey = keys.publicKey;
cert.serialNumber = "01";
cert.validity.notBefore = new Date();
cert.validity.notAfter = new Date(Date.now() + 365 * 864e5);
const attrs = [{ name: "commonName", value: "api.anthropic.com" }];
cert.setSubject(attrs);
cert.setIssuer(attrs);
cert.setExtensions([{ name: "subjectAltName", altNames: [{ type: 2, value: "api.anthropic.com" }] }]);
cert.sign(keys.privateKey, forge.md.sha256.create());

const opts = {
  key: forge.pki.privateKeyToPem(keys.privateKey),
  cert: forge.pki.certificateToPem(cert),
};

https.createServer(opts, (req, res) => {
  const url = new URL(req.url, "https://api.anthropic.com");
  const stream = url.searchParams.get("stream") === "1";

  if (stream) {
    res.writeHead(200, { "content-type": "text/event-stream" });
    res.write(`data: ${JSON.stringify({ type: "message_start", message: { model: "claude-sonnet-4-6", usage: { input_tokens: 42 } } })}\n\n`);
    res.write(`data: ${JSON.stringify({ type: "content_block_delta", delta: { text: "Bonjour" } })}\n\n`);
    res.write(`data: ${JSON.stringify({ type: "message_delta", usage: { output_tokens: 17 } })}\n\n`);
    res.write(`data: [DONE]\n\n`);
    res.end();
  } else {
    res.writeHead(200, { "content-type": "application/json" });
    res.end(JSON.stringify({ model: "claude-sonnet-4-6", content: [{ text: "Bonjour" }], usage: { input_tokens: 42, output_tokens: 17 } }));
  }
}).listen(443, () => console.log("mock-llm (api.anthropic.com) on :443"));
