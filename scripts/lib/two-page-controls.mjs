import assert from "node:assert/strict";
import test from "node:test";
import { setImmediate as tick } from "node:timers/promises";
import { Refused } from "../../capsules/home/browser/gui/screen/link.js";
import { element, field, option, rowOf, rowsOf } from "./app-screen-fixture.mjs";

// A view and the answer to an input travel separately. Drive them in either order.
export function makeTripPage(draw) {
  const form = element("trip", "form", { label: "Trip", send_label: "Go", enabled: true });
  const address = value => element("address", "field", field("Address", { value, kind: "web_address" }), { parent: "trip" });
  const back = on => element("back", "toggle", { label: "Return", enabled: true, on }, { parent: "trip" });
  const pending = [];
  const { root, painter, tools } = draw("trip", [form, address("start"), back(false)], true, {
    did: (what, seen) => new Promise((resolve, reject) => pending.push({ what, seen, resolve, reject })),
  });
  const input = root.find(node => node.tag === "input");
  const toggle = root.find(node => node.role === "switch");
  const write = value => {
    input.value = value;
    input.emit("input");
  };
  const edit = value => { write(value); input.emit("change"); };
  const view = (revision, value, on) => painter.apply({
    revision, elements: [...(value === undefined ? [] : [address(value)]), ...(on === undefined ? [] : [back(on)])],
  });
  const answer = async (turn, revision) => {
    pending[turn].resolve({ revision });
    await tick();
  };
  return { input, toggle, painter, tools, write, edit, view, answer, pending, submit: () => root.children[0].emit("submit") };
}

export function twoPageTests({ mounted, draw, tripPage, rowFrames, startDictation }) {
  test("the mounted page keeps a switch on through a view before its receipt", async t => {
    const receipt = Promise.withResolvers();
    const back = element("back", "toggle", { label: "Return", on: false, enabled: true });
    const { root, home, show } = await mounted(t, "trip", [back], (_, { did }) => did.what.toggled ? receipt.promise : { ok: {} });
    const toggle = root.find(node => node.role === "switch");
    toggle.emit("click");
    home.change("back", { label: "Return trip" });
    show();
    await tick();
    assert.equal(toggle["aria-checked"], "true");
    receipt.resolve({ ok: { revision: 3 } });
    await tick();
    assert.equal(toggle["aria-checked"], "true");
  });

  for (const app of ["trip", "chat-room"]) test(`${app} repeats a lost edit conditionally and keeps a conflicting draft local`, async t => {
    const attempts = [];
    const address = element("address", "field", field("Address"));
    const { root, home, show, screen } = await mounted(t, app, [address], (home, entry) => {
      const action = entry.did || entry.repeat;
      if (!action.what.typed) return { ok: {} };
      attempts.push(entry);
      const answer = home.hear(entry);
      if (attempts.length === 1) throw new Error("lost reply");
      return answer;
    });
    const input = root.find(node => node.tag === "input");
    const edit = text => { input.value = text; input.emit("input"); input.emit("change"); };
    edit("desk");
    await tick();
    assert.equal(home.elements[0].body.field.value, "desk");
    home.hear({ did: { window: 0, seen: home.revision, what: { typed: ["address", "phone, later"] } } });
    show();
    await tick();
    assert.deepEqual(attempts[1], { repeat: { window: 0, seen: 1, what: { typed: ["address", "desk"] } } });
    assert.equal(home.elements[0].body.field.value, "phone, later");
    assert.equal(input.value, "desk");
    assert.equal(await screen.close(), false);
    assert.equal(attempts.length, 2);
    edit("desk again");
    await tick();
    assert.equal(home.elements[0].body.field.value, "desk again");
    assert.equal(await screen.close(), true);
  });

  function dayMenu(many) {
    const day = chosen => element("day", "choice", {
      label: "Day", look: "menu", many, chosen, enabled: true,
      options: ["Today", "Tomorrow", "Friday"].map(key => option(key, key)),
    });
    const { root, events, painter, tools } = draw("trip", [day(many ? [] : ["Today"])]);
    const menu = root.find(node => node.role === "combobox");
    menu.emit("click");
    const pick = at => tools.sheet.find(node => node.role === "listbox").children[at].emit("click");
    const phone = key => painter.apply({ revision: 2, elements: [day([key])] });
    return { menu, events, pick, phone, box: tools.sheet };
  }

  test("Escape takes the phone's choice without sending the old one", () => {
    const { menu, phone, box, events } = dayMenu(false);
    phone("Tomorrow");
    box.emit("cancel");
    assert.equal(menu.children[0], "Tomorrow");
    assert.deepEqual(events, []);
  });

  test("choosing the original day after a phone change sends that choice", () => {
    const { menu, phone, pick, events } = dayMenu(false);
    phone("Tomorrow");
    pick(0);
    assert.equal(menu.children[0], "Today");
    assert.deepEqual(events, [{ chosen: ["day", ["Today"]] }]);
  });

  test("a phone choice between ticks keeps both local ticks until Done", () => {
    const { phone, pick, box, events } = dayMenu(true);
    pick(0);
    phone("Friday");
    pick(1);
    box.find(node => node.tag === "button").emit("click");
    assert.deepEqual(events, [{ chosen: ["day", ["Today", "Tomorrow"]] }]);
  });

  test("undoing a letter releases the entire form before Enter", () => {
    const page = tripPage();
    page.input.parent.closest = () => null;
    page.write("startx");
    page.view(2, "phone", true);
    page.write("start");
    assert.equal(page.input.value, "phone");
    assert.equal(page.toggle["aria-checked"], "true");
    page.input.emit("keydown", { key: "Enter" });
    assert.deepEqual(page.pending.map(it => it.what), [{ form_sent: ["trip", [
      { id: "address", value: { text: "phone" } }, { id: "back", value: { on: true } },
    ]] }]);
  });

  test("a first view that follows both switch receipts cannot reverse the second click", async () => {
    const page = tripPage();
    page.toggle.emit("click");
    page.toggle.emit("click");
    await page.answer(0, 2);
    await page.answer(1, 3);
    page.view(2, undefined, true);
    assert.equal(page.toggle["aria-checked"], "false");
  });

  test("the page records a refusal before applying a waiting field", async () => {
    const page = tripPage();
    page.edit("desk");
    page.view(2, "phone");
    page.pending[0].reject(new Error("refused"));
    await tick();
    assert.equal(page.input.value, "desk");
  });

  test("a new switch starts on even in a form with a draft", () => {
    const page = tripPage();
    page.write("unsent");
    const extra = element("extra", "toggle", { label: "Extra", enabled: true, on: true }, { parent: "trip" });
    page.painter.apply({ revision: 2, order: ["trip", "address", "back", "extra"], elements: [extra] });
    assert.equal(page.toggle.parent.find(node => node.dataset.id === "extra")["aria-checked"], "true");
    assert.equal(page.input.value, "unsent");
  });

  test("an edit after undo takes the revision where it began", () => {
    const page = tripPage();
    page.write("startx");
    page.write("start");
    page.tools.drawn = () => 3;
    page.edit("next");
    assert.equal(page.pending[0].seen, 3);
    page.tools.drawn = () => 4;
    page.edit("last");
    assert.equal(page.pending[1].seen, 4);
  });

  test("dictation takes a deliberate correction after the last receipt", async t => {
    const { say, show, home, input, mic } = await startDictation(t);
    say("first");
    say("second");
    await tick();
    show({ value: "draft first" }, home.revision + 1);
    assert.equal(input.value, "draft first");
    assert.equal(mic.textContent, "Dictate");
  });

  test("a pending tab, slider and menu keep their values through an earlier view", async t => {
    t.mock.timers.enable({ apis: ["setTimeout"] });
    const controls = [
      element("days", "tabs", { label: "Days", chosen: "a" }),
      element("seat", "slider", { label: "Seat", enabled: true, least: 1, most: 5, step: 1, value: 1 }),
      element("day", "choice", { label: "Day", look: "menu", enabled: true, chosen: ["a"],
        options: [option("a", "Today"), option("b", "Tomorrow")] }),
    ];
    const receipt = Promise.withResolvers();
    const { root, painter, tools } = draw("trip", [...controls,
      ...["a", "b"].map(key => element(key, "page", { label: key }, { parent: "days" })),
    ], true, { did: () => receipt.promise });
    const tab = root.find(node => node.dataset.page === "b");
    tab.onclick();
    const slider = root.find(node => node.type === "range");
    slider.value = "4";
    slider.emit("input");
    t.mock.timers.tick(100);
    const menu = root.find(node => node.role === "combobox");
    menu.emit("click");
    tools.sheet.find(node => node.role === "listbox").children[1].emit("click");
    painter.apply({ revision: 2, elements: controls });
    assert.equal(tab["aria-selected"], "true");
    assert.equal(slider.value, "4");
    assert.equal(menu.children[0], "Tomorrow");
    receipt.resolve({ revision: 3 });
    await tick();
    assert.equal(menu.children[0], "Tomorrow");
  });

  test("a slider during its first 100 ms holds the whole form", async t => {
    t.mock.timers.enable({ apis: ["setTimeout"] });
    const form = element("trip", "form", { label: "Trip", send_label: "Go", enabled: true });
    const seat = element("seat", "slider", { label: "Seat", enabled: true, least: 1, most: 5, step: 1, value: 1 }, { parent: "trip" });
    const back = on => element("back", "toggle", { label: "Return", enabled: true, on }, { parent: "trip" });
    const { painter, root, events } = draw("trip", [form, seat, back(false)]);
    const slider = root.find(node => node.type === "range");
    const toggle = root.find(node => node.role === "switch");
    slider.value = "4";
    slider.emit("input");
    t.mock.timers.tick(99);
    painter.apply({ revision: 2, elements: [back(true)] });
    assert.equal(toggle["aria-checked"], "false");
    assert.deepEqual(events, []);
    t.mock.timers.tick(1);
    await tick();
    assert.deepEqual(events, [{ slid: ["seat", 4] }]);
    assert.equal(toggle["aria-checked"], "true");
  });

  test("a row selected on this page stays selected until the receipt", async t => {
    rowFrames(t);
    const receipt = Promise.withResolvers();
    const { root, painter } = draw("trip", [], true, { did: () => receipt.promise });
    t.after(painter.clear);
    document.createTextNode = text => text;
    const list = element("people", "rows", rowsOf("People", "list", 2, { chosen: ["a"] }));
    const rows = ["a", "b"].map((key, at) => [at, rowOf(key, [key])]);
    painter.apply({ order: ["people"], elements: [list], rows: { people: { version: 1, rows } } });
    const view = root.find(node => node.role === "listbox");
    Object.assign(view, { clientWidth: 300, clientHeight: 250, scrollTop: 0 });
    view.emit("keydown", { key: "ArrowDown" });
    painter.apply({ revision: 2, elements: [list] });
    assert.equal(view.find(node => node["aria-selected"] === "true").dataset.key, "b");
    receipt.resolve({ revision: 3 });
    await tick();
  });

  test("Enter submits a conflicting draft in a standalone field", async () => {
    const attempts = [];
    const address = element("address", "field", field("Address"));
    const { root, painter } = draw("trip", [address], true, {
      did: async (what, seen, repeat) => {
        attempts.push({ what, seen, repeat });
        if (attempts.length === 1) throw new Error("reply lost");
        if (repeat) throw new Refused("conflict", "changed");
        return { revision: 3 };
      },
    });
    const input = root.find(node => node.tag === "input");
    input.parent.closest = () => null;
    input.value = "desk";
    input.emit("input");
    input.emit("change");
    await tick();
    assert.deepEqual(await painter.settled(), ["Address"]);
    input.emit("blur");
    assert.equal(attempts.length, 2);
    input.emit("keydown", { key: "Enter" });
    await tick();
    assert.equal(attempts.length, 3);
    assert.deepEqual(attempts[2], { what: { typed: ["address", "desk"] }, seen: 1, repeat: false });
    assert.deepEqual(await painter.settled(), []);
  });

  test("a conflict with the old retry leaves new typing ready to send", async () => {
    const page = tripPage();
    page.edit("desk");
    page.pending[0].reject(new Error("reply lost"));
    await tick();
    const retry = page.painter.settled();
    page.write("new typing");
    page.pending[1].reject(new Refused("conflict", "changed"));
    assert.deepEqual(await retry, ["Address"], "the new words are only here so far");
    page.input.emit("blur");
    assert.deepEqual(page.pending.at(-1).what, { typed: ["address", "new typing"] });
  });

  test("a mounted editor takes a second page's words and keeps typing through its own echo", async t => {
    const receipt = Promise.withResolvers();
    const editor = element("draft", "editor", { label: "Draft", read_only: false, wraps: true, fixed_width: false });
    const { root, home, show } = await mounted(t, "trip", [editor], (home, entry) => {
      const answer = home.hear(entry);
      return entry.wrote ? receipt.promise.then(() => answer) : answer;
    });
    const area = root.find(node => node.tag === "textarea");
    home.hear({ wrote: { id: "draft", from: 11, to: 11, text: "!", seen: 1, edit: "phone" } });
    show();
    await tick();
    assert.equal(area.value, "Hello world!");
    area.value += " More";
    area.emit("input");
    await tick();
    show();
    await tick();
    area.value += " now";
    area.emit("input");
    receipt.resolve();
    await tick();
    assert.equal(area.value, "Hello world! More now");
    assert.equal(home.texts.get("draft").text, area.value);
    assert.equal(home.of("wrote").length, 3);
  });
}
