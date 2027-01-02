import assert from "node:assert/strict";
import test, { afterEach, beforeEach, mock } from "node:test";
import { REQUEST_QUESTION_GUARD_MS, askRequestQuestion, outsideParts, readRequestQuestion } from "./request-question.js";

// As much of a page as the question draws on.
class Node {
  constructor(tag) {
    Object.assign(this, { tag, children: [], attributes: {}, listeners: {}, style: {}, own: "", open: false, disabled: false });
  }
  setAttribute(name, value) { this.attributes[name] = String(value); }
  append(...nodes) { for (const node of nodes) this.appendChild(node); }
  appendChild(node) { node.parent = this; this.children.push(node); return node; }
  replaceChildren() { this.children = []; this.own = ""; }
  remove() { this.parent?.children.splice(this.parent.children.indexOf(this), 1); }
  addEventListener(name, act) { (this.listeners[name] ??= []).push(act); }
  removeEventListener(name, act) { this.listeners[name] = (this.listeners[name] ?? []).filter((other) => other !== act); }
  fire(name, event = {}) { return Promise.all((this.listeners[name] ?? []).slice().map((act) => act({ preventDefault() {}, isTrusted: true, ...event }))); }
  focus() { page.active = this; }
  showModal() { this.open = true; }
  close() { this.open = false; this.fire("close"); }
  get textContent() { return this.own + this.children.map((child) => child.textContent).join(""); }
  set textContent(text) { this.children = []; this.own = text; }
  all(tag) { return this.children.flatMap((child) => [...(child.tag === tag ? [child] : []), ...child.all(tag)]); }
}
const page = Object.assign(new Node("document"), {
  visibilityState: "visible",
  body: new Node("body"),
  createElement: (tag) => new Node(tag),
  createTextNode: (text) => Object.assign(new Node("#text"), { own: text }),
});

const plain = { title: "Ann wants to add you", body: "Accepting adds them to People.", outside: ["Ann"], facts: [], yes: "Accept", no: "Not now", danger: false, passkey: null };
const step = { operation: "provider.install.approve", request: { bundle_cid: "c" } };
const ready = () => mock.timers.tick(REQUEST_QUESTION_GUARD_MS);
beforeEach(() => mock.timers.enable({ apis: ["setTimeout"] }));
afterEach(() => mock.timers.reset());

function ask(question, options = {}) {
  const answer = askRequestQuestion(question, { document: page, ...options });
  const dialog = page.body.children.at(-1);
  const [no, yes] = dialog?.all("button") ?? [];
  return { answer, dialog, no, yes };
}

test("the question shows the whole request and takes a yes once", async () => {
  const facts = [{ label: "", value: "One yes is a yes to all." }, { label: "Owner", value: "Ann‮" }, { label: "Expires", value: "", at: 1_700_000_000_000 }];
  const { answer, dialog, yes } = ask({ ...plain, facts, site: "https://shop.example", sure: "Turn it off?", on: null });
  const text = dialog.textContent;
  for (const words of ["Ann wants to add you", "One yes is a yes to all.", "Owner", "Ann�", "https://shop.example", "Turn it off?"]) {
    assert.ok(text.includes(words), words);
  }
  assert.match(text, /Expires.*2023/);
  // A name from outside stands in a direction of its own.
  assert.deepEqual(dialog.all("bdi").map((node) => node.textContent), ["Ann", "One yes is a yes to all.", "Ann�", "https://shop.example"]);
  assert.ok(dialog.open && dialog.attributes["aria-labelledby"] && dialog.attributes["aria-describedby"]);
  ready();
  await yes.fire("click");
  assert.deepEqual(await answer, { yes: true });
  assert.equal(page.body.children.length, 0);
});

test("Cancel, Escape, a lock and another person are a no", async () => {
  for (const say of [
    ({ no }) => no.fire("click"),
    ({ dialog }) => dialog.fire("cancel"),
    () => globalThis.elastosSheet.retireAll(),
    ({ stop }) => stop.abort(),
  ]) {
    const stop = new AbortController();
    const asked = ask(plain, { signal: stop.signal });
    assert.equal(page.active, asked.no, "the keyboard starts at the no");
    say({ ...asked, stop });
    assert.deepEqual(await asked.answer, { yes: false });
  }
});

test("a press that began before the question is no yes", async () => {
  const { answer, yes, no } = ask(plain);
  await yes.fire("click");
  mock.timers.tick(REQUEST_QUESTION_GUARD_MS - 1);
  await yes.fire("click");
  // The wait begins anew when the person comes back to the page.
  page.visibilityState = "hidden";
  await page.fire("visibilitychange");
  ready();
  await yes.fire("click");
  page.visibilityState = "visible";
  await page.fire("visibilitychange");
  await yes.fire("click");
  ready();
  await yes.fire("click", { isTrusted: false });
  assert.equal(page.body.children.length, 1, "the question still stands");
  no.fire("click");
  assert.deepEqual(await answer, { yes: false });
});

test("the passkey approves the request on the screen", async () => {
  const calls = [];
  const passkey = async (...given) => {
    calls.push(given.slice(0, 2));
    if (calls.length === 1) throw new Error("The passkey was not read");
    return "proof";
  };
  const { answer, dialog, yes } = ask({ ...plain, passkey: step }, { passkey });
  assert.match(dialog.textContent, /Your passkey confirms it\./);
  ready();
  await yes.fire("click");
  assert.match(dialog.textContent, /The passkey was not read\. Nothing was changed\./);
  assert.equal(yes.disabled, false);
  await yes.fire("click");
  assert.deepEqual(await answer, { yes: true, proof: "proof" });
  assert.deepEqual(calls, Array(2).fill([step.operation, step.request]));
});

test("a passkey that comes after a lock is not used", async () => {
  let give;
  const passkey = () => new Promise((resolve) => { give = resolve; });
  const { answer, yes } = ask({ ...plain, passkey: step }, { passkey });
  ready();
  const pressed = yes.fire("click");
  globalThis.elastosSheet.retireAll();
  give("proof");
  await pressed;
  assert.deepEqual(await answer, { yes: false });
});

test("a second question waits for nobody", async () => {
  const first = ask(plain);
  assert.deepEqual(await askRequestQuestion(plain, { document: page }), { yes: false });
  first.no.fire("click");
  await first.answer;
});

test("what cannot be shown whole is not asked", async () => {
  assert.ok(readRequestQuestion(plain));
  for (const wrong of [null, [], {}, { ...plain, title: " " }, { ...plain, yes: "" }, { ...plain, body: 5 },
    { ...plain, yes: "x".repeat(201) }, { ...plain, no: "x".repeat(201) }, { ...plain, facts: {} }, { ...plain, facts: [null] },
    { ...plain, facts: [{ value: "no label" }] }, { ...plain, facts: [{ label: "", value: "", at: -1 }] }, { ...plain, outside: "Ann" },
    { ...plain, passkey: { ...step, operation: "" } }, { ...plain, passkey: { ...step, request: [] } }]) {
    assert.equal(readRequestQuestion(wrong), null, JSON.stringify(wrong)?.slice(0, 80));
    assert.deepEqual(await askRequestQuestion(wrong, { document: page }), { yes: false });
  }
  assert.equal(page.body.children.length, 0);
});

test("a request is asked and shown whole, however long it is", async () => {
  const last = "and the last word.";
  const many = Array.from({ length: 3_000 }, (_, at) => ({ label: "Asks", value: `right ${at}` }));
  for (const [long, words] of [
    // As long as the Inbox shows whole, and longer than the Inbox shows.
    [{ body: `${"é".repeat(90_000)} ${last}` }, last],
    [{ body: `${"x".repeat(1_000_000)} ${last}` }, last],
    // Facts carry a long body, so the body itself does not stand there twice.
    [{ body: "x".repeat(1_000_000), facts: [...many, { label: "x".repeat(300), value: last }] }, last],
    [{ title: `${"t".repeat(5_000)} ${last}` }, last],
    [{ sure: `${"s".repeat(5_000)} ${last}` }, last],
  ]) {
    const { answer, dialog, yes } = ask({ ...plain, ...long });
    assert.ok(dialog, `a request is not asked: ${Object.keys(long)}`);
    const text = dialog.textContent;
    assert.ok(text.includes(words), `a part of the request is missing: ${Object.keys(long)}`);
    if (long.facts) assert.ok(many.every(({ value }) => text.includes(value)), "a fact is missing");
    ready();
    await yes.fire("click");
    assert.deepEqual(await answer, { yes: true });
  }
});

test("words from outside are found where they stand", () => {
  assert.deepEqual(outsideParts("Ann asks Ann", ["Ann"]), [{ name: "Ann" }, " asks ", { name: "Ann" }]);
  assert.deepEqual(outsideParts("A and Ann", ["A", "Ann"]), [{ name: "A" }, " and ", { name: "Ann" }]);
  assert.deepEqual(outsideParts("", ["Ann"]), [""]);
});
