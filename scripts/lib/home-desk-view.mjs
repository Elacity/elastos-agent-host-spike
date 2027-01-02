// The New Desktop's view for page tests: the program itself, and the one route
// of Home's gateway that leads to it. HOME_DESK_VIEW can name a copy of the build.
import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { createInterface } from "node:readline";
import { fileURLToPath } from "node:url";

const manifest = fileURLToPath(new URL("../../capsules/home-desk/Cargo.toml", import.meta.url));
const digest = (file) => createHash("sha256").update(readFileSync(file)).digest("hex");

// Let Cargo check the whole dependency graph before the page starts waiting.
// Its output directory can differ from the default, even with the same manifest.
function viewProgram() {
  const args = ["build", "--locked", "--message-format=json-render-diagnostics",
    "--manifest-path", manifest, "--example", "lines"];
  const result = spawnSync("cargo", args, { stdio: ["inherit", "pipe", "inherit"], encoding: "utf8", timeout: 120_000 });
  if (result.error) throw result.error;
  assert.equal(result.status, 0, "cargo build failed for the desktop view");
  const artifacts = result.stdout.split("\n").filter(Boolean).map(line => JSON.parse(line))
    .filter(row => row.reason === "compiler-artifact" && row.manifest_path === manifest
      && row.target.name === "lines" && row.target.kind.includes("example") && row.executable);
  assert.equal(artifacts.length, 1, "cargo must name one desktop view");
  const built = artifacts[0].executable;
  const hash = digest(built);
  const program = resolve(process.env.HOME_DESK_VIEW || built);
  if (program !== built) assert.equal(digest(program), hash, "HOME_DESK_VIEW differs from the current desktop view");
  return { program, hash };
}

function startView({ program, hash }) {
  assert.equal(digest(program), hash, "desktop view changed after the build");
  const child = spawn(program, [], { stdio: ["pipe", "pipe", "inherit"] });
  const waiting = [];
  const lines = createInterface({ input: child.stdout });
  let ended = false;
  lines.on("line", (line) => waiting.shift()(line));
  lines.once("close", () => {
    ended = true;
    for (const answer of waiting.splice(0)) answer(null);
  });
  return {
    tell: (message) => new Promise((resolve) => {
      if (ended) return resolve(null);
      waiting.push(resolve);
      child.stdin.write(`${message}\n`);
    }),
    end() {
      lines.close();
      child.kill();
    },
  };
}

export function createDeskView() {
  const built = viewProgram();
  // It starts when Home asks for it.
  let view = null;
  let gone = false;
  let revision = 0;
  const scenes = new Map();
  const waits = [];
  const say = () => { for (const wait of waits.splice(0)) wait(); };
  const desk = {
    // The newest scene of all.
    last: null,
    get gone() {
      return gone;
    },
    // Home starts it again after `stop`.
    start() {
      view ||= startView(built);
      gone = false;
    },
    // It ends by itself and knows nothing afterwards.
    stop() {
      view?.end();
      view = null;
      scenes.clear();
      gone = true;
      say();
    },
    end: () => desk.stop(),
    // {status, headers, body} for a request to /api/apps/home/desk.
    async answer(method, url, readBody) {
      const current = view;
      if (!current) return { status: method === "POST" ? 409 : 404 };
      if (method === "POST") {
        const message = await readBody();
        // A page that is loaded again cuts what it was sending. Home takes no such turn.
        if (!message) return { status: 400 };
        if (view !== current) return { status: 409 };
        const scene = await current.tell(message);
        if (view !== current) return { status: 409 };
        assert.notEqual(scene, null, "the desktop view ended before answering");
        assert.doesNotMatch(scene, /^\{"refused"/, scene);
        revision += 1;
        scenes.set(JSON.parse(message).home_desk.page, { revision, scene });
        desk.last = JSON.parse(scene);
        say();
        return { status: 204 };
      }
      const [page, after] = [url.searchParams.get("page"), Number(url.searchParams.get("after"))];
      const newer = () => view !== current || scenes.get(page)?.revision > after;
      const until = Date.now() + 900;
      while (!newer() && Date.now() < until) {
        await new Promise((resolve) => { waits.push(resolve); setTimeout(resolve, until - Date.now()); });
      }
      if (view !== current) return { status: 404 };
      if (!newer()) return { status: 204 };
      const { revision: number, scene } = scenes.get(page);
      return { status: 200, headers: { "content-type": "application/json", "x-elastos-desk-revision": String(number) }, body: scene };
    },
  };
  return desk;
}
