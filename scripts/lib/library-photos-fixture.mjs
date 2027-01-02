// Library's page with a Home of invented photos behind it, for browser tests.
import { createReadStream } from "node:fs";
import { readFile, stat } from "node:fs/promises";
import { createServer } from "./stand-in.mjs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const repo = fileURLToPath(new URL("../..", import.meta.url));
const PAGES = {
  "/apps/library/": path.join(repo, "scripts/fixtures/former-pages/library/browser"),
  "/apps/home/": path.join(repo, "capsules/home/browser"),
};
const TYPES = {
  ".html": "text/html; charset=utf-8",
  ".css": "text/css; charset=utf-8",
  ".js": "text/javascript; charset=utf-8",
  ".svg": "image/svg+xml",
  ".woff2": "font/woff2",
};
const ROOT = "localhost://Users/test";
const PLACES = [
  ["home", "Home", ROOT],
  ["desktop", "Desktop", `${ROOT}/Desktop`],
  ["documents", "Documents", `${ROOT}/Documents`],
  ["pictures", "Pictures", `${ROOT}/Pictures`],
  ["videos", "Videos", `${ROOT}/Videos`],
  ["music", "Music", `${ROOT}/Music`],
  ["downloads", "Downloads", `${ROOT}/Downloads`],
  ["trash", "Trash", `${ROOT}/.Trash`],
];

export const pictureUri = (name) => `${ROOT}/Pictures/${name}`;

// `photos` are in Home's order, the newest first: `{ name, at, small, large }`
// with the bytes of both pictures, and what else differs from a whole JPEG.
export function createPhotosHome(photos, { phone = false } = {}) {
  const home = { photos: photos.map(whole), at: 1, made: 0, locked: false, refused: "", asked: [], waiting: [], streams: [], uploads: [], late: null };

  function whole(photo) {
    return {
      sure: true, shown: "whole", media_type: "image/jpeg", width: 4000, height: 3000, size: 3_000_000, can_turn: true,
      mark: "a", id: pictureUri(photo.name), ...photo,
    };
  }

  function sums() {
    const months = [];
    for (const { at } of home.photos) {
      const month = new Date(at * 1000).toISOString().slice(0, 7);
      if (months.at(-1)?.[0] === month) months.at(-1)[1] += 1;
      else months.push([month, 1]);
    }
    const waiting = home.photos.filter(({ shown }) => shown === "waiting").length;
    return { at: home.at, made: home.made, total: home.photos.length, waiting, looked: true, can_draw: true, heic: true, months };
  }

  // Something is new: whoever waits hears it.
  home.tell = ({ order = true } = {}) => {
    home[order ? "at" : "made"] += 1;
    for (const answer of home.waiting.splice(0)) answer();
  };

  // Home locks: whoever waits hears it, and the live news end.
  home.lock = () => {
    home.locked = true;
    for (const answer of home.waiting.splice(0)) answer();
    for (const stream of home.streams.splice(0)) stream.end();
  };

  home.object = ({ id, name, media_type: mime, size, at }) => ({
    schema: "elastos.library.object/v1", uri: id, name, kind: "file", mime, size, created_at: at, modified_at: at,
    revision: "rev:1", viewers: [], availability: "local-only", published: false, shared: false,
    capabilities: ["open", "read", "download", "rename", "move", "copy", "trash", "properties"],
  });

  // Another photo comes in from elsewhere, or one goes.
  home.bring = (photo) => { home.photos.unshift(whole(photo)); home.tell(); };
  home.answer = answer;
  home.server = createServer((request, response) => {
    answer(request, response).catch((error) => {
      response.writeHead(500);
      response.end(String(error));
    });
  });

  const json = (response, status, body) => {
    response.writeHead(status, { "content-type": "application/json", "cache-control": "no-store" });
    response.end(JSON.stringify(body));
  };

  // The words of Home's front door, which answers for everything behind it.
  const shut = (response) => json(response, 423, { code: "home_locked", error: "Unlock Home first." });

  function bundle(rows) {
    const pictures = rows.map((photo) => (photo.shown === "waiting" ? null : photo.small));
    const said = rows.map(({ small, large, ...photo }, nth) => ({ ...photo, bytes: pictures[nth]?.length || 0 }));
    const head = Buffer.from(JSON.stringify({ at: home.at, total: home.photos.length, photos: said }));
    const length = Buffer.alloc(4);
    length.writeUInt32BE(head.length);
    return Buffer.concat([length, head, ...pictures.filter(Boolean)]);
  }

  async function answer(request, response) {
    const url = new URL(request.url, "http://127.0.0.1");
    const parts = [];
    for await (const part of request) parts.push(part);
    const body = Buffer.concat(parts);
    if (home.locked && url.pathname.startsWith("/api/")) return shut(response);
    if (url.pathname.startsWith("/api/apps/library/photos")) {
      home.asked.push(url.pathname.slice("/api/apps/library/photos".length) + url.search);
      return photosAnswer(url, body, response);
    }
    const op = url.pathname.match(/^\/api\/provider\/object\/(.+)$/)?.[1];
    if (op) return providerAnswer(op, url, body, response);
    const page = Object.keys(PAGES).find((prefix) => url.pathname.startsWith(prefix));
    const file = page && path.join(PAGES[page], url.pathname.slice(page.length) || "index.html");
    if (!file?.startsWith(PAGES[page]) || !(await stat(file).catch(() => null))?.isFile()) {
      response.writeHead(404);
      return response.end();
    }
    response.writeHead(200, { "content-type": TYPES[path.extname(file)] || "application/octet-stream" });
    // Home's page tells its apps which stage they stand on.
    if (phone && file.endsWith("index.html")) {
      const page = await readFile(file, "utf8");
      return response.end(page.replace("<html ", '<html data-el-form-factor="phone" '));
    }
    return createReadStream(file).pipe(response);
  }

  function photosAnswer(url, body, response) {
    const what = url.pathname.slice("/api/apps/library/photos".length);
    if (what === "") {
      const now = () => {
        if (home.locked) return shut(response);
        if (!home.late) return json(response, 200, sums());
        // The answer has begun, and its end comes when the test says so.
        const said = JSON.stringify(sums());
        response.writeHead(200, { "content-type": "application/json", "cache-control": "no-store" });
        response.write(said.slice(0, 1));
        return home.late.push(() => response.end(said.slice(1)));
      };
      const known = url.searchParams.get("at") === String(home.at) && url.searchParams.get("made") === String(home.made);
      return known ? home.waiting.push(now) : now();
    }
    if (what === "/part") {
      const ids = url.searchParams.getAll("id");
      if (!ids.length && url.searchParams.get("at") !== String(home.at)) return json(response, 409, { code: "conflict", message: "Your photos changed." });
      const from = Number(url.searchParams.get("from"));
      const rows = ids.length
        ? ids.map((id) => home.photos.find((photo) => photo.id === id)).filter(Boolean)
        : home.photos.slice(from, from + Number(url.searchParams.get("max")));
      response.writeHead(200, { "content-type": "application/octet-stream" });
      return response.end(bundle(rows));
    }
    if (what === "/place") {
      const place = home.photos.findIndex(({ id }) => id === url.searchParams.get("id"));
      return place < 0 ? json(response, 404, { code: "not-found" }) : json(response, 200, { at: home.at, place });
    }
    if (what === "/picture") {
      const photo = home.photos.find(({ id }) => `photo-large:${id}` === url.searchParams.get("name"));
      if (!photo) return json(response, 404, { code: "not-found", message: "This photo is not there any more." });
      response.writeHead(200, { "content-type": photo.type || "image/jpeg" });
      return response.end(photo.large);
    }
    const photo = home.photos.find(({ id }) => id === JSON.parse(body).id);
    home.turn(photo);
    const { small, large, ...said } = photo;
    return json(response, 200, { photo: said });
  }

  home.turn = (photo) => {
    [photo.width, photo.height, photo.mark] = [photo.height, photo.width, `${photo.mark}'`];
  };

  function providerAnswer(op, url, body, response) {
    const ok = (data) => json(response, 200, { status: "ok", data });
    if (op === "events/stream") {
      response.writeHead(200, { "content-type": "text/event-stream" });
      home.streams.push(response);
      return response.write('event: library-events\ndata: {"schema":"elastos.library.events/v1","events":[]}\n\n');
    }
    if (op === "download/raw") {
      const photo = home.photos.find(({ id }) => id === url.searchParams.get("uri"));
      response.writeHead(200, { "content-type": "application/octet-stream", "content-disposition": `attachment; filename="${photo.name}"` });
      return response.end(photo.large);
    }
    if (op.startsWith("upload")) {
      if (op !== "upload") return json(response, 404, {});
      const uri = url.searchParams.get("uri");
      home.uploads.push(uri);
      return ok({ object: home.object({ ...whole({ name: uri.split("/").pop(), at: 1 }), id: uri }) });
    }
    const asked = JSON.parse(body.toString() || "{}");
    home.asked.push(`${op} ${asked.uri || ""}`.trim());
    if (op === "roots") {
      return ok({ roots: PLACES.map(([id, label, uri]) => ({ schema: "elastos.library.root/v1", id, label, uri, kind: "directory", metadata: id === "trash" ? { empty: false } : undefined })) });
    }
    if (op === "list") {
      return ok({ uri: asked.uri, objects: asked.uri === `${ROOT}/Pictures` ? home.photos.slice(0, 100).map(home.object) : [] });
    }
    const photo = home.photos.find(({ id }) => id === asked.uri);
    if (!photo) return json(response, 200, { status: "error", code: "library_error", message: "library object not found" });
    if (op === "read") {
      const send = () => ok({ object: home.object(photo), data: photo.large.toString("base64") });
      return home.late ? home.late.push(send) : send();
    }
    if (op === "trash" && asked.uri === home.refused) return json(response, 200, { status: "error", code: "library_error", message: "This photo is in use." });
    if (op === "trash") {
      home.photos = home.photos.filter((one) => one !== photo);
      home.tell();
    }
    return ok({ object: home.object(photo) });
  }

  home.listen = () => new Promise((resolve) => {
    home.server.listen(0, "127.0.0.1", () => {
      home.address = `http://127.0.0.1:${home.server.address().port}/apps/library/#home_token=photos-test`;
      resolve(home.address);
    });
  });
  home.close = () => {
    home.server.closeAllConnections();
    home.server.close();
  };
  return home;
}
