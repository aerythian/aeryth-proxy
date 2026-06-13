import { generateCa } from "./ca.js";
import { mkdirSync, writeFileSync } from "node:fs";
import { dirname } from "node:path";

/** Script CLI: génère une CA et l'écrit sur disque. Usage: npm run gen-ca */
const certPath = process.env.CA_CERT_PATH ?? "./certs/ca-cert.pem";
const keyPath = process.env.CA_KEY_PATH ?? "./certs/ca-key.pem";

const { certPem, keyPem } = generateCa();
mkdirSync(dirname(certPath), { recursive: true });
writeFileSync(certPath, certPem);
writeFileSync(keyPath, keyPem);

// eslint-disable-next-line no-console
console.log(`CA générée:\n  cert: ${certPath}\n  key:  ${keyPath}`);
console.log("Installer ce cert comme CA de confiance sur les clients (NODE_EXTRA_CA_CERTS en démo).");
