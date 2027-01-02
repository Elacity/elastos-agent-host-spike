// Every sentence has one place, words/, and is there in every language
// (docs/WORDS.md).
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { existsSync, mkdtempSync, readdirSync, readFileSync, rmSync, unlinkSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import test from "node:test";
import vm from "node:vm";
import { catalogue, generatedProblems, readArea, rustFiles, serverWords, spoken, writeGenerated } from "./words.mjs";
import { helpOf, isSentence, rustKeys, stringsOf, takeRust } from "./words/rust.mjs";
import { mirrored, oneSided } from "./words/sides.mjs";

const read = (path) => readFileSync(new URL(`../${path}`, import.meta.url), "utf8");
const run = (...words) => spawnSync(process.execPath, words, { cwd: new URL("..", import.meta.url), encoding: "utf8", timeout: 60_000 });

test("no sentence stands in the code, and every language has all of them", () => {
  const checked = run("scripts/words.mjs", "check");
  assert.equal(checked.stderr.trim(), "every sentence is in its place");
  assert.equal(checked.status, 0);
});

const server = "elastos/crates/elastos-server/src";
const directory = `${server}/words_en`;

test("say! reaches exactly the server's literal arms in bounded area files", () => {
  const areas = catalogue("en");
  const root = read(`${directory}.rs`);
  assert.doesNotMatch(root, /\(".*"\) =>/);
  assert.match(root, /#\[macro_export\]\nmacro_rules! say \{/);
  const names = readdirSync(new URL(`../${directory}/`, import.meta.url)).filter((name) => name.endsWith(".rs"));
  const modules = [...root.matchAll(/^(?:#\[path = "words_en\/([^"]+)"\]\n)?mod (\w+);$/gm)];
  assert.deepEqual(modules.map(([, path, name]) => path || name + ".rs").sort(), names.sort());
  const parts = new Map();
  for (const name of names) {
    const source = read(`${directory}/${name}`);
    assert.ok(source.split("\n").length - 1 <= 1400, name);
    const area = name.replace(/(?:_\d+)?\.rs$/, "");
    assert.ok(Object.hasOwn(areas, area), name);
    const helper = source.match(/#\[macro_export\]\nmacro_rules! (\w+)/)?.[1];
    if (helper) parts.set(helper, { area, source });
  }
  for (const area of Object.keys(areas)) {
    assert.ok(names.includes(`${area}.rs`) || names.includes(`${area}_1.rs`), area);
  }
  const keys = rustFiles().filter((file) => file.crate.folder === server).flatMap(({ path }) => rustKeys(read(path)));
  const wanted = [...new Set(keys)].flatMap((key) => {
    const entry = areas[key.split(".")[0]][key];
    return typeof entry === "string" ? [[key, entry]] : [[key + ", one", entry.one], [key + ", other", entry.other]];
  });
  const next = (source) => source.match(/^        \$crate::(\w+)!/m)?.[1];
  const found = [];
  let name = next(root);
  while (name) {
    assert.ok(parts.has(name), name);
    const { area, source } = parts.get(name);
    parts.delete(name);
    for (const [, key, form, literal] of source.matchAll(/^    \("([^"]+)"(, one|, other)?\) => \{\n        (".*")\n    \};$/gm)) {
      assert.ok(key.startsWith(area + "."), key);
      const text = literal.replace(/(?<!\\)\\u\{([0-9a-f]+)\}/g, (_, hex) => "\\u" + hex.padStart(4, "0"));
      found.push([key + (form || ""), JSON.parse(text)]);
    }
    name = next(source);
    if (!name) assert.doesNotMatch(source, /^    \(\$/m);
  }
  assert.equal(parts.size, 0);
  assert.deepEqual(found.sort(), wanted.sort());
});

test("a repeated key in one JSON file is refused before the last value can replace the first", () => {
  assert.throws(() => readArea('{"a.x":"first","a.\\u0078":"last"}', "a.json"), /a.json: one key stands twice/);
});

test("whole entries cross the line limit together and obsolete parts leave with their area", (t) => {
  const root = mkdtempSync(join(process.cwd(), ".words-test-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const area = Object.fromEntries(Array.from({ length: 463 }, (_, index) => [`a.k${index}`, "text"]));
  area["a.plural"] = { by: "n", one: "one", other: "{n}" };
  const keys = new Set([...Object.keys(area), "a.missing", "b.text"]);
  const outputs = serverWords({ a: area, b: { "b.text": "text" } }, keys);
  writeGenerated(outputs, root);
  assert.deepEqual(generatedProblems(outputs, root), []);
  const part = (name) => join(root, directory, name + ".rs");
  const last = readFileSync(part("a_2"), "utf8");
  assert.match(last, /\("a.plural", one\)/);
  assert.match(last, /\("a.plural", other\)/);
  assert.ok(outputs.every(([, text]) => !text.includes("a.missing")));
  writeFileSync(part("a_2"), "// changed\n");
  unlinkSync(part("a_1"));
  assert.deepEqual(generatedProblems(outputs, root).map((line) => line.split(":")[0]),
    [`${directory}/a_1.rs`, `${directory}/a_2.rs`]);
  writeGenerated(outputs, root);
  assert.deepEqual(generatedProblems(outputs, root), []);
  const smaller = serverWords({ a: { "a.k0": "text" } }, keys);
  assert.equal(generatedProblems(smaller, root).filter((line) => line.includes("obsolete")).length, 3);
  writeFileSync(join(root, directory, "keep.txt"), "unrelated");
  writeGenerated(smaller, root);
  assert.deepEqual(readdirSync(join(root, directory)).sort(), ["a.rs", "keep.txt"]);
  assert.deepEqual(generatedProblems(smaller, root), []);
});

test("a sentence that somebody writes into a page is noticed", () => {
  // The reader of the pages uses the parser inside Node, which needs a flag.
  const source = `
    import { sentencesOf, sentencesOfHtml } from "./scripts/words/pages.mjs";
    const none = new Set();
    const script = 'notice.textContent = "Your file was saved."; row.dataset.state = "ready"; button.title = \`Open \${name}\`; import("./a.js"); say("a.b"); if (["Home", "End"].includes(event.key) || event.getModifierState("Control")) go();';
    console.log(JSON.stringify({
      script: sentencesOf(script, none).found.map((entry) => entry.text ?? entry.pieces.map((piece) => piece.text).join("")),
      html: sentencesOfHtml('<button title="Close" data-kind="plain">Save</button><p data-say="a.b">Known.</p>', none).filter((entry) => !entry.key).map((entry) => entry.text),
    }));`;
  const seen = run("--expose-internals", "--input-type=module", "-e", source);
  assert.equal(seen.status, 0, seen.stderr);
  const { script, html } = JSON.parse(seen.stdout);
  assert.equal(script.length, 2);
  assert.equal(script[0], "Your file was saved.");
  assert.match(script[1], /^Open /);
  assert.deepEqual(html.sort(), ["Close", "Save"]);
});

test("a sentence that sends a person to a part of System calls it what its heading says", () => {
  const of = (language) => Object.assign({}, ...readdirSync(new URL(`../words/${language}`, import.meta.url)).map((file) => JSON.parse(read(`words/${language}/${file}`))));
  const english = of("en");
  const german = of("de");
  const whole = (entry) => (typeof entry === "string" ? entry : entry.other);
  const wrong = [];
  let sent = 0;
  for (const place of ["accounts", "appearance", "security", "permissions", "models", "sharing", "agents", "move"]) {
    const [name, said] = [english[`system.${place}`], german[`system.${place}`]];
    const sends = new RegExp(`(?:System|Accounts) > ${name}\\b|(?:under|choose) ${name}(?=[,. ]|$)`);
    for (const [key, entry] of Object.entries(english)) {
      if (!sends.test(whole(entry))) continue;
      sent += 1;
      if (!whole(german[key]).includes(said)) wrong.push(`${key}: ${whole(german[key])} (${said})`);
    }
  }
  assert.ok(sent > 20, `${sent}`);
  assert.deepEqual(wrong, []);
});

test("a program that no list knows is noticed, and what stays in English is listed", () => {
  const source = `
    import { onlyInEnglish, IN_ENGLISH } from "./scripts/words.mjs";
    const forgotten = IN_ENGLISH.splice(IN_ENGLISH.findIndex(({ path }) => path === "elastos/crates/elastos-household/src/"), 1);
    const unknown = onlyInEnglish().filter(({ why }) => !why);
    console.log(JSON.stringify({ forgotten: forgotten.length, files: unknown.map(({ path }) => path), texts: unknown.flatMap(({ texts }) => [...texts]) }));`;
  const seen = run("--expose-internals", "--input-type=module", "-e", source);
  assert.equal(seen.status, 0, seen.stderr);
  const { forgotten, files, texts } = JSON.parse(seen.stdout);
  assert.equal(forgotten, 1);
  // Its programs and its pages, and nothing of the places that are known.
  for (const name of ["src/place.rs", "src/pages/place.html", "src/pages/place.js"]) assert.ok(files.includes(`elastos/crates/elastos-household/${name}`), name);
  assert.ok(files.every((path) => path.startsWith("elastos/crates/elastos-household/")), files.join());
  assert.ok(texts.includes("Nobody lives here yet."));
  const listed = run("scripts/words.mjs", "english");
  assert.equal(listed.status, 0);
  // Also a program that lies deeper.
  assert.match(listed.stdout, /^en\tcapsules\/library\/sealed\/src\/\t[^\t]+\t"Select files to share\. Folders cannot be shared\."$/m);
  assert.match(listed.stdout, /^en\tcapsules\/archive-manager\/src\/\t[^\t]+\t"Home did not answer\. Try again\."$/m);
});

test("the check refuses each thing that is not in its place", () => {
  // The files are read with one fault each; nothing is written.
  const source = `
    import fs from "node:fs";
    import { syncBuiltinESMExports } from "node:module";
    const json = (more) => (text) => JSON.stringify({ ...JSON.parse(text), ...more });
    const before = (mark, more) => (text) => { if (!text.includes(mark)) throw new Error("no " + mark); return text.replace(mark, () => more + mark); };
    const after = (more) => (text) => text + more;
    const faults = {
      "words/en/home.json": json({ "shared.size_unknown": "Size unknown" }),
      "words/en/shared.json": json({ "shared.planted_form": { by: "count", one: "One" }, "shared.planted_word": "A planted word." }),
      "words/de/shared.json": json({ "shared.open_color_picker": { by: "count", one: "x", other: "x" }, "shared.custom_accent_color": " ", "shared.received_of_size": "{planted}",
        "shared.queue_pending_count_requests_waiting": { by: "queuePendingCount", other: "{queuePendingCount}" }, "shared.planted_extra": "Mehr" }),
      "scripts/fixtures/former-pages/library/browser/index.html": before("</body>", '<p>A planted paragraph.</p><p data-say="library.planted">Text</p><p data-say="shared.size_unknown">Another size</p><script>notice.textContent = "A planted inline text.";</script>'),
      "scripts/fixtures/former-pages/library/browser/transfer-progress.js": after('\\nfunction planted(say) { notice.textContent = "A planted text."; }\\nsay("library.planted_key"); words.say("library.planted_panel_key");'),
      "capsules/home/browser/settings/speed-section.js": after('\\nconst planted = (words) => words.say("system.planted");'),
      "scripts/fixtures/former-pages/library/browser/byte-format.js": after("\\n("),
      "scripts/fixtures/former-pages/library/browser/library.css": after("\\n.planted { margin-left: 4px; }"),
      "elastos/crates/elastos-server/src/documents-static.html": before("</body>", '<p>A planted line.</p><p data-say="shared.size_unknown">Another line</p>'),
      "capsules/documents/src/lib.rs": after('\\nfn planted() { let title = "A planted title."; say!("documents.planted"); said!("shared.received_of_size"); }\\n#[derive(Subcommand)]\\nenum Planted {\\n    /// Show a planted help.\\n    Show,\\n}\\n'),
      "capsules/services/src/lib.rs": after('\\nconst PLANTED: &str = "'),
      "elastos/crates/elastos-runtime/src/lib.rs": after('\\nfn planted() { bail!("A planted core sentence. Try again."); }\\n'),
      "elastos/crates/elastos-household/src/pages/place.html": before("</body>", '<script type="application/json">{ "title": "A planted record." }</script><script type="importmap">{ "imports": {} }</script>'),
    };
    const root = process.cwd() + "/";
    const readFile = fs.readFileSync;
    const planted = new Set();
    fs.readFileSync = (path, ...rest) => {
      const text = readFile(path, ...rest);
      const name = String(path).replace(root, "");
      if (!Object.hasOwn(faults, name)) return text;
      planted.add(name);
      return faults[name](text);
    };
    syncBuiltinESMExports();
    const { problems, IN_ENGLISH } = await import("./scripts/words.mjs");
    IN_ENGLISH.splice(IN_ENGLISH.findIndex(({ path }) => path === "elastos/crates/elastos-household/src/"), 1, { path: "capsules/nowhere/src/", why: "planted" });
    console.log(JSON.stringify({ found: problems(), unread: Object.keys(faults).filter((name) => !planted.has(name)) }));`;
  const seen = run("--expose-internals", "--input-type=module", "-e", source);
  assert.equal(seen.status, 0, seen.stderr);
  const { found, unread } = JSON.parse(seen.stdout);
  assert.deepEqual(unread, []);
  const page = "scripts/fixtures/former-pages/library/browser";
  const wanted = [
    "words/en: one key stands in two files",
    "words/en/home.json: shared.size_unknown does not begin with home.",
    "words/en/shared.json: shared.planted_form needs by, one and other",
    "words/en: nothing says shared.planted_word",
    'words/de: shared.planted_word is missing: "A planted word."',
    "words/de: shared.open_color_picker has another shape",
    "words/de: shared.queue_pending_count_requests_waiting has no form one",
    "words/de: shared.received_of_size has other values than the English sentence",
    "words/de: shared.custom_accent_color is empty",
    "words/de: shared.planted_extra is no sentence of Home",
    `${page}/index.html: a sentence without a key: "A planted paragraph."`,
    `${page}/index.html: no such key: library.planted`,
    `${page}/index.html: shared.size_unknown says "Size unknown", the file says "Another size"`,
    `${page}/index.html: a sentence in the code: "A planted inline text."`,
    `${page}/transfer-progress.js: something here is called say, which hides the function of that name`,
    `${page}/transfer-progress.js: a sentence in the code: "A planted text."`,
    `${page}/transfer-progress.js: no such key: library.planted_key`,
    `${page}/transfer-progress.js: no such key: library.planted_panel_key`,
    "capsules/home/browser/settings/speed-section.js: no such key: system.planted",
    `${page}/byte-format.js: cannot be read: `,
    `${page}/library.css:`,
    `${page}/words.js: not built from words/`,
    'elastos/crates/elastos-server/src/documents-static.html: a sentence without a key: "A planted line."',
    'elastos/crates/elastos-server/src/documents-static.html: shared.size_unknown says "Size unknown", the page says "Another line"',
    'capsules/documents/src/lib.rs: a sentence in the code: "A planted title."',
    'capsules/documents/src/lib.rs: a sentence in the code: "Show a planted help"',
    "capsules/documents/src/lib.rs: no such key: documents.planted",
    "capsules/documents/src/lib.rs: shared.received_of_size needs received, size, the code gives none",
    "capsules/services/src/lib.rs: cannot be read: a string without an end",
    'words/en/core.json: does not have a sentence of elastos/crates/elastos-runtime/src: "A planted core sentence. Try again."',
    'elastos/crates/elastos-household/src/place.rs: a sentence that no list knows: "Nobody lives here yet."',
    "scripts/words.mjs: IN_ENGLISH names capsules/nowhere/src/, which has no sentence",
  ];
  assert.deepEqual(wanted.filter((start) => !found.some((line) => line.startsWith(start))), []);
  // What a page keeps for its scripts to read is no text of a person.
  assert.deepEqual(found.filter((line) => line.includes("A planted record.")), []);
});

test("the path of a drawing is no sentence, and the look at it ends", () => {
  const source = `
    import { sentencesOf } from "./scripts/words/pages.mjs";
    const drawn = ["M8 3h8a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H8a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2zM11 18h2", "M12 3a9 9 0 1 0 0 18 9 9 0 0 0 0-18zM12 7.5V13M12 16.5h.01"];
    const found = sentencesOf(drawn.map((path) => "node.title = " + JSON.stringify(path) + ";").join("") + 'node.title = "At last";', new Set()).found;
    console.log(found.map((entry) => entry.text).join("|"));`;
  // Without its rule the first one alone takes hours, and `run` ends it.
  assert.equal(run("--expose-internals", "--input-type=module", "-e", source).stdout.trim(), "At last");
});

test("what the browser or a file calls something is not said in another language", () => {
  const pages = readdirSync(new URL("../capsules", import.meta.url), { recursive: true })
    .filter((path) => /browser\/.*\.m?js$/.test(path) && !/vendor|node_modules|(?:words|words-client|answers)\.js$/.test(path));
  assert.ok(pages.length > 300);
  const asked = /(?:\b(?:types|clipboardData)\b[^;\n]{0,24}\.includes\(|\b(?:event\.key|subtype|nodeName|localName|(?:error|err)\??\.name) ?[!=]==? ?)(?:window\.)?say(?:\.english)?\(/;
  assert.match("[...(event.dataTransfer?.types || [])].includes(say(\"a.files\"))", asked);
  assert.match("event.key === say(\"a.dead\")", asked);
  assert.deepEqual(pages.filter((path) => asked.test(read(`capsules/${path}`))), []);
});

test("every file finds the words that it asks for", () => {
  const pages = readdirSync(new URL("../capsules", import.meta.url), { recursive: true })
    .filter((path) => /browser\/.*\.(?:m?js|html)$/.test(path) && !/vendor|node_modules|away\.html$/.test(path));
  const lost = pages.flatMap((path) => [...read(`capsules/${path}`).matchAll(/(?:import |src=)["']([./]+(?:words|words-client)\.js)["']/g)]
    .filter(([, from]) => !existsSync(new URL(from, new URL(`../capsules/${path}`, import.meta.url)))).map(([, from]) => `${path}: ${from}`));
  assert.deepEqual(lost, []);
});

test("the page for a silent Home has its words with it", () => {
  const page = read("capsules/home/browser/away.html");
  const parts = JSON.parse(/const PARTS = (\[[^\]]*\])/.exec(read("capsules/home/browser/away-worker.js"))[1]);
  const asked = [...page.matchAll(/(?:src|href)="([^"]*)"/g)].map((match) => match[1]);
  assert.ok(asked.includes("./kept/words.js") && asked.includes("./kept/home-language.js"));
  for (const path of asked) assert.ok(path.startsWith("./kept/") && (path.endsWith("wallpaper.webp") || parts.includes(path.slice(7))), path);
  for (const name of ["away.js", "home-link-status.js"]) {
    for (const [, from] of read(`capsules/home/browser/${name}`).matchAll(/^(?:import|\} from) ["']\.\/([^"'?]*)/gm)) assert.ok(parts.includes(from), `${name}: ${from}`);
  }
});

const RUST = `
#[derive(Subcommand)]
enum Commands {
    /// Show the running Home.
    Show {
        /// Where Home keeps its data
        #[arg(long)]
        data_dir: PathBuf,
    },
}
#[error("This file is gone. Ask for it again.")]
fn main() -> Result<()> {
    println!("Version: {}", version);
    println!("Running: {}", if on { "yes" } else { "no" });
    tracing::warn!("This line is for the log.");
    println!("[gateway] ready on {addr}");
    bail!("Home could not open {}. Try again.", path.display());
    ensure!(ok, "lock is held");
    ensure!(same, "Share changed during signing");
    ensure!(new, "the bundle is there; add --replace to build it again");
    let title = "Set a passphrase";
    json!({ "started": true, "kind": "provider" })
}
#[cfg(test)]
mod tests {
    fn a_test() { assert!(said("This is a test.")); println!("Not for a person: {}", 1); }
}
`;

test("a sentence that somebody writes into the Runtime is noticed", () => {
  const texts = stringsOf(RUST).found.filter((entry) => isSentence(entry, { printer: true })).map((entry) => entry.text);
  assert.deepEqual(texts, ["Version: {}", "Running: {}", "yes", "no", "Home could not open {}. Try again.", "Set a passphrase"]);
  assert.deepEqual(helpOf(RUST).map((entry) => entry.short), ["Show the running Home", "Where Home keeps its data"]);
  // A command prints its error as it is, also one without a stop.
  const commands = stringsOf(RUST).found.filter((entry) => isSentence(entry, { printer: true, command: true })).map((entry) => entry.text);
  assert.deepEqual(commands.filter((text) => !texts.includes(text)), ["Share changed during signing", "the bundle is there; add --replace to build it again"]);
});

test("moving a sentence out of the Runtime keeps its values and leaves the rest", () => {
  const kept = [];
  const once = takeRust(RUST, { printer: true, keep: (text) => { kept.push(text); return `cli.key_${kept.length}`; } });
  assert.ok(kept.includes("Home could not open {path}. Try again."));
  assert.ok(kept.includes("Running: {on}"));
  assert.match(once, /bail!\(say!\("cli\.key_\d+"\), path = path\.display\(\)\);/);
  assert.match(once, /tell!\("cli\.key_\d+", version = version\);/);
  assert.match(once, /#\[error\("\{\}", say!\("cli\.key_\d+"\)\)\]/);
  for (const left of ["This line is for the log.", "[gateway] ready on {addr}", "lock is held", "This is a test.", '"kind": "provider"']) {
    assert.ok(once.includes(left), left);
  }
});

test("a style sheet names the start and the end of a line", () => {
  const css = ".a { margin-left: 4px; text-align: right; left: 50%; }\n.b { left: 0; right: 0; }\n.c {\n  left: 3px; /* stays */\n  border-left: 1px solid; }";
  assert.deepEqual(oneSided(css).map((entry) => entry.name), ["margin-left", "text-align", "border-left"]);
  assert.equal(
    mirrored(css),
    ".a { margin-inline-start: 4px; text-align: end; left: 50%; }\n.b { left: 0; right: 0; }\n.c {\n  left: 3px; /* stays */\n  border-inline-start: 1px solid; }",
  );
  // Four values in a row, the notch of a phone and a movement name a side too.
  const row = ".a { padding: 4px 12px 6px 30px; }\n.b { border-radius: 9px 0 0 9px !important; }\n.c { left: max(4px, env(safe-area-inset-left, 0px)); }\n.d { transform: translateX(-105%); }\n";
  assert.deepEqual(oneSided(row).map((entry) => entry.name), ["padding", "border-radius", "left", "transform"]);
  const turned = mirrored(row);
  assert.ok(turned.includes("padding-block: 4px 6px; padding-inline: 30px 12px;"), turned);
  assert.ok(turned.includes("border-start-start-radius: 9px !important; border-start-end-radius: 0 !important;"), turned);
  assert.ok(turned.includes("inset-inline-start: max(4px, var(--el-safe-start, 0px));"), turned);
  assert.deepEqual(oneSided(turned).map((entry) => entry.name), ["transform"]);
  const even = ".a { padding: 0 max(9px, env(safe-area-inset-right, 0px)) 0 max(9px, env(safe-area-inset-left, 0px)); transform: translateX(-50%); }\n.b { left: env(safe-area-inset-left); right: env(safe-area-inset-right); }\n.c { transform: translateX(calc(-105% * var(--el-side))); margin: 0 4px; }\n";
  assert.deepEqual(oneSided(even), []);
});

test("the source of a page and of the Runtime reads as English again", () => {
  assert.equal(spoken('import "./words.js";\nnotice(say("shared.close_window"));'), 'notice("Close window");');
  assert.equal(spoken('const GONE: &str = say!("server.this_app_is_not_installed");'), 'const GONE: &str = "This app is not installed.";');
  assert.ok(!spoken(read("scripts/fixtures/former-pages/library/browser/src/actions.js")).includes('say("'));
});

test("System takes what Home says about the appearance, with a language and without", () => {
  const system = spoken(read("capsules/home/browser/settings/system.js"));
  const cut = (start, end) => system.slice(system.indexOf(start), system.indexOf(end, system.indexOf(start)) + end.length);
  const parts = [
    ...["THEME_VALUES", "ACCENT_VALUES", "HOME_APPEARANCE_SCHEMA", "HOME_APPEARANCE_REVISION_MAX", "BACKGROUND_OVERLAY_OPACITY_MAX", "HOME_APPEARANCE_RESPONSE_KEYS"]
      .map((name) => cut(`const ${name} =`, ";")),
    ...["hasExactKeys", "normalizeAppearanceHex", "parseAppearance"].map((name) => cut(`function ${name}(`, "\n}")),
  ];
  const parse = vm.runInNewContext(`const LANGUAGE_VALUES = new Set(["auto", "en", "de", "ar-XB"]);\n${parts.join("\n")}\nparseAppearance`,
    { window: { elastosTheme: { normalizeHex: (value) => value } } });
  const record = { schema: "elastos.home.appearance/v1", revision: 1, theme: "dark", accent: "blue", accent_custom: "#4f7fff", dock_auto_hide: false,
    sounds: false, focus_mode: false, background_image_url: null, background_overlay_enabled: true, background_overlay_opacity: 0.5 };
  assert.equal(parse(record).language, "auto");
  assert.equal(parse({ ...record, language: "de" }).language, "de");
  assert.equal(parse({ ...record, language: "xx" }).language, "auto");
  assert.throws(() => parse({ ...record, more: 1 }), /invalid appearance/);
});

// ---- The library in a page --------------------------------------------------

function element(text, attributes = {}) {
  const child = { nodeType: 3, data: text };
  return {
    nodeType: 1, localName: "p", childNodes: [child], text: () => child.data, attributes,
    getAttribute: (name) => attributes[name] ?? null,
    setAttribute: (name, value) => { attributes[name] = value; },
    matches: () => true, querySelectorAll: () => [],
  };
}

function page({ languages = ["en-US"], address = "", chosen = "", framed = false, elements = [], fetch, answers = {} } = {}) {
  const listeners = {};
  const events = [];
  const html = { attributes: {}, setAttribute(key, value) { this.attributes[key] = value; }, removeAttribute(key) { delete this.attributes[key]; } };
  const context = {
    navigator: { languages }, elastosHomeLanguage: chosen, Intl, URL, URLSearchParams, Headers, console,
    location: { href: "https://home.example/apps/library/", host: "home.example", search: address && `?home_origin=x&elastos_language=${address}` },
    document: { documentElement: html, querySelectorAll: (selector) => (selector === "iframe" ? [] : elements) },
    addEventListener: (type, listener) => { listeners[type] = listener; },
    dispatchEvent(event) { events.push(event); listeners[event.type]?.(event); },
    CustomEvent: class { constructor(type, more) { Object.assign(this, { type }, more); } },
    fetch,
  };
  context.window = context;
  context.parent = framed ? { host: true } : context;
  const answered = `${read("words/page.js").replace('import("@answers")', "loadTheAnswers()")}`;
  context.loadTheAnswers = async () => ({ default: answers });
  vm.runInNewContext(answered, context);
  context.elastosWords.add({
    "a.save": { en: "Save", de: "Sichern" },
    "a.items": { en: { by: "count", one: "{count} item", other: "{count} items" }, de: { by: "count", one: "{count} Ding", other: "{count} Dinge" } },
    "a.asks": { en: "{person} asks for {thing}.", de: "Um {thing} bittet {person}." },
    "a.open": { en: "Not opened: {name}. {why}", de: "{name} ist zu: {why}" },
    "a.gone": { en: "This file is gone.", de: "Diese Datei gibt es nicht mehr." },
    "a.new": { en: "Not translated yet." },
    "a.run": { en: "Run `elastos setup --with {name}`, or open elastos://home/a?b first." },
  });
  return { ...context, html, listeners, events, elements };
}

test("both System views show the version check and the retry in German", async () => {
  const answers = vm.runInNewContext(read("capsules/home/browser/answers.js").replace("export default", "result ="));
  const german = page({ address: "de", answers });
  await german.elastosWords.answers();
  const screen = name => read(`capsules/home/browser/gui/screen/${name}.js`).replace(/^import .*$/gm, "");
  const translate = vm.runInNewContext(
    `${screen("system-words")}\n${screen("system").replace("export function", "function")}\nsystemInTheirLanguage`,
    german,
  );
  for (const key of ["cli.version_check_in_progress", "cli.version_check_timed_out"]) {
    const { en, de } = answers[key];
    assert.equal(german.say.again(en), de);
    const element = { id: "update.now", body: { status: { text: en } } };
    assert.equal(translate({ rows: {}, elements: [element] }).elements[0].body.status.text, de);
  }
});

test("a page speaks the language of the browser, of Home, or the one that was chosen here", () => {
  assert.equal(page({ languages: ["de-AT", "en"] }).say("a.save"), "Sichern");
  assert.equal(page({ languages: ["fr", "de"] }).say("a.save"), "Sichern");
  assert.equal(page({ languages: ["fr"] }).say("a.save"), "Save");
  assert.equal(page({ languages: ["de"], address: "en" }).say("a.save"), "Save");
  assert.equal(page({ languages: ["en"], chosen: "de" }).say("a.save"), "Sichern");
  // A frame never asks for the choice of the page around it.
  assert.equal(page({ languages: ["en"], chosen: "de", framed: true }).say("a.save"), "Save");
  assert.equal(page({ address: "xx" }).say("a.save"), "Save");
});

test("the address of a frame says the language only where the browser would choose another", () => {
  const route = "/apps/wallet/?home_origin=x#home_token=t";
  assert.equal(page().elastosWords.addressed(route), route);
  assert.equal(page({ languages: ["de"] }).elastosWords.addressed(route), route);
  assert.equal(page({ chosen: "de" }).elastosWords.addressed(route), "/apps/wallet/?home_origin=x&elastos_language=de#home_token=t");
  assert.equal(page({ languages: ["de"], chosen: "en" }).elastosWords.addressed("/apps/wallet/"), "/apps/wallet/?elastos_language=en");
});

test("plural, order and an unknown sentence", () => {
  const german = page({ languages: ["de"] });
  assert.equal(german.say("a.items", { count: 1 }), "1 Ding");
  assert.equal(german.say("a.items", { count: 0 }), "0 Dinge");
  assert.equal(german.say("a.asks", { person: "Ada", thing: "Tee" }), "Um Tee bittet Ada.");
  const link = { link: true };
  assert.deepEqual([...german.say.parts("a.asks", { person: link, thing: "Tee" })], ["Um ", "Tee", " bittet ", link, "."]);
  assert.equal(german.say("a.new"), "Not translated yet.");
  assert.equal(german.say.english("a.gone"), "This file is gone.");
  const english = page();
  assert.equal(english.say("a.items", { count: 1 }), "1 item");
  assert.equal(english.say("a.items", { count: 2 }), "2 items");
});

test("an English text that somebody else made is said again, and names stay as they are", () => {
  const german = page({ languages: ["de"] });
  assert.equal(german.say.again("This file is gone."), "Diese Datei gibt es nicht mehr.");
  assert.equal(german.say.again("Ada asks for tea."), "Um tea bittet Ada.");
  assert.equal(german.say.again("report-final.pdf"), "report-final.pdf");
  assert.equal(page().say.again("This file is gone."), "This file is gone.");
});

test("a name keeps its letters, also when it is spelled like a sentence of Home", () => {
  const german = page({ languages: ["de"] });
  assert.equal(german.say.again("Save asks for This file is gone.."), "Um This file is gone. bittet Save.");
  assert.equal(german.say.again("Not opened: Save. This file is gone."), "Save ist zu: Diese Datei gibt es nicht mehr.");
  // An app that marks its names has the rest of a sentence said again.
  const marked = german.say.marked;
  assert.equal(marked("\u2068Save\u2069 asks for Save.", "a"), "Um Sichern bittet Save.");
  assert.equal(marked("\u2068Save\u2069", "a"), "Save");
  assert.equal(marked("Save", "a"), "Sichern");
  assert.equal(marked("\u2068Ada asks for tea\u2069 asks for \u2068Save. Save. x\u2069.", "a"), "Um Save. Save. x bittet Ada asks for tea.");
  assert.equal(marked("This text was cut: \u2068Sav", "a"), "This text was cut: Sav");
  assert.equal(page().say.marked("\u2068Save\u2069 asks for Save.", "a"), "Save asks for Save.");
});

test("a page and the command line know the same values as words of Home", () => {
  const listed = (source, from, to) => [...source.slice(source.indexOf(from), source.indexOf(to, source.indexOf(from))).matchAll(/"(\w+)"/g)].map(([, name]) => name);
  const inPages = listed(read("words/page.js"), "WORDS_OF_HOME = new Set([", "]);");
  assert.ok(inPages.includes("error") && !inPages.includes("name"));
  assert.deepEqual(listed(read("elastos/crates/elastos-common/src/words.rs"), "WORDS_OF_HOME: &[&str] = &[", "];"), inPages);
});

test("the right-to-left test language is complete and turns the page", () => {
  const { say, html, elastosWords } = page({ address: "ar-XB" });
  assert.equal(html.attributes.dir, "rtl");
  assert.equal(elastosWords.direction(), "rtl");
  assert.equal(elastosWords.along(16), -16);
  assert.equal(page().elastosWords.along(16), 16);
  for (const key of ["a.save", "a.gone", "a.new"]) assert.doesNotMatch(say(key), /[A-Za-z]/);
  assert.match(say("a.asks", { person: "Ada", thing: "tea" }), /Ada.*tea/);
  // What a person types stays as it is typed.
  assert.match(say("a.run", { name: "kubo" }), /`elastos setup --with kubo`، .* elastos:\/\/home\/a\?b [^a-z]*$/);
  assert.equal(page().html.attributes.dir, undefined);
});

test("text in an HTML file is said once, and what the page wrote there stays", () => {
  const waiting = element("Save", { "data-say": "a.save", title: "Save", "data-say-title": "a.save" });
  const written = element("Written by the page", { "data-say": "a.save" });
  // The sentences of the app come after the library itself, and nobody has to
  // ask for the page to be filled with them.
  const german = page({ languages: ["de"], elements: [waiting, written] });
  assert.equal(waiting.text(), "Sichern");
  assert.equal(waiting.attributes.title, "Sichern");
  assert.equal(written.text(), "Written by the page");
  german.elastosWords.set("en");
  assert.equal(waiting.text(), "Save");
  assert.equal(german.html.attributes.lang, "en");
  assert.equal(german.events.at(-1).detail.language, "en");
});

test("only Home changes the language of an open frame", () => {
  const frame = page({ framed: true });
  const tell = (more) => frame.listeners.message({ source: frame.parent, origin: "null", data: { type: "elastos:ui-preference", preferences: { language: "de" } }, ...more });
  tell({ source: {} });
  tell({ origin: "https://other.example" });
  assert.equal(frame.elastosWords.language(), "en");
  tell({});
  assert.equal(frame.elastosWords.language(), "de");
});

test("a completed API response is usable while the translations are still pending", async () => {
  const response = new Response("complete");
  const german = page({ address: "de", fetch: async () => response });
  let finish;
  german.window.loadTheAnswers = () => new Promise(resolve => { finish = resolve; });
  const controller = new AbortController();
  const request = german.fetch("/api/capsules/catalog", { signal: controller.signal });
  controller.abort();
  const first = await Promise.race([request, new Promise(resolve => setImmediate(() => resolve(null)))]);
  assert.equal(first, response);
  assert.equal(await first.text(), "complete");
  finish({ default: { "server.late": { en: "Late answer", de: "Späte Antwort" } } });
  await german.elastosWords.answers();
  assert.equal(german.say.again("Late answer"), "Späte Antwort");
});

test("a view redraws the first Runtime answer when its sentences arrive after fetch", async () => {
  const asked = [];
  const fetch = async (target, options) => { asked.push([target, options?.headers?.get?.("accept-language") ?? null]); return "answer"; };
  const answers = { "server.locked": { en: "Unlock Home first.", de: "Entsperre zuerst Home." } };
  const german = page({ languages: ["en"], address: "de", fetch });
  let finish;
  german.window.loadTheAnswers = () => new Promise(resolve => { finish = resolve; });
  assert.equal(german.say.again("Unlock Home first."), "Unlock Home first.");
  assert.equal(await german.fetch("/api/apps/home/summary"), "answer");
  let shown = german.say.again("Unlock Home first.");
  assert.equal(shown, "Unlock Home first.");
  german.addEventListener("elastos:language", () => { shown = german.say.again("Unlock Home first."); });
  finish({ default: answers });
  await german.elastosWords.answers();
  assert.equal(german.say.again("Unlock Home first."), "Entsperre zuerst Home.");
  assert.equal(shown, "Entsperre zuerst Home.");
  assert.deepEqual(asked, [["/api/apps/home/summary", "de"]]);
  // An English page asks for nothing more and changes no request.
  const english = page({ fetch, answers });
  asked.length = 0;
  await english.fetch("/api/apps/home/summary");
  assert.deepEqual(asked, [["/api/apps/home/summary", null]]);
  assert.equal(english.elastosWords.has("server.locked"), false);
});

test("the preview of `elastos capsule dev` serves every file that its scripts ask for", () => {
  const loader = "elastos/crates/elastos-server/src/dev_loader";
  const source = read(`${loader}.rs`);
  const files = { "home-frame.js": "capsules/home/browser/home-frame.js", "dev-shell.js": `${loader}/dev-shell.js`, "words.js": `${loader}/words.js` };
  for (const [name, path] of Object.entries(files)) {
    assert.ok(source.includes(`.route("/loader/${name}"`), `${name} is not served`);
    for (const [, asked] of read(path).matchAll(/(?:^|\n)import (?:[^"\n]* from )?"([^"]+)"/g)) {
      assert.ok(files[asked.replace(/^(?:\.|\/loader)\//, "")], `${name} asks for ${asked}`);
    }
  }
  // It has no Home beside it that could hand out the answers of the Runtime.
  assert.doesNotMatch(read(files["words.js"]), /\/apps\/home\//);
  assert.match(read(files["words.js"]), /\(Vorschau\)/);
});

test("German daily limits keep the value that System saves", () => {
  const { elastosWords } = page({ chosen: "de" });
  const options = [...read("capsules/home/browser/settings/index.html")
    .match(/<select id="ai-provider-daily"[\s\S]*?<\/select>/)[0]
    .matchAll(/<option value="(\d+)"[^>]*>(.*?)<\/option>/g)]
    .map(([, value, textContent]) => ({ value, textContent }));
  const dailySelect = { options, append(option) { options.push(option); } };
  const source = read("capsules/home/browser/settings/system.js").match(/const showDailyLimit = [\s\S]*?\n  };/)[0];
  const show = vm.runInNewContext(source + "\nshowDailyLimit", { dailySelect, elastosWords, document: { createElement: () => ({}) } });
  show(7500);
  assert.equal(dailySelect.value, "7500");
  assert.deepEqual(options.filter(o => +o.value >= 1000).map(o => o.textContent), ["2.000", "10.000", "7.500"]);
  show(0);
  assert.equal(options.find(o => o.value === "0").textContent, "No daily limit");
});

test("Inbox uses the singular in the summary and the details for one day", () => {
  for (const [language, day, days] of [["en", "1 day", "2 days"], ["de", "1 Tag", "2 Tage"]]) {
    const { say, elastosWords } = page({ chosen: language });
    const catalogue = JSON.parse(read(`words/${language}/inbox.json`));
    for (const key of ["inbox.days_days", "inbox.term_days_days_run_by_run_by_in_location"]) {
      elastosWords.add({ [key]: { en: catalogue[key], de: catalogue[key] } });
      for (const [count, expected] of [[1, day], [2, days]]) {
        const text = say(key, { days: count, term_days: count, run_by: "Ada", location: "Berlin" });
        assert.equal(text.split(",")[0], expected);
      }
    }
  }
});

test("the message time and the connection that did not answer follow Home's language", async (t) => {
  const { messageLine } = await import("../capsules/home/browser/settings/connections-section.js");
  const before = elastosWords.language();
  t.after(() => elastosWords.set(before));
  elastosWords.set("de");
  const text = messageLine({ modules: [{ bundle_cid: "b", name: "Quiet Line" }] },
    { app: "chat-room", person: "Bob", connection: "built-in", instead_of: "b", became: "arrived", at: 1700000000 });
  assert.match(text, /^\d\d:\d\d  Chat an Bob/);
  assert.match(text, /Quiet Line hat nicht geantwortet\.$/);
});

test("Inbox explains when to try Home again in plain words", () => {
  const inbox = JSON.parse(read("words/en/inbox.json"));
  assert.equal(inbox["inbox.this_home_is_not_reachable_on_its_network_yet"],
    "Home cannot be reached yet. Try again in a moment.");
});

test("a person reads no word for how computers are joined", () => {
  // Search words help somebody who types such a word. Names of settings and what stands in braces are no sentences.
  const searched = new Set(["home-gui.internet_websites_hosts_allowed_block", "system.about_connection_module_device_version_sleep"]);
  const inside = /\b(?:[Ii]nternet|[Nn]etworks?|Netz(?:e|en|es|werke?n?s?)?|[Cc]arrier|DIDs?)\b/;
  const texts = (value) => typeof value === "string" ? [value] : Object.values(value).flatMap(texts);
  for (const text of ["Allow internet access", "Unsupported network", "Ohne Netz bauen", "Carrier is ready", "Copy your DID"]) assert.match(text, inside);
  for (const language of ["en", "de"])
    for (const area of readdirSync(new URL(`../words/${language}/`, import.meta.url)))
      for (const [key, value] of Object.entries(JSON.parse(read(`words/${language}/${area}`))))
        for (const text of searched.has(key) ? [] : texts(value))
          assert.doesNotMatch(text.replace(/\{+\w+\}+|\[carrier\.\w+\]|--[\w-]+/g, ""), inside, `${language} ${key}`);
});
