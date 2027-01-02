#!/usr/bin/env node
// The one place of every sentence: words/<language>/<area>.json.
//
//   node scripts/words.mjs check          every sentence is there, in every language
//   node scripts/words.mjs build          write the page and Rust catalogues
//   node scripts/words.mjs take [file]... move new sentences from the code into words/
//   node scripts/words.mjs missing        sentences that a language does not have yet
//   node scripts/words.mjs english        sentences that every person reads in English
//   node scripts/words.mjs mirror         start and end instead of left and right in the styles
//
// After joining a branch that still has sentences in its code: take, build,
// translate what `missing` lists, check. See docs/WORDS.md.
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { existsSync, mkdirSync, readFileSync, readdirSync, unlinkSync, writeFileSync } from "node:fs";
import { basename, dirname, join, relative, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { sentencesOf, sentencesOfHtml, slug, squeezed, takeHtml, takeScript } from "./words/pages.mjs";
import { mirrored, oneSided } from "./words/sides.mjs";
import { helpOf, isSaidAttribute, isSentence, namesGiven, rustKeys, stringsOf, takeHelp, takeRust } from "./words/rust.mjs";

export const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), "..");
export const LANGUAGES = ["en", "de"];
const read = (path) => readFileSync(join(ROOT, path), "utf8");

// ---- The sentences ---------------------------------------------------------

// JSON.parse keeps only the last value of a repeated key. Count the keys in
// the outer object before using its values, skipping quoted text and forms.
export function readArea(text, path) {
  const entries = JSON.parse(text);
  let depth = 0;
  let count = 0;
  for (const [token] of text.matchAll(/"(?:[^"\\]|\\.)*"(?:\s*:)?|[{}]/g)) {
    if (token === "{") depth += 1;
    else if (token === "}") depth -= 1;
    else if (depth === 1 && token.endsWith(":")) count += 1;
  }
  if (count !== Object.keys(entries).length) throw new Error(`${path}: one key stands twice`);
  return entries;
}

export function catalogue(language, found) {
  const folder = join(ROOT, "words", language);
  const areas = {};
  if (!existsSync(folder)) return areas;
  for (const file of readdirSync(folder).filter((name) => name.endsWith(".json")).sort()) {
    const path = `words/${language}/${file}`;
    areas[file.slice(0, -5)] = readArea(read(path), path);
  }
  const count = Object.values(areas).reduce((sum, entries) => sum + Object.keys(entries).length, 0);
  if (count !== flat(areas).size) {
    const message = `words/${language}: one key stands in two files`;
    if (!found) throw new Error(message);
    found.push(message);
  }
  return areas;
}

function writeArea(language, area, entries) {
  mkdirSync(join(ROOT, "words", language), { recursive: true });
  const lines = Object.entries(entries).map(([key, value]) => `  ${JSON.stringify(key)}: ${JSON.stringify(value)}`);
  writeFileSync(join(ROOT, "words", language, `${area}.json`), `{\n${lines.join(",\n")}\n}\n`);
}

// Texts that no person reads, each group under its reason: a string counts in
// every file, { in, text } only in the files whose path ends so.
let technicalList = null;
export function technicalIn(path) {
  technicalList ||= Object.values(JSON.parse(read("words/technical.json"))).flat();
  return new Set(technicalList.flatMap((entry) => {
    if (typeof entry === "string") return [entry];
    return path.endsWith(entry.in) ? [entry.text] : [];
  }));
}

// Short labels in the Runtime that nothing marks as something a person reads.
let labelList = null;
function labelsIn(path) {
  labelList ||= Object.entries(JSON.parse(read("words/labels.json")));
  return new Set(labelList.flatMap(([file, texts]) => (path.endsWith(`/${file}`) ? texts : [])));
}

// ---- The files of the pages ------------------------------------------------

const NOT_OURS = /(?:^|\/)(?:vendor|node_modules|assets|icons)\/|\.test\.m?js$|\/(?:mgba|chat_room_ui|words-client|view-words|answers|katex[\w.-]*)\.js$|\/(?:qrcode|walletconnect-storage)\.mjs$|\.min\.js$|\/(?:browser|settings|gui|_shared|dev_loader|guest)\/words\.js$/;
const INLINE_SCRIPT = /<script(?![^>]*\ssrc=)(?![^>]*json)(?![^>]*importmap)[^>]*>([\s\S]*?)<\/script>/g;
const generatedFrom = /^\/\* GENERATED from (\S+) /;

function walkFolder(folder) {
  const found = [];
  for (const entry of readdirSync(join(ROOT, folder), { withFileTypes: true })) {
    if (entry.name.startsWith(".")) continue;
    const path = `${folder}/${entry.name}`;
    if (entry.isDirectory()) { if (!/^(?:vendor|node_modules|target|icons)$/.test(entry.name)) found.push(...walkFolder(path)); } else if (entry.isFile()) found.push(path);
  }
  return found;
}

// The desktop and the page of System stand in Home's folder, each with a words.js
// of its own.
const SETTINGS = "capsules/home/browser/settings";
const DESKTOP = "capsules/home/browser/gui";
const pagesOfApps = () => readdirSync(join(ROOT, "capsules")).sort().filter((name) => !name.startsWith("_"))
  .map((area) => ({ area, page: `capsules/${area}/browser` }))
  // The page for somebody who has the link to a conversation and no Home.
  .concat({ area: "home-gui", page: DESKTOP }, { area: "system", page: SETTINGS }, { area: "chat-guest", page: "capsules/chat-room/app/guest" })
  // Pages that no release has any more. Tests still read them, with their sentences.
  .concat(["chat-room", "inbox", "library", "marketplace", "assistant"].map((area) => ({ area, page: `scripts/fixtures/former-pages/${area}/browser` })))
  .filter(({ page }) => existsSync(join(ROOT, page)));

// { path, area, page, original }: `page` is the folder its words.js stands in,
// `original` the file it is a copy of.
export function pageFiles() {
  const files = [];
  const shared = walkFolder("capsules/_shared").filter((path) => /\.m?js$/.test(path) && !NOT_OURS.test(path));
  const sharedText = new Map(shared.map((path) => [path.split("/").pop(), read(path)]));
  for (const path of shared) files.push({ path, area: "shared", page: "capsules/_shared", original: "" });
  const seen = new Map();
  for (const { page, area } of pagesOfApps()) {
    for (const path of walkFolder(page)) {
      if ([SETTINGS, DESKTOP].some((part) => page !== part && path.startsWith(`${part}/`))) continue;
      if (!/\.(?:m?js|html)$/.test(path) || NOT_OURS.test(path) || Object.values(LATER).includes(path)) continue;
      const name = path.split("/").pop();
      const text = read(path);
      const header = generatedFrom.exec(text)?.[1];
      let original = header || (sharedText.get(name) === text ? `capsules/_shared/${name}` : "");
      if (!original && text.length > 400) {
        if (seen.has(text)) original = seen.get(text);
        else seen.set(text, path);
      }
      files.push({ path, area, page, original });
    }
  }
  // The preview of `elastos capsule dev` draws with Home's frame.
  for (const name of ["dev-shell.js"]) files.push({ path: `${PREVIEW}/${name}`, area: "cli", page: PREVIEW, original: "" });
  return files;
}
const PREVIEW = "elastos/crates/elastos-server/src/dev_loader";
// The page around a document that a person has published.
const PUBLISHED = "elastos/crates/elastos-server/src/documents-static.html";

// ---- The files of the Runtime and its helpers ------------------------------

// `area` names the file in words/, `prints` is true where a person reads what
// the program prints.
const SERVER = "elastos/crates/elastos-server/src";
const SERVER_WORDS = `${SERVER}/words_en`;
const COMMAND_LINE = /\/src\/(?:main|setup|update|update_controller|publish|sources|ipfs|init|runtime_control|shares|binaries|supervisor|gateway_entry|server_infra|dev_host|dev_loader|app_install|install_transaction|installed_release|release_closure|localhost_file_migration|\w+_cmd)(?:\.rs|\/)/;
const crate = (folder, area, more = {}) => ({ folder: `${folder}/src`, area: () => area, made: `${folder}/src/words_en.rs`, ...more });
export const CRATES = [
  { folder: SERVER, area: (path) => (COMMAND_LINE.test(path) ? "cli" : "server"), made: `${SERVER}/words_en.rs`, prints: true, shared: true },
  crate("elastos/crates/elastos-common", "common"),
  // Home's own apps that draw their screen through Home, which says it again.
  crate("capsules/people", "people", { app: true }),
  crate("capsules/_next/people", "people", { app: true }),
  { folder: "capsules/marketplace/sealed/src/sale", area: () => "marketplace",
    made: "capsules/marketplace/sealed/src/sale/words_en.rs", app: true },
  crate("capsules/wallet-walletconnect/sealed", "wallet-walletconnect", { app: true }),
  crate("capsules/inbox/sealed", "inbox", { app: true }),
  crate("capsules/browser/sealed", "browser-app", { app: true }),
  crate("capsules/services", "services", { app: true }),
  crate("capsules/documents", "documents", { app: true }),
  crate("capsules/home-cli", "terminal", { app: true, prints: true }),
  // The desktop decides in this one, and Home says it again.
  crate("capsules/home-desk", "home-desk", { app: true }),
  crate("capsules/webspace-provider", "webspace"),
  crate("capsules/model-provider", "model"),
];
// Another program compiles these files too and has no words of its own.
const IN_ANOTHER_PROGRAM = ["elastos/crates/elastos-server/src/named_addresses.rs"];
// These keep their sentences in their code, and words/ has them word for word:
// the Runtime core, which stays as small as it is; helpers with a sentence or
// two; and the part of Chat that is built by itself (docs/WORDS.md).
const KEPT = [
  { area: "core", folders: ["elastos/crates/elastos-runtime/src"] },
  { area: "helpers", files: IN_ANOTHER_PROGRAM, folders: [
    ...["auth", "compute", "frame-rules", "identity", "model-contract", "person-parcel", "storage", "tls", "vz", "wallet-contract", "webspace"].map((name) => `elastos/crates/elastos-${name}/src`),
    "elastos/capsules/localhost-provider/src",
    ...["browser-engine-adapter", "chain-provider", "did-provider", "exit-provider", "ipfs-provider", "operator-drive-adapter", "tunnel-provider", "wallet-provider"].map((name) => `capsules/${name}/src`),
  ] },
  { area: "chat-ui", folders: ["capsules/chat-room-ui/src"], app: true },
  // The sealed Chat says them again itself (its words.rs).
  { area: "chat-app", folders: ["capsules/chat-room/app/src"], app: true },
  { area: "terminal-help", folders: [], commands: "capsules/home-cli/src/commands.json" },
];
// These have their sentences in English only, each for its reason (docs/WORDS.md).
// `english` lists them. `check` refuses sentences in a place that is neither
// here nor in words/, so a new program cannot be forgotten.
const SEALED_SCREEN = "Home draws the larger screen of a sealed app as the app speaks";
const SWITCHED_OFF = "a first version that is switched off";
export const IN_ENGLISH = [
  ...["archive-manager", "gba-emulator", "media-viewer", "system", "_next/wallet"]
    .map((name) => ({ path: `capsules/${name}/src/`, app: true, why: SEALED_SCREEN })),
  ...["assistant/sealed", "library/sealed", "marketplace/sealed"]
    .map((name) => ({ path: `capsules/${name}/src/`, app: true, why: SEALED_SCREEN })),
  { path: "capsules/home-cli/src/view/", app: true, why: SEALED_SCREEN },
  { path: "capsules/agent-host/src/", why: "an agent's own page, and what it writes to an AI model" },
  { path: "capsules/helper/src/", why: "text for a model" },
  { path: "elastos/tools/lasting/src/", why: "a tool for the people who make Home" },
  { path: "elastos/tools/browser-vm-guest-control-bridge/src/", why: "a line for the log of Browser's small machine" },
  { path: "elastos/capsules/shell/src/", why: "names of capsules, not sentences" },
  { path: "elastos/crates/elastos-home-icon/src/", app: true, why: "its own pages, before there is a Home" },
  { path: "elastos/crates/elastos-capsule-os/src/pass.rs", app: true, why: "the library inside an app of any publisher, which speaks as that app does" },
  { path: "elastos/crates/elastos-phone-wallet/src/talk.rs", why: "what Home answers the program of a connected wallet, which shows it to nobody" },
  { path: "elastos/crates/elastos-household/src/", why: SWITCHED_OFF },
  { path: "elastos/crates/elastos-abilities/src/", why: SWITCHED_OFF },
  { path: "elastos/crates/elastos-server/src/abilities_page.html", why: SWITCHED_OFF },
];
// The source of every program of Home, however deep its folder lies.
const PROGRAMS = ["capsules", "elastos/crates", "elastos/capsules", "elastos/tools"];
function programFolders(folder) {
  const inside = readdirSync(join(ROOT, folder), { withFileTypes: true }).filter((entry) => entry.isDirectory()).map(({ name }) => name).sort();
  const own = inside.includes("src") && existsSync(join(ROOT, folder, "Cargo.toml")) ? [`${folder}/src`] : [];
  return own.concat(inside.filter((name) => !/^(?:\..*|src|tests|fuzz|vendor|node_modules|target)$/.test(name))
    .flatMap((name) => programFolders(`${folder}/${name}`)));
}

// Home's page draws the sealed views without saying them again (docs/WORDS.md).
const SEALED_VIEWS = /^capsules\/home-cli\/src\/view\//;
const FOR_DEVELOPERS = /\/(?:pinned_model_process_proof|words_en|worker_load_home)\.rs$/;
// These outputs are checked byte for byte, including unexpected files.
// They must never supply their own list of calls.
const serverPart = (path) => dirname(path) === SERVER_WORDS && path.endsWith(".rs");
const TEST_FILE = /\/(?:tests|benches|examples|fuzz|vendor|target)\/|_tests?\/|\/tests?\.rs$|_tests?\.rs$|_tests?_|\/test_/;

// { path, area, crate }
export function rustFiles() {
  return CRATES.flatMap((entry) => walkFolder(entry.folder)
    .filter((path) => path.endsWith(".rs") && !TEST_FILE.test(path.slice(entry.folder.length))
      && !FOR_DEVELOPERS.test(path) && !serverPart(path) && !SEALED_VIEWS.test(path) && !IN_ANOTHER_PROGRAM.includes(path))
    .map((path) => ({ path, area: entry.area(path), crate: entry })));
}

const RUST_HEADER = "// GENERATED by `node scripts/words.mjs build` from words/en/ - do not edit.\n";
function rustEntry(key, words) {
  const arm = (suffix, text) => `    (${JSON.stringify(key)}${suffix}) => {\n        ${rustText(text)}\n    };\n`;
  return typeof words === "string" ? arm("", words) : ["one", "other"].map(form => arm(`, ${form}`, words[form])).join("");
}

function madeForCrate(entry, files, areas, english) {
  const keys = new Set(files.filter((file) => file.crate === entry).flatMap((file) => rustKeys(read(file.path))));
  if (entry.shared) return serverWords(areas, keys);
  const arms = [...keys].filter((key) => english.has(key)).sort().map((key) => rustEntry(key, english.get(key)));
  return [[entry.made, `${RUST_HEADER}//! The English text of each sentence of this crate, as a literal.
macro_rules! say {
${arms.join("")}}
`]];
}

// Keep a plural's arms together. Reserve the header, two attributes, macro
// declaration, three forwarding lines and closing brace even for the last part.
function areaParts(area, entries, keys) {
  const parts = [""];
  let lines = 8;
  for (const key of Object.keys(entries).filter((key) => keys.has(key)).sort()) {
    const arm = rustEntry(key, entries[key]);
    const size = arm.split("\n").length - 1;
    if (lines + size > 1400) {
      parts.push("");
      lines = 8;
    }
    parts[parts.length - 1] += arm;
    lines += size;
  }
  return parts.map((arms, index) => {
    const name = parts.length === 1 ? area : `${area}_${index + 1}`;
    return { name, module: name.replaceAll("-", "_"), arms };
  });
}

// Rust matches a literal at compile time. Forward tokens, not expressions:
// format!, concat! and attributes all need the original literal. The last
// matcher has no fallback, so an unknown key still fails to compile.
export function serverWords(areas, keys) {
  // Sort stems, not filenames: rustfmt places "home" before "home_desk".
  const parts = Object.keys(areas).sort().flatMap((area) => areaParts(area, areas[area], keys));
  const modules = parts.map(({ name, module }) => {
    const path = name === module ? "" : `#[path = "words_en/${name}.rs"]\n`;
    return `${path}mod ${module};\n`;
  });
  const active = parts.filter(({ arms }) => arms);
  const forward = (next) => next ? `    ($($args:tt)*) => {
        $crate::__words_${next.module}!($($args)*)
    };
` : "";
  const root = `${RUST_HEADER}//! The English text of each sentence of this crate, as a literal.
${modules.join("")}
#[macro_export]
macro_rules! say {
${forward(active[0])}}
`;
  const files = parts.map((part) => {
    const text = part.arms ? `#[doc(hidden)]
#[macro_export]
macro_rules! __words_${part.module} {
${part.arms}${forward(active[active.indexOf(part) + 1])}}
` : "// This area has no server calls.\n";
    return [`${SERVER_WORDS}/${part.name}.rs`, RUST_HEADER + text];
  });
  return [[`${SERVER_WORDS}.rs`, root], ...files];
}

// The sentences that stand in the code of one of these.
function keptSentences({ folders, files = [], app = false, commands }) {
  const texts = new Set();
  if (commands) {
    const { commands: known, controls } = JSON.parse(read(commands));
    for (const { summary, description } of [...known, ...controls]) for (const text of [summary, description]) if (text) texts.add(text);
  }
  const inFolders = folders.flatMap((folder) => walkFolder(folder).filter((name) => name.endsWith(".rs") && !TEST_FILE.test(name.slice(folder.length))));
  for (const path of [...files, ...inFolders]) {
    takeRust(read(path), { app, except: technicalIn(path), also: labelsIn(path), keep: (text) => { texts.add(text); return "kept.x"; } });
  }
  return texts;
}
const rustText = (text) => `"${text.replace(/[\\"]/g, "\\$&").replaceAll("\n", "\\n").replaceAll("\t", "\\t").replaceAll("\r", "\\r").replace(/[\u200b-\u200f\u2028-\u202e\u0000-\u001f]/g, (sign) => `\\u{${sign.codePointAt(0).toString(16)}}`)}"`;

// The sentences of each place that words/ does not have: { path, why, texts },
// and with an empty `why` where nobody has said that they stay in English.
export function onlyInEnglish() {
  const known = new Set([...pageFiles(), ...rustFiles()].map(({ path }) => path).concat(PUBLISHED));
  const kept = KEPT.flatMap(({ folders, files = [] }) => [...folders.map((folder) => `${folder}/`), ...files]);
  const places = IN_ENGLISH.map((entry) => ({ ...entry, texts: new Set() }));
  for (const folder of PROGRAMS.flatMap(programFolders)) {
    for (const path of walkFolder(folder)) {
      if (!/\.(?:rs|html|m?js)$/.test(path) || known.has(path) || NOT_OURS.test(path)
        || TEST_FILE.test(path.slice(folder.length)) || FOR_DEVELOPERS.test(path) || serverPart(path)) continue;
      if (kept.some((start) => path.startsWith(start))) continue;
      const texts = textsOfFile(path, places.find((entry) => path.startsWith(entry.path))?.app);
      if (!texts.length) continue;
      let place = places.find((entry) => path.startsWith(entry.path));
      if (!place) places.push(place = { path, why: "", texts: new Set() });
      texts.forEach((text) => place.texts.add(text));
    }
  }
  return places;
}

function textsOfFile(path, app = false) {
  const text = read(path);
  const technical = technicalIn(path);
  const texts = [];
  const script = (source) => sentencesOf(source, technical).found
    .forEach((entry) => texts.push(...(entry.pieces || [entry]).map((piece) => piece.text.replace(/[\ue000-\uf8ff]/g, "{}"))));
  if (path.endsWith(".rs")) {
    takeRust(text, { app, except: technical, also: labelsIn(path), keep: (said) => { texts.push(typeof said === "string" ? said : said.other); return "kept.x"; } });
  } else if (path.endsWith(".html")) {
    texts.push(...sentencesOfHtml(text, technical).filter((entry) => !entry.key).map((entry) => entry.text));
    for (const [, inline] of text.matchAll(INLINE_SCRIPT)) script(inline);
  } else script(text);
  return texts;
}

// Apps load these files from Home. They bring only their own words with them.
const FOR_APPS = /^capsules\/home\/browser\/(?:home-navigation-client|home-clipboard-client|tab-client)\.js$|^capsules\/home\/browser\/wallet-signin-(?:flow|methods|options)\.mjs$/;
const FOR_APPS_WORDS = "capsules/home/browser/words-client.js";
const libraryOf = (file) => {
  if (FOR_APPS.test(file.path)) return `./${basename(FOR_APPS_WORDS)}`;
  const depth = relative(join(ROOT, file.page), dirname(join(ROOT, file.path)));
  return depth ? `${"../".repeat(depth.split("/").length)}words.js` : "./words.js";
};

// These come only when somebody opens what they are for, and so do the
// sentences that no other file of their page has.
const LATER = Object.fromEntries(["capsules/home/browser/gui/screen/system",
  ...["home-share-file", "home-wallet-question", "home-recovery-kit", "home-passphrase-change", "home-opens-by-itself"].map((name) => `capsules/home/browser/${name}`),
  "scripts/fixtures/former-pages/marketplace/browser/src/own-copies", "scripts/fixtures/former-pages/marketplace/browser/src/paid-apps"]
  .map((name) => [`${name}.js`, `${name}-words.js`]));

// ---- build -----------------------------------------------------------------

// One text for each language, in the order of LANGUAGES: a page waits for this file before its first picture.
// The desktop says what its sealed view wrote. An app that Home draws does not
// load these.
const VIEW_WORDS = "capsules/home/browser/gui/desk/view-words.js";
function linesOf(keys, english, others) {
  return [...keys].sort().map((key) => `${JSON.stringify(key)}:${JSON.stringify([english.get(key),
    ...Object.values(others).filter((all) => all.has(key)).map((all) => all.get(key))])},`).join("\n");
}
const wordsOfView = (english, others) => `/* GENERATED by \`node scripts/words.mjs build\` from words/ - do not edit. */\nimport "../words.js";\n\nelastosWords.add({\n${linesOf([...english.keys()].filter((key) => key.startsWith("home-desk.")), english, others)}\n});\n`;
// Only the page that draws apps says again what they wrote. The others do without that part of the library.
const DRAWS_APPS = /\bsay\.(?:marked|againParts|request|short)\(/;
const libraryFor = (files) => (files.some((file) => DRAWS_APPS.test(read(file.path))) ? read("words/page.js")
  : read("words/page.js").replace(/^ *\/\/ \[Only where Home draws[\s\S]*?^ *\/\/ \]\n/gm, ""));
// What the notes in words/page.js explain is for people who read it there.
const withoutNotes = (source) => source.replace(/^\s*\/\*[\s\S]*?\*\/\n/gm, "").replace(/^[ \t]*\/\/.*\n/gm, "");

function keysOfFiles(files, english) {
  const keys = new Set();
  for (const file of files) {
    const text = read(file.path);
    for (const match of text.matchAll(/["'`]([a-z][a-z0-9-]*\.[a-z0-9_]+)["'`]/g)) if (english.has(match[1])) keys.add(match[1]);
    for (const match of text.matchAll(/\sdata-say(?:-[a-z-]+)?="([^"]*)"/g)) match[1].split(" ").forEach((key) => { if (english.has(key)) keys.add(key); });
  }
  return keys;
}

export function wordsOfPage(page, files, english, others, answers) {
  const own = files.filter((entry) => entry.page === page && !LATER[entry.path]);
  const keys = keysOfFiles(own, english);
  // The preview has no Home beside it that could hand out the answers.
  const source = answers
    ? `import("/apps/home/answers.js?v=browser-${answers}")`
    : "Promise.resolve({ default: {} })";
  return `/* GENERATED by \`node scripts/words.mjs build\` from words/ - do not edit. */\n${withoutNotes(libraryFor(own)).replace('import("@answers")', source)}elastosWords.add({\n${linesOf(keys, english, others)}\n});\n`;
}

function wordsForLater(path, files, english, others) {
  const file = files.find((entry) => entry.path === path);
  const known = keysOfFiles(files.filter((entry) => entry.page === file.page && !LATER[entry.path]), english);
  const keys = [...keysOfFiles([file], english)].filter((key) => !known.has(key));
  return `// GENERATED by \`node scripts/words.mjs build\` from words/ - do not edit.\nimport "${libraryOf(file)}";\n\nelastosWords.add({\n${linesOf(keys, english, others)}\n});\n`;
}

const flat = (areas) => new Map(Object.values(areas).flatMap((entries) => Object.entries(entries)));

function catalogues(found) {
  const areas = catalogue("en", found);
  const others = Object.fromEntries(LANGUAGES.filter((name) => name !== "en").map((name) => [name, flat(catalogue(name, found))]));
  return { areas, english: flat(areas), others };
}

export function builtPages({ areas, english, others } = catalogues()) {
  const files = pageFiles();
  const rust = rustFiles();
  // What the view of the desktop writes stands in the file of its own page.
  const answers = wordsOfAnswers(rust.filter((file) => file.area !== "home-desk"), areas, english, others);
  // Browsers keep the file under its content's name (browser_capsules.rs).
  const name = createHash("sha256").update(answers).digest("hex").slice(0, 16);
  const inPreview = [`${PREVIEW}/dev-shell.js`, `${PREVIEW}.rs`, "capsules/home/browser/home-frame.js"].map((path) => ({ path, page: PREVIEW }));
  const pages = [...new Set(files.map((file) => file.page))].sort()
    .map((page) => [`${page}/words.js`, page === PREVIEW
      ? wordsOfPage(page, inPreview, english, others, "")
      : wordsOfPage(page, files, english, others, name)]);
  return [
    ...pages,
    [VIEW_WORDS, wordsOfView(english, others)],
    [FOR_APPS_WORDS, wordsOfPage("for apps", files.filter((file) => FOR_APPS.test(file.path)).map((file) => ({ ...file, page: "for apps" })), english, others, name)],
    ...Object.entries(LATER).map(([path, made]) => [made, wordsForLater(path, files, english, others)]),
    ...CRATES.flatMap((entry) => madeForCrate(entry, rust, areas, english)),
    [ANSWERS, answers],
  ];
}

// What the Runtime and its helpers answer is English. A page in another
// language loads these sentences and says the answer again (words/page.js).
const ANSWERS = "capsules/home/browser/answers.js";
// What Home asks in Inbox and before an app does something, as whole sentences.
const REQUESTS = "requests";
function wordsOfAnswers(files, areas, english, others) {
  const keys = new Set([...KEPT.map(({ area }) => area), REQUESTS].flatMap((area) => Object.keys(areas[area] || {})).concat(files.flatMap((file) => {
    // The help of a command is read at the terminal, never in a page.
    const text = read(file.path).replace(/#\[(?:command|arg|value)\([\s\S]*?\)\]\n/g, "");
    return rustKeys(text, /say|counted/);
  })));
  const lines = [...keys].filter((key) => english.has(key)).sort().map((key) => {
    const entry = { en: english.get(key) };
    for (const [language, all] of Object.entries(others)) if (all.has(key)) entry[language] = all.get(key);
    return `  ${JSON.stringify(key)}: ${JSON.stringify(entry)}`;
  });
  return `/* GENERATED by \`node scripts/words.mjs build\` from words/ - do not edit. */\nexport default {\n${lines.join(",\n")}\n};\n`;
}

function obsoleteParts(outputs, root) {
  const folder = join(root, SERVER_WORDS);
  if (!existsSync(folder)) return [];
  const wanted = new Set(outputs.map(([path]) => path));
  return readdirSync(folder).map((name) => `${SERVER_WORDS}/${name}`)
    .filter((path) => serverPart(path) && !wanted.has(path));
}

export function generatedProblems(outputs, root = ROOT) {
  const found = [];
  for (const [path, text] of outputs) {
    const file = join(root, path);
    if (!existsSync(file) || readFileSync(file, "utf8") !== text) found.push(`${path}: not built from words/ (node scripts/words.mjs build)`);
  }
  for (const path of obsoleteParts(outputs, root)) found.push(`${path}: obsolete Rust file (node scripts/words.mjs build)`);
  return found;
}

export function writeGenerated(outputs, root = ROOT) {
  mkdirSync(join(root, SERVER_WORDS), { recursive: true });
  for (const [path, text] of outputs) {
    const file = join(root, path);
    if (!existsSync(file) || readFileSync(file, "utf8") !== text) writeFileSync(file, text);
  }
  for (const path of obsoleteParts(outputs, root)) {
    const file = join(root, path);
    if (readFileSync(file, "utf8").startsWith(RUST_HEADER)) unlinkSync(file);
  }
}

function build() {
  writeGenerated(builtPages());
}

// ---- take ------------------------------------------------------------------

function keeper(english) {
  const byText = new Map();
  for (const [area, entries] of Object.entries(english)) {
    for (const [key, value] of Object.entries(entries)) {
      const name = `${area}\n${JSON.stringify(value)}`;
      if (!byText.has(name)) byText.set(name, key);
    }
  }
  return (area) => (value) => {
    const name = `${area}\n${JSON.stringify(value)}`;
    if (byText.has(name)) return byText.get(name);
    const base = `${area}.${slug(typeof value === "string" ? value : value.other)}`;
    const entries = english[area] ||= {};
    let key = base;
    for (let index = 2; key in entries; index += 1) key = `${base}_${index}`;
    entries[key] = value;
    byText.set(name, key);
    return key;
  };
}

function takePages(wanted) {
  const english = catalogue("en");
  const keep = keeper(english);
  const files = pageFiles();
  for (const file of files.filter((entry) => !entry.original && (!wanted.length || wanted.includes(entry.path)))) {
    const source = read(file.path);
    const technical = technicalIn(file.path);
    let made;
    if (file.path.endsWith(".html")) {
      made = takeHtml(source, { technical, keep: keep(file.area) });
      if (made !== source && !made.includes("words.js")) {
        made = made.replace(/^([ \t]*)<(?:script|link)\b/m, (whole, space) => `${space}<script type="module" src="${libraryOf(file)}"></script>\n${whole}`);
      }
    } else {
      made = takeScript(source, {
        technical,
        keep: keep(file.area),
        doubt: ({ why, text }) => console.log(`${file.path}: ${why}: ${text}`),
      });
      if (made !== source && !/^import ["'][./]*words(?:-client)?\.js["'];$/m.test(made)) {
        // Classic scripts get it from their HTML file.
        const isModule = /^\s*(?:import|export)\b/m.test(source);
        if (isModule) made = made.replace(/^((?:#!.*\n|\/\/.*\n|\/\*[\s\S]*?\*\/\n|\s*\n)*)/, (head) => `${head}import "${libraryOf(file)}";\n`);
      }
    }
    if (made === source) continue;
    writeFileSync(join(ROOT, file.path), made);
    for (const copy of files.filter((entry) => entry.original === file.path)) {
      const header = generatedFrom.test(read(copy.path)) ? `${read(copy.path).split("\n")[0]}\n` : "";
      writeFileSync(join(ROOT, copy.path), header + made);
    }
  }
  for (const file of rustFiles().filter((entry) => !wanted.length || wanted.includes(entry.path))) {
    const source = read(file.path);
    const made = takeRust(takeHelp(source, keep(file.area)), {
      printer: Boolean(file.crate.prints),
      app: Boolean(file.crate.app),
      command: file.area === "cli",
      also: labelsIn(file.path),
      except: technicalIn(file.path),
      keep: keep(file.area),
      doubt: ({ why, text }) => console.log(`${file.path}: ${why}: ${JSON.stringify(text)}`),
    });
    if (made !== source) writeFileSync(join(ROOT, file.path), made);
  }
  for (const entry of KEPT) keptSentences(entry).forEach(keep(entry.area));
  // Sentences that nothing says any more go, in every language.
  const said = keysSaid(english);
  for (const language of LANGUAGES) {
    const areas = language === "en" ? english : catalogue(language);
    for (const [area, entries] of Object.entries(areas)) {
      writeArea(language, area, Object.fromEntries(Object.entries(entries).filter(([key]) => said.has(key))));
    }
  }
}

// The standalone uninstaller can run without the rest of Home.
function uninstallWords() {
  const path = "scripts/install.sh";
  const block = read(path).match(/^UNINSTALL_WORDS = (\{[\s\S]*?^\})/m);
  if (!block) throw new Error(`${path}: missing uninstall messages`);
  return readArea(block[1], path);
}

function keysSaid(english) {
  const said = new Set(Object.keys(uninstallWords()));
  for (const file of pageFiles()) {
    const text = read(file.path);
    for (const match of text.matchAll(/["'`]([a-z][a-z0-9-]*\.[a-z0-9_]+)["'`]/g)) said.add(match[1]);
    for (const match of text.matchAll(/\sdata-say(?:-[a-z-]+)?="([^"]*)"/g)) match[1].split(" ").forEach((key) => said.add(key));
  }
  for (const file of rustFiles()) {
    const text = read(file.path);
    rustKeys(text).forEach((key) => said.add(key));
    for (const match of text.matchAll(/\sdata-say="([^"]*)"/g)) said.add(match[1]);
  }
  for (const entry of KEPT) {
    const texts = keptSentences(entry);
    for (const [key, text] of Object.entries(english[entry.area] || {})) if (texts.has(text)) said.add(key);
  }
  for (const key of Object.keys(english[REQUESTS] || {})) said.add(key);
  return said;
}

// ---- check -----------------------------------------------------------------

const placeholders = (text) => [...text.matchAll(/\{([A-Za-z_][A-Za-z0-9_]*)\}/g)].map((match) => match[1]).sort();
const textsOf = (entry) => (typeof entry === "string" ? [entry] : Object.entries(entry).filter(([name]) => name !== "by").map(([, text]) => text));
const formsOf = (language) => new Intl.PluralRules(language).resolvedOptions().pluralCategories;

export function problems() {
  const found = [];
  const words = catalogues(found);
  const { areas: english, english: all, others } = words;
  for (const [area, entries] of Object.entries(english)) {
    for (const [key, entry] of Object.entries(entries)) {
      if (!key.startsWith(`${area}.`)) found.push(`words/en/${area}.json: ${key} does not begin with ${area}.`);
      if (typeof entry !== "string" && (!entry.by || !entry.one || !entry.other)) found.push(`words/en/${area}.json: ${key} needs by, one and other`);
    }
  }
  for (const [language, other] of Object.entries(others)) {
    for (const [key, entry] of all) {
      const said = other.get(key);
      if (said === undefined) { found.push(`words/${language}: ${key} is missing: ${JSON.stringify(entry)}`); continue; }
      // "{count} file(s)" is one English text; another language may need its forms.
      const by = typeof said === "string" ? undefined : said.by;
      if (typeof entry === "string" ? by !== undefined && !placeholders(entry).includes(by) : by !== entry.by) { found.push(`words/${language}: ${key} has another shape`); continue; }
      if (typeof said !== "string") {
        const missing = formsOf(language).filter((form) => !said[form]);
        if (missing.length) found.push(`words/${language}: ${key} has no form ${missing.join(", ")}`);
      }
      // With forms of its own a language does not need the "s" of "request{many}".
      const known = new Set(textsOf(entry).flatMap(placeholders));
      const longest = placeholders(typeof entry === "string" ? entry : entry.other);
      const mine = placeholders(typeof said === "string" ? said : said.other);
      if (textsOf(said).flatMap(placeholders).some((name) => !known.has(name)) || (typeof said === typeof entry && longest.some((name) => !mine.includes(name)))) {
        found.push(`words/${language}: ${key} has other values than the English sentence`);
      }
      if (textsOf(said).some((text) => !text.trim())) found.push(`words/${language}: ${key} is empty`);
    }
    for (const key of other.keys()) if (!all.has(key)) found.push(`words/${language}: ${key} is no sentence of Home`);
  }
  const used = new Set();
  for (const [key, text] of Object.entries(uninstallWords())) {
    if (english.cli[key] !== text) found.push(`scripts/install.sh: ${key} differs from words/en/cli.json`);
    used.add(key);
  }
  for (const file of pageFiles()) {
    const text = read(file.path);
    if (file.path.endsWith(".html")) {
      for (const entry of sentencesOfHtml(text, technicalIn(file.path))) {
        if (!entry.key) { found.push(`${file.path}: a sentence without a key: ${JSON.stringify(entry.text)}`); continue; }
        used.add(entry.key);
        const said = all.get(entry.key);
        if (said === undefined) found.push(`${file.path}: no such key: ${entry.key}`);
        else if (squeezed(said) !== entry.text) found.push(`${file.path}: ${entry.key} says ${JSON.stringify(said)}, the file says ${JSON.stringify(entry.text)}`);
      }
      for (const inline of text.matchAll(INLINE_SCRIPT)) scan(file, inline[1]);
      continue;
    }
    scan(file, text);
  }
  function scan(file, text) {
    let seen;
    try { seen = sentencesOf(text, technicalIn(file.path)); } catch (error) { found.push(`${file.path}: cannot be read: ${error.message}`); return; }
    for (const name of seen.hidden) found.push(`${file.path}: something here is called ${name}, which hides the function of that name`);
    if (!file.original) {
      for (const entry of seen.found) {
        for (const piece of entry.pieces || [{ text: entry.text }]) found.push(`${file.path}: a sentence in the code: ${JSON.stringify(piece.text.replace(/[-]/g, "{}"))}`);
      }
    }
    for (const { key } of seen.uses) {
      if (key === null) continue;
      used.add(key);
      if (!all.has(key)) found.push(`${file.path}: no such key: ${key}`);
    }
    // Keys that stand in a table and are said later.
    for (const match of text.matchAll(/["'`]([a-z][a-z0-9-]*\.[a-z0-9_]+)["'`]/g)) if (all.has(match[1])) used.add(match[1]);
  }
  // A page that the Runtime writes itself marks its texts like the others.
  function written(path, html, technical) {
    for (const { key, text } of sentencesOfHtml(html, technical)) {
      if (!key) found.push(`${path}: a sentence without a key: ${JSON.stringify(text)}`);
      else if (all.get(key) !== text) found.push(`${path}: ${key} says ${JSON.stringify(all.get(key))}, the page says ${JSON.stringify(text)}`);
      else used.add(key);
    }
  }
  written(PUBLISHED, read(PUBLISHED), technicalIn(PUBLISHED));
  for (const file of rustFiles()) {
    const text = read(file.path);
    const technical = technicalIn(file.path);
    let seen;
    try { seen = stringsOf(text).found; } catch (error) { found.push(`${file.path}: cannot be read: ${error.message}`); continue; }
    for (const entry of seen) {
      if (technical.has(entry.text)) continue;
      if (!entry.test && /<(?:html|body|p|h1|title)\b/i.test(entry.text)) {
        written(file.path, entry.text, technical);
        continue;
      }
      const sentence = entry.place === "attribute"
        ? isSaidAttribute(entry)
        : isSentence(entry, { printer: Boolean(file.crate.prints), app: Boolean(file.crate.app), command: file.area === "cli", also: labelsIn(file.path) });
      if (sentence) found.push(`${file.path}: a sentence in the code: ${JSON.stringify(entry.text)}`);
    }
    for (const { short } of helpOf(text)) found.push(`${file.path}: a sentence in the code: ${JSON.stringify(short)}`);
    for (const key of rustKeys(text)) {
      used.add(key);
      if (!all.has(key)) found.push(`${file.path}: no such key: ${key}`);
    }
    for (const { key, names } of namesGiven(text)) {
      const wanted = [...new Set(textsOf(all.get(key) ?? "").flatMap(placeholders))].sort();
      if (wanted.join() !== names.join()) found.push(`${file.path}: ${key} needs ${wanted.join(", ") || "no value"}, the code gives ${names.join(", ") || "none"}`);
    }
  }
  for (const entry of KEPT) {
    const texts = keptSentences(entry);
    const known = new Map(Object.entries(english[entry.area] || {}).map(([key, text]) => [text, key]));
    for (const text of texts) if (!known.has(text)) found.push(`words/en/${entry.area}.json: does not have a sentence of ${entry.commands || (entry.folders.length > 1 ? "a helper" : entry.folders[0])}: ${JSON.stringify(text)} (node scripts/words.mjs take)`);
    for (const [text, key] of known) if (texts.has(text)) used.add(key);
  }
  for (const key of Object.keys(english[REQUESTS] || {})) used.add(key);
  for (const key of all.keys()) if (!used.has(key)) found.push(`words/en: nothing says ${key}`);
  for (const { path, why, texts } of onlyInEnglish()) {
    if (!why) for (const text of texts) found.push(`${path}: a sentence that no list knows: ${JSON.stringify(text)} (CRATES, KEPT or IN_ENGLISH in scripts/words.mjs)`);
    else if (!texts.size) found.push(`scripts/words.mjs: IN_ENGLISH names ${path}, which has no sentence`);
  }
  for (const path of styleSheets()) {
    for (const { name, value, line } of oneSided(read(path))) found.push(`${path}:${line}: one side only: ${name}: ${value} (node scripts/words.mjs mirror)`);
  }
  return found.concat(generatedProblems(builtPages(words)));
}

// ---- Style sheets ----------------------------------------------------------

// The style sheets of the pages, without the copies of a shared one.
function styleSheets() {
  const seen = new Set();
  return [...new Set(pageFolders().flatMap((folder) => walkFolder(folder)))].filter((path) => {
    if (!path.endsWith(".css") || NOT_OURS.test(path) || /^\/\* GENERATED from /.test(read(path))) return false;
    const text = read(path);
    if (seen.has(text)) return false;
    seen.add(text);
    return true;
  });
}
const pageFolders = () => ["capsules/_shared", ...pagesOfApps().map(({ page }) => page)];

function mirror() {
  for (const path of styleSheets()) {
    const text = read(path);
    const made = mirrored(text);
    if (made === text) continue;
    for (const folder of pageFolders()) {
      const copy = `${folder}/${basename(path)}`;
      if (existsSync(join(ROOT, copy)) && read(copy) === text) writeFileSync(join(ROOT, copy), made);
    }
    writeFileSync(join(ROOT, path), made);
  }
}

function missing() {
  const english = catalogue("en");
  for (const language of LANGUAGES.filter((name) => name !== "en")) {
    const other = catalogue(language);
    for (const [area, entries] of Object.entries(english)) {
      for (const [key, entry] of Object.entries(entries)) if (other[area]?.[key] === undefined) console.log(`${language}\t${area}\t${key}\t${JSON.stringify(entry)}`);
    }
  }
}

// ---- Back to plain code, for tests that read the source of a page ----------

let englishWords = null;
// The source as it reads in English: say("app.save") becomes "Save", and
// say("app.open_name", { name }) becomes `Open ${name}`.
export function spoken(source) {
  englishWords ||= flat(catalogue("en"));
  const english = englishWords;
  const text = source
    .replace(/^import ["'][./]*words(?:-client)?\.js["'];\n/gm, "")
    .replace(/^[ \t]*<script (?:type="module" )?src=["'][./]*words\.js["']><\/script>\n/gm, "")
    .replace(/\sdata-say(?:-[a-z-]+)?="[^"]*"/g, "")
    .replace(/^(?:[ \t]*\/\/.*\n)*[ \t]*elastosWords\.follow\([\s\S]*?\);\n/gm, "")
    .replace(/\belastosWords\.locale\(\)/g, "undefined")
    .replace(/\belastosWords\.language\(\)/g, '"en"')
    .replace(/\belastosWords\.(?:addressed|along)\(/g, "(");
  const quoted = (value) => (/["\\\n]/.test(value) ? JSON.stringify(value) : `"${value}"`);
  let made = "";
  let at = 0;
  if (/\b(?:say|told|said|tell|tell_error)!\(/.test(text)) return spokenRust(text, english);
  const callAt = /\bsay(\.english|\.parts)?\("([a-z][a-z0-9-]*\.[a-z0-9_]+)"/g;
  for (let match = callAt.exec(text); match; match = callAt.exec(text)) {
    const entry = english.get(match[2]);
    if (entry === undefined || match.index < at) continue;
    let index = callAt.lastIndex;
    let values = "";
    if (text[index] === ",") {
      const from = text.indexOf("{", index);
      const end = closing(text, from);
      values = text.slice(from + 1, end);
      index = text.indexOf(")", end);
    }
    const codes = new Map(splitArguments(values).map((part) => {
      const cut = /^([A-Za-z_][A-Za-z0-9_]*)\s*:\s*([\s\S]*)$/.exec(part);
      return cut ? [cut[1], spoken(cut[2])] : [part, part];
    }));
    const one = (sentence) => {
      if (!codes.size) return quoted(sentence);
      return `\`${sentence.replace(/[\\`]/g, "\\$&").replace(/\{([A-Za-z_][A-Za-z0-9_]*)\}/g, (whole, name) => (codes.has(name) ? `\${${codes.get(name)}}` : whole))}\``;
    };
    const list = (sentence) => `[${sentence.split(/(\{[A-Za-z_][A-Za-z0-9_]*\})/).filter(Boolean)
      .map((part) => (codes.has(part.slice(1, -1)) && part[0] === "{" ? codes.get(part.slice(1, -1)) : quoted(part))).join(", ")}]`;
    if (match[1] === ".parts") {
      made += text.slice(at, match.index)
        + (typeof entry === "string" ? list(entry) : `(${codes.get(entry.by)} === 1 ? ${list(entry.one)} : ${list(entry.other)})`);
      at = index + 1;
      callAt.lastIndex = at;
      continue;
    }
    let said = typeof entry === "string" ? one(entry) : `(${codes.get(entry.by)} === 1 ? ${one(entry.one)} : ${one(entry.other)})`;
    // `${say("a.b")}` inside a template is the sentence itself.
    let from = match.index;
    let to = index + 1;
    if (typeof entry === "string" && text.slice(from - 2, from) === "${" && text[to] === "}") {
      from -= 2;
      to += 1;
      said = said.startsWith("`") ? said.slice(1, -1) : entry.replace(/[\\`]/g, "\\$&");
    }
    made += text.slice(at, from) + said;
    at = to;
    callAt.lastIndex = to;
  }
  return unsaid(made + text.slice(at));
}

function spokenRust(text, english) {
  return text
    .replace(/\b(?:say|told)!\(\s*"([a-z][a-z0-9-]*\.[a-z0-9_]+)"\s*,?\s*\)/g, (whole, key) => (english.has(key) ? rustText(english.get(key)) : whole))
    .replace(/\b(e?print)!\(\s*"\{\}",\s*said!\(\s*"([a-z][a-z0-9-]*\.[a-z0-9_]+)"\s*\)\s*,?\s*\)/g, (whole, print, key) => (english.has(key) ? `${print}!(${rustText(english.get(key))})` : whole))
    .replace(/\btell(_error)?!\(\s*"([a-z][a-z0-9-]*\.[a-z0-9_]+)"/g, (whole, error, key) => (english.has(key) ? `${error ? "eprintln" : "println"}!(${rustText(english.get(key))}` : whole));
}

// say.again(message) shows an English text in the person's language; in English it
// is the message itself.
function unsaid(text) {
  let made = "";
  let at = 0;
  const callAt = /(?<![\w.])(?:window\.)?say\.again\(/g;
  for (let match = callAt.exec(text); match; match = callAt.exec(text)) {
    const open = callAt.lastIndex - 1;
    const end = closing(text, open);
    const inner = unsaid(text.slice(open + 1, end));
    const plain = /^[\w$.?]+(?:\([^()]*(?:\([^()]*\)[^()]*)*\))?$/.test(inner);
    made += text.slice(at, match.index) + (plain ? inner : `(${inner})`);
    at = end + 1;
    callAt.lastIndex = at;
  }
  return made + text.slice(at);
}

function closing(text, from) {
  let depth = 0;
  for (let index = from; index < text.length; index += 1) {
    const sign = text[index];
    if (sign === "\"" || sign === "'" || sign === "`") { index = endOfString(text, index); continue; }
    if ("{([".includes(sign)) depth += 1;
    if ("})]".includes(sign)) { depth -= 1; if (!depth) return index; }
  }
  return text.length;
}
function endOfString(text, from) {
  const quote = text[from];
  for (let index = from + 1; index < text.length; index += 1) {
    if (text[index] === "\\") { index += 1; continue; }
    if (text[index] === quote) return index;
    if (quote === "`" && text.startsWith("${", index)) index = closing(text, index + 1);
  }
  return text.length;
}
function splitArguments(text) {
  const parts = [];
  let from = 0;
  for (let index = 0; index < text.length; index += 1) {
    const sign = text[index];
    if (sign === "\"" || sign === "'" || sign === "`") { index = endOfString(text, index); continue; }
    if ("{([".includes(sign)) { index = closing(text, index); continue; }
    if (sign === ",") { parts.push(text.slice(from, index).trim()); from = index + 1; }
  }
  parts.push(text.slice(from).trim());
  return parts.filter(Boolean);
}

// ---- The command -----------------------------------------------------------

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  if (!process.execArgv.includes("--expose-internals")) {
    const run = spawnSync(process.execPath, ["--expose-internals", fileURLToPath(import.meta.url), ...process.argv.slice(2)], { stdio: "inherit" });
    process.exit(run.status ?? 1);
  }
  const [command, ...rest] = process.argv.slice(2);
  if (command === "build") build();
  else if (command === "missing") missing();
  else if (command === "english") {
    for (const { path, why, texts } of onlyInEnglish()) for (const text of texts) console.log(`en\t${path}\t${why}\t${JSON.stringify(text)}`);
  } else if (command === "mirror") mirror();
  else if (command === "take") {
    takePages(rest.map((path) => relative(ROOT, resolve(path))));
    build();
  } else if (command === "check") {
    const found = problems();
    found.forEach((line) => console.error(line));
    console.error(found.length ? `${found.length} to repair` : "every sentence is in its place");
    process.exit(found.length ? 1 : 0);
  } else {
    console.error("usage: words.mjs check | build | take [file]... | missing | english | mirror");
    process.exit(2);
  }
}
