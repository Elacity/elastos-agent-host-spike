import assert from "node:assert/strict";
import { existsSync, readdirSync, readFileSync } from "node:fs";
import test from "node:test";

// Words of the machine room that a person does not need. A page may only lose
// some of them, so each place that still has one stands here with its text.
const WORDS = /\b(?:[Ii]nternet|[Nn]etworks?|[Cc]arrier|DIDs?)\b/;
const STILL = {};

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
  assert.deepEqual(texts("../scripts/fixtures/former-pages/marketplace/browser/marketplace.js").filter((text) => /\bnetworks?\b/i.test(text) && /[A-Z ]/.test(text)), []);
  assert.doesNotMatch(read("../scripts/fixtures/former-pages/marketplace/browser/marketplace.js"), /once the network/);
  assert.deepEqual(texts("home/browser/settings/system.js").filter((text) => /\bnetworks?\b/i.test(text) && /^[A-Z].* /.test(text)), []);
});

test("connection and transaction messages use Home's words in both languages", () => {
  for (const language of ["en", "de"]) {
    for (const area of ["chat-ui", "creator", "terminal", "webspace"]) {
      const catalogue = JSON.parse(read(`../words/${language}/${area}.json`));
      for (const [key, value] of Object.entries(catalogue)) {
        const text = JSON.stringify(value).replace(/\{+\w+\}+/g, "");
        assert.doesNotMatch(text, WORDS, `${language}: ${key}`);
      }
    }
    const market = JSON.parse(read(`../words/${language}/marketplace.json`));
    assert.doesNotMatch(market["marketplace.invalid_market_listing_item_network"], WORDS);
    assert.doesNotMatch(market["marketplace.the_network_refused_this_purchase_because_the"], WORDS);
    assert.doesNotMatch(market["marketplace.your_wallet_needs_a_little_eth_for_the"], WORDS);
    const wallet = JSON.parse(read(`../words/${language}/wallet.json`));
    const shared = JSON.parse(read(`../words/${language}/shared.json`));
    assert.ok(shared["shared.check_network"].toLowerCase().includes(wallet["wallet.chain"].toLowerCase()));
  }
});
