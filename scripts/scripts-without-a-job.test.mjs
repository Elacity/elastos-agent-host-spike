// A script that no job runs guards nothing, and people go on repairing and
// citing it. Each script is named by a job, a gate, the program or another
// script that one of them reaches, or it is on the list beside this file. That
// list only gets shorter: give a script a job or delete it, then take its line
// out. The separate test below counts commands, including the executable
// examples that the developer journey takes from the pages.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { existsSync, readdirSync, readFileSync, statSync } from "node:fs";
import { basename, dirname, join, matchesGlob } from "node:path";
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

const texts = new Map();
for (const path of files()) if (path !== LIST) texts.set(path, readFileSync(root + path, "utf8"));

test("every script has a job, or is on the list that only gets shorter", () => {
  assert.ok(texts.has(".github/workflows/ci.yml") && texts.has("justfile"), "the jobs were read");
  const listed = readFileSync(root + LIST, "utf8").split("\n").filter((line) => line && !line.startsWith("#"));
  const alone = withoutJob(texts);
  assert.deepEqual(alone.filter((path) => !listed.includes(path)), [], "nothing runs these: give each a job, or delete it");
  assert.deepEqual(listed.filter((path) => !alone.includes(path)), [], `these have a job now or are gone: take them out of ${LIST}`);
});

function* exampleGates(texts) {
  const nightly = texts.get(".github/workflows/examples-nightly.yml") ?? "";
  for (const [, gate] of nightly.matchAll(/^ +-[^#\n]+run: "bash (examples\/[^ ]+?\/verify\.sh)\b/gm)) {
    yield gate;
  }
}

// A mention can give a helper a job, but only a test command runs a suite.
function gateTests(texts, behaviour) {
  const run = new Set(behaviour);
  function commands(text, folder = ".") {
    for (const line of text.split("\n")) {
      const call = line.match(/^\s*(?:run: +)?(?:\w+=\S+ +)*(?:python3|"\$python"|tests|node (?:--test|scripts\/run-node-tests\.mjs)) +([^#]+)/);
      if (!call) continue;
      for (const arg of call[1].split(/\s+/)) {
        const path = arg.replaceAll('"', "").replace(/^\$\{(?:VIEWER|KIT)_DIR\}/, folder)
          .replace(/^(?:\.\.\/)+scripts\//, "scripts/");
        if (!/\.(py|mjs)$/.test(path)) continue;
        if (path.includes("*")) {
          for (const file of texts.keys()) if (matchesGlob(file, path)) run.add(file);
        } else run.add(join(path));
        if (path.endsWith(".py") && !path.endsWith("/run-python-tests.py")) break;
      }
    }
  }
  commands(texts.get("scripts/test-source-gate.sh"));
  for (const [file, text] of texts) if (file.startsWith(".github/workflows/")) commands(text);
  for (const gate of exampleGates(texts)) {
    commands(texts.get(gate), dirname(gate));
  }

  // The release suite runs two child processes and loads its siblings with unittest.
  const release = "scripts/release-platform-input-test.py";
  if (run.has(release)) {
    const suite = texts.get(release);
    const child = /^ +script = Path\(__file__\)\.with_name\("([^"]+)"\)\.resolve\(\)\s*(?:#[^\n]*\s*)*result = timeouts\.run_subprocess\(\s*\[sys\.executable, [^\n]*str\(script\)/gm;
    for (const [, file] of suite.matchAll(child)) run.add("scripts/" + file);
    const siblings = suite.match(/def load_tests\([\s\S]*?for name in \(([^)]+)\):/)?.[1] ?? "";
    if (suite.includes("tests.addTests(loader.loadTestsFromModule(sibling,")) {
      for (const [, file] of siblings.matchAll(/"([^"]+-test\.py)"/g)) run.add("scripts/" + file);
    }
  }
  const server = texts.get("elastos/crates/elastos-server/src/server_infra.rs");
  const driver = server.match(/^ +let driver = "([^"]+\.test\.py)";/m);
  if (driver && server.includes("{scripts}/{driver}' --provider")) run.add("scripts/" + driver[1]);
  return run;
}

// The Rust jobs use a working directory, a manifest, or the capsule lockfile loop.
function* cargoTests(texts) {
  const ci = (texts.get(".github/workflows/ci.yml") ?? "").replaceAll("\\\n", "");
  for (const step of ci.split(/^      - /m)) {
    const folder = step.match(/^ *working-directory: ([\w./-]+)$/m)?.[1];
    const run = step.split(/^ *run: /m)[1] ?? "";
    for (const [, args] of run.matchAll(/^ *(?:python3 -I \S+\/repeat-failed-test\.py |RUST_TEST_THREADS=\d+ )?cargo test\b(.*)/gm)) {
      const dir = args.match(/ --manifest-path ([\w./-]+)\/Cargo.toml/)?.[1] ?? folder;
      if (dir) yield [dir, args];
    }
    const loop = run.match(/^ +for lock in ([^;]+); do\n([\s\S]*?)^ +done/m);
    const test = loop?.[2].match(/^ +\(cd "\$capsule" && [^#\n]*?cargo test\b([^)]*)\)/m);
    if (test) {
      const patterns = loop[1].split(" ");
      for (const file of texts.keys()) if (file.endsWith("/Cargo.toml")) {
        const lock = join(dirname(file), "Cargo.lock");
        if (patterns.some(pattern => matchesGlob(lock, pattern)) && existsSync(root + lock)) yield [dirname(file), test[1]];
      }
    }
  }
  for (const gate of exampleGates(texts)) {
    const folder = dirname(gate), script = texts.get(gate).replaceAll("\\\n", "");
    for (const [, args] of script.matchAll(/^ *(?:CARGO_TERM_COLOR=never )?cargo test\b(.*)/gm)) {
      const path = args.match(/ --manifest-path "([^"]+)"/)?.[1];
      if (path === "$here/$crate/Cargo.toml") {
        const crates = script.match(/^for crate in ([^;]+); do/m)[1];
        for (const crate of crates.split(" ")) yield [join(folder, crate), args];
      } else if (path) {
        yield [dirname(join(path.replace(/^\$\{(?:VIEWER|KIT)_DIR\}/, folder))), args];
      } else {
        yield [/ -p (?:archive|docs)-bus2-/.test(args) ? join(folder, "bus2") : folder, args];
      }
    }
  }
}

// Count only known whole-target commands. A name on either side of -- filters tests.
function wholeTarget(dir, args) {
  if (/--(?:list|no-run|exact|ignored)\b/.test(args)) return false;
  // CI checks that the other job runs exactly the tests skipped here.
  if (dir === "elastos" && args.trim() === "--locked -p elastos-server --lib -- $(bash ../scripts/server-suite-halves.sh skips)") return true;
  // " || failed=1" goes on with the next command and makes the job red at its end, as the policy test holds. It also
  // holds that the one test left out here runs in test-elastos-linked.
  const words = args.split(/\s+\|/)[0].replace(/ -- --skip linked_path_native_journeys_use_cargo_builds$/, "").match(/\S+/g) ?? [];
  for (let i = 0; i < words.length; i++) {
    const word = words[i];
    if (word === "--") return words.slice(i + 1).every(arg => arg === "--nocapture" || arg === "2>&1");
    if (/^(?:-p|--(?:manifest-path|exclude|test|bin|features|color))$/.test(word)) i++;
    else if (!/^--(?:locked|offline|no-fail-fast|workspace|lib|bins|no-default-features)$/.test(word)) return false;
  }
  return true;
}

// Start at Cargo targets. A mod in another loose file cannot give a test a home.
function rustTree(texts, pages) {
  const found = new Set();
  function visit(file, base = dirname(file)) {
    if (!texts.has(file) || found.has(file)) return;
    found.add(file);
    const source = texts.get(file);
    for (const [, path] of source.matchAll(/^\s*include!\("([^"]+\.rs)"\)/gm)) visit(join(dirname(file), path));
    // rustfmt indents a child of an inline module one level further.
    const parents = [];
    const declaration = /^( *)(?:#\[path = "([^"]+)"\]\s*(?:(?:\/\/|#\[).*?\n\s*)*)?(?:pub(?:\([^)]+\))? +)?mod (\w+) *([;{])/gm;
    for (const [, indent, path, name, end] of source.matchAll(declaration)) {
      while (parents.length && parents.at(-1).indent >= indent.length) parents.pop();
      const child = join(parents.at(-1)?.dir ?? base, name);
      if (end === "{") parents.push({ indent: indent.length, dir: child });
      else if (path) visit(join(dirname(file), path));
      else {
        visit(child + ".rs", child);
        visit(child + "/mod.rs");
      }
    }
  }
  // Projects with all of their targets, and those with every target but the library.
  const projects = new Set(), programs = new Set();
  for (const [dir, args] of cargoTests(texts)) {
    if (!wholeTarget(dir, args)) continue;
    const manifest = texts.get(join(dir, "Cargo.toml"));
    if (!manifest) continue;
    const members = manifest.match(/^members\s*=\s*\[([^\]]*)\]/m)?.[1] ?? "";
    const pkg = args.match(/ -p ([\w-]+)/)?.[1], left = args.match(/ --exclude ([\w-]+)/)?.[1];
    const all = pkg || args.includes("--workspace");
    const defaults = manifest.match(/^default-members\s*=\s*\[([^\]]*)\]/m)?.[1];
    const selected = all ? members : defaults ?? (manifest.includes("[package]") ? "" : members);
    const dirs = all || defaults === undefined ? [dir] : [];
    for (const [, path] of selected.matchAll(/"([^"]+)"/g)) dirs.push(join(dir, path));
    for (const project of dirs) {
      const source = texts.get(join(project, "Cargo.toml"));
      if (!source?.includes("[package]")) continue;
      const name = source.match(/^name\s*=\s*"([^"]+)"/m)?.[1];
      if (pkg && name !== pkg || left && name === left) continue;
      const target = args.match(/ --test ([\w-]+)/)?.[1];
      if (target) visit(join(project, "tests", target + ".rs"));
      else if (args.includes("--lib")) visit(join(project, "src/lib.rs"));
      else if (args.includes(" --bins --test '*'")) programs.add(project);
      else if (!args.includes("--bin")) projects.add(project);
    }
  }
  for (const [file, source] of texts) {
    if (basename(file) === "Cargo.toml" && source.includes("[package]")) {
      const dir = dirname(file);
      if (!projects.has(dir) && !programs.has(dir)) continue;
      if (projects.has(dir) && !/\[lib\][^[]*\bpath\s*=/.test(source)) visit(join(dir, "src/lib.rs"));
      visit(join(dir, "src/main.rs"));
      for (const table of source.split(/^(?=\[)/m)) if (projects.has(dir) || !table.startsWith("[lib]")) {
        for (const [, path] of table.matchAll(/^path\s*=\s*"([^"]+\.rs)"/gm)) visit(join(dir, path));
      }
    }
    const target = file.match(/^(.+)\/(tests|benches|examples|src\/bin)\/(?:[^/]+\.rs|[^/]+\/main\.rs)$/);
    if (!target || !projects.has(target[1]) && (!programs.has(target[1]) || target[2] === "benches")) continue;
    const manifest = texts.get(target[1] + "/Cargo.toml");
    if (!manifest?.includes("[package]")) continue;
    if (target[2] === "tests" && /^autotests\s*=\s*false/m.test(manifest)) continue;
    visit(file);
  }
  // Journey 34 copies these examples into the project it creates for each page.
  for (const text of pages) {
    if (!text.includes("<!-- walk:")) continue;
    const copies = new Map();
    let dir = ".", running = false;
    for (const line of text.split("\n")) {
      const copy = line.match(/^<!-- example: ([\w-]+)(?: \| ([\w./-]+))? -->$/);
      if (copy) copies.set(join(dir, copy[2] ?? "."), copy[1]);
      if (line.startsWith("```")) running = line === "```sh run";
      if (!running) continue;
      if (line.startsWith("cd ")) dir = join(dir, line.slice(3));
      if (line === "cargo test" && copies.has(dir)) visit("examples/developers/" + copies.get(dir) + "/lib.rs");
    }
  }
  return found;
}

function looseTests(texts, run, rust) {
  return [...texts].filter(([path, source]) => {
    if (path.endsWith(".rs")) return !rust.has(path) && (/(?:^|[_/])tests?\.rs$/.test(path) || /#\[\s*(?:\w+::)?test\b/.test(source));
    if (!/^(scripts|capsules|examples)\//.test(path) || run.has(path)) return false;
    return path.endsWith(".test.mjs") || /(?:\/test_[^/]*|[._-]test)\.py$/.test(path);
  }).map(([path]) => path).sort();
}

test("local recipes and selected signing methods do not run a whole suite in CI", () => {
  const fixture = new Map(Object.entries({
    justfile: "verify:\n  python3 scripts/local-test.py\n  node scripts/run-node-tests.mjs capsules/x/*.test.mjs",
    "capsules/x/local.test.mjs": "",
    "scripts/test-source-gate.sh": "tests scripts/gated-test.py",
    ".github/workflows/examples-nightly.yml": "",
    "elastos/crates/elastos-bundle-identity/tests/release_signing.rs":
      '  ("partial-test.py", &["Cases.test_one"]),\n  signer_suite_command(&root, script, tests, &helper)',
    "elastos/crates/elastos-server/src/server_infra.rs": "",
  }));
  assert.deepEqual([...gateTests(fixture, ["scripts/a.test.mjs"])].sort(), ["scripts/a.test.mjs", "scripts/gated-test.py"]);
});

test("only a tested Cargo project gives its modules and integration tests a gate", () => {
  const fixture = new Map(Object.entries({
    ".github/workflows/ci.yml": "run: cargo test --manifest-path examples/one/Cargo.toml",
    "examples/one/Cargo.toml": "[package]",
    "examples/one/src/lib.rs": "mod checks;",
    "examples/one/src/checks.rs": "#[test]",
    "examples/two/Cargo.toml": "[package]\n[workspace]",
    "examples/two/src/main.rs": "#[test]",
    "examples/two/tests/check.rs": "#[test]",
    "capsules/x/foo_test.py": "",
  }));
  assert.deepEqual(looseTests(fixture, new Set(), rustTree(fixture, [])), [
    "capsules/x/foo_test.py", "examples/two/src/main.rs", "examples/two/tests/check.rs",
  ]);
});

test("a workspace gate follows members and respects target selection", () => {
  const fixture = new Map(Object.entries({
    "elastos/Cargo.toml": '[workspace]\nmembers = ["crates/one"]',
    "elastos/crates/one/Cargo.toml": '[package]\nname = "one"',
    "elastos/crates/one/src/lib.rs": "#[test]",
    "elastos/crates/one/tests/other.rs": "#[test]",
    "elastos/tools/two/Cargo.toml": "[package]\n[workspace]",
    "elastos/tools/two/src/main.rs": "#[test]",
  }));
  function gated(flags) {
    fixture.set(".github/workflows/ci.yml", "working-directory: elastos\nrun: cargo test --workspace " + flags);
    return [...rustTree(fixture, [])].sort();
  }
  assert.deepEqual(gated(""), ["elastos/crates/one/src/lib.rs", "elastos/crates/one/tests/other.rs"]);
  assert.deepEqual(gated("--no-run"), []);
  assert.deepEqual(gated("-- --list"), []);
  assert.deepEqual(gated("--lib"), ["elastos/crates/one/src/lib.rs"]);
  assert.deepEqual(gated("--locked --lib -- provider::one --exact"), []);
  assert.deepEqual(gated("--lib -- provider::one"), []);
  // All but the library, and all but one crate. Without one of the two words something is left out.
  assert.deepEqual(gated("--locked --bins --test '*' || failed=1"), ["elastos/crates/one/tests/other.rs"]);
  assert.deepEqual(gated("--locked --bins"), []);
  assert.deepEqual(gated("--exclude another --lib"), ["elastos/crates/one/src/lib.rs"]);
  assert.deepEqual(gated("--exclude one --lib || failed=1"), []);
  assert.deepEqual(gated("--bins --test '*' -- one_test"), []);
});

test("a filtered Cargo run cannot gate a target or its modules", () => {
  const fixture = new Map(Object.entries({
    "lab/Cargo.toml": "[package]",
    "lab/tests/effects.rs": '#[path = "common/grants.rs"]\nmod grants;',
    "lab/tests/common/grants.rs": "#[test]",
  }));
  function gated(flags) {
    fixture.set(".github/workflows/ci.yml", "working-directory: lab\nrun: cargo test --locked --test effects " + flags);
    return [...rustTree(fixture, [])].sort();
  }
  assert.deepEqual(gated("-- --nocapture"), ["lab/tests/common/grants.rs", "lab/tests/effects.rs"]);
  assert.deepEqual(gated("-- --nocapture \\\n  standin_"), []);
  for (const flags of ["standin_", '"$name" -- --exact', "-- standin_", "-- --exact", "-- --ignored", "-- --skip one"]) {
    assert.deepEqual(gated(flags), [], flags);
  }
});

test("an unqualified Cargo run uses default-members even with a root package", () => {
  const fixture = new Map(Object.entries({
    "lab/src/lib.rs": "#[test]",
    "lab/probe/Cargo.toml": '[package]\nname = "probe"',
    "lab/probe/src/lib.rs": "#[test]",
    "lab/other/Cargo.toml": '[package]\nname = "other"',
    "lab/other/src/lib.rs": "#[test]",
  }));
  function gated(root, defaults, flags = "") {
    fixture.set("lab/Cargo.toml", root + '[workspace]\nmembers = ["probe", "other"]\ndefault-members = [' + defaults + ']');
    fixture.set(".github/workflows/ci.yml", "working-directory: lab\nrun: cargo test --locked --lib " + flags);
    return [...rustTree(fixture, [])].sort();
  }
  const root = '[package]\nname = "lab"\n';
  assert.deepEqual(gated(root, '".", "probe"'), ["lab/probe/src/lib.rs", "lab/src/lib.rs"]);
  assert.deepEqual(gated(root, '"probe"'), ["lab/probe/src/lib.rs"]);
  assert.deepEqual(gated("", '"probe"'), ["lab/probe/src/lib.rs"]);
  assert.deepEqual(gated("", '"probe"', "--workspace"), ["lab/other/src/lib.rs", "lab/probe/src/lib.rs"]);
  assert.deepEqual(gated(root, '"probe"', "-p other"), ["lab/other/src/lib.rs"]);
});

test("a developer page tests the example copied into the current project", () => {
  const fixture = new Map(["bare", "facts", "timer"].map(name => ["examples/developers/" + name + "/lib.rs", "#[test]"]));
  const page = [
    "<!-- walk: interface -->", "<!-- example: bare | bare -->", "<!-- example: facts | facts -->",
    "```sh run", "cd bare", "elastos capsule build", "cd ../facts", "cargo test", "```",
    "<!-- example: timer -->", "```sh", "cargo test", "```",
  ].join("\n");
  assert.deepEqual([...rustTree(fixture, [page])], ["examples/developers/facts/lib.rs"]);
});

test("every test file has a gate or an exact reason to run by hand", () => {
  const behaviour = execFileSync("bash", [SUITE, "--list"], { cwd: root, encoding: "utf8" }).trim().split("\n");
  const pages = readdirSync(root + "docs/developers").filter(name => name.endsWith(".md"))
    .map(page => readFileSync(root + "docs/developers/" + page, "utf8"));
  const loose = looseTests(texts, gateTests(texts, behaviour), rustTree(texts, pages));
  const manual = [...readFileSync(root + LIST, "utf8").matchAll(/^# manual (\S+) — \S.+$/gm)].map(m => m[1]);
  assert.deepEqual(loose, manual.sort(), "give each new file a gate, and remove each stale reason");
});
