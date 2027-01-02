// A release and a source Home each install one version of Chat.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { existsSync, readFileSync, readdirSync } from "node:fs";
import test from "node:test";
import { pageStart } from "../capsules/home/browser/home-screen-frames.js";

const root = new URL("../", import.meta.url);
const at = (path) => new URL(path, root);
const read = (path) => readFileSync(at(path), "utf8");
const release = read("scripts/publish-release.sh");

/** One function of an installer, on its own. */
function part(name, source = release) {
  const found = source.match(new RegExp(`^${name}\\(\\) \\{\\n[\\s\\S]*?^\\}\\n`, "m"));
  assert.ok(found, `the installer has ${name}`);
  return found[0];
}

for (const [selector, source] of [["resolve_capsule_dir", release], ["app_source_dir", read("scripts/setup-source-home.sh")]]) {
  test(`${selector} always selects the Chat component`, () => {
    const script = `${part(selector, source)}\n${selector} "$1"`;
    function folder(capsule, chat) {
      const env = { PATH: process.env.PATH, ROOT: ".", ...(chat === undefined ? {} : { ELASTOS_CHAT: chat }) };
      return execFileSync("bash", ["-c", script, "bash", capsule], { cwd: root, env, encoding: "utf8" }).trim().replace(/^\.\//, "");
    }
    assert.equal(folder("chat-room"), "capsules/chat-room/app");
    assert.equal(folder("chat-room", ""), "capsules/chat-room/app");
    assert.equal(folder("chat-room", "page"), "capsules/chat-room/app");
    assert.equal(folder("chat-room", "app"), "capsules/chat-room/app");
    assert.equal(folder("people", "app"), "capsules/_next/people");
    assert.equal(folder("chat-room", "both"), "capsules/chat-room/app");
  });
}

test("the page for guests goes along with the app", () => {
  assert.match(part("stage_wasm_capsule"), /"\$capsule_name" == chat-room && -d "\$\{capsule_dir\}\/guest"/);
  assert.deepEqual(readdirSync(at("capsules/chat-room/app/guest")).sort(), ["guest.css", "guest.js", "index.html", "words.js"]);
});

test("the app and the page are the same app to Home, and the app names what it needs", () => {
  const page = JSON.parse(read("scripts/fixtures/former-pages/chat-room/capsule.json"));
  const app = JSON.parse(read("capsules/chat-room/app/capsule.json"));
  for (const same of ["name", "role", "window_policy", "type", "author"]) {
    assert.deepEqual(app[same], page[same], same);
  }
  // The app says more about each method than its page did: what goes in and what
  // comes out. Which methods there are, and what they may do, is the same.
  const rights = (manifest) => manifest.interfaces.map((one) => ({
    ...one,
    methods: one.methods.map(({ description, input_schema, output_schema, ...method }) => {
      assert.ok(description, method.id);
      return method;
    }),
  }));
  assert.deepEqual(rights(app), rights(page));
  assert.equal(app.execution, "component");
  assert.deepEqual(app.asks, [
    { resource: "localhost://chat/app/*", actions: ["read", "write"] },
    // The most that Home may hand over: one file, when the person picks it.
    // The app itself asks for none, which the next test holds it to.
    { resource: "localhost://Users/self/*", actions: ["read"] },
  ]);
  assert.equal(app.capabilities, undefined);
  for (const [name, digest] of Object.entries(app.wit_interfaces)) {
    const [, short, version] = name.match(/^elastos:([a-z]+)@([0-9.]+)$/);
    const file = readFileSync(at(`elastos/wit/packages/${short}-${version}/package.wit`));
    assert.equal(createHash("sha256").update(file).digest("hex"), digest, name);
  }
  for (const size of [32, 64, 128, 256]) {
    const icon = (dir) => readFileSync(at(`${dir}/icons/icon-${size}.png`));
    assert.ok(icon("capsules/chat-room/app").equals(icon("scripts/fixtures/former-pages/chat-room/browser")), `the icon of ${size}`);
  }
});

/** Every file of the program, and none of its tests. */
const sourcesOfTheApp = () => readdirSync(at("capsules/chat-room/app/src"), { recursive: true })
  .filter((name) => name.endsWith(".rs") && !name.startsWith("tests"));

test("the app asks Home for its own right and for nothing else", () => {
  const sources = sourcesOfTheApp();
  const asked = sources.flatMap((name) => read(`capsules/chat-room/app/src/${name}`).match(/\.allow\([^,]+/g) || []);
  assert.deepEqual(asked, [".allow(EVERYTHING", ".allow(EVERYTHING"]);
  assert.match(read("capsules/chat-room/app/src/run.rs"), /const EVERYTHING: &str = "localhost:\/\/chat\/app\/\*";/);
});

test("Chat opens People and Library where its page did, and no other app names a place", () => {
  const did = "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK";
  const cid = "bafybeigdyrzt5sfp7udm7hu76uh7y26nf3w2pz3hftb5xg3mh5g4xq7y5u";
  const uri = "localhost://Users/me/Documents";
  assert.deepEqual(pageStart("chat-room", "people", { did }), { did });
  assert.deepEqual(pageStart("chat-room", "library", { uri }), { uri });
  const file = { objectUri: `${uri}/a.txt`, action: "open" };
  assert.deepEqual(pageStart("chat-room", "library", file), file);
  // Chat and Home take a shared file by either of its two kinds of name.
  const older = "QmYwAPJzv5CZsnA625s3Xf2nemtYgPpHdWEz79ojWnPbdG";
  for (const file of [cid, older]) {
    const start = { cid: file, size: "9", name: "a.pdf" };
    assert.deepEqual(pageStart("chat-room", "library", start), start);
  }
  for (const [from, target, start] of [
    ["kit", "people", { did }], ["kit", "library", { uri }], ["chat-room", "wallet", { uri }],
    ["chat-room", "people", { did: `${did} ` }], ["chat-room", "people", { did, uri }], ["chat-room", "people", null],
    ["chat-room", "library", { uri: "https://a.example" }], ["chat-room", "library", { cid: "../x" }],
    ["chat-room", "library", { ...file, action: "delete" }], ["kit", "library", file],
    ["chat-room", "library", { ...file, objectUri: "https://a.example" }],
    ["chat-room", "library", { cid, name: "a\nb" }], ["chat-room", "library", { cid, mode: "pick" }],
    ["chat-room", "library", { cid: older.slice(0, 45) }], ["chat-room", "library", { cid: `${older}/a` }],
    ["chat-room", "inbox", { notification_id: "x" }],
  ]) assert.deepEqual(pageStart(from, target, start), {}, JSON.stringify([from, target, start]));
});

test("no words of a computer stand on a screen", () => {
  const source = sourcesOfTheApp().map((name) => read(`capsules/chat-room/app/src/${name}`)
    .split(/#\[cfg\(test\)\]\nmod tests \{/)[0]).join("\n");
  const words = [...source.matchAll(/"((?:[^"\\]|\\.)*)"/g)].map(([, text]) => text).filter((text) => text.includes(" "));
  assert.ok(words.length > 100);
  for (const text of words) {
    assert.doesNotMatch(text, /\b(internet|network|carrier)\b/i, text);
    assert.doesNotMatch(text, /\bDID\b/, text);
  }
});

test("Chat has only its component and the separate guest page", () => {
  assert.equal(existsSync(at("capsules/chat-room/browser")), false);
  assert.equal(existsSync(at("capsules/chat-room/capsule.json")), false);
  assert.ok(existsSync(at("capsules/chat-room/app/guest/index.html")));
});
