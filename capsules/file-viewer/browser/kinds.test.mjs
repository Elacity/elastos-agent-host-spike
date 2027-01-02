import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";
import { EXTENSIONS, extensionOf, isReadingView, kindInWords, kindOf } from "./kinds.js";

test("the app opens exactly what its manifest says", async () => {
  const manifest = JSON.parse(await readFile(new URL("../capsule.json", import.meta.url), "utf8"));
  const [{ accepts: [{ extensions }] }] = [manifest.interfaces[0].methods[0].input_schema];
  assert.deepEqual(EXTENSIONS.map((name) => `.${name}`), extensions);
  assert.equal(new Set(EXTENSIONS).size, EXTENSIONS.length, "no ending has two kinds");
  // Documents, Archive and the games have these.
  for (const taken of ["md", "txt", "zip", "tar", "gba"]) assert.equal(EXTENSIONS.includes(taken), false, taken);
});

test("the ending of a name decides the kind", () => {
  assert.equal(extensionOf("Rent.2027.PDF"), "pdf");
  assert.deepEqual(["pdf", "", ".", ".pdf", "a.", null].map(extensionOf), ["", "", "", "pdf", "", ""]);
  assert.deepEqual(["A.PDF", "b.heic", "c.mkv", "d.opus", "e.tsv", "f.docx", "g.odp", "h.json", "i.doc", "j.exe"].map(kindOf),
    ["pdf", "picture", "film", "sound", "table", "words", "slides", "text", "", ""]);
  assert.deepEqual(["A.pdf", "e.csv", "i.doc"].map(kindInWords), ["PDF", "Table", "File"]);
  assert.deepEqual(["a.csv", "a.xlsx", "a.docx", "a.odp", "a.pdf"].map(isReadingView), [false, true, true, true, false]);
});
