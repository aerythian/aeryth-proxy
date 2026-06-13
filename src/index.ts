import http from "node:http";
import { loadConfig } from "./config.js";
import { logger } from "./logger.js";
import { ensureCa } from "./tls/ca.js";
import { ModeController } from "./modeController.js";
import { CatalogController } from "./catalogController.js";
import { MitmProxy } from "./proxy.js";

const cfg = loadConfig();
const ca = ensureCa(cfg.caCertPath, cfg.caKeyPath);

const modeCtrl = new ModeController(cfg);
modeCtrl.start();

const catalogCtrl = new CatalogController(cfg);
catalogCtrl.start();

const proxy = new MitmProxy(cfg, ca, modeCtrl, catalogCtrl);
proxy.listen();

// Petit serveur de santé/contrôle séparé (liveness + expose la CA + mode courant).
const adminPort = cfg.port + 1;
const admin = http.createServer((req, res) => {
  if (req.url === "/health/live") {
    res.writeHead(200, { "content-type": "application/json" });
    res.end(JSON.stringify({ status: "ok", mode: modeCtrl.mode }));
    return;
  }
  if (req.url === "/ca-cert.pem") {
    // Sert la CA pour faciliter l'install côté clients en démo.
    res.writeHead(200, { "content-type": "application/x-pem-file" });
    res.end(ca.certPem);
    return;
  }
  res.writeHead(404);
  res.end();
});
admin.listen(adminPort, () => logger.info({ adminPort }, "admin server listening"));

function shutdown(): void {
  logger.info("shutting down");
  modeCtrl.stop();
  catalogCtrl.stop();
  proxy.close();
  admin.close();
  process.exit(0);
}
process.on("SIGTERM", shutdown);
process.on("SIGINT", shutdown);
