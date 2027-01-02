// Library's own page with a large folder, against a stand-in for Home that
// answers as Home does and counts what the page asks for.
import { readFile } from "node:fs/promises";
import { createServer } from "./stand-in.mjs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { productSmokeLaunchOptions, requireProductSmokePlaywright } from "../product-smoke-browser.mjs";

const repo = fileURLToPath(new URL("../..", import.meta.url));
const TYPES = { ".html": "text/html", ".css": "text/css", ".js": "text/javascript", ".svg": "image/svg+xml" };
export const HOME = "localhost://Users/large";
export const FOLDER = `${HOME}/Pictures/Large`;
const KINDS = [["jpg", "image/jpeg"], ["md", "text/plain"], ["pdf", "application/pdf"]];

/** One listed file as Home describes it, with all that Home says about each. */
export function listedFile(folder, name, number, mime = "image/jpeg") {
  const digest = number.toString(16).padStart(64, "0");
  return {
    schema: "elastos.library.object/v1", uri: `${folder}/${name}`, name, kind: "file", mime,
    size: 1000 + number, created_at: 1_780_000_000 + number, modified_at: 1_780_000_000 + number,
    revision: `rev:${digest}`, availability: "local", content_cid: `bafkrei${digest.slice(0, 52)}`,
    published: false, shared: false,
    capabilities: ["open", "read", "download", "rename", "move", "copy", "publish", "trash", "properties", "compress_archive"],
    metadata: {
      schema: "elastos.library.object-metadata/v1",
      visibility: {
        schema: "elastos.library.visibility/v1", placement: "private_folder", placement_label: "Private folder",
        effective_access: "principal_private", published: false, published_cid: null, published_link: null, shared: false,
        share_policy: "not_shared", public_folder_policy: "placement_only", publish_required_for_public_link: true,
        note: "Public folder placement is a user-facing Library projection. Access from outside requires an explicit content-provider publish receipt.",
      },
      content_identity: {
        schema: "elastos.library.content-identity/v1", current_cid: `bafkrei${digest.slice(0, 52)}`,
        scope: "local-object-head", published_cid: null,
        note: "The current CID is the immutable raw-byte CID for this mutable object head. The published CID is set only after content-provider publish.",
      },
    },
  };
}

export function largeFolder(count) {
  return Array.from({ length: count }, (_, index) => {
    const [ending, mime] = KINDS[index % 10 < 5 ? 0 : index % 10 < 8 ? 1 : 2];
    return listedFile(FOLDER, `Item ${String(index + 1).padStart(5, "0")}.${ending}`, index + 1, mime);
  });
}

const place = (id, label, uri) => ({ schema: "elastos.library.root/v1", id, label, uri, kind: "directory" });
const PLACES = [
  place("home", "Home", HOME),
  ...["Desktop", "Documents", "Pictures", "Videos", "Music", "Downloads"].map(name => place(name.toLowerCase(), name, `${HOME}/${name}`)),
  { ...place("trash", "Trash", `${HOME}/.Trash`), metadata: { empty: true, item_count: 0 } },
];

/** Starts the stand-in and a browser. `answer(op, payload)` may answer a request itself. */
export async function openLargeFolder({ objects, answer = () => undefined, slower = 1, uri = FOLDER }) {
  const asked = [];
  const streams = new Set();
  const pages = [["/apps/library/", "scripts/fixtures/former-pages/library/browser"], ["/apps/home/", "capsules/home/browser"]];
  const server = createServer(async (request, response) => {
    const url = new URL(request.url, "http://127.0.0.1");
    if (url.pathname === "/api/provider/object/events/stream") {
      response.writeHead(200, { "content-type": "text/event-stream", "cache-control": "no-cache" });
      response.write(": here\n\n");
      streams.add(response);
      request.on("close", () => streams.delete(response));
      return;
    }
    const op = url.pathname.match(/^\/api\/provider\/object\/([^/]+)$/)?.[1];
    if (op) {
      let body = "";
      for await (const part of request) body += part;
      const payload = body ? JSON.parse(body) : {};
      asked.push({ op, payload });
      const data = await answer(op, payload) ?? (op === "roots" ? { roots: PLACES }
        : op === "list" ? { uri: payload.uri, objects: payload.uri === uri ? objects() : [] } : {});
      response.writeHead(200, { "content-type": "application/json" });
      response.end(JSON.stringify({ status: "ok", data }));
      return;
    }
    const [prefix, folder] = pages.find(([start]) => url.pathname.startsWith(start)) || [];
    const file = prefix && path.join(repo, folder, url.pathname.slice(prefix.length) || "index.html");
    try {
      if (!file?.startsWith(path.join(repo, folder))) throw new Error("outside");
      const bytes = await readFile(file);
      response.writeHead(200, { "content-type": TYPES[path.extname(file)] || "application/octet-stream" });
      response.end(bytes);
    } catch {
      response.writeHead(404).end();
    }
  });
  await new Promise(ready => server.listen(0, "127.0.0.1", ready));
  const browser = await requireProductSmokePlaywright().chromium.launch({ headless: true, ...productSmokeLaunchOptions() });
  const page = await browser.newPage({ viewport: { width: 1100, height: 760 } });
  const errors = [];
  page.on("pageerror", error => errors.push(String(error?.stack || error)));
  if (slower > 1) {
    const session = await page.context().newCDPSession(page);
    await session.send("Emulation.setCPUThrottlingRate", { rate: slower });
  }
  // How long nothing could be painted or pressed, and how many elements were made.
  await page.addInitScript(() => {
    const work = (window.__work = { pause: 0, made: 0 });
    let last = performance.now();
    const look = () => {
      const now = performance.now();
      work.pause = Math.max(work.pause, now - last);
      last = now;
      requestAnimationFrame(look);
    };
    requestAnimationFrame(look);
    const make = Document.prototype.createElement;
    Document.prototype.createElement = function (name, ...rest) {
      if (name === "article") work.made += 1;
      return make.call(this, name, ...rest);
    };
  });
  const address = `http://127.0.0.1:${server.address().port}/apps/library/?uri=${encodeURIComponent(uri)}#home_token=large`;
  return {
    page, asked, errors, address,
    /** Home tells the open page what changed, as its stream does. */
    tell(event) {
      for (const stream of streams) {
        stream.write(`event: library-events\ndata: ${JSON.stringify({ schema: "elastos.library.events/v1", events: [event] })}\n\n`);
      }
    },
    async close() {
      await browser.close();
      for (const stream of streams) stream.destroy();
      await new Promise(done => server.close(done));
    },
  };
}
