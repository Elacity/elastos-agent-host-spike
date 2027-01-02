// The larger screen of Home's own apps in the language of the person: Home's page says the sentences of the app again,
// and a name, a search or a message stays as somebody wrote it, also when it is spelled like a word of Home.
import assert from "node:assert/strict";
import test from "node:test";

await import("../capsules/home/browser/gui/words.js");
const { elastosWords } = globalThis;
elastosWords.add({
  "t.wants": { en: "{who} wants to add you", de: "{who} möchte dich hinzufügen" },
  "t.steps": { en: "Approve all {count} steps", de: "Alle {count} Schritte erlauben" },
  "t.dismiss": { en: "Dismiss", de: "Verwerfen" },
  "t.owner": { en: "Owner", de: "Besitzer" },
  "t.home": { en: "Owner's Home", de: "Home des Besitzers" },
  "t.since": { en: "Member since {day}", de: "Seit {day} ein Kontakt" },
  "t.adds": { en: "Accepting adds them to People.", de: "Damit kommen sie zu Kontakte." },
  "t.empty": { en: "Nobody here has “{find}” in their name.", de: "Niemand hier hat „{find}“ im Namen." },
});
const { inTheirLanguage, isSaidAgain, keptWords, partsAgain, saidAgain, spansAgain } = await import("../capsules/home/browser/gui/screen/again.js");
const theirs = (text) => `\u2068${text}\u2069`;
const span = (text, more = {}) => ({ text, style: 0, link: null, when: null, ...more });
const inGerman = (does) => () => {
  elastosWords.set("de");
  try { return does(); } finally { elastosWords.set("en"); }
};

test("a sentence is said whole, with the name where the language puts it", inGerman(() => {
  assert.deepEqual(spansAgain([span(theirs("Ann")), span(" wants to add you")]), [span("Ann"), span(" möchte dich hinzufügen")]);
  const when = { at_ms: 5, look: "day" };
  assert.deepEqual(spansAgain([span("Member since ", { when })]), [span("Seit "), span("", { when }), span(" ein Kontakt")]);
  assert.equal(saidAgain("Approve all 3 steps"), "Alle 3 Schritte erlauben");
  assert.deepEqual(partsAgain([{ name: "Ann" }, " wants to add you"]), [{ name: "Ann" }, " möchte dich hinzufügen"]);
}));

test("what somebody else wrote stays, also when it is a word of Home", inGerman(() => {
  assert.deepEqual(spansAgain([span(theirs("Dismiss")), span(" wants to add you")])[0], span("Dismiss"));
  assert.equal(saidAgain(theirs("Dismiss")), "Dismiss");
  assert.equal(saidAgain(`Nobody here has “${theirs("Owner")}” in their name.`), "Niemand hier hat „Owner“ im Namen.");
  // Signs that this page uses for itself name no part of a text.
  assert.equal(saidAgain("\ue0000\ue001 wants to add you"), "0 möchte dich hinzufügen");
  assert.equal(saidAgain("a sentence that nobody knows"), "a sentence that nobody knows");
}));

test("a label, its value and what follows a dot are texts of their own", inGerman(() => {
  const strong = { style: 1 };
  assert.deepEqual(spansAgain([span("Owner: ", strong), span(theirs("Dismiss"))]), [span("Besitzer: ", strong), span("Dismiss")]);
  assert.equal(saidAgain("Owner's Home: "), "Home des Besitzers: ");
  assert.equal(saidAgain("Owner (3)"), "Besitzer (3)");
  assert.equal(saidAgain(`${theirs("Ann: x")} wants to add you: Accepting adds them to People.`), "Ann: x möchte dich hinzufügen: Damit kommen sie zu Kontakte.");
  // What Home knows as one sentence is not cut at its colon.
  elastosWords.add({ "t.gone": { en: "Owner: it is gone.", de: "Der Besitzer ist weg." } });
  assert.equal(saidAgain("Owner: it is gone."), "Der Besitzer ist weg.");
  const when = { at_ms: 5, look: "ago" };
  assert.deepEqual(spansAgain([span("", { when }), span(" · "), span("Accepting adds them to People.")]),
    [span("", { when }), span(" · "), span("Damit kommen sie zu Kontakte.")]);
}));

const window = () => ({
  id: 0,
  elements: [
    { id: "a", body: { button: { label: "Dismiss", icon: "close", copies: "Dismiss", badge: { label: "Dismiss", tone: "bad" } } } },
    { id: "b", body: { status: { text: "Dismiss", tone: "neutral" } } },
    { id: "c", body: { text: { role: "code", spans: [span("Dismiss")] } } },
    { id: "d", body: { text: { role: { heading: 1 }, spans: [span("Dismiss")] } } },
    { id: "e", body: { field: { label: "Owner", value: "Dismiss", hint: "Dismiss" } } },
    { id: "f", body: "rule" },
  ],
  rows: { list: { version: 1, rows: [[0, { key: "Dismiss", cells: [[span("Dismiss")]], badges: [{ label: "Dismiss", tone: "bad" }], buttons: [{ id: "Dismiss", label: "Dismiss" }] }]] } },
});

test("only what a person reads is said again, and only for an app that marks names", inGerman(() => {
  const { elements, rows } = inTheirLanguage("inbox", window());
  const [button, status, code, heading, field, rule] = elements.map(({ body }) => body);
  assert.deepEqual(button.button, { label: "Verwerfen", icon: "close", copies: "Dismiss", badge: { label: "Verwerfen", tone: "bad" } });
  assert.equal(status.status.text, "Verwerfen");
  assert.equal(code.text.spans[0].text, "Dismiss");
  assert.equal(heading.text.spans[0].text, "Verwerfen");
  assert.deepEqual(field.field, { label: "Besitzer", value: "Dismiss", hint: "Verwerfen" });
  assert.equal(rule, "rule");
  const [, row] = rows.list.rows[0];
  assert.deepEqual([row.key, row.cells[0][0].text, row.badges[0].label, row.buttons[0]], ["Dismiss", "Verwerfen", "Verwerfen", { id: "Dismiss", label: "Verwerfen" }]);
  const other = window();
  assert.equal(inTheirLanguage("notes", other), other);
}));

test("in English the same words stand there, without the marks", () => {
  assert.deepEqual(spansAgain([span(theirs("Ann")), span(" wants to add you")]), [span("Ann"), span(" wants to add you")]);
  assert.deepEqual(inTheirLanguage("inbox", window()), window());
});

const answers = (await import("../capsules/home/browser/answers.js")).default;
test("late words repaint existing controls and rows without another revision", inGerman(() => {
  const events = new EventTarget();
  const seen = [], modes = [];
  assert.deepEqual(["inbox", "people", "browser", "wallet", "wallet-walletconnect", "library", "notes"].filter(isSaidAgain),
    ["inbox", "people", "browser", "wallet", "wallet-walletconnect"]);
  let code;
  const card = keptWords("wallet-walletconnect", events, new AbortController().signal, (view) => { code = view.elements[0].body.button.label; });
  card({ order: ["code"], elements: [{ id: "code", body: { button: { label: "Show new code" } } }] });
  assert.equal(code, "Show new code");
  const draw = keptWords("browser", events, new AbortController().signal, (view, wordsOnly = false) => {
    seen.push(view);
    modes.push(wordsOnly);
  });
  const button = { id: "back", body: { button: { label: "Back" } } };
  const list = { id: "downloads", body: { rows: { version: 1, total: 1 } } };
  const row = { key: "d", cells: [[span(theirs("Back"))]], buttons: [{ id: "delete", label: "Delete" }] };
  draw({ order: ["back", "downloads"], elements: [button, list], focus: "back" });
  draw({ elements: [], rows: { downloads: { version: 1, rows: [[0, row]] } } });
  draw({ elements: [] });
  assert.equal(seen[0].elements[0].body.button.label, "Back");
  assert.equal(seen[1].rows.downloads.rows[0][1].buttons[0].label, "Delete");
  elastosWords.add(answers);
  events.dispatchEvent(new Event("elastos:language"));
  assert.deepEqual(modes, [false, false, false, true]);
  assert.equal(code, "Neuen Code anzeigen");
  const again = seen.at(-1);
  assert.equal(again.elements[0].body.button.label, "Zurück");
  assert.equal(again.focus, undefined);
  const saved = again.rows.downloads.rows[0][1];
  assert.equal(saved.buttons[0].label, "Löschen");
  assert.equal(saved.cells[0][0].text, "Back");
  draw({ order: ["back"], elements: [] });
  events.dispatchEvent(new Event("elastos:language"));
  assert.deepEqual(seen.at(-1).rows, {});
  assert.deepEqual(seen.at(-1).elements.map(item => item.id), ["back"]);
}));

test("WalletConnect translates its control and leaves a wallet name alone", inGerman(() => {
  elastosWords.add(answers);
  const card = { elements: [
    { body: { button: { label: "Show new code" } } },
    { body: { text: { role: "paragraph", spans: [span(theirs("Dismiss"))] } } },
  ] };
  const [button, name] = inTheirLanguage("wallet-walletconnect", card).elements;
  assert.equal(button.body.button.label, "Neuen Code anzeigen");
  assert.equal(name.body.text.spans[0].text, "Dismiss");
}));

test("every sealed WalletConnect sentence uses the person's language and plain words", inGerman(() => {
  elastosWords.add(answers);
  const lines = Object.entries(answers).filter(([key]) => key.startsWith("wallet-walletconnect.screen_"));
  assert.ok(lines.length > 0);
  for (const [key, { en, de }] of lines) {
    assert.equal(saidAgain(en), de, key);
    for (const sentence of [en, de]) {
      assert.doesNotMatch(sentence, /\b(?:internet|network|carrier|did|netzwerk)\b/i, key);
    }
  }
}));

test("Wallet points to Dieses Home for recovery and leaves an address with that name alone", inGerman(() => {
  const note = (id, text) => ({ id, body: { text: { spans: [span(text)] } } });
  const kit = "To restore from a Recovery Kit, open This Home and choose Import Recovery Kit.";
  const view = { elements: [
    { id: "kit", body: { button: { label: "Open This Home" } } },
    note("settings.kit", kit),
    note("told.0.text", "A Recovery Kit you saved before may not hold this address. Without a new kit, you can lose the address and its money if the computer that runs Home breaks. Open This Home and download the kit now."),
    note("address.name", kit),
  ] };
  const [button, instructions, warning, address] = inTheirLanguage("wallet", view).elements;
  assert.equal(button.body.button.label, "„Dieses Home“ öffnen");
  assert.match(instructions.body.text.spans[0].text, /„Dieses Home“/);
  assert.match(warning.body.text.spans[0].text, /„Dieses Home“/);
  assert.equal(address.body.text.spans[0].text, kit);
  assert.equal(view.elements[0].body.button.label, "Open This Home");
}));
