import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { readdirSync, readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

// index.html loads home-shell-host.js with type="module", and the browser
// refuses the whole module graph on one module-only early error. The other
// tests import single helpers, so a parse error in the host would go unseen.
const here = dirname(fileURLToPath(import.meta.url));

function moduleParse(source) {
  return spawnSync(process.execPath, ["--input-type=module", "--check"], {
    input: source,
    encoding: "utf8",
    timeout: 30_000,
  });
}

const scripts = readdirSync(here)
  .filter((name) => /\.m?js$/.test(name) && !name.endsWith(".test.mjs"))
  .sort();

test("the checker parses as a module, not as a classic script", () => {
  // `with` is legal in a classic script and an early error in a module.
  const result = moduleParse("const scope = {};\nwith (scope) {}\n");
  assert.ifError(result.error);
  assert.notEqual(result.status, 0);
  assert.match(result.stderr, /SyntaxError/);
  // A duplicate lexical name beside a parameter is refused too.
  const duplicate = moduleParse("async function f({ text }) { const text = 1; return text; }\n");
  assert.notEqual(duplicate.status, 0);
  assert.match(duplicate.stderr, /Identifier 'text' has already been declared/);
});

test("the Home module entry point is among the checked scripts", () => {
  const html = readFileSync(join(here, "index.html"), "utf8");
  const entries = [...html.matchAll(/<script\b[^>]*\btype="module"[^>]*\bsrc="\.\/([^"?]+)/g)].map((m) => m[1]);
  assert.ok(entries.includes("home-shell-host.js"), entries.join(", "));
  for (const entry of entries) assert.ok(scripts.includes(entry), entry);
});

for (const name of scripts) {
  test(`${name} parses as an ES module`, () => {
    const result = moduleParse(readFileSync(join(here, name), "utf8"));
    assert.ifError(result.error);
    assert.equal(result.status, 0, `${name}:\n${result.stderr}`);
  });
}
