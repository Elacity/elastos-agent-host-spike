import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync, readdirSync } from "node:fs";
import { validHostedReceipt, validIsolationClaims, HOSTED_RECEIPT_MAX_AGE_MS } from "./website-claims.mjs";

const origin = "https://elastos.example";
const observedAt = "2026-09-10T12:00:00Z";
const now = Date.parse("2026-09-10T13:00:00Z");
const hostedReceipt = {
  status: "verified", version: "0.7.0-dev", source_commit: "b".repeat(40), source_tree: "c".repeat(40),
  binary_sha256: "a".repeat(64), components_sha256: "d".repeat(64),
  home_index_sha256: "e".repeat(64), site_index_sha256: "f".repeat(64),
  observed_at: observedAt, target: `${origin}/`, evidence: "/claims.json",
};

const expected = { ...hostedReceipt };
const valid = (receipt, target = origin, time = now, artifacts = expected) => validHostedReceipt(receipt, target, time, artifacts);

test("a hosted version requires its own complete dated deployment receipt", () => {
  for (const hosted of [null, { status: "unverified" }, { status: "verified", version: "0.7.1" }]) {
    assert.equal(valid(hosted), false);
  }
  assert.equal(valid(hostedReceipt), true);
  for (const key of Object.keys(hostedReceipt)) {
    const incomplete = { ...hostedReceipt };
    delete incomplete[key];
    assert.equal(valid(incomplete), false, key);
  }
});

test("a hosted receipt belongs to the exact server and its own evidence file", () => {
  for (const value of ["https://another.example", "http://elastos.example", undefined]) {
    assert.equal(validHostedReceipt(hostedReceipt, value, now, expected), false);
  }
  for (const evidence of ["https://another.example/claims.json", "//another.example/claims.json", "/claims.json?old", "/release.json"]) {
    assert.equal(valid({ ...hostedReceipt, evidence }), false);
  }
});

test("future observations and malformed source/artifact identities remain unverified", () => {
  for (const change of [
    { observed_at: "2026-09-11T12:00:00Z" }, { observed_at: "invalid" },
    { observed_at: "2026-02-31T12:00:00Z" }, { observed_at: "2026-09-09T24:00:00Z" },
    { observed_at: "2026-09-10" }, { source_tree: "bad" }, { source_commit: "bad" },
    { binary_sha256: "bad" }, { components_sha256: "bad" }, { home_index_sha256: "bad" },
    { site_index_sha256: "bad" }, { version: "latest" }, { version: ["0.7.0-dev"] }, { status: "unverified" },
  ]) assert.equal(valid({ ...hostedReceipt, ...change }), false);
});


test("expired receipts and identities outside accepted installation stay unverified", () => {
  const observed = Date.parse(observedAt);
  assert.equal(valid(hostedReceipt, origin, observed + HOSTED_RECEIPT_MAX_AGE_MS), true);
  assert.equal(valid(hostedReceipt, origin, observed + HOSTED_RECEIPT_MAX_AGE_MS + 1), false);
  assert.equal(valid(hostedReceipt, origin, NaN), false);
  assert.equal(validHostedReceipt(hostedReceipt, origin, now), false);
  assert.equal(valid({ ...hostedReceipt, fully_isolated: true }), false);
  for (const key of ["version", "source_commit", "source_tree", "binary_sha256", "components_sha256", "home_index_sha256", "site_index_sha256"]) {
    const mismatch = { ...expected, [key]: key === "version" ? "0.7.1" : "1".repeat(key.startsWith("source_") ? 40 : 64) };
    assert.equal(valid(hostedReceipt, origin, now, mismatch), false, key);
    const incomplete = { ...expected };
    delete incomplete[key];
    assert.equal(valid(hostedReceipt, origin, now, incomplete), false, key);
  }
});

test("isolation claims refuse stronger guarantees than the source boundary", () => {
  const facts = JSON.parse(readFileSync(new URL("../website/elastos/claims.json", import.meta.url)));
  assert.equal(validIsolationClaims(facts.isolation), true);
  for (const [key, value] of Object.entries({ apps: "all-wasm", home: "delegation-only", providers: "fully-confined", stolen_device_key: "new-identity", stored_keys: "hardware-protected", seed_operator: "cannot-read", proof: "live-accepted", host_protection: "lock-encrypts-all-host-data", protection_target: "host-root-out-of-scope", hosted_use: "private-hosted-wallets" })) {
    assert.equal(validIsolationClaims({ ...facts.isolation, [key]: value }), false, key);
  }
  for (const key of Object.keys(facts.isolation)) {
    const incomplete = { ...facts.isolation };
    delete incomplete[key];
    assert.equal(validIsolationClaims(incomplete), false, key);
  }
  assert.equal(validIsolationClaims({ ...facts.isolation, fully_isolated: true }), false);
});

const repo = new URL("../", import.meta.url);
const publicText = (path) => readFileSync(new URL(path, repo), "utf8");

test("the website says what this version does", () => {
  const html = publicText("website/elastos/index.html");
  const section = (id) => html.slice(html.indexOf(`id="${id}"`), html.indexOf("</section>", html.indexOf(`id="${id}"`)));
  assert.match(section("explore"), /A Home passphrase protects your private files and Wallet\. Nobody can reset it/);
  assert.match(section("first-steps"), /Home asks for a passphrase/);
  assert.match(section("status"), /What works in 3\.0/);
  assert.match(section("isolation"), /Until the owner sets a Home passphrase, a complete data-folder copy contains the keys/);
  assert.doesNotMatch(html, /no password|write documents|only the model provider|in 2\.0\.0/i);
});

test("no public text names a branch of our work", () => {
  const docs = readdirSync(new URL("docs/", repo)).filter((name) => name.endsWith(".md")).map((name) => `docs/${name}`);
  assert.ok(docs.includes("docs/RELEASE_3.0.md"));
  const named = [...docs, "README.md", "SECURITY.md", "website/elastos/index.html", "website/elastos/claims.json"]
    .filter((path) => /(?<![.\w/])claude\/[a-z0-9]/.test(publicText(path)));
  assert.deepEqual(named, []);
});

test("people see host requirements before they install Home or build an app", () => {
  const home = publicText("website/elastos/index.html");
  for (const path of ["website/elastos/index.html", "website/elastos/developers/start.html"]) {
    const page = publicText(path);
    const install = page.indexOf("curl -fsSL");
    assert.ok(install > 0, path);
    const before = page.slice(0, install);
    for (const requirement of [/Apple silicon/, /Linux 6\.2 or newer/, /Landlock/]) {
      assert.match(before, requirement, path);
    }
  }
  assert.match(home, /Browser[^<]*Linux ARM64[^<]*KVM/);
  assert.match(home.slice(0, home.indexOf('id="get-first"')), /class="action-note">[^<]*Apple silicon[^<]*Landlock/);
  assert.doesNotMatch(publicText("website/elastos/site.js"), /Every other Linux|For every Mac/i);
  assert.doesNotMatch(publicText("website/elastos/developers/start.html"), /takes a minute or two/i);
  assert.doesNotMatch(home, /any website|first (?:app|one) in ten minutes/i);
});

test("the developer pages distinguish the timed script and the test chain from a person's results", () => {
  const start = publicText("website/elastos/developers/start.html");
  assert.doesNotMatch(start, /Your first app in ten minutes/i);
  assert.match(start, /script[^<.]*ten minutes/i);
  assert.match(publicText("website/elastos/developers/paid.html"), /test chain/i);
});
