// Exercise the sealed screen and the page's real button and event queue without a browser.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { createPainter } from "../capsules/home/browser/gui/screen/paint.js";
import { createSayer } from "../capsules/home/browser/gui/screen/link.js";
import { systemInTheirLanguage } from "../capsules/home/browser/gui/screen/system.js";

const all = JSON.parse(readFileSync(new URL("./lib/system-app-screens.json", import.meta.url), "utf8"));
const screen = all["Home view"];
const desk = "view.home-desk", terminal = "view.home-cli";
const choices = screen.elements.filter(item => item.body.button && item.id.startsWith("view."));
const mark = { label: "Current", tone: "accent" };

function draw(t) {
  const before = globalThis.document;
  t.after(() => {
    if (before === undefined) delete globalThis.document;
    else globalThis.document = before;
  });
  function node(tag) {
    return Object.assign(new EventTarget(), {
      tag, dataset: {}, children: [], classList: { toggle() {} },
      setAttribute(key, value) { this[key] = value; },
      removeAttribute(key) { delete this[key]; },
      getRootNode: () => document, contains: () => false,
      insertBefore(child, next) { this.children.splice(next ? this.children.indexOf(next) : this.children.length, 0, child); },
      replaceChildren(...children) { this.children = children; },
    });
  }
  globalThis.document = { createElement: node };
  const root = node("main"), sent = [], receipts = [];
  const sayer = createSayer({ say(batch) {
    sent.push(...batch.map(item => item.did.what));
    return new Promise(resolve => receipts.push(answer => resolve(batch.map(() => answer))));
  } });
  const painter = createPainter(root, {
    app: "system", over: node("aside"), drawn: () => 1, did: what => sayer.say({ did: { window: 0, seen: 1, what } }),
  });
  assert.deepEqual(choices.map(item => item.id), [desk, terminal]);
  const paint = elements => painter.apply({ elements, order: elements.map(item => item.id) });
  paint(choices);
  const [desktop, cli] = root.children;
  for (const button of root.children) {
    assert.equal(button.tag, "button");
    assert.equal(button.type, "button");
    assert.equal(button.disabled, false);
  }
  const pending = all["Home view switching"].elements.filter(item => item.body.button);
  return { desktop, cli, root, paint, pending, sent, receipts, sayer };
}

const words = node => node.children.map(child => child.textContent);
const press = node => node.dispatchEvent(new Event("click"));

test("the current button and two quick presses each send one action, without choosing locally", async t => {
  const { desktop, cli, sent, receipts, sayer } = draw(t);
  assert.deepEqual(words(desktop), ["Desktop", "Current"]);
  press(desktop);
  press(cli);
  press(cli);
  await Promise.resolve();
  assert.deepEqual(sent, [desk, terminal, terminal].map(pressed => ({ pressed })));
  assert.deepEqual(words(cli), ["Terminal"]);
  receipts.shift()({ ok: {} });
  await sayer.idle();
  assert.deepEqual(words(cli), ["Terminal"]);
});

test("late delivery and a failed press cannot restore a mark that the app cleared", async t => {
  const { desktop, cli, paint, pending, receipts, sayer } = draw(t);
  press(cli);
  await Promise.resolve();
  paint(pending);
  receipts.shift()({ ok: {} });
  await sayer.idle();
  press(cli);
  await Promise.resolve();
  receipts.shift()({ refused: { why: "conflict", said: "Changed" } });
  await sayer.idle();
  assert.deepEqual(words(desktop), ["Desktop"]);
  assert.deepEqual(words(cli), ["Terminal"]);
  paint(choices);
  assert.deepEqual(words(desktop), ["Desktop", "Current"]);
});

test("the button receives the pointer even when a refresh replaces its label and badge", () => {
  const css = readFileSync(new URL("../capsules/home/browser/gui/screen/screen.css", import.meta.url), "utf8");
  assert.ok(/\.s-button\s*>\s*\*\s*\{[^}]*pointer-events:\s*none\b/.test(css));
});

test("both action targets survive a full refresh between pointer down and release", async t => {
  const { desktop, cli, root, paint, pending, sent, receipts, sayer } = draw(t);
  function hold(button, next) {
    button.dispatchEvent(new Event("pointerdown"));
    paint(next);
    assert.equal(root.children[0], desktop);
    assert.equal(root.children[1], cli);
    button.dispatchEvent(new Event("pointerup"));
    press(button);
  }
  hold(desktop, pending);
  assert.deepEqual(words(desktop), ["Desktop"]);
  hold(desktop, choices);
  assert.deepEqual(words(desktop), ["Desktop", "Current"]);
  paint(pending);
  hold(cli, choices);
  await Promise.resolve();
  assert.deepEqual(sent, [{ pressed: desk }, { pressed: desk }, { pressed: terminal }]);
  receipts.shift()({ ok: {} });
  await sayer.idle();
});

test("System translates the spoken mark, descriptions and wait beside the buttons", t => {
  const before = elastosWords.language();
  t.after(() => elastosWords.set(before));
  elastosWords.set("de");
  const body = (id, state = "") => {
    const { elements } = all[("Home view " + state).trim()];
    return systemInTheirLanguage({ elements }).elements.find(item => item.id === id)?.body;
  };
  assert.equal(body(desk)?.button.badge.label, "Aktuell");
  assert.deepEqual(choices[0].body.button.badge, mark);
  assert.equal(body("views.about").text.spans[0].text, "So sieht Home nach der Anmeldung aus.");
  assert.equal(body(desk + ".about").text.spans[0].text, "Apps, Fenster und das Dock");
  assert.equal(body(terminal + ".about").text.spans[0].text, "Befehle und Listen, ohne Fenster");
  assert.equal(body("views.busy", "switching").status.text, "Wird gewechselt …");
  assert.equal(body("views.wait", "waiting").status.text, "Einen Moment …");
  assert.equal(body("views.again", "refused").button.label, "Noch einmal versuchen");
  assert.equal(body("views.wrong", "empty").status.text, "System kann die Antwort von Home nicht lesen.");
  const statuses = [
    { id: terminal + ".closed", body: { status: { text: "Unavailable", tone: "warning" } } },
    { id: "said", body: { status: { text: "Home cannot show this view now.", tone: "bad" } } },
  ];
  const translated = systemInTheirLanguage({ elements: statuses }).elements;
  assert.deepEqual(translated.map(item => item.body.status.text),
    ["Nicht verfügbar", "Home kann diese Ansicht gerade nicht anzeigen."]);
});

for (const state of ["waiting", "switching", "empty", "refused"]) {
  test(`both views stand unmarked beside the ${state} message`, () => {
    const elements = all["Home view " + state]?.elements || [];
    const body = id => elements.find(item => item.id === id)?.body;
    for (const id of [desk, terminal]) {
      const button = body(id)?.button;
      assert.equal(button?.enabled, true);
      assert.equal(button.badge, null);
    }
    if (state === "waiting" || state === "switching") {
      assert.equal(elements.find(item => item.body.status)?.body.status.text, state === "waiting" ? "One moment…" : "Switching…");
    } else {
      assert.equal(body("views.again")?.button.label, "Try again");
      assert.equal(body("views.again").button.enabled, true);
      assert.ok(body("views.wrong").status.text);
      assert.equal(body("views.wrong").status.tone, "bad");
    }
  });
}
