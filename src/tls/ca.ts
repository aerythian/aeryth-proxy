import forge from "node-forge";
import { readFileSync, existsSync, mkdirSync, writeFileSync } from "node:fs";
import { dirname } from "node:path";

/**
 * Autorité de certification (CA) du proxy + génération de certificats par host à la volée.
 * Nécessaire pour le MITM TLS: le client doit faire confiance à cette CA (installée en prod;
 * en démo, injectée dans les conteneurs clients via NODE_EXTRA_CA_CERTS).
 */

export interface Ca {
  cert: forge.pki.Certificate;
  key: forge.pki.rsa.PrivateKey;
  certPem: string;
}

export function generateCa(): { certPem: string; keyPem: string } {
  const keys = forge.pki.rsa.generateKeyPair(2048);
  const cert = forge.pki.createCertificate();
  cert.publicKey = keys.publicKey;
  cert.serialNumber = "01";
  cert.validity.notBefore = new Date();
  cert.validity.notAfter = new Date();
  cert.validity.notAfter.setFullYear(cert.validity.notBefore.getFullYear() + 5);

  const attrs = [
    { name: "commonName", value: "AI-Gov Proxy Root CA" },
    { name: "organizationName", value: "AI-Gov" },
  ];
  cert.setSubject(attrs);
  cert.setIssuer(attrs);
  cert.setExtensions([
    { name: "basicConstraints", cA: true },
    { name: "keyUsage", keyCertSign: true, cRLSign: true },
  ]);
  cert.sign(keys.privateKey, forge.md.sha256.create());

  return {
    certPem: forge.pki.certificateToPem(cert),
    keyPem: forge.pki.privateKeyToPem(keys.privateKey),
  };
}

export function loadCa(certPath: string, keyPath: string): Ca {
  const certPem = readFileSync(certPath, "utf8");
  const keyPem = readFileSync(keyPath, "utf8");
  return {
    cert: forge.pki.certificateFromPem(certPem),
    key: forge.pki.privateKeyFromPem(keyPem) as forge.pki.rsa.PrivateKey,
    certPem,
  };
}

/** Crée (et persiste) une CA si elle n'existe pas. */
export function ensureCa(certPath: string, keyPath: string): Ca {
  if (!existsSync(certPath) || !existsSync(keyPath)) {
    const { certPem, keyPem } = generateCa();
    mkdirSync(dirname(certPath), { recursive: true });
    writeFileSync(certPath, certPem);
    writeFileSync(keyPath, keyPem);
  }
  return loadCa(certPath, keyPath);
}

const hostCertCache = new Map<string, { key: string; cert: string }>();

/** Génère (et cache) un certificat signé par la CA pour un host donné. */
export function certForHost(ca: Ca, host: string): { key: string; cert: string } {
  const cached = hostCertCache.get(host);
  if (cached) return cached;

  const keys = forge.pki.rsa.generateKeyPair(2048);
  const cert = forge.pki.createCertificate();
  cert.publicKey = keys.publicKey;
  cert.serialNumber = Date.now().toString();
  cert.validity.notBefore = new Date();
  cert.validity.notAfter = new Date();
  cert.validity.notAfter.setFullYear(cert.validity.notBefore.getFullYear() + 1);
  cert.setSubject([{ name: "commonName", value: host }]);
  cert.setIssuer(ca.cert.subject.attributes);
  cert.setExtensions([
    { name: "basicConstraints", cA: false },
    { name: "keyUsage", digitalSignature: true, keyEncipherment: true },
    { name: "extKeyUsage", serverAuth: true },
    { name: "subjectAltName", altNames: [{ type: 2, value: host }] }, // type 2 = DNS
  ]);
  cert.sign(ca.key, forge.md.sha256.create());

  const result = {
    key: forge.pki.privateKeyToPem(keys.privateKey),
    cert: forge.pki.certificateToPem(cert),
  };
  hostCertCache.set(host, result);
  return result;
}
