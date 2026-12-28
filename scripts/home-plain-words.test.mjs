import assert from "node:assert/strict";
import { existsSync, readdirSync, readFileSync } from "node:fs";
import test from "node:test";

// Words of the machine room that a person does not need. A page may only lose
// some of them, so each place that still has one stands here with its text.
const WORDS = /\b(?:[Ii]nternet|[Nn]etworks?|[Cc]arrier|DIDs?)\b/;
const STILL = {
  inbox: [
    "Turn off internet access for WalletConnect? Any wallet connected through it disconnects from this Home. Scan a new QR code to connect again.",
    "Turn off internet access",
  ],
};

const root = new URL("../capsules/", import.meta.url);
const read = (path) => readFileSync(new URL(path, root), "utf8");

// What a page shows before any code runs: its texts and its named attributes.
function shown(html) {
  const page = html.replace(/<!--[\s\S]*?-->|<(script|style)\b[\s\S]*?<\/\1>/g, "");
  return [...page.matchAll(/>([^<]+)<|\s(?:aria-label|placeholder|title|alt)="([^"]*)"/g)]
    .map((found) => (found[1] ?? found[2]).trim().replace(/\s+/g, " ")).filter(Boolean);
}

test("pages use words that a person knows", () => {
  const found = {};
  for (const app of readdirSync(root)) {
    if (!existsSync(new URL(`${app}/browser/`, root))) continue;
    for (const file of readdirSync(new URL(`${app}/browser/`, root)).filter((name) => name.endsWith(".html"))) {
      const words = shown(read(`${app}/browser/${file}`)).filter((text) => WORDS.test(text));
      if (words.length) found[app] = [...(found[app] ?? []), ...words];
    }
  }
  assert.deepEqual(found, STILL);
});

test("System and Marketplace call a chain a chain", () => {
  const texts = (path) => [...read(path).matchAll(/"((?:[^"\\\n]|\\.)*)"/g)].map((found) => found[1]);
  assert.deepEqual(texts("marketplace/browser/marketplace.js").filter((text) => /\bnetworks?\b/i.test(text) && /[A-Z ]/.test(text)), []);
  assert.doesNotMatch(read("marketplace/browser/marketplace.js"), /once the network/);
  assert.deepEqual(texts("system/browser/system.js").filter((text) => /\bnetworks?\b/i.test(text) && /^[A-Z].* /.test(text)), []);
});
