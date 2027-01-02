// What Home's server says to a person, in the language of the person: the
// question of an app, "Who may do what", the question of Wallet and Move.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";

await import("../capsules/home/browser/words.js");
await import("../capsules/home/browser/settings/words.js");
const { elastosWords } = globalThis;
elastosWords.add((await import("../capsules/home/browser/answers.js")).default);
elastosWords.set("de");
const { createAppQuestion } = await import("../capsules/home/browser/home-app-question.js");
const { createWalletQuestion } = await import("../capsules/home/browser/home-wallet-question.js");
const { bindMove } = await import("../capsules/home/browser/settings/move-section.js");
const { bindRights, usedText } = await import("../capsules/home/browser/settings/rights-section.js");

/** As much of a page as these sheets and sections need. */
function page() {
  class Node {
    constructor(tag) {
      Object.assign(this, { tag, children: [], attributes: {}, style: {}, listeners: {}, dataset: {}, disabled: false, value: "", open: false, own: "", className: "" });
    }
    get textContent() { return this.own + this.children.map((child) => child.textContent ?? child).join(""); }
    set textContent(text) { this.own = String(text); this.children = []; }
    append(...nodes) { for (const node of nodes) { this.children.push(node); if (node instanceof Node) node.parent = this; } }
    appendChild(node) { this.append(node); return node; }
    replaceChildren(...nodes) { this.children = []; this.own = ""; this.append(...nodes); }
    remove() { if (this.parent) this.parent.children = this.parent.children.filter((node) => node !== this); }
    setAttribute(name, value) { this.attributes[name] = String(value); }
    getAttribute(name) { return this.attributes[name] ?? null; }
    addEventListener(type, act) { this.listeners[type] = act; }
    showModal() { this.open = true; }
    close() { this.open = false; }
    focus() { document.activeElement = this; }
    getClientRects() { return [1]; }
    all(match) { return this.children.flatMap((node) => node instanceof Node ? [...(match(node) ? [node] : []), ...node.all(match)] : []); }
    querySelector(selector) { return this.querySelectorAll(selector)[0] ?? null; }
    querySelectorAll(selector) {
      const [, name, value] = /^\[([\w-]+)(?:=([\w-]+))?\]$/.exec(selector.replaceAll('"', "")) || [];
      if (!name) return this.all((node) => node.tag === selector);
      const key = name.replace(/^data-/, "").replace(/-(\w)/g, (_, letter) => letter.toUpperCase());
      return this.all((node) => {
        const has = name.startsWith("data-") ? node.dataset[key] : node.getAttribute(name);
        return has !== undefined && has !== null && (value === undefined || has === value);
      });
    }
  }
  const document = {
    activeElement: null,
    createElement: (tag) => new Node(tag),
    createElementNS: (_, tag) => new Node(tag),
    createTextNode: (text) => Object.assign(new Node("#text"), { own: text }),
  };
  document.body = new Node("body");
  return document;
}
const settled = () => new Promise((resolve) => setImmediate(resolve));
const names = (node) => node.all((each) => each.tag === "bdi").map((each) => each.textContent);

test("the question of an app is in the person's language, and its names stay", async () => {
  const document = page();
  const question = {
    id: "q", app: "No", title: ["Let ", { name: "No" }, " save in your ", { name: "Cooking" }, " folder?"],
    note: "It can add and change files there. This opens nothing else of yours.", exactly: "write x",
    answers: [
      { answer: "always", label: "Always, for this folder" },
      { answer: "person:00", label: "No" },
      { answer: "no", label: "No" },
    ],
  };
  const asks = createAppQuestion({
    document, shown: () => "run", read: async () => ({ question }), answer: async () => {}, openInbox() {},
    clock: { setTimeout() {}, setInterval() {}, clearInterval() {} },
  });
  await asks.look();
  const dialog = document.body.children[0];
  const title = dialog.all((node) => node.tag === "h1")[0];
  assert.equal(title.textContent, "Darf No in deinem Ordner Cooking speichern?");
  assert.deepEqual(names(title), ["No", "Cooking"]);
  const note = dialog.all((node) => node.id === "home-app-question-note")[0];
  assert.doesNotMatch(note.textContent, /It can add/);
  const buttons = dialog.all((node) => node.tag === "button").map((node) => node.textContent);
  assert.deepEqual(buttons, ["Immer, für diesen Ordner", "No", "Nein"]);
  question.note = "It can read this one file. This opens nothing else of yours.";
  await asks.look();
  assert.doesNotMatch(note.textContent, /It can read/);
});

test("every sentence about a right of an app is known in the person's language", () => {
  const app = { name: "recipes" }, file = { name: "cake.jpg" }, folder = { name: "Cooking" };
  const sentences = [
    [app, " asks whom you mean"],
    ["Let ", app, " tell senders when you were shown their message?"],
    ["Let ", app, " keep its own files?"],
    ["Let ", app, " read and keep the files that an app with this name saved in version 2.0.2?"],
    ["Let ", app, " open all your files?"],
    ["Let ", app, " change all your files?"],
    ["An app asks you"],
    ["Uses your Browser Engine."],
    ["Can open ", file, ", which you shared."],
    ["Sends what you write to it to ", { name: "OpenRouter" }, "."],
    ["Get what they need from ", { name: "a.example" }, ", ", { name: "b.example" }, "."],
    ...["Reads ", "Changes ", "Deletes ", "Buys with ", "Uses "].map((verb) => [verb, { name: "elastos://acme" }, "."]),
  ];
  const places = [[file], ["your ", folder, " folder"], [file, " in your ", folder, " folder"]];
  for (const place of places) {
    for (const verb of ["open", "delete in"]) sentences.push(["Let ", app, ` ${verb} `, ...place, "?"]);
    for (const verb of ["Opens ", "Deletes in "]) sentences.push([verb, ...place, "."]);
  }
  sentences.push(["Let ", app, " change ", file, "?"], ["Let ", app, " save in your ", folder, " folder?"]);
  sentences.push(["Changes ", file, "."], ["Saves in your ", folder, " folder."]);
  const written = (parts) => parts.map((part) => (typeof part === "string" ? part : part.name)).join("");
  for (const parts of sentences) {
    const said = say.againParts?.(parts) ?? parts;
    assert.notEqual(written(said), written(parts), written(parts));
    assert.deepEqual(said.filter((part) => typeof part !== "string").map((part) => part.name).sort(),
      parts.filter((part) => typeof part !== "string").map((part) => part.name).sort(), written(parts));
  }
  for (const label of ["Always, for this file", "Until the app ends", "Only this time", "Nobody",
    "The apps of this Home", "Wallet and Marketplace", "Other apps of this Home", "People in Community"]) {
    assert.notEqual(say.again(label), label);
  }
});

function rightsPage() {
  const document = page();
  const section = document.createElement("section");
  const part = (name, tag = "div") => {
    const node = document.createElement(tag);
    node.dataset.rights = name;
    section.append(node);
    return node;
  };
  const [list, status, , , refused, lasts] = ["list", "status", "empty", "note", "refused", "lasts", "retry"].map((name) => part(name));
  refused.append(document.createElement("ul"));
  section.append(document.createElement("h1"));
  for (const name of ["each_time", "until_taken_back"]) {
    const choice = document.createElement("button");
    choice.setAttribute("role", "radio");
    choice.dataset.lasts = name;
    lasts.append(choice);
  }
  document.querySelector = () => section;
  return { document, list, status, refused, lasts, retry: section.children.find((node) => node.dataset.rights === "retry") };
}

test("Who may do what names every part that Home could not read, in the person's language", async () => {
  const source = readFileSync(new URL("../elastos/crates/elastos-server/src/api/gateway_rights.rs", import.meta.url), "utf8");
  const parts = [...source.matchAll(/unread\.push\("(\w+)"\)|Some\("(agents\w*)"\)/g)].map(([, pushed, agents]) => pushed ?? agents);
  for (const known of ["answers", "agents", "agents_passkey", "browser", "walletconnect", "community"]) assert.ok(parts.includes(known), known);
  const { document, status, refused, retry } = rightsPage();
  const view = { lasts: "each_time", can_change: true, unread: parts, rows: [], refused: [{ id: "no", name: "camera", says: ["Keeps its own files."] }] };
  await bindRights(document, async () => view, () => ({}), async () => "")();
  assert.doesNotMatch(status.textContent, /\b(answers|apps|people|files|models|web|agents|agents_passkey|browser|walletconnect|community)\b/);
  assert.match(status.textContent, /deine Agenten \(melde dich mit deinem Passkey an, um sie zu sehen\)/);
  assert.equal(retry.hidden, false);
  // Another look does not show agents to somebody who signed in with a wallet.
  view.unread = ["agents_passkey"];
  refused.all((node) => node.tag === "button")[0].listeners.click();
  await settled();
  assert.match(status.textContent, /^camera: erlaubt\. .*deine Agenten/);
  assert.equal(retry.hidden, true);
});

test("Who may do what speaks the person's language", async () => {
  const { document, list, status, refused, lasts } = rightsPage();
  const view = {
    lasts: "each_time", can_change: true, unread: [],
    rows: [{ id: "web:all", kind: "home_app", name: "The apps of this Home", outside: false, can_end: true,
      rights: [{ says: ["Opens your ", { name: "Cooking" }, " folder."], until: "app_ends" }] }],
    refused: [{ id: "no", name: "camera", says: ["Keeps its own files."] }],
  };
  await bindRights(document, async () => view, () => ({}), async () => "")();
  assert.equal(list.all((node) => node.tag === "strong")[0].textContent, "Die Apps dieses Home");
  assert.match(list.textContent, /Öffnet deinen Ordner Cooking\./);
  assert.doesNotMatch(refused.textContent, /Keeps its own files/);
  refused.all((node) => node.tag === "button")[0].listeners.click();
  await settled();
  assert.equal(status.textContent, "camera: erlaubt.");
  const [first, second] = lasts.children;
  elastosWords.set("ar-XB");
  try {
    first.listeners.keydown({ key: "ArrowLeft", preventDefault() {} });
    assert.equal(document.activeElement, second, "from right to left the next choice lies to the left");
  } finally {
    elastosWords.set("de");
  }
  const at = Date.UTC(2026, 9, 3, 12) / 1000;
  assert.match(usedText(at, at + 5 * 86_400), /Oktober/);
});

test("Who may do what names the services of Home in the person's language", async () => {
  const source = readFileSync(new URL("../elastos/crates/elastos-server/src/api/gateway_home_system.rs", import.meta.url), "utf8");
  const body = source.slice(source.indexOf("fn home_services_request_notification_copy"));
  const keys = [...body.slice(0, body.indexOf("\n}\n")).matchAll(/\(\s*say!\("([\w.]+)"\)/g)].map(([, key]) => key);
  assert.equal(keys.length, 3);
  const german = { "AI model": "KI-Modell", "Browser Engine": "Browser-Engine", "Browser Exit": "Browser-Ausgang" };
  for (const key of keys) {
    const service = say.english(key);
    assert.deepEqual(say.againParts([`Uses your ${service}.`]), [`Benutzt ${german[service]} von dir.`], key);
  }
});

test("Who may do what shows a right whose words hold the signs of a held name", async () => {
  const { document, list } = rightsPage();
  const view = {
    lasts: "each_time", can_change: true, unread: [], refused: [],
    rows: [{ id: "service:1", kind: "person", name: "Ann", outside: true, can_end: true,
      rights: [{ says: ["Uses your \ue0000\ue001."], until: "taken_back" }] }],
  };
  await bindRights(document, async () => view, () => ({}), async () => "")();
  assert.match(list.textContent, /Benutzt 0 von dir\./);
  assert.equal(list.all((node) => node.tag === "button").length, 1);
  const app = { name: "recipes" };
  assert.deepEqual(say.againParts([app, "\ue0000\ue001 asks whom you mean"]), [app, "0 fragt, wen du meinst"]);
});

test("Home's question of Wallet is in the person's language, and what is signed stays", async () => {
  const document = page();
  const question = createWalletQuestion({ document, passkey: async () => "proof", confirm: async () => {}, wallets: async () => ({}), copy: async () => {} });
  const shown = async (asked) => {
    const answer = question.ask(asked);
    const dialog = document.body.children[0];
    const all = (tag) => dialog.all((node) => node.tag === tag).map((node) => node.textContent);
    const seen = { title: all("h2")[0], headings: all("h3"), notes: all("p"), labels: all("dt"), values: all("dd"),
      long: dialog.all((node) => node.className === "home-question-long").map((node) => node.textContent), yes: all("button").at(-1) };
    question.end();
    await answer.catch(() => {});
    return seen;
  };
  const when = Date.UTC(2026, 9, 3, 12) / 1000;
  const payment = await shown({
    title: "Send this payment?", yes: "Sign and send",
    parts: [
      { facts: [{ label: "App", value: "Payment" }, { label: "Signs with", value: "0x11" }] },
      { heading: "Payment" },
      { facts: [
        { label: "To", value: "0x22" },
        { label: "Amount", value: "5 of the smallest unit" },
        { label: "Chain", value: "Base" },
        { label: "Highest fee", value: "7 of the smallest unit (21000 units at 3 wei)" },
        { label: "From", value: "0x11" },
        { label: "Payment number", value: "7 (counted by Home for this address)" },
        { label: "You get", value: "One pass for Payment" },
        { label: "The site can see", value: "Your wallet address" },
        { label: "Access until", value: "", when },
      ] },
      { warning: "Whoever has this key can take everything at this address. Look at it only where nobody watches, and keep it offline." },
      { note: "Nobody from ElastOS ever asks for it, for your Recovery Kit, its password or your passphrase." },
      { long: "Payment⟦9 spaces⟧end\n⟦4 empty lines⟧\n" },
    ],
  });
  assert.equal(payment.title, "Diese Zahlung senden?");
  assert.equal(payment.yes, "Signieren und senden");
  assert.deepEqual(payment.headings, ["Zahlung"]);
  assert.deepEqual(payment.labels, ["App", "Signiert mit", "An", "Betrag", "Blockchain", "Höchste Gebühr", "Von", "Nummer der Zahlung",
    "Du bekommst", "Die Website kann sehen", "Zugriff bis"]);
  assert.deepEqual(payment.values.slice(0, 10), ["Payment", "0x11", "0x22", "5 der kleinsten Einheit", "Base",
    "7 der kleinsten Einheit (21000 Einheiten zu 3 wei)", "0x11", "7 (von Home für diese Adresse gezählt)",
    "Ein Pass für Payment", "Die Adresse deiner Wallet"]);
  assert.equal(payment.values[10], new Date(when * 1000).toLocaleString("de", { year: "numeric", month: "short", day: "numeric", hour: "2-digit", minute: "2-digit" }));
  assert.match(payment.notes[0], /^Wer diesen Schlüssel hat/);
  assert.match(payment.notes[1], /^Niemand von ElastOS/);
  assert.deepEqual(payment.long, ["Payment⟦9 Leerzeichen⟧end\n⟦4 leere Zeilen⟧\n"]);
  const data = await shown({
    title: "Connect UniSat", yes: "Connect",
    parts: [{ heading: "The site calls it: Per⟦new line⟧mit" }, { facts: [{ label: "note (string)", value: "Empty text" }, { label: "to (string)", value: "Payment" }] }],
  });
  assert.deepEqual([data.title, data.yes], ["UniSat verbinden", "Verbinden"]);
  assert.deepEqual(data.headings, ["Die Website nennt sie: Per⟦neue Zeile⟧mit"]);
  assert.deepEqual([data.labels, data.values], [["note (string)", "to (string)"], ["Leerer Text", "Payment"]]);
  const hosts = await shown({ title: "May Wallet ask these addresses?", yes: "Allow", parts: [{ facts: [{ label: "prices.example", value: "for prices" }] }] });
  assert.deepEqual([hosts.labels, hosts.values, hosts.yes], [["prices.example"], ["für Preise"], "Erlauben"]);
});

test("Move keeps copying and its next check after an older idle reply", async () => {
  const document = page();
  const section = document.createElement("section");
  section.ownerDocument = document;
  const body = document.createElement("div");
  body.dataset.move = "body";
  const status = document.createElement("p");
  status.setAttribute("role", "status");
  section.append(body, status);
  document.querySelector = () => section;
  const idle = { on: true };
  const copying = (here) => ({ on: true, arriving: { stage: "copying", here, all: 20 } });
  let finish;
  const replies = [idle, new Promise((resolve) => { finish = resolve; }), copying(1), copying(2)];
  const checks = new Set();
  const timers = {
    setTimeout(work) { checks.add(work); return work; },
    clearTimeout(work) { checks.delete(work); },
  };
  const look = bindMove(document, () => replies.shift(), () => ({}), null, null, timers);
  await look();
  const late = look();
  body.querySelector("[data-move=code]").value = "move";
  await body.querySelector("[data-move-step=bring]").onclick();
  finish(idle);
  await late;
  assert.equal(body.querySelector("progress")?.value, 1);
  assert.equal(body.querySelector("progress").max, 20);
  assert.equal(checks.size, 1);
  const [check] = checks;
  check();
  await settled();
  assert.equal(body.querySelector("progress")?.value, 2);
});

test("Move says its warnings, counts and dates in the person's language", async () => {
  const shown = async (view, later) => {
    const document = page();
    const section = document.createElement("section");
    const body = document.createElement("div");
    body.dataset.move = "body";
    const status = document.createElement("p");
    status.setAttribute("role", "status");
    section.append(body, status);
    section.ownerDocument = document;
    document.querySelector = (selector) => (selector === "#move" ? section : null);
    let answer = { on: true, leaving: null, arriving: null, now: null, problem: null, save_first: false, ...view };
    const fetchJson = async () => { if (answer instanceof Error) throw answer; return answer; };
    const look = bindMove(document, fetchJson, () => ({}), async () => "proof", async () => {}, { setTimeout: () => 0, clearTimeout: () => {} });
    await look();
    if (later) { answer = Object.assign(new Error("no"), { detail: JSON.stringify({ error: later }) }); await look(); }
    return { text: body.textContent, status: status.textContent };
  };
  const at = Date.UTC(2026, 9, 3, 12) / 1000;
  const away = "Your old Home does not answer. It may be off. This Home goes on asking.";
  const german = say.again(away);
  assert.notEqual(german, away);
  const passkey = "A passkey works for one Home. You sign in with the one you made on your new Home.";
  const leaving = await shown({ problem: away, leaving: { stage: "ready", code: null, files: 1200, bytes: 2000, asked_at: at, apps: [],
    stays: [{ what: "Your passkey", why: passkey }, { what: "2 of your agents", why: passkey }, { what: "The apps you used (Notes)", why: passkey }] } }, away);
  assert.match(leaving.text, /Deine Sachen sind bereit: 1\.200 Dateien, /);
  assert.match(leaving.text, /Dieser Code ist abgelaufen\. Mach dich noch einmal bereit\./);
  assert.ok(leaving.text.includes(new Date(at * 1000).toLocaleString("de", { dateStyle: "medium", timeStyle: "short" })));
  assert.ok(leaving.text.includes("Dein Passkey: Ein Passkey gilt für ein Home."));
  assert.ok(leaving.text.includes("2 deiner Agenten: "));
  assert.ok(leaving.text.includes("Die Apps, die du benutzt hast (Notes): "));
  assert.ok(leaving.text.includes(german));
  assert.equal(leaving.status, german);
  const arriving = await shown({ save_first: true, arriving: { stage: "complete", files: 1, problem: away } });
  assert.match(arriving.text, /Alles ist hier: 1 Datei/);
  assert.match(arriving.text, /Sichere das Wiederherstellungskit des Kontos/);
  const there = await shown({ arriving: { stage: "there", problem: away, cleared: { cleared_at: at, left: [{ what: "Local/Your passkey", why: passkey }] }, stays: [], apps: [] } });
  assert.ok(there.text.includes(german));
  assert.ok(there.text.includes("Local/Your passkey: Ein Passkey gilt für ein Home."));
  assert.doesNotMatch(readFileSync(new URL("../capsules/home/browser/settings/move-section.js", import.meta.url), "utf8"), /(?<!console\.)warn\("/);
});

test("dates and numbers on Home's pages follow the language of Home", async () => {
  const { runInNewContext } = await import("node:vm");
  const at = new Date(Date.UTC(2026, 11, 24, 12));
  const places = [
    ["capsules/home/browser/home-share-file.js", /date\.toLocaleDateString\((?:[^()]|\(\))*\)/, () => at.toLocaleDateString("de", { day: "numeric", month: "long" })],
    ["capsules/wallet/browser/wallet-activity.js", /new Date\(value \* 1000\)\.toLocaleString\((?:[^()]|\(\))*\)/, () => at.toLocaleString("de", { dateStyle: "medium", timeStyle: "short" })],
    ["capsules/wallet/browser/wallet-requests.js", /new Date\(review\.grant_expires_at \* 1000\)\.toLocaleDateString\((?:[^()]|\(\))*\)/, () => at.toLocaleDateString("de", { year: "numeric", month: "short", day: "numeric" })],
    ["capsules/chat-room/app/guest/guest.js", /at\.toLocaleString\((?:[^()]|\(\))*\)/, () => at.toLocaleString("de", { dateStyle: "medium", timeStyle: "short" })],
    ["capsules/home/browser/home-recovery-kit.js", /day\.toLocaleDateString\((?:[^()]|\(\))*\)/, () => at.toLocaleDateString("de", { day: "numeric", month: "long", year: "numeric" })],
    ["capsules/elacity-reader/browser/render.js", /MAX_TEXT_CHARACTERS\.toLocaleString\((?:[^()]|\(\))*\)/, () => "1.000.000"],
  ];
  const seconds = at.getTime() / 1000;
  const here = { elastosWords, date: at, at, day: at, value: seconds, review: { grant_expires_at: seconds }, MAX_TEXT_CHARACTERS: 1_000_000 };
  for (const [path, pattern, wanted] of places) {
    const found = readFileSync(new URL(`../${path}`, import.meta.url), "utf8").match(pattern)?.[0];
    assert.ok(found, path);
    assert.equal(runInNewContext(found, here), wanted(), path);
  }
  const screen = await import("../capsules/home/browser/gui/screen/words.js");
  assert.equal(screen.fileSize(1500), new Intl.NumberFormat("de", { style: "unit", unit: "kilobyte", unitDisplay: "short", maximumFractionDigits: 1 }).format(1.5));
  assert.equal(screen.numberWord("1500.5"), "1500,5");
  assert.equal(screen.voiceLanguage("en-US"), "de");
  const source = (path) => readFileSync(new URL(`../${path}`, import.meta.url), "utf8");
  assert.equal(source("capsules/home/browser/gui/screen/paint.js").match(/shown\.textContent = numberWord\(input\.value\)/g)?.length, 3);
  assert.match(source("capsules/home/browser/gui/screen/inputs.js"), /voice\.lang = voiceLanguage\(navigator\.language\)/);
  await import("../capsules/wallet/browser/words.js");
  const { changeWords } = await import("../capsules/wallet/browser/wallet-format.js");
  assert.equal(changeWords(2.5), "+2,50\u00a0% · 24 Std.");
  elastosWords.set("en");
  try {
    assert.equal(changeWords(2.5), "+2.50% · 24h");
    assert.equal(changeWords(-1), "-1.00% · 24h");
  } finally {
    elastosWords.set("de");
  }
  assert.match(source("capsules/wallet/browser/wallet.js"), /deltaValueNode\.textContent = changeWords\(delta\)/);
});
