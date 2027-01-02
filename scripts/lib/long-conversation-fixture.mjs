// Assistant's own page with a long conversation, against a stand-in for Home.
import { pageFolder } from "./app-page-folder.mjs";
import { readFile } from "node:fs/promises";
import { createServer } from "./stand-in.mjs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { productSmokeLaunchOptions, requireProductSmokePlaywright } from "../product-smoke-browser.mjs";
import { savedDocument } from "./assistant-workspace-save.mjs";

const repo = fileURLToPath(new URL("../..", import.meta.url));
const TYPES = { ".html": "text/html", ".css": "text/css", ".js": "text/javascript", ".mjs": "text/javascript", ".svg": "image/svg+xml" };
const SCHEMA = "elastos.assistant.workspace/v2";
const REPLY = ["Here is **what I found**, point by point.", "", "- The first point, with `code` in it", "- The second point", "",
  "| Name | Value |", "| --- | --- |", "| One | 1 |", "", "```js", "const answer = 42;", "```", "",
  "That is all there is to say about this part. ".repeat(12)].join("\n");

/** Half of the messages from the person, half from the model, each with its number. */
export function longConversation(count) {
  return Array.from({ length: count }, (_, index) => index % 2 === 0
    ? { role: "user", text: `Question ${index + 1}: what do the notes say?` }
    : { role: "agent", text: `Answer ${index + 1}. ${REPLY}` });
}

export async function openLongConversation({ messages, slower = 1 }) {
  const session = { id: "long", title: "A long conversation", mode: "chat", group: "Today", messages };
  let stored = { schema: SCHEMA, revision: 1, document: { v: 1, activeSessionId: "long", sessionMode: "chat", projects: [], usageTurns: [], sessions: [session] } };
  const saves = [];
  const errors = [];
  const server = createServer(async (request, response) => {
    const url = new URL(request.url, "http://127.0.0.1");
    const headers = { "access-control-allow-origin": "null", "access-control-allow-methods": "GET,POST,PUT,OPTIONS",
      "access-control-allow-headers": request.headers["access-control-request-headers"] || "content-type" };
    const json = value => {
      const body = JSON.stringify(value);
      response.writeHead(200, { ...headers, "content-type": "application/json" });
      response.end(body);
      return body.length;
    };
    if (request.method === "OPTIONS") { response.writeHead(204, headers).end(); return; }
    if (url.pathname === "/") {
      const origin = `http://127.0.0.1:${server.address().port}`;
      response.writeHead(200, { "content-type": "text/html" });
      response.end(`<!doctype html><style>html,body,iframe{width:100%;height:100%;margin:0;border:0}</style>
        <iframe sandbox="allow-scripts allow-forms" src="/apps/assistant/?home_origin=${encodeURIComponent(origin)}#home_token=long"></iframe>
        <script>addEventListener("message", event => { if (event.data?.type === "home-agent:ready") {
          event.source.postMessage({ type: "home-agent:open" }, "*");
          event.source.postMessage({ type: "home-agent:shelf-handover", on: true }, "*"); } });</script>`);
      return;
    }
    if (url.pathname === "/api/apps/assistant/workspace-v2") {
      if (request.method !== "PUT") { json(stored); return; }
      const parts = [];
      for await (const part of request) parts.push(part);
      const body = Buffer.concat(parts);
      const put = JSON.parse(body);
      stored = { schema: SCHEMA, revision: stored.revision + 1, document: savedDocument(put, stored.document) };
      // As Home answers one that asks for the short answer.
      const short = url.searchParams.get("answer") === "revision";
      saves.push({ sent: body.length, document: stored.document, answered: json(short ? { schema: SCHEMA, revision: stored.revision, document: {} } : stored) });
      return;
    }
    if (url.pathname === "/api/capsules/catalog") { json({ schema: "elastos.capsules.catalog/v1", capsules: [] }); return; }
    if (url.pathname.startsWith("/api/")) { json({ offers: [] }); return; }
    const app = url.pathname.match(/^\/apps\/(assistant|home)\/(.*)$/);
    const folder = app && path.join(repo, pageFolder(app[1]));
    const file = app && path.join(folder, app[2] || "index.html");
    try {
      if (!file?.startsWith(folder)) throw new Error("outside");
      const bytes = await readFile(file);
      response.writeHead(200, { ...headers, "content-type": TYPES[path.extname(file)] || "application/octet-stream" }).end(bytes);
    } catch { response.writeHead(404).end(); }
  });
  await new Promise(ready => server.listen(0, "127.0.0.1", ready));
  const browser = await requireProductSmokePlaywright().chromium.launch({ headless: true, ...productSmokeLaunchOptions() });
  const page = await browser.newPage({ viewport: { width: 1280, height: 900 } });
  page.on("pageerror", error => errors.push(String(error?.stack || error)));
  if (slower > 1) await (await page.context().newCDPSession(page)).send("Emulation.setCPUThrottlingRate", { rate: slower });
  // How long nothing could be painted, how often the page asked how tall its messages are, and how often it saved.
  await page.addInitScript(() => {
    const work = (window.__work = { pause: 0, measured: 0, savesDue: 0, saves: 0 });
    // Assistant saves 400 ms after a change. Counts each time that this time is up.
    const later = window.setTimeout;
    window.setTimeout = (run, ms, ...rest) => later(ms !== 400 ? run : () => { run(); work.savesDue += 1; }, ms, ...rest);
    const ask = window.fetch;
    window.fetch = (address, options) => {
      if (options?.method === "PUT") work.saves += 1;
      return ask(address, options);
    };
    let last = performance.now();
    const look = () => {
      const now = performance.now();
      work.pause = Math.max(work.pause, now - last);
      last = now;
      requestAnimationFrame(look);
    };
    requestAnimationFrame(look);
    const height = Object.getOwnPropertyDescriptor(Element.prototype, "scrollHeight");
    Object.defineProperty(Element.prototype, "scrollHeight", { ...height, get() { work.measured += 1; return height.get.call(this); } });
  });
  const began = Date.now();
  await page.goto(`http://127.0.0.1:${server.address().port}/`);
  const until = Date.now() + 300000;
  let frame;
  while (!(frame = page.frames().find(item => item.url().includes("/apps/assistant/")))) {
    if (Date.now() > until) throw new Error("Assistant showed no window");
    await page.waitForTimeout(5);
  }
  return {
    page, frame, saves, errors, began,
    /** Until the last message is on the screen. */
    async shown(number = messages.length) {
      await frame.waitForFunction(number => {
        const row = [...document.querySelectorAll(".agent-msg")].at(-1);
        const place = row?.getBoundingClientRect();
        return row?.textContent.includes(` ${number}`) && place.top < innerHeight && place.bottom > 0;
      }, number, { timeout: 300000, polling: "raf" });
      return Date.now() - began;
    },
    async close() {
      await browser.close();
      server.closeAllConnections();
      await new Promise(done => server.close(done));
    },
  };
}
