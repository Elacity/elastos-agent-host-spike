// The screens of Home's sealed apps, and Home's questions over them, in the
// language of the person and from right to left.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";

await import("../capsules/home/browser/gui/words.js");
const { elastosWords } = globalThis;
elastosWords.add((await import("../capsules/home/browser/answers.js")).default);
elastosWords.set("de");
const { factAgain, inTheirLanguage, questionAgain, requestAgain: saidAgain, spansAgain, titleAgain } = await import("../capsules/home/browser/gui/screen/again.js");
const read = (path) => readFileSync(new URL(`../${path}`, import.meta.url), "utf8");
const theirs = (text) => `\u2068${text}\u2069`;
const span = (text, more = {}) => ({ text, style: 0, link: null, when: null, ...more });
const joined = (spans) => spans.map(({ text }) => text).join("");
const english = (area) => JSON.parse(read(`words/en/${area}.json`));

test("requests of Inbox are said in the person's language", () => {
  const ann = theirs("Ann");
  const notes = theirs("\"notes\"");
  const file = theirs("\"localhost://Users/a/b\"");
  const said = [
    [`${ann} wants to add you`, "Ann möchte dich hinzufügen"],
    [`${ann} wants to join Chat`, "Ann möchte dem Chat beitreten"],
    [`Add ${ann}`, "Ann hinzufügen"],
    ["Open Library", "Bibliothek öffnen"],
    [`${ann} asks this Home to hold custody`, "Ann bittet dieses Home um Verwahrung"],
    [`90 days, run by ${ann} in ${theirs("Oslo")}`, "90 Tage, betrieben von Ann in Oslo"],
    [`${theirs("Acme")} route · Approved`, "Weg zu Acme · Zugestimmt"],
    [`${theirs("Acme")} access request`, "Bitte um Zugriff auf Acme"],
    ["Update", "Aktualisieren"],
    ["Send transaction", "Transaktion senden"],
    ["Capability request", "Bitte um eine Berechtigung"],
    ["Buy access request", "Bitte um einen Kauf"],
    [`${ann} requests wallet approval for a purchase.`, "Ann bittet um eine Zustimmung in Wallet für: a purchase."],
    [`${ann} requests your AI model`, "Ann bittet um dein KI-Modell"],
    [`${ann} may use your Browser Engine`, "Ann darf deine Browser-Engine nutzen"],
    [`Install ${theirs("photos")}`, "photos installieren"],
    [`Use the service ${theirs("\"weather\"")} 1.2`, "Den Dienst \"weather\" 1.2 benutzen"],
    [`${notes} (publisher key ab12) asks to read ${file}.`, "\"notes\" (Herausgeberschlüssel ab12) möchte \"localhost://Users/a/b\" lesen."],
    [`${notes} asks to write its own folder.`, "\"notes\" möchte in den eigenen Ordner schreiben."],
    [`${notes} asks to delete ${file} in its own folder.`, "\"notes\" möchte \"localhost://Users/a/b\" im eigenen Ordner löschen."],
    [`${notes} asks to run ${file} in your Library.`, "\"notes\" möchte \"localhost://Users/a/b\" in deiner Bibliothek ausführen."],
    [`${notes} wants to read your Inbox.`, "\"notes\" möchte deinen Eingang lesen."],
    [`${notes} wants to change your conversations with Assistant, with your drafts and notes.`,
      "\"notes\" möchte deine Unterhaltungen mit dem Assistenten samt deinen Entwürfen und Notizen ändern."],
    ["A capsule requests read access to localhost://x.", "Eine App bittet um Lesen für localhost://x."],
    [`${ann} requests write access to ${theirs("localhost://x")}.`, "Ann bittet um Zugriff auf localhost://x (Schreiben)."],
    [`${notes} asks to read ${file}. The app did not wait. It gets your answer when it asks again.`,
      `"notes" möchte "localhost://Users/a/b" lesen. ${JSON.parse(read("words/de/server.json"))["server.the_app_did_not_wait_it_gets_your_answer_when"]}`],
  ];
  for (const [text, german] of said) assert.equal(saidAgain(text), german, text);
  assert.equal(saidAgain("Publisher: "), "Herausgeber: ");
  assert.equal(saidAgain("Step 2: "), "Schritt 2: ");
  assert.equal(saidAgain(theirs("Update")), "Update");
});

test("every service that an app can ask for is said in the person's language", () => {
  const source = read("elastos/crates/elastos-server/src/api/gateway_inbox.rs");
  const body = source.slice(source.indexOf("fn service_question"), source.indexOf("fn append_runtime_capability_notifications"));
  const phrases = [...body.matchAll(/=> \{?\s*"((?:[^"\\]|\\[\s\S])*)"/g)].map(([, text]) => text.replace(/\\\n\s*/g, ""));
  assert.equal(phrases.length, 14);
  for (const phrase of phrases) {
    const said = saidAgain(`${theirs("notes")} wants to ${phrase}.`);
    assert.ok(!said.includes(phrase.split(".")[0]), said);
  }
});

test("Home's own values behind a label of Inbox are said again", () => {
  const fact = (label, value) => joined(spansAgain([span(`${label}: `, { style: 1 }), span(theirs(value))], true));
  assert.equal(fact("Term", "90 days"), "Laufzeit: 90 Tage");
  assert.equal(fact("Expires", "Until End or configuration change"), "Läuft ab: Bis zum Beenden oder zu einer Änderung der Einstellungen");
  assert.equal(fact("Owner", "90 days"), `${saidAgain("Owner")}: 90 days`);
  assert.equal(factAgain("Term", "90 days"), "90 Tage");
  assert.equal(factAgain("Owner", "90 days"), "90 days");
});

test("Home's questions before an app does something are in the person's language", () => {
  const asked = (title, text, yes) => questionAgain({ title, text, yes, number: 1 });
  const one = asked("Delete “a.txt” for good?", "It cannot be restored.", "Delete");
  assert.deepEqual([one.title, one.text, one.yes, one.number], ["„a.txt“ endgültig löschen?", "Es kann nicht wiederhergestellt werden.", "Löschen", 1]);
  const place = (text) => asked("Delete “a.txt” for good?", text, "Delete").text;
  assert.equal(place("It cannot be restored. It was in “Old. Files”."), "Es kann nicht wiederhergestellt werden. Es lag in „Old. Files“.");
  assert.equal(place("With Ada, Ben. These contacts can get it while your Home is open. It is in “Notes”."),
    "Mit Ada, Ben. Diese Kontakte können es holen, solange dein Home offen ist. Es liegt in „Notes“.");
  const many = asked("Share 3 items with your contacts?", "a, b and 1 more. Your contacts can get them while your Home is open.", "Share");
  assert.deepEqual([many.title, many.text, many.yes],
    ["3 Objekte mit deinen Kontakten teilen?", "a, b und 1 weitere. Deine Kontakte können sie holen, solange dein Home offen ist.", "Teilen"]);
  const install = asked("Install “Notes” 1.0?", "You approved its publisher. Key: ab12\nWhat it asks for:", "Install");
  assert.deepEqual([install.title, install.text, install.yes],
    ["„Notes“ 1.0 installieren?", "Du hast seinem Herausgeber zugestimmt. Schlüssel: ab12\nWorum es bittet:", "Installieren"]);
  const trash = asked("Empty Trash?", "a.txt. The item in Trash will be deleted for good. This cannot be undone.", "Empty Trash");
  assert.deepEqual([trash.text, trash.yes], ["a.txt. Das Objekt im Papierkorb wird endgültig gelöscht. Das lässt sich nicht rückgängig machen.", "Papierkorb leeren"]);
  assert.equal(asked("Remove “Update”?", "x", "Remove").title, "„Update“ entfernen?");
  assert.equal(asked("Get updates from “Stable”?", "x", "Change").title, "Updates von „Stabil“ holen?");
  assert.notEqual(asked("x", "Read and write its own folder.", "x").text, "Read and write its own folder.");
  assert.match(read("capsules/home/browser/gui/screen/mount.js"), /askPerson\(questionAgain\(question\)/);
});

test("the sentences of requests stay out of other texts", () => {
  assert.ok(Object.keys(english("requests")).length > 0);
  for (const text of ["Review sign-in request", "Sign a credential", "Send transaction"]) {
    assert.notEqual(say.request(text), text);
    assert.equal(say.again(text), text);
  }
});

test("the sealed Browser speaks the person's language and keeps the names of websites", () => {
  const screens = JSON.parse(read("capsules/browser/sealed/src/screens.json"));
  const drawn = (name) => Object.fromEntries(inTheirLanguage("browser", { elements: screens[name], rows: {} }).elements.map(({ id, body }) => [id, body]));
  const opening = drawn("opening");
  assert.equal(opening.back.button.label, "Zurück");
  assert.equal(opening["start-progress"].progress.label, "news.example wird geöffnet… 12 Sekunden");
  assert.equal(opening.address.field.value, "https://news.example/today");
  const open = drawn("open");
  assert.equal(open["page-tab-1"].page.label, "The News");
  assert.equal(open["new-tab"].button.label, "Neuer Tab");
  assert.equal(open.picture.surface.label, "Website: The News");
  assert.equal(drawn("file")["file-sheet-1"].dialog.title, "news.example bittet um eine Datei");
  // Every sentence of Browser is known again, and no mark stays on a screen.
  const words = english("browser-app");
  const german = JSON.parse(read("words/de/browser-app.json"));
  for (const [key, text] of Object.entries(words)) {
    const value = (name, other) => (["count", "seconds", "percent", "whole", "part"].includes(name) ? "7" : other);
    const filled = (sentence) => sentence.replace(/\{(\w+)\}/g, (_, name) => (["got", "size"].includes(name) ? "4,5 MB" : value(name, "NAME")));
    const shown = text.replace(/\{(\w+)\}/g, (_, name) => (["got", "size"].includes(name) ? "4.5 MB" : value(name, theirs("NAME"))));
    const [element] = inTheirLanguage("browser", { elements: [{ id: "a", body: { status: { text: shown } } }], rows: {} }).elements;
    assert.equal(element.body.status.text, filled(german[key]), key);
  }
  for (const name of Object.keys(screens)) assert.doesNotMatch(JSON.stringify(drawn(name)), /[\u2068\u2069]/, name);
  const titleOf = titleAgain;
  assert.equal(titleOf("browser", theirs("Downloads")), "Downloads");
  assert.equal(titleOf("people", "People"), say("people.people"));
  assert.equal(titleOf("notes", "People"), "People");
  assert.equal(read("capsules/home/browser/gui/screen/mount.js").match(/titleAgain\(app, /g)?.length, 2);
});

test("the downloads of the sealed Browser show their sizes in the person's language", () => {
  const row = (second) => inTheirLanguage("browser", { elements: [], rows: { downloads: { version: 1, rows: [[0, {
    key: "d", cells: [[span(theirs("1.3 MB of 1.3 MB"))], [span(second)], [span("")]], badges: [], buttons: [],
  }]] } } }).rows.downloads.rows[0][1].cells.map(joined);
  for (const [second, german] of [
    ["4.5 MB of 12.3 MB", "4,5 MB von 12,3 MB"],
    ["12 KB of 1.0 MB", "12 KB von 1,0 MB"],
    ["12 bytes of 12 KB", "12 Bytes von 12 KB"],
    ["12 bytes of 500 bytes", "12 Bytes von 500 Bytes"],
    ["0 bytes of 1.0 MB", "0 Bytes von 1,0 MB"],
    ["12 KB of 40 KB", "12 KB von 40 KB"],
    ["4.5 MB so far", "bisher 4,5 MB"],
    ["12 KB so far", "bisher 12 KB"],
    ["12 bytes so far", "bisher 12 Bytes"],
    ["12.3 MB", "12,3 MB"],
    ["12 bytes", "12 Bytes"],
  ]) {
    assert.deepEqual(row(second).slice(0, 2), ["1.3 MB of 1.3 MB", german], second);
  }
  // Words that are no size stay as they are.
  assert.equal(row("one of many")[1], "one of many");
  elastosWords.set("ar-XB");
  try {
    const bytes = (count) => say("browser-app.count_bytes", { count });
    assert.equal(row("200 bytes of 500 bytes")[1], say("browser-app.got_of_size", { got: bytes(200), size: bytes(500) }));
  } finally {
    elastosWords.set("de");
  }
});

test("the sentences of the sealed People are said whole in the person's language", () => {
  const screens = JSON.parse(read("capsules/_next/people/tests/screens.json"));
  const drawn = (name) => Object.fromEntries(inTheirLanguage("people", { ...screens[name], rows: {} }).elements.map(({ id, body }) => [id, body]));
  const contact = drawn("contact");
  assert.equal(joined(contact["person.since"].text.spans), "Kontakt seit ");
  assert.equal(drawn("block").question.dialog.title, "Anna blockieren?");
  const text = (spans) => inTheirLanguage("people", { elements: [{ id: "a", body: { text: { role: "paragraph", spans } } }], rows: {} }).elements[0].body.text.spans;
  const when = { at_ms: 5, look: "day" };
  assert.deepEqual(text([span(theirs("@ann  ")), span("Asked on ", { when })]), [span("@ann  "), span("Gefragt am "), span("", { when })]);
  const strong = { style: 1 };
  assert.equal(joined(text([span(`${theirs("Ann")}, ${theirs("Bo")} and 1 other`, strong), span(" want to be your contact.")])),
    "Ann, Bo und 1 weitere Person möchten deine Kontakte werden.");
  assert.equal(joined(text([span(`${theirs("Ann")} and 3 others`, strong), span(" want to be your contact.")])),
    "Ann und 3 weitere möchten deine Kontakte werden.");
  assert.equal(joined(text([span(theirs("Ann"), strong), span(" wants to be your contact.")])), "Ann möchte dein Kontakt werden.");
  // A language that puts the name elsewhere moves the name with its look.
  elastosWords.add({ "people.who_wants_to_be_your_contact": { en: "{who} wants to be your contact.", de: "Dein Kontakt möchte {who} werden." } });
  assert.deepEqual(text([span(theirs("Ann"), strong), span(" wants to be your contact.")]),
    [span("Dein Kontakt möchte "), span("Ann", strong), span(" werden.")]);
});

test("arrows, tiles, menus and the game pad follow a line from right to left", async () => {
  const words = await import("../capsules/home/browser/gui/screen/words.js");
  const { icon } = await import("../capsules/home/browser/gui/screen/icons.js");
  const file = (name) => read(`capsules/home/browser/gui/screen/${name}`);
  const at = { left: 300, right: 400 };
  const place = { x: 0, wide: 1000, width: 200 };
  assert.equal(words.alongKey("ArrowRight"), "ArrowRight");
  assert.equal(words.menuLeft(at, place, false), 300);
  elastosWords.set("ar-XB");
  try {
    assert.equal(words.alongKey("ArrowRight"), "ArrowLeft");
    assert.equal(words.alongKey("ArrowLeft"), "ArrowRight");
    assert.equal(words.alongKey("ArrowDown"), "ArrowDown");
    assert.equal(words.menuLeft(at, place, false), 200);
    assert.equal(words.menuLeft(at, place, true), 104);
    assert.equal(words.menuLeft({ left: 0, right: 100 }, place, false), 0);
  } finally {
    elastosWords.set("de");
  }
  for (const name of ["rows.js", "paint.js", "menu.js"]) assert.match(file(name), /alongKey\(event\.key\)/, name);
  assert.match(file("menu.js"), /menuLeft\(at, /);
  assert.match(file("rows.js"), /node\.style\.insetInlineStart = /);
  assert.doesNotMatch(file("rows.js"), /node\.style\.left = /);
  const doc = { createElementNS: () => ({ attributes: {}, setAttribute(name, value) { this.attributes[name] = value; }, append() {} }) };
  assert.equal(icon("back", doc).attributes.class, "s-icon s-along");
  assert.equal(icon("forward", doc).attributes.class, "s-icon s-along");
  assert.equal(icon("play", doc).attributes.class, "s-icon");
  const css = file("screen.css");
  assert.match(css, /\.s-icon\.s-along \{ transform: scaleX\(var\(--el-side, 1\)\); \}/);
  assert.match(css, /\.s-pad \{ direction: ltr;/);
});

test("messages, typed text and code keep a direction of their own", async () => {
  const { writeSpans } = await import("../capsules/home/browser/gui/screen/words.js");
  const node = (tag) => ({ tag, children: [], dataset: {}, className: "", dir: "",
    setAttribute(name, value) { this[name] = value; }, removeAttribute(name) { this[name] = ""; },
    append(...more) { this.children.push(...more); }, replaceChildren(...more) { this.children = more; } });
  globalThis.document = { createElement: node, createTextNode: (text) => ({ text }) };
  const written = (className, text) => {
    const made = Object.assign(node("p"), { className });
    writeSpans(made, [span(text)], () => {});
    return made;
  };
  try {
    assert.equal(written("s-text s-paragraph", "مرحبا").dir, "rtl");
    assert.equal(written("s-text s-code", "let a = 1;").dir, "ltr");
    assert.equal(written("s-text s-code", "مرحبا = 1").dir, "ltr");
    // A name in a list stays on the side of the list, and its letters keep their own order.
    const name = written("s-title", "مرحبا.txt");
    assert.equal(name.dir, "");
    assert.equal(name.children[0].tag, "bdi");
    elastosWords.set("ar-XB");
    assert.equal(written("s-said-text", "Hello!").dir, "ltr");
    assert.equal(written("s-said-text", "12:30").dir, "");
    assert.equal(written("s-title", "notes.txt").children[0].tag, "bdi");
  } finally {
    elastosWords.set("de");
    delete globalThis.document;
  }
  const css = read("capsules/home/browser/gui/screen/screen.css");
  assert.match(css, /:is\(input, textarea\)\.s-input:not\(\[type="range"\], \[type="date"\], \[type="email"\], \[type="url"\]\) \{ unicode-bidi: plaintext; \}/);
  assert.match(css, /\.s-input:is\(\[type="email"\], \[type="url"\]\) \{ direction: ltr; \}/);
  assert.match(css, /\.s-editor-area, \.s-editor-marks \{ unicode-bidi: plaintext; \}/);
  assert.match(css, /\.s-fixed :is\(\.s-editor-area, \.s-editor-marks\) \{ direction: ltr; unicode-bidi: isolate; \}/);
});

test("spoken states of rows follow the language, and a long word fits its button", async () => {
  const words = await import("../capsules/home/browser/gui/screen/words.js");
  assert.equal(words.foldWord(true), "aufgeklappt");
  assert.equal(words.foldWord(false), "zugeklappt");
  assert.equal(words.toneWord("bad"), " (Problem)");
  assert.equal(words.toneWord("warning"), " (Warnung)");
  assert.equal(words.toneWord("good"), " (gut)");
  const rows = read("capsules/home/browser/gui/screen/rows.js");
  const paint = read("capsules/home/browser/gui/screen/paint.js");
  const css = read("capsules/home/browser/gui/screen/screen.css");
  assert.match(rows, /foldWord\(row\.unfolded\)/);
  assert.match(paint, /toneWord\(tone\)/);
  assert.match(rows, /make\("button", "s-row-button s-more"/);
  assert.match(css, /\.s-bubble > \.s-row-buttons:has\(> :not\(\.s-more\)\) \{ opacity: 1; \}/);
  assert.doesNotMatch(css, /\[title=/);
  assert.match(css, /\.s-button > \.s-word, \.s-item-words \{ min-width: 0; overflow-wrap: break-word; hyphens: auto; \}/);
  assert.match(css, /:is\(\.s-toggle, \.s-select, \.s-check, \.s-row-button, \.s-label\) \{ overflow-wrap: break-word; hyphens: auto; \}/);
});
