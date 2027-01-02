import { readFile } from "node:fs/promises";
import * as http from "./stand-in.mjs";
import { extname } from "node:path";
import { productSmokeLaunchOptions, requireProductSmokePlaywright } from "../product-smoke-browser.mjs";

// Home's own page files, served as they are, with a page that shows one panel
// of an app and Home's sheets over it. `script` runs in that page as a module.
const capsules = new URL("../../capsules/", import.meta.url);
const types = { ".css": "text/css", ".html": "text/html", ".js": "text/javascript", ".mjs": "text/javascript", ".png": "image/png", ".svg": "image/svg+xml", ".webp": "image/webp", ".woff2": "font/woff2" };

export async function openHomeSheets(t, script, { width = 1200, height = 860, answer = () => null } = {}) {
  const asked = [];
  const server = http.createServer(async (request, response) => {
    const url = new URL(request.url, "http://localhost");
    const send = (status, type, body) => response.writeHead(status, { "content-type": type, "cache-control": "no-store" }).end(body);
    if (url.pathname === "/") {
      return send(200, "text/html", `<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
        <script src="/home/elastos-theme.js"></script><link rel="stylesheet" href="/home/elastos-ui.css"><link rel="stylesheet" href="/home/style.css">
        <body><section id="home-v2-frame" data-app="run-1" data-title="recipes"><button type="button" data-frame-part="close">Close</button></section><p id="home-v2-frame-status" role="status"></p>
        <script type="module">${script}</script></body></html>`);
    }
    if (url.pathname.startsWith("/api/")) {
      let body = "";
      for await (const part of request) body += part;
      const call = { method: request.method, path: url.pathname, query: Object.fromEntries(url.searchParams), body: body ? JSON.parse(body) : null };
      asked.push(call);
      const given = await answer(call);
      if (!given) return send(404, "text/plain", "");
      if (Buffer.isBuffer(given.bytes)) return send(200, given.type, given.bytes);
      return send(given.status || 200, given.text ? "text/plain" : "application/json", given.text ?? JSON.stringify(given.json));
    }
    try {
      const file = new URL(`.${url.pathname.replace(/^\/home\//, "/home/browser/")}`, capsules);
      return send(200, types[extname(file.pathname)] || "application/octet-stream", await readFile(file));
    } catch {
      return send(404, "text/plain", "");
    }
  });
  await new Promise((ready) => server.listen(0, "127.0.0.1", ready));
  t.after(async () => { server.closeAllConnections(); await new Promise((done) => server.close(done)); });
  const browser = await requireProductSmokePlaywright().chromium.launch({ ...productSmokeLaunchOptions(), headless: true });
  t.after(() => browser.close());
  const page = await browser.newPage({ viewport: { width, height } });
  page.setDefaultTimeout(10_000);
  const errors = [];
  page.on("pageerror", (error) => errors.push(error.message));
  return { page, asked, errors, open: () => page.goto(`http://127.0.0.1:${server.address().port}/`) };
}
