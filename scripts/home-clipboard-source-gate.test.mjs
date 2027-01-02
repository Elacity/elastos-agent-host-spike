import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { copyFileSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { spoken } from "./words.mjs";

const repoRoot = fileURLToPath(new URL("../", import.meta.url));
const chat = "scripts/fixtures/former-pages/chat-room/browser/chat-room.js";
// Any page that a Home has: the gate scans capsules/*/browser alone.
const page = "capsules/custody/browser/main.js";
// Every file the gate reads. The gate scans only capsules/*/browser, so this
// tree holds the one trusted host and the capsules that must use the client.
const files = [
  "scripts/home-clipboard-source-gate.mjs",
  "scripts/words.mjs",
  "scripts/words/pages.mjs",
  "scripts/words/rust.mjs",
  "scripts/words/sides.mjs",
  "words/en/library.json",
  "capsules/home/browser/home-clipboard-host.js",
  "capsules/home/browser/home-clipboard-client.js",
  "capsules/home/browser/home-clipboard-protocol.js",
  "capsules/browser/browser/browser.js",
  "capsules/wallet/browser/wallet.js",
  "capsules/wallet-walletconnect/browser/wallet-walletconnect.js",
  "scripts/fixtures/former-pages/library/browser/src/app.js",
  "scripts/fixtures/former-pages/library/browser/src/actions.js",
  "scripts/fixtures/former-pages/library/browser/src/dialog.js",
  "capsules/home/browser/settings/system.js",
  "scripts/fixtures/former-pages/assistant/browser/home-agent.js",
  "capsules/custody/browser/main.js",
  "capsules/home/browser/home-tabs.js",
  chat,
  "capsules/chat-room-ui/src/lib.rs",
];

function gate(t, change, file = chat) {
  const root = mkdtempSync(join(tmpdir(), "clipboard-gate-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  for (const file of files) {
    mkdirSync(dirname(join(root, file)), { recursive: true });
    copyFileSync(join(repoRoot, file), join(root, file));
  }
  if (change) {
    const source = spoken(readFileSync(join(root, file), "utf8"));
    const changed = change(source);
    assert.notEqual(changed, source, "the fixture change applies");
    writeFileSync(join(root, file), changed);
  }
  return spawnSync(process.execPath, [join(root, "scripts/home-clipboard-source-gate.mjs")], { encoding: "utf8" });
}

test("Chat's renewable Home Clipboard client passes the gate", (t) => {
  const result = gate(t);
  assert.equal(result.status, 0, result.stderr);
  assert.ok(JSON.parse(result.stdout).migrated_capsules.includes(chat));
});

for (const [name, change, message, file] of [
  ["a different target", (source) => source.replace('targetId: "chat-room"', 'targetId: "home"'), /fixed target binding/],
  ["a second target", (source) => source.replace('targetId: "chat-room",', 'targetId: "chat-room",\n        other: { targetId: "home" },'), /fixed target binding/],
  ["no client start", (source) => source.replaceAll("homeClipboard.start()", "homeClipboard.ready()"), /fixed target binding/],
  ["no canonical client", (source) => source.replaceAll("createHomeClipboardClient(", "createLocalClipboard("), /fixed target binding/],
  ["no policy for the copy of a tab", (source) => source.replace("homeClipboardValidWriteText(about.app, purpose, text)", "true"),
    /shared Clipboard policy/, "capsules/home/browser/home-tabs.js"],
  ["direct navigator.clipboard", (source) => source + "\nnavigator.clipboard.writeText('x');\n", /Only the trusted top-level Home Clipboard host/, page],
]) {
  test(`the gate refuses ${file ? "a page" : "Chat"} with ${name}`, (t) => {
    const result = gate(t, change, file);
    assert.notEqual(result.status, 0, result.stdout);
    assert.match(result.stderr, message);
  });
}
