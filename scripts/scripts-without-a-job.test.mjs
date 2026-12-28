// A script that no job runs guards nothing, and people go on repairing and
// citing it. Each script is named by a job, a gate, the program or another
// script that one of them reaches, or it is on the list beside this file. That
// list only gets shorter: give a script a job or delete it, then take its line
// out. Documents do not count, because a document runs nothing.
import assert from "node:assert/strict";
import { readdirSync, readFileSync, statSync } from "node:fs";
import { basename } from "node:path";
import { fileURLToPath } from "node:url";
import test from "node:test";

const root = fileURLToPath(new URL("../", import.meta.url));
const LIST = "scripts/scripts-without-a-job.txt";
const HOMES = ["scripts/", "elastos/scripts/", "deploy/"];
const RUNNABLE = /\.(?:mjs|js|py|sh)$/;
const TEXT = /\.(?:rs|js|mjs|cjs|ts|py|sh|json|toml|ya?ml|html|txt)$|(?:^|\/)[^./]+$/;
// Python imports a file by its name without the ending, before the first dot.
const IMPORTS = /^[ \t]*(?:from[ \t]+[\w.]+(?=[ \t]+import\b)|import[ \t][^#\n]*)/gm;
const SKIPPED = /^(?:docs|evidence|target.*|node_modules|__pycache__|\.git|handoff)$/;
// These two run every file of a pattern.
const SUITE = "scripts/test-behaviour.sh";
const PATHS = "scripts/v3-acceptance/run.py";

/** The text files of the repository that can name a script. */
function* files(folder = "") {
  for (const entry of readdirSync(root + folder, { withFileTypes: true })) {
    const path = folder + entry.name;
    if (entry.isDirectory()) {
      if (!SKIPPED.test(entry.name)) yield* files(`${path}/`);
    } else if (entry.isFile() && TEXT.test(path) && statSync(root + path).size < 4_000_000) {
      yield path;
    }
  }
}

/** The scripts that nothing reaches. `texts` maps a path to its text. */
function withoutJob(texts) {
  const inside = (path) => HOMES.some((home) => path.startsWith(home));
  const byName = new Map();
  for (const path of texts.keys()) if (inside(path)) byName.set(basename(path), [...byName.get(basename(path)) ?? [], path]);
  const reached = new Set();
  const next = [...texts.keys()].filter((path) => !inside(path));
  const reach = (paths) => {
    for (const path of paths) if (!reached.has(path)) { reached.add(path); next.push(path); }
  };
  while (next.length) {
    const path = next.pop();
    for (const [name] of texts.get(path).matchAll(/[A-Za-z0-9_][\w.-]*\w/g)) reach(byName.get(name) ?? []);
    if (path.endsWith(".py")) for (const [line] of texts.get(path).matchAll(IMPORTS)) {
      for (const [name] of line.matchAll(/(?<![\w.])\w+/g)) reach(byName.get(`${name}.py`) ?? []);
    }
    const patterns = path === SUITE ? texts.get(path).match(/[\w./-]+\*[\w.*/-]*/g) ?? []
      : path === PATHS ? ["scripts/v3-acceptance/path-*.py"] : [];
    for (const pattern of patterns) {
      const rule = new RegExp(`^${pattern.replaceAll(".", "\\.").replaceAll("*", "[^/]*")}$`);
      reach([...texts.keys()].filter((file) => inside(file) && rule.test(file)));
    }
  }
  return [...texts.keys()].filter((path) => inside(path) && RUNNABLE.test(path) && !reached.has(path)).sort();
}

test("a script counts when a job reaches it, also through another script or a pattern", () => {
  const texts = new Map(Object.entries({
    ".github/workflows/ci.yml": "run: bash scripts/test-behaviour.sh",
    "scripts/test-behaviour.sh": "exec node scripts/run.mjs scripts/*.test.mjs scripts/named.mjs",
    "scripts/run.mjs": "", "scripts/a.test.mjs": 'import "./lib/helper.mjs"', "scripts/named.mjs": "",
    "scripts/lib/helper.mjs": "", "scripts/lib/b.test.mjs": "",
    "scripts/alone.mjs": "alone.mjs names itself and pair.py", "scripts/pair.py": "alone.mjs",
  }));
  assert.deepEqual(withoutJob(texts), ["scripts/alone.mjs", "scripts/lib/b.test.mjs", "scripts/pair.py"]);
});

test("a Python file with a job gives one to the files it imports, and to no other name in it", () => {
  const texts = new Map(Object.entries({
    justfile: "python3 scripts/paths.py",
    "scripts/paths.py": "import os.fifth, first as one, second\nfrom third import build  # not fourth\nprint('fifth')\n",
    "scripts/first.py": "", "scripts/second.py": "", "scripts/third.py": "    from sixth import late",
    "scripts/fourth.py": "import seventh", "scripts/fifth.py": "", "scripts/sixth.py": "", "scripts/seventh.py": "",
  }));
  assert.deepEqual(withoutJob(texts), ["scripts/fifth.py", "scripts/fourth.py", "scripts/seventh.py"]);
});

test("every script has a job, or is on the list that only gets shorter", () => {
  const texts = new Map();
  for (const path of files()) if (path !== LIST) texts.set(path, readFileSync(root + path, "utf8"));
  assert.ok(texts.has(".github/workflows/ci.yml") && texts.has("justfile"), "the jobs were read");
  const listed = readFileSync(root + LIST, "utf8").split("\n").filter((line) => line && !line.startsWith("#"));
  const alone = withoutJob(texts);
  assert.deepEqual(alone.filter((path) => !listed.includes(path)), [], "nothing runs these: give each a job, or delete it");
  assert.deepEqual(listed.filter((path) => !alone.includes(path)), [], `these have a job now or are gone: take them out of ${LIST}`);
});
