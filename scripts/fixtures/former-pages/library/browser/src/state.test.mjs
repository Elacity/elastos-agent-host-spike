import assert from "node:assert/strict";
import test from "node:test";

import { visibleObjectsForState } from "./state.js";

const shown = (names, query) => visibleObjectsForState({
  objects: names.map((name) => ({ name, uri: `localhost://Users/test/Documents/${name}`, kind: "file", mime: "" })),
  objectsVersion: 1, query, showHidden: false, sort: "name", sortOrder: "asc",
}).map((object) => object.name);

test("Library finds a file however its letters are written", () => {
  for (const name of ["Rechnung März.pdf", "한글.txt", "パーティー.jpg", "Tiếng Việt.txt"]) {
    const [word] = name.split(/[ .]/).slice(-2);
    for (const written of [name.normalize("NFC"), name.normalize("NFD")]) {
      for (const typed of [word.normalize("NFC"), word.normalize("NFD"), ` ${word.toUpperCase()}`]) {
        assert.deepEqual(shown([written, "other.txt"], typed), [written], `${name}: ${typed}`);
      }
    }
  }
  assert.deepEqual(shown(["ＡＢＣ.txt", "ﾃｽﾄ.txt"], "テスト"), ["ﾃｽﾄ.txt"], "half and full width");
  assert.deepEqual(shown(["März.pdf"], "Marz"), [], "another letter is another name");
});
