import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";

import { bindAgents } from "../capsules/home/browser/settings/agents-section.js";
import { spoken } from "./words.mjs";

const DEFAULT_AGENT_APP = agentsPage().match(/id="agent-host"[^>]*value="([^"]+)"/)[1];
const NAMED = "owner_sees_on_only_after_the_activate_route";
const ALLOW_NAMED = "allow_agents_calls_the_enable_route";
const OFF = "Off until you turn it on";
const REASON = "owner already has the most agents a Home allows";
const NOT_BUILT = "agents are not built into this Runtime";
const NOT_ON = "agents are not turned on for this Home";
const NOT_TEXT = "This file is not text, so Home cannot show it here.";
const NOT_OPENED = "Home could not open this file. It is damaged or too large.";
const NOT_THERE = "This file is not there.";
const CREATE_ON_REFUSED = "create_reply_that_is_on_is_refused";
const AGENT_ID = "agent:v2:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const OTHER_ID = "agent:v2:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

function deferred() {
  let resolve;
  let reject;
  const promise = new Promise((ok, fail) => {
    resolve = ok;
    reject = fail;
  });
  return { promise, resolve, reject };
}

function flush() {
  return new Promise((resolve) => setImmediate(resolve));
}

function element(tag) {
  return {
    tag,
    id: "",
    className: "",
    textContent: "",
    hidden: false,
    disabled: false,
    type: "",
    value: "",
    dataset: {},
    children: [],
    handlers: {},
    prepend(...kids) {
      this.children.unshift(...kids);
    },
    append(...kids) {
      this.children.push(...kids);
    },
    contains(node) {
      return this === node || this.children.some((child) => child.contains?.(node));
    },
    get isConnected() {
      return this.ownerDocument?.body.contains(this) ?? false;
    },
    focus() {
      if (!this.disabled && this.isConnected) this.ownerDocument.activeElement = this;
    },
    replaceChildren(...kids) {
      this.children = kids;
      const doc = this.ownerDocument;
      if (doc && !doc.activeElement.isConnected) doc.activeElement = doc.body;
    },
    addEventListener(type, fn, { signal } = {}) {
      signal?.addEventListener("abort", () => {
        this.handlers[type] = this.handlers[type].filter((handler) => handler !== fn);
      }, { once: true });
      (this.handlers[type] ||= []).push(fn);
    },
    click() {
      if (this.disabled) return;
      for (const fn of this.handlers.click || []) fn();
    },
  };
}

function matches(node, selector) {
  if (!node || typeof node !== "object") return false;
  if (selector.startsWith("#")) return node.id === selector.slice(1);
  const state = selector.match(/^\[data-agent-state="(.*)"\]$/);
  if (state) return Boolean(node.dataset && node.dataset.agentState === state[1]);
  const files = selector.match(/^\[data-agent-files="(.*)"\]$/);
  if (files) return Boolean(node.dataset && node.dataset.agentFiles === files[1]);
  const named = selector.match(/^\[data-agent-(task|plan|writing)="(.*)"\]$/);
  if (named) return Boolean(node.dataset && node.dataset[{ task: "agentTask", plan: "agentPlan", writing: "agentWriting" }[named[1]]] === named[2]);
  const id = selector.match(/^\[data-agent-id="(.*)"\]$/);
  return Boolean(id && node.dataset && node.dataset.agentId === id[1]);
}

function query(node, selector) {
  if (matches(node, selector)) return node;
  for (const child of node.children || []) {
    const found = query(child, selector);
    if (found) return found;
  }
  return null;
}

function findButton(node, label) {
  if (node.tag === "button" && node.textContent === label) return node;
  for (const child of node.children || []) {
    const found = findButton(child, label);
    if (found) return found;
  }
  return null;
}

function callOf(path, init = {}) {
  return {
    path,
    method: init.method || "GET",
    body: init.body ? JSON.parse(init.body) : null,
  };
}

// `installed` is what the Home answers about its agent apps; the other
// requests go to the test.
function mount(request, confirmStepUp, installed = () => Promise.resolve({ apps: ["agent-host"] }), view = {}, options = null) {
  const nodes = {
    "#agent-apps": Object.assign(element("p"), { hidden: true }),
    "#agents-list": element("div"),
    "#agent-files": Object.assign(element("div"), { hidden: true }),
    "#agents-status": element("p"),
    "#agent-form": element("div"),
    "#agent-name": element("input"),
    "#agent-host": Object.assign(element("input"), { value: DEFAULT_AGENT_APP }),
    "#agent-create": element("button"),
    "#agent-allow-note": Object.assign(element("p"), { hidden: true }),
    "#agent-allow": Object.assign(element("button"), { hidden: true }),
    "#agent-retry": Object.assign(element("button"), { hidden: true }),
    "#agent-off": Object.assign(element("button"), { hidden: true }),
  };
  const agentsNav = element("a");
  const timers = new Map();
  let timer = 0;
  const doc = {
    defaultView: {
      crypto: { randomUUID: () => "11111111-1111-4111-8111-111111111111" },
      setTimeout(fn) { timers.set(++timer, fn); return timer; },
      clearTimeout(id) { timers.delete(id); },
      ...view,
    },
    createElement: (tag) => Object.assign(element(tag), { ownerDocument: doc }),
    querySelector: (selector) => nodes[selector] || query(doc.body, selector),
    querySelectorAll: (selector) => (selector === '[data-settings="agents"]' ? [agentsNav] : []),
  };
  doc.activeElement = doc.body = doc.createElement("body");
  for (const [id, node] of Object.entries(nodes)) {
    node.id = id.slice(1);
    node.ownerDocument = doc;
  }
  doc.body.append(...Object.values(nodes));
  const ask = (path, init) => (path === "/api/apps/system/agents/apps" ? installed() : request(path, init));
  const bind = () => {
    const lifetime = new AbortController();
    return { ...bindAgents(doc, ask, confirmStepUp, options ? { ...options, signal: lifetime.signal } : undefined),
      abort: () => lifetime.abort() };
  };
  const bound = bind();
  return {
    doc, bound, bind, timers,
    noApps: nodes["#agent-apps"],
    nav: agentsNav,
    status: nodes["#agents-status"],
    name: nodes["#agent-name"],
    host: nodes["#agent-host"],
    create: nodes["#agent-create"],
    allow: nodes["#agent-allow"],
    allowNote: nodes["#agent-allow-note"],
    retry: nodes["#agent-retry"],
    off: nodes["#agent-off"],
    form: nodes["#agent-form"],
    list: nodes["#agents-list"],
    files: nodes["#agent-files"],
    load: bound.load,
    // The time that the page waits for is over: all that it left for later runs.
    later() {
      const due = [...timers.values()];
      timers.clear();
      for (const fn of due) fn();
      return flush();
    },
    state(id) {
      return doc.querySelector(`[data-agent-state="${id}"]`)?.textContent ?? "";
    },
    agentId(id) {
      return query(nodes["#agents-list"], `[data-agent-id="${id}"]`)?.textContent ?? "";
    },
    button(label) {
      return findButton(nodes["#agents-list"], label);
    },
  };
}

function agentsPage() {
  const html = spoken(readFileSync(new URL("../capsules/home/browser/settings/index.html", import.meta.url), "utf8"));
  const start = html.indexOf('<section class="settings-content" data-settings="agents"');
  const end = html.indexOf('<section class="settings-content" data-settings="about"');
  return html.slice(start, end);
}

test("create shows Off, turn on shows On, and On follows the activate route", async () => {
  const agent = { agent_id: AGENT_ID, display_name: "Helper", active: false };
  const createGate = deferred();
  const listOff = deferred();
  const activateGate = deferred();
  const listOn = deferred();
  const calls = [];
  const ui = mount((path, init = {}) => {
    const call = callOf(path, init);
    calls.push(call);
    if (path.endsWith("/create")) return createGate.promise;
    if (path.endsWith("/activate")) return activateGate.promise;
    const lists = calls.filter((item) => item.method === "GET");
    if (lists.length === 1) return Promise.resolve({ agents: [] });
    return lists.length === 2 ? listOff.promise : listOn.promise;
  });
  await ui.load();
  assert.equal(ui.form.hidden, false);
  ui.name.value = "Helper";
  ui.create.click();
  await flush();
  assert.equal(ui.status.textContent, "Creating");
  const created = calls.filter((call) => call.path.endsWith("/create"));
  assert.equal(created.length, 1);
  assert.equal(created[0].path, "/api/apps/system/agents/create");
  assert.deepEqual(created[0].body, {
    display_name: "Helper",
    agent_host: "agent-host",
    request_id: "11111111-1111-4111-8111-111111111111",
  });
  createGate.resolve(agent);
  await flush();
  listOff.resolve({ agents: [agent] });
  await flush();
  assert.equal(ui.state(AGENT_ID), OFF);
  assert.equal(ui.name.value, "");
  assert.equal(calls.some((call) => call.path.endsWith("/activate")), false);

  ui.button("Turn on").click();
  await flush();
  const activate = () => calls.filter((call) => call.path.endsWith("/activate"));
  assert.equal(activate().length, 1);
  assert.equal(activate()[0].body.active, true);
  assert.equal(ui.state(AGENT_ID), "Turning on");
  activateGate.resolve({ ...agent, active: true });
  await flush();
  listOn.resolve({ agents: [{ ...agent, active: true }] });
  await flush();
  assert.equal(ui.state(AGENT_ID), "On", NAMED);
  assert.equal(activate().length, 1, NAMED);
  assert.equal(activate()[0]?.body.active, true, NAMED);
});

test("a refused create shows the server reason and offers no retry", async () => {
  const gates = [];
  const ui = mount((path, init = {}) => {
    if ((init.method || "GET") === "GET") return Promise.resolve({ agents: [] });
    if (!path.endsWith("/create")) throw new Error(`unexpected ${path}`);
    const gate = deferred();
    gates.push({ body: JSON.parse(init.body), gate });
    return gate.promise;
  });
  await ui.load();
  ui.name.value = "Helper";
  ui.create.click();
  await flush();
  assert.equal(ui.status.textContent, "Creating");
  gates[0].gate.reject(new Error(`request failed: 409 ${REASON}`));
  await flush();
  assert.equal(ui.status.textContent, REASON);
  assert.equal(ui.retry.hidden, true);
  assert.equal(ui.name.value, "Helper");
  ui.retry.click();
  await flush();
  assert.equal(gates.length, 1);
});

test("retry is offered for a lost answer and for a 5xx, and it sends the same request", async () => {
  const lost = mount((path, init = {}) => {
    if ((init.method || "GET") === "GET") return Promise.resolve({ agents: [] });
    return Promise.reject(new Error("Failed to fetch"));
  });
  await lost.load();
  lost.name.value = "Helper";
  lost.create.click();
  await flush();
  assert.equal(lost.status.textContent, "The Home did not answer.");
  assert.equal(lost.retry.hidden, false);
  assert.equal(lost.name.value, "Helper");

  const gates = [];
  let accepted = null;
  const ui = mount((path, init = {}) => {
    if ((init.method || "GET") === "GET") return Promise.resolve({ agents: accepted ? [accepted] : [] });
    const gate = deferred();
    gates.push({ body: JSON.parse(init.body), gate });
    return gate.promise.then((agent) => {
      accepted = agent;
      return agent;
    });
  });
  await ui.load();
  ui.name.value = "Helper";
  ui.create.click();
  await flush();
  gates[0].gate.reject(new Error("request failed: 503 the Home could not store that change"));
  await flush();
  assert.equal(ui.status.textContent, "the Home could not store that change");
  assert.equal(ui.retry.hidden, false);
  assert.equal(ui.name.value, "Helper");
  ui.retry.click();
  await flush();
  assert.equal(gates.length, 2);
  assert.deepEqual(gates[1].body, gates[0].body);
  gates[1].gate.resolve({ agent_id: AGENT_ID, display_name: "Helper", active: false });
  await flush();
  await flush();
  assert.equal(ui.state(AGENT_ID), OFF);
  assert.equal(ui.name.value, "");
  assert.equal(ui.retry.hidden, true);
});

test("Retry sends what the owner has written by then", async () => {
  const sent = [], ids = ["first", "second"];
  let kept = "The old task", lost = true;
  const page = mount(async (path, init) => {
    const body = init?.body ? JSON.parse(init.body) : null;
    if (path.endsWith("/create") || body?.content) {
      sent.push(body);
      if (lost) throw new Error("Failed to fetch");
    }
    if (path.endsWith("/create")) {
      // A name that is written while Home answers is the next agent's.
      page.name.value = "Third";
      return { agent_id: OTHER_ID, active: false };
    }
    if (!path.endsWith("/document")) return { agents: [{ agent_id: AGENT_ID, display_name: "Helper", active: true }] };
    if (body.path === "Documents") return { path: body.path, files: ["task.txt"] };
    if ("content" in body) kept = body.content;
    return { path: body.path, content: kept };
  }, undefined, undefined, { crypto: { randomUUID: () => ids.shift() } });
  const words = () => page.files.children.find((node) => node.tag === "textarea");
  const press = async (button) => { button.click(); await flush(); await flush(); await flush(); };
  const write = (value) => { words().value = value; for (const fn of words().handlers.input) fn(); };
  await page.load();
  // The task has a button of its own, which sends again what stands there.
  const save = () => press(findButton(page.files, "Save task"));
  await press(page.button("Task and documents"));
  write("Write to Ana.");
  await save();
  write("Write to Anna.");
  await save();
  assert.deepEqual(sent.map(({ content }) => content), ["Write to Ana.", "Write to Anna."]);
  assert.equal(words().value, "Write to Anna.");
  // The form can be closed by then: its words are kept.
  write("Write to Anna and Ben.");
  await press(page.button("Close task and documents"));
  lost = false;
  await press(page.button("Task and documents"));
  assert.equal(words().value, "Write to Anna and Ben.");
  await save();
  assert.equal(kept, "Write to Anna and Ben.");

  // The name of a new agent, too: the same request only for the same name.
  sent.length = 0;
  lost = true;
  page.name.value = "Helpr";
  await press(page.create);
  await press(page.retry);
  page.name.value = "Helper";
  lost = false;
  await press(page.retry);
  assert.deepEqual(sent, [["Helpr", "first"], ["Helpr", "first"], ["Helper", "second"]].map(([display_name, request_id]) => (
    { display_name, agent_host: "agent-host", request_id })));
  assert.equal(page.name.value, "Third");
});

test("Retry after the agent was made and the list did not come makes no second agent", async () => {
  const sent = [], ids = ["first", "second"];
  let lost = false;
  const page = mount(async (path, init) => {
    if (path.endsWith("/create")) {
      sent.push(JSON.parse(init.body));
      lost = sent.length === 1;
      return { agent_id: AGENT_ID, active: false };
    }
    if (lost) throw new Error("request failed: 503 try later");
    return { agents: [{ agent_id: AGENT_ID, display_name: "Helper", active: false }] };
  }, undefined, undefined, { crypto: { randomUUID: () => ids.shift() } });
  await page.load();
  page.name.value = "Helper";
  page.create.click();
  await flush();
  await flush();
  assert.equal(page.retry.hidden, false);
  lost = false;
  page.retry.click();
  await flush();
  await flush();
  assert.equal(page.retry.hidden, true);
  assert.equal(new Set(sent.map((body) => JSON.stringify(body))).size, 1);
});

test("a Runtime without agents says so and offers no create or retry", async () => {
  const calls = [];
  const ui = mount((path, init = {}) => {
    calls.push(callOf(path, init));
    return Promise.reject(new Error(`request failed: 409 ${NOT_BUILT}`));
  });
  await ui.load();
  assert.equal(ui.status.textContent, "Agents are not built into this Runtime");
  assert.equal(ui.nav.hidden, true, "a default build hides the Agents entry");
  assert.equal(ui.form.hidden, true);
  assert.equal(ui.allow.hidden, true);
  assert.equal(ui.retry.hidden, true);
  assert.equal(ui.list.children.length, 0);
  ui.create.click();
  ui.allow.click();
  ui.retry.click();
  await flush();
  assert.equal(calls.length, 1);
  assert.equal(calls[0].method, "GET");
  assert.equal(calls[0].path, "/api/apps/system/agents");
});

test("Agents stays hidden until the list says this build has them", async () => {
  const html = spoken(readFileSync(new URL("../capsules/home/browser/settings/index.html", import.meta.url), "utf8"));
  const tags = html.match(/<[^>]*data-settings="agents"[^>]*>/g) || [];
  assert.equal(tags.length, 2, "the sidebar entry and the section");
  for (const tag of tags) assert.match(tag, /\shidden(?:[\s>]|$)/);

  const hidden = mount(() => Promise.reject(new Error(`request failed: 409 ${NOT_BUILT}`)));
  assert.equal(hidden.nav.hidden, true, "the first paint hides Agents");
  await hidden.load();
  assert.equal(hidden.nav.hidden, true, "a default build stays hidden");

  const shown = mount(() => Promise.resolve({ agents: [] }));
  await shown.load();
  assert.equal(shown.nav.hidden, false, "a build with agents shows the entry after the probe");
});

test("a missing agents gate returns System to Accounts", async () => {
  function track(settings, active) {
    const names = new Set(active ? ["active"] : []);
    return {
      dataset: { settings },
      hidden: settings === "agents",
      classList: {
        toggle(name, on) {
          if (on) names.add(name);
          else names.delete(name);
        },
        has: (name) => names.has(name),
      },
    };
  }
  const accountNav = track("account", false);
  const agentsNav = track("agents", true);
  const accountPane = track("account", false);
  const agentsPane = track("agents", true);
  const nodes = {
    "#agents-list": element("div"),
    "#agent-files": Object.assign(element("div"), { hidden: true }),
    "#agents-status": element("p"),
    "#agent-form": Object.assign(element("div"), { hidden: true }),
    "#agent-name": element("input"),
    "#agent-host": element("input"),
    "#agent-create": element("button"),
    "#agent-allow-note": Object.assign(element("p"), { hidden: true }),
    "#agent-allow": Object.assign(element("button"), { hidden: true }),
    "#agent-retry": Object.assign(element("button"), { hidden: true }),
  };
  const tabs = [accountNav, agentsNav, accountPane, agentsPane];
  const doc = {
    defaultView: { crypto: { randomUUID: () => "11111111-1111-4111-8111-111111111111" } },
    createElement: element,
    querySelector: (selector) => nodes[selector]
      || (selector === '.settings-sidebar-item[data-settings="account"]' ? accountNav : null),
    querySelectorAll: (selector) => {
      if (selector === '[data-settings="agents"]') return [agentsNav, agentsPane];
      if (selector === ".settings-sidebar-item, .settings-content") return tabs;
      return [];
    },
  };
  const bound = bindAgents(doc, () => Promise.reject(new Error(`request failed: 409 ${NOT_BUILT}`)));
  await bound.load();
  assert.equal(agentsNav.hidden, true);
  assert.equal(agentsPane.hidden, true);
  assert.equal(accountNav.classList.has("active"), true);
  assert.equal(accountPane.classList.has("active"), true);
  assert.equal(agentsNav.classList.has("active"), false);
  assert.equal(agentsPane.classList.has("active"), false);
});

test("agents off offers allow, and allow calls the enable route before create", async () => {
  const page = agentsPage();
  assert.match(page, /id="agent-allow"[^>]*hidden[^>]*>Allow agents on this Home</);
  const formBlock = page.match(/<div id="agent-form" hidden>([\s\S]*?)<button id="agent-retry"/);
  assert.ok(formBlock, "the create form is hidden until agents are on");
  const opens = (formBlock[1].match(/<div\b/g) || []).length;
  const closes = (formBlock[1].match(/<\/div>/g) || []).length;
  assert.equal(closes, opens + 1, "retry sits outside the create form");

  const calls = [];
  let listed = 0;
  const passkeys = [];
  const enableGate = deferred();
  const ui = mount((path, init = {}) => {
    const call = callOf(path, init);
    calls.push(call);
    if (path.endsWith("/enable")) return enableGate.promise;
    if (path.endsWith("/create")) {
      return Promise.resolve({ agent_id: AGENT_ID, display_name: "Helper", active: false });
    }
    listed += 1;
    if (listed === 1) return Promise.reject(new Error(`request failed: 409 ${NOT_ON}`));
    if (listed === 2) return Promise.resolve({ agents: [] });
    return Promise.resolve({ agents: [{ agent_id: AGENT_ID, display_name: "Helper", active: false }] });
  }, (...asked) => {
    passkeys.push(asked);
    return Promise.resolve("allow-token");
  });
  await ui.load();
  assert.equal(ui.status.textContent, "Agents are off for this Home");
  assert.equal(ui.nav.hidden, false, "a Home that can allow agents keeps the entry");
  assert.equal(ui.allow.hidden, false);
  assert.equal(ui.allowNote.hidden, false, "what the switch does is said before the passkey");
  assert.equal(ui.form.hidden, true);
  assert.equal(ui.retry.hidden, true);
  assert.equal(ui.list.children.length, 0);
  assert.equal(calls.filter((call) => call.path.endsWith("/enable")).length, 0);
  ui.allow.click();
  await flush();
  const enables = calls.filter((call) => call.path === "/api/apps/system/agents/enable");
  assert.equal(enables.length, 1, ALLOW_NAMED);
  assert.equal(enables[0].method, "POST", ALLOW_NAMED);
  assert.deepEqual(passkeys, [["agents.enable", { enabled: true }]]);
  assert.deepEqual(enables[0].body, { step_up_token: "allow-token" }, ALLOW_NAMED);
  assert.equal(ui.status.textContent, "Allowing");
  enableGate.resolve({ enabled: true });
  await flush();
  await flush();
  assert.equal(ui.form.hidden, false);
  assert.equal(ui.allow.hidden, true);
  assert.equal(ui.allowNote.hidden, true);
  assert.equal(ui.status.textContent, "");
  ui.name.value = "Helper";
  ui.create.click();
  await flush();
  await flush();
  assert.equal(ui.state(AGENT_ID), OFF);
  assert.equal(ui.name.value, "");
  assert.equal(calls.some((call) => call.path.endsWith("/activate")), false);
});

test("the page says what the switch does, and nothing changes without the passkey", async () => {
  assert.match(agentsPage(),
    /id="agent-allow-note"[^>]*hidden>Agents can then run on this Home and ask you to approve what they plan\.<\/p>\s*<button id="agent-allow"/);
  const calls = [];
  const ui = mount((path, init = {}) => {
    calls.push(callOf(path, init));
    return Promise.reject(new Error(`request failed: 409 ${NOT_ON}`));
  }, () => Promise.reject(new Error("Passkey approval was cancelled.")));
  await ui.load();
  ui.allow.click();
  await flush();
  await flush();
  assert.equal(calls.some((call) => call.path.endsWith("/enable")), false);
  assert.equal(ui.allow.hidden, false);
  assert.equal(ui.allow.disabled, false);
});

test("the page says beside the switch that no agent app is installed", async () => {
  assert.match(agentsPage(), /id="agent-allow"[^\n]*\n\s*<p id="agent-apps"[^>]*hidden>No agent app is installed yet\.<\/p>/);
  let on = false;
  let apps = [];
  const request = (path) => (on
    ? Promise.resolve({ agents: [] })
    : Promise.reject(new Error(`request failed: 409 ${NOT_ON}`)));
  const ui = mount(request, undefined, () => Promise.resolve({ apps }));
  await ui.load();
  assert.deepEqual([ui.allow.hidden, ui.noApps.hidden], [false, false], "off");
  on = true;
  await ui.load();
  assert.deepEqual([ui.form.hidden, ui.noApps.hidden], [true, false], "on, with nothing to make an agent from");
  apps = ["agent-host"];
  await ui.load();
  assert.deepEqual([ui.form.hidden, ui.noApps.hidden], [false, true], "on, with an app");
  // A Home that does not say is not a Home without apps.
  const silent = mount(request, undefined, () => Promise.reject(new Error("request failed: 500 no")));
  await silent.load();
  assert.deepEqual([silent.form.hidden, silent.noApps.hidden], [false, true]);
});

test("a failed turn on or off shows the server reason and offers no retry", async () => {
  const off = { agent_id: AGENT_ID, display_name: "Helper", active: false };
  const on = { agent_id: OTHER_ID, display_name: "Notes", active: true };
  const reasons = {
    [AGENT_ID]: "the caller owns no agent with that id",
    [OTHER_ID]: "agent is already retired",
  };
  const ui = mount((path, init = {}) => {
    if (path.endsWith("/activate")) {
      const body = JSON.parse(init.body);
      return Promise.reject(new Error(`request failed: 409 ${reasons[body.agent_id]}`));
    }
    return Promise.resolve({ agents: [off, on] });
  });
  await ui.load();
  assert.equal(ui.state(AGENT_ID), OFF);
  assert.equal(ui.state(OTHER_ID), "On");
  ui.button("Turn on").click();
  await flush();
  assert.equal(ui.status.textContent, reasons[AGENT_ID]);
  assert.equal(ui.retry.hidden, true);
  assert.equal(ui.state(AGENT_ID), OFF);
  ui.button("Turn off").click();
  await flush();
  assert.equal(ui.status.textContent, reasons[OTHER_ID]);
  assert.equal(ui.retry.hidden, true);
  assert.equal(ui.state(OTHER_ID), "On");
});

function sourceLines(url) {
  return spoken(readFileSync(url, "utf8")).split("\n");
}

test("a create reply whose agent is on is refused by the page", async () => {
  const created = { agent_id: AGENT_ID, display_name: "Helper", active: true };
  const calls = [];
  const ui = mount((path, init = {}) => {
    const call = callOf(path, init);
    calls.push(call);
    if (path.endsWith("/create")) return Promise.resolve(created);
    const createdAlready = calls.some((item) => item.path.endsWith("/create"));
    return Promise.resolve({ agents: createdAlready ? [created] : [] });
  });
  await ui.load();
  ui.name.value = "Helper";
  ui.create.click();
  await flush();
  await flush();
  assert.equal(ui.status.textContent, "The Home did not confirm that change.", CREATE_ON_REFUSED);
  assert.equal(ui.state(AGENT_ID), "", CREATE_ON_REFUSED);
  assert.equal(ui.name.value, "Helper", CREATE_ON_REFUSED);
  assert.equal(ui.retry.hidden, true, CREATE_ON_REFUSED);
  assert.equal(ui.form.hidden, false);
  assert.equal(calls.filter((call) => call.path.endsWith("/create")).length, 1, CREATE_ON_REFUSED);
  assert.equal(calls.filter((call) => call.path.endsWith("/activate")).length, 0, CREATE_ON_REFUSED);
  ui.retry.click();
  await flush();
  assert.equal(calls.filter((call) => call.path.endsWith("/create")).length, 1, CREATE_ON_REFUSED);
});

test("a bad list or turn is refused without retry, and a real 502 still offers it", async () => {
  const listCalls = [];
  const badList = mount((path, init = {}) => {
    listCalls.push(callOf(path, init));
    return Promise.resolve({ agents: { id: AGENT_ID } });
  });
  await badList.load();
  assert.equal(badList.status.textContent, "The Home did not list agents.");
  assert.equal(badList.retry.hidden, true);
  assert.equal(badList.form.hidden, true);
  badList.retry.click();
  await flush();
  assert.equal(listCalls.length, 1);

  const agent = { agent_id: AGENT_ID, display_name: "Helper", active: false };
  const turnCalls = [];
  const turn = mount((path, init = {}) => {
    const call = callOf(path, init);
    turnCalls.push(call);
    if (path.endsWith("/activate")) return Promise.resolve({ ...agent, active: false });
    return Promise.resolve({ agents: [agent] });
  });
  await turn.load();
  turn.button("Turn on").click();
  await flush();
  await flush();
  assert.equal(turn.status.textContent, "The Home did not confirm that change.");
  assert.equal(turn.retry.hidden, true);
  assert.equal(turn.state(AGENT_ID), OFF);
  turn.retry.click();
  await flush();
  assert.equal(turnCalls.filter((call) => call.path.endsWith("/activate")).length, 1);

  const real = mount((path, init = {}) => {
    if ((init.method || "GET") === "GET") return Promise.resolve({ agents: [] });
    return Promise.reject(new Error("request failed: 502 the gateway timed out"));
  });
  await real.load();
  real.name.value = "Helper";
  real.create.click();
  await flush();
  assert.equal(real.status.textContent, "the gateway timed out");
  assert.equal(real.retry.hidden, false);
  assert.equal(real.name.value, "Helper");
});

test("start shows the agent id before the passkey, then posts the launch", async () => {
  const calls = [];
  const step = deferred();
  const ui = mount((path, init = {}) => {
    calls.push(callOf(path, init));
    if ((init.method || "GET") === "GET") {
      return Promise.resolve({
        agents: [{ agent_id: AGENT_ID, display_name: "Helper", active: true }],
      });
    }
    return Promise.resolve({ agent_id: AGENT_ID, session_id: "session-1", status: "starting" });
  }, () => step.promise.then(() => "step-token"));
  await ui.load();
  assert.equal(ui.button("Start") !== null, true);
  ui.button("Start").click();
  await flush();
  assert.equal(ui.agentId(AGENT_ID), AGENT_ID, "the agent id is on the page before the passkey");
  assert.equal(ui.state(AGENT_ID), `Start ${AGENT_ID}`);
  assert.equal(calls.some((call) => call.path.endsWith("/launch")), false);
  step.resolve();
  await flush();
  await flush();
  const launch = calls.filter((call) => call.path.endsWith("/launch"));
  assert.equal(launch.length, 1);
  assert.deepEqual(launch[0].body, { agent_id: AGENT_ID, step_up_token: "step-token" });
  assert.equal(calls[0].method, "GET");
  assert.equal(calls[1].path, "/api/apps/system/agents/launch");
});

test("an agent that runs is shown as Running after Start and after a reload, until it stops", async () => {
  let running = false;
  const ui = mount((path) => {
    if (path.endsWith("/launch")) {
      running = true;
      return Promise.resolve({ agent_id: AGENT_ID, session_id: "session-1", status: "starting" });
    }
    if (path.endsWith("/stop")) {
      running = false;
      return Promise.resolve({ agent_id: AGENT_ID, stopped: [{ session_id: "session-1", status: "stopped" }] });
    }
    const agent = { agent_id: AGENT_ID, display_name: "Helper", active: true };
    return Promise.resolve({ agents: [running ? { ...agent, running } : agent, { ...agent, agent_id: OTHER_ID, active: false }] });
  }, () => Promise.resolve("step-token"));
  await ui.load();
  ui.button("Start").click();
  await flush();
  await flush();
  assert.equal(ui.state(AGENT_ID), "Running");
  assert.equal(ui.button("Start").disabled, true);
  await ui.load();
  assert.equal(ui.state(AGENT_ID), "Running", "opening the page again");
  assert.equal(ui.state(OTHER_ID), OFF);
  ui.button("Stop").click();
  await flush();
  await flush();
  assert.equal(ui.state(AGENT_ID), "On");
  assert.equal(ui.button("Start").disabled, false);
});

test("reopening Manage agents follows a running agent without a plan until it ends", async () => {
  let running = true, lists = 0;
  const ui = mount(async () => {
    lists += 1;
    return { agents: [{ agent_id: AGENT_ID, active: true, running }] };
  });
  await ui.load();
  await ui.later();
  assert.equal(ui.state(AGENT_ID), "Running");
  assert.equal(ui.button("Start").disabled, true);
  running = false;
  await ui.later();
  assert.equal(ui.state(AGENT_ID), "On");
  assert.equal(ui.button("Start").disabled, false);
  await ui.later();
  assert.equal(lists, 3, "the list stops polling after the agent ends");
});

test("a stopped agent screen updates its row before the next list timer", async () => {
  let running = true;
  const ui = mount(async (path) => {
    if (path === SCREEN) return { running, revision: 0, nodes: [] };
    return { agents: [{ agent_id: AGENT_ID, active: true, running }] };
  });
  await ui.load();
  running = false;
  ui.button("What it says").click();
  await flush();
  assert.match(texts(ui.list).at(-1), /is not running/);
  assert.equal(ui.state(AGENT_ID), "On");
  assert.equal(ui.button("Start").disabled, false);
});

test("a late list cannot undo a stop seen on the agent screen", async () => {
  const old = deferred();
  const before = { agents: [{ agent_id: AGENT_ID, active: true, running: true }] };
  let lists = 0;
  const ui = mount(async (path) => {
    if (path === SCREEN) return { running: false, revision: 0, nodes: [] };
    return ++lists === 1 ? before : old.promise;
  });
  await ui.load();
  await ui.later();
  assert.equal(lists, 2);
  ui.button("What it says").click();
  await flush();
  old.resolve(before);
  await flush();
  assert.equal(ui.state(AGENT_ID), "On");
  assert.equal(ui.button("Start").disabled, false);
});

test("agents are turned off on this Home with one button, and can be allowed again", async () => {
  assert.match(agentsPage(), /<button id="agent-off"[^>]*hidden>Turn agents off on this Home</);
  const calls = [];
  let on = true;
  const ui = mount((path, init = {}) => {
    calls.push(callOf(path, init));
    if (path.endsWith("/disable")) {
      on = false;
      return Promise.resolve({ enabled: false });
    }
    return on
      ? Promise.resolve({ agents: [{ agent_id: AGENT_ID, display_name: "Helper", active: true }] })
      : Promise.reject(new Error(`request failed: 409 ${NOT_ON}`));
  });
  assert.equal(ui.off.hidden, true, "nothing is offered before the list says agents are on");
  await ui.load();
  assert.equal(ui.off.hidden, false);
  ui.off.click();
  await flush();
  await flush();
  assert.deepEqual(calls.filter((call) => call.method === "POST"),
    [{ path: "/api/apps/system/agents/disable", method: "POST", body: null }]);
  assert.equal(ui.status.textContent, "Agents are off for this Home");
  assert.deepEqual([ui.off.hidden, ui.allow.hidden, ui.list.children.length], [true, false, 0]);
});

test("a stolen key of an agent is exchanged with the passkey, and the agent stays", async () => {
  const calls = [], passkeys = [];
  let agent = { agent_id: AGENT_ID, display_name: "Helper", active: true, retired_at: null }, no = true;
  const ui = mount((path, init = {}) => {
    const call = callOf(path, init);
    calls.push(call);
    if (!path.endsWith("/exchange-key")) return Promise.resolve({ agents: [agent] });
    agent = { ...agent, key_exchanges: 1 };
    return Promise.resolve(agent);
  }, (operation, body) => {
    passkeys.push([operation, body]);
    return no ? Promise.reject(new Error("Passkey verification was cancelled.")) : Promise.resolve("key-token");
  });
  const posts = () => calls.filter((call) => call.method === "POST");
  await ui.load();
  ui.button("Exchange stolen key").click();
  await flush();
  assert.deepEqual(posts(), [], "nothing changes without the passkey");
  no = false;
  ui.button("Exchange stolen key").click();
  await flush();
  await flush();
  assert.deepEqual(passkeys.at(-1), ["system.agent.exchange_key", { agent_id: AGENT_ID }]);
  assert.deepEqual(posts(), [{ path: "/api/apps/system/agents/exchange-key", method: "POST", body: { agent_id: AGENT_ID, step_up_token: "key-token" } }]);
  assert.equal(ui.agentId(AGENT_ID), AGENT_ID);
});

test("Exchange stolen key keeps focus on the same agent after a poll reorders the rows", async () => {
  const ada = { agent_id: AGENT_ID, active: true };
  const bob = { agent_id: OTHER_ID, active: true, running: true };
  let agents = [ada, bob];
  const page = mount(async () => ({ agents }));
  await page.load();
  page.button("Exchange stolen key").focus();
  agents = [bob, ada];
  await page.later();
  assert.ok(page.doc.activeElement === findButton(page.list.children[1], "Exchange stolen key"));
  page.bound.dispose();
});

test("Remove agent asks first, then retires that agent and shows it no more", async () => {
  const calls = [];
  const agents = [AGENT_ID, OTHER_ID].map((agent_id) => ({ agent_id, display_name: "Helper", active: false, retired_at: null }));
  const ui = mount((path, init = {}) => {
    const call = callOf(path, init);
    calls.push(call);
    if (!path.endsWith("/retire")) return Promise.resolve({ agents });
    const agent = agents.find((item) => item.agent_id === call.body.agent_id);
    agent.retired_at = 1766500000;
    return Promise.resolve(agent);
  });
  const posts = () => calls.filter((call) => call.method === "POST");
  await ui.load();
  ui.button("Remove agent").click();
  assert.equal(ui.state(AGENT_ID), "Remove this agent? You can no longer open its files. This cannot be undone.");
  assert.equal(ui.state(OTHER_ID), OFF);
  ui.button("Cancel").click();
  await flush();
  assert.equal(ui.state(AGENT_ID), OFF);
  assert.deepEqual(posts(), [], "asking changes nothing");
  ui.button("Remove agent").click();
  ui.button("Remove agent").click();
  await flush();
  await flush();
  assert.deepEqual(posts(), [{ path: "/api/apps/system/agents/retire", method: "POST", body: { agent_id: AGENT_ID } }]);
  assert.equal(ui.agentId(AGENT_ID), "", "the list still has its record; the page has no row for it");
  assert.equal(ui.agentId(OTHER_ID), OTHER_ID);
  assert.equal(ui.status.textContent, "");
});

test("a failed first read keeps the page with its reason, and a later read fills it", async () => {
  const refused = "agents are unavailable: agent file mode is wider than 0600";
  for (const [error, says, retry] of [
    [`request failed: 409 ${refused}`, refused, false],
    ["request failed: 502 the gateway timed out", "the gateway timed out", true],
    ["Failed to fetch", "The Home did not answer.", true],
  ]) {
    let fails = true;
    const ui = mount(() => (fails ? Promise.reject(new Error(error)) : Promise.resolve({ agents: [] })));
    await ui.load();
    assert.equal(ui.nav.hidden, false, error);
    assert.equal(ui.status.textContent, says);
    assert.deepEqual([ui.retry.hidden, ui.form.hidden, ui.allow.hidden], [!retry, true, true]);
    fails = false;
    await ui.load();
    assert.deepEqual([ui.nav.hidden, ui.status.textContent, ui.form.hidden], [false, "", false]);
  }
  const guest = mount(() => Promise.reject(new Error("request failed: 403 admin passkey required")));
  await guest.load();
  assert.equal(guest.nav.hidden, true, "a person who may not manage agents sees no page for them");
});

test("stop posts the agent id and does not ask for the passkey", async () => {
  const calls = [];
  let steps = 0;
  const ui = mount((path, init = {}) => {
    calls.push(callOf(path, init));
    if ((init.method || "GET") === "GET") {
      return Promise.resolve({
        agents: [{ agent_id: AGENT_ID, display_name: "Helper", active: true }],
      });
    }
    return Promise.resolve({
      agent_id: AGENT_ID,
      stopped: [{ session_id: "session-1", status: "stopped" }],
    });
  }, () => {
    steps += 1;
    return Promise.resolve("step-token");
  });
  await ui.load();
  assert.equal(ui.button("Stop") !== null, true);
  ui.button("Stop").click();
  await flush();
  await flush();
  const stopped = calls.filter((call) => call.path.endsWith("/stop"));
  assert.equal(stopped.length, 1);
  assert.deepEqual(stopped[0].body, { agent_id: AGENT_ID });
  assert.equal(steps, 0);
});

test("a stop shows each unknown step by request id and outcome", async () => {
  const ui = mount((path, init = {}) => {
    if ((init.method || "GET") === "GET") {
      return Promise.resolve({
        agents: [{ agent_id: AGENT_ID, display_name: "Helper", active: true }],
      });
    }
    return Promise.resolve({
      agent_id: AGENT_ID,
      stopped: [{ session_id: "session-1", status: "stopped" }],
      unknown: [
        { session_id: "session-1", request_id: "step-9", outcome: "unknown" },
        { session_id: "session-1", request_id: "step-10", outcome: "unknown" },
      ],
    });
  });
  await ui.load();
  ui.button("Stop").click();
  await flush();
  await flush();
  assert.equal(ui.state(AGENT_ID), "Unknown step: step-9 unknown, step-10 unknown");
});

test("a stop keeps the unknown names when the reload fails or comes back empty", async () => {
  let failedGets = 0;
  const failed = mount((path, init = {}) => {
    if ((init.method || "GET") === "GET") {
      failedGets += 1;
      if (failedGets > 1) return Promise.reject(new Error("request failed: 500 the list failed"));
      return Promise.resolve({
        agents: [{ agent_id: AGENT_ID, display_name: "Helper", active: true }],
      });
    }
    return Promise.resolve({
      agent_id: AGENT_ID,
      stopped: [{ session_id: "session-1", status: "stopped" }],
      unknown: [{ session_id: "session-1", request_id: "step-9", outcome: "unknown" }],
    });
  });
  await failed.load();
  failed.button("Stop").click();
  await flush();
  await flush();
  assert.equal(failed.state(AGENT_ID), "Unknown step: step-9 unknown");

  let emptyGets = 0;
  const empty = mount((path, init = {}) => {
    if ((init.method || "GET") === "GET") {
      emptyGets += 1;
      return Promise.resolve({
        agents: emptyGets > 1 ? [] : [{ agent_id: AGENT_ID, display_name: "Helper", active: true }],
      });
    }
    return Promise.resolve({
      agent_id: AGENT_ID,
      stopped: [{ session_id: "session-1", status: "stopped" }],
      unknown: [{ session_id: "session-1", request_id: "step-9", outcome: "unknown" }],
    });
  });
  await empty.load();
  empty.button("Stop").click();
  await flush();
  await flush();
  assert.equal(empty.state(AGENT_ID), "Unknown step: step-9 unknown");
});

test("a stop that is still stopping keeps that mark when the reload throws", async () => {
  let gets = 0;
  const ui = mount((path, init = {}) => {
    if ((init.method || "GET") === "GET") {
      gets += 1;
      if (gets > 1) return Promise.reject(new Error("request failed: 500 the list failed"));
      return Promise.resolve({
        agents: [{ agent_id: AGENT_ID, display_name: "Helper", active: true }],
      });
    }
    return Promise.resolve({
      agent_id: AGENT_ID,
      stopped: [],
      stopping: [{ session_id: "session-1", status: "stopping" }],
      unknown: [{ session_id: "session-1", request_id: "step-9", outcome: "unknown" }],
    });
  });
  await ui.load();
  ui.button("Stop").click();
  await flush();
  await flush();
  assert.equal(ui.state(AGENT_ID), "Stopping. Unknown step: step-9 unknown");
  assert.equal(ui.button("Start").disabled, true);
});

test("a stop that is still stopping names the unknown step as well", async () => {
  const ui = mount((path, init = {}) => {
    if ((init.method || "GET") === "GET") {
      return Promise.resolve({
        agents: [{ agent_id: AGENT_ID, display_name: "Helper", active: true }],
      });
    }
    return Promise.resolve({
      agent_id: AGENT_ID,
      stopped: [],
      stopping: [{ session_id: "session-1", status: "stopping" }],
      unknown: [{ session_id: "session-1", request_id: "step-9", outcome: "unknown" }],
    });
  });
  await ui.load();
  ui.button("Stop").click();
  await flush();
  await flush();
  assert.equal(ui.state(AGENT_ID), "Stopping. Unknown step: step-9 unknown");
});

test("a stop that is still stopping stays Stopping and Start is disabled", async () => {
  const calls = [];
  const ui = mount((path, init = {}) => {
    calls.push(callOf(path, init));
    if ((init.method || "GET") === "GET") {
      return Promise.resolve({
        agents: [{ agent_id: AGENT_ID, display_name: "Helper", active: true }],
      });
    }
    return Promise.resolve({
      agent_id: AGENT_ID,
      stopped: [],
      stopping: [{ session_id: "session-1", status: "stopping" }],
    });
  }, () => Promise.resolve("step-token"));
  await ui.load();
  ui.button("Stop").click();
  await flush();
  await flush();
  assert.equal(ui.state(AGENT_ID), "Stopping");
  assert.equal(ui.button("Start").disabled, true);
  ui.button("Start").click();
  await flush();
  assert.equal(calls.some((call) => call.path.endsWith("/launch")), false);
});

test("a pending stop refreshes until the session ends and then leaves Start ready", async () => {
  let live = true, landing = true, reads = 0;
  const ui = mount(async (path) => {
    if (path.endsWith("/stop")) return {
      agent_id: AGENT_ID, stopped: [], stopping: [{ session_id: "session-1", status: "stopping" }],
    };
    reads += 1;
    const state = live ? { running: true } : landing ? { stopping: true } : {};
    return { agents: [{ agent_id: AGENT_ID, active: true, ...state }] };
  });
  await ui.load();
  ui.button("Stop").click();
  await flush();
  await ui.later();
  assert.equal(ui.state(AGENT_ID), "Stopping");
  assert.equal(ui.button("Start").disabled, true);
  live = false;
  await ui.later();
  assert.equal(ui.state(AGENT_ID), "Stopping");
  assert.equal(ui.button("Start").disabled, true);
  landing = false;
  await ui.later();
  assert.equal(ui.state(AGENT_ID), "On");
  assert.equal(ui.button("Start").disabled, false);
  const finished = reads;
  await ui.later();
  assert.equal(reads, finished);
});

test("a finished session can still have a step that Home is stopping", async () => {
  let stopping = false;
  const ui = mount(async (path) => {
    if (path.endsWith("/stop")) {
      stopping = true;
      return { agent_id: AGENT_ID, stopped: [], stopping: [] };
    }
    return { agents: [{ agent_id: AGENT_ID, active: true, stopping }] };
  });
  await ui.load();
  ui.button("Stop").click();
  await flush();
  assert.equal(ui.state(AGENT_ID), "Stopping");
  assert.equal(ui.button("Start").disabled, true);
  stopping = false;
  await ui.later();
  assert.equal(ui.button("Start").disabled, false);
});

test("Stop accepts an already ended session only with Home's confirmation", async () => {
  let reply = { agent_id: AGENT_ID, stopped: [] };
  const ui = mount(async (path) => path.endsWith("/stop") ? reply : { agents: [{ agent_id: AGENT_ID, active: true }] });
  await ui.load();
  ui.button("Stop").click();
  await flush();
  assert.equal(ui.status.textContent, "");
  assert.equal(ui.button("Start").disabled, false);
  for (reply of [{ agent_id: AGENT_ID }, { agent_id: OTHER_ID, stopped: [] }]) {
    ui.button("Stop").click();
    await flush();
    assert.match(ui.status.textContent, /did not confirm/);
  }
});

function refusal(code, sentence) {
  return Promise.reject(new Error(`request failed: 409 ${JSON.stringify({ code, reason: sentence })}`));
}

test("Stopping clears from the already-stopped refusal code, not its sentence", async () => {
  let stops = 0;
  const ui = mount((path, init = {}) => {
    if ((init.method || "GET") === "GET") {
      return Promise.resolve({
        agents: [{ agent_id: AGENT_ID, display_name: "Helper", active: true }],
      });
    }
    stops += 1;
    if (stops === 1) {
      return Promise.resolve({
        agent_id: AGENT_ID,
        stopped: [],
        stopping: [{ session_id: "session-1", status: "stopping" }],
      });
    }
    return refusal("agent_already_stopped", "the agent is idle");
  }, () => Promise.resolve("step-token"));
  await ui.load();
  ui.button("Stop").click();
  await flush();
  await flush();
  assert.equal(ui.state(AGENT_ID), "Stopping");
  assert.equal(ui.button("Start").disabled, true);
  ui.button("Stop").click();
  await flush();
  await flush();
  assert.equal(ui.state(AGENT_ID), "On");
  assert.equal(ui.button("Start").disabled, false);
  assert.equal(ui.status.textContent, "the agent is idle");
});

test("Stopping clears from the no-session refusal code", async () => {
  let stops = 0;
  const ui = mount((path, init = {}) => {
    if ((init.method || "GET") === "GET") {
      return Promise.resolve({
        agents: [{ agent_id: AGENT_ID, display_name: "Helper", active: true }],
      });
    }
    stops += 1;
    if (stops === 1) {
      return Promise.resolve({
        agent_id: AGENT_ID,
        stopped: [],
        stopping: [{ session_id: "session-1", status: "stopping" }],
      });
    }
    return refusal("agent_no_session", "this agent has no running session");
  }, () => Promise.resolve("step-token"));
  await ui.load();
  ui.button("Stop").click();
  await flush();
  await flush();
  assert.equal(ui.state(AGENT_ID), "Stopping");
  ui.button("Stop").click();
  await flush();
  await flush();
  assert.equal(ui.state(AGENT_ID), "On");
  assert.equal(ui.button("Start").disabled, false);
  assert.equal(ui.status.textContent, "this agent has no running session");
});

test("Stopping stays when Stop's sentence has no refusal code", async () => {
  let stops = 0;
  const ui = mount((path, init = {}) => {
    if ((init.method || "GET") === "GET") {
      return Promise.resolve({
        agents: [{ agent_id: AGENT_ID, display_name: "Helper", active: true }],
      });
    }
    stops += 1;
    if (stops === 1) {
      return Promise.resolve({
        agent_id: AGENT_ID,
        stopped: [],
        stopping: [{ session_id: "session-1", status: "stopping" }],
      });
    }
    return Promise.reject(new Error("request failed: 409 this agent is already stopped"));
  }, () => Promise.resolve("step-token"));
  await ui.load();
  ui.button("Stop").click();
  await flush();
  await flush();
  assert.equal(ui.state(AGENT_ID), "Stopping");
  ui.button("Stop").click();
  await flush();
  await flush();
  assert.equal(ui.state(AGENT_ID), "Stopping");
  assert.equal(ui.button("Start").disabled, true);
});

test("a refused Start with the already-running code stays Running and does not offer Retry", async () => {
  let launches = 0;
  const ui = mount((path, init = {}) => {
    if ((init.method || "GET") === "GET") {
      return Promise.resolve({
        agents: [{ agent_id: AGENT_ID, display_name: "Helper", active: true }],
      });
    }
    launches += 1;
    return refusal("agent_already_running", "this agent is already running");
  }, () => Promise.resolve("step-token"));
  await ui.load();
  ui.button("Start").click();
  await flush();
  await flush();
  await flush();
  assert.equal(ui.state(AGENT_ID), "Running");
  assert.equal(ui.button("Start").disabled, true);
  assert.equal(ui.status.textContent, "this agent is already running");
  assert.equal(ui.retry.hidden, true);
  ui.button("Start").click();
  await flush();
  assert.equal(launches, 1);
  await ui.load();
  assert.equal(ui.state(AGENT_ID), "On");
  assert.equal(ui.button("Start").disabled, false);
});

test("a refresh drops a running id when the row is not active", async () => {
  let active = true;
  const ui = mount((path, init = {}) => {
    if ((init.method || "GET") === "GET") {
      return Promise.resolve({
        agents: [{ agent_id: AGENT_ID, display_name: "Helper", active }],
      });
    }
    return refusal("agent_already_running", "this agent is already running");
  }, () => Promise.resolve("step-token"));
  await ui.load();
  ui.button("Start").click();
  await flush();
  await flush();
  await flush();
  assert.equal(ui.state(AGENT_ID), "Running");
  active = false;
  await ui.load();
  assert.equal(ui.state(AGENT_ID), OFF);
  assert.equal(ui.button("Start"), null);
});

test("a live step labels the agent Running and a landing step labels it Stopping", async () => {
  let landing = false;
  const ui = mount((path, init = {}) => {
    if ((init.method || "GET") === "GET") {
      return Promise.resolve({
        agents: [{ agent_id: AGENT_ID, display_name: "Helper", active: true }],
      });
    }
    return landing
      ? refusal("agent_stopping", "this agent is stopping")
      : refusal("agent_already_running", "this agent is already running");
  }, () => Promise.resolve("step-token"));
  await ui.load();
  ui.button("Start").click();
  await flush();
  await flush();
  await flush();
  assert.equal(ui.state(AGENT_ID), "Running");
  assert.equal(ui.status.textContent, "this agent is already running");
  assert.equal(ui.button("Start").disabled, true);
  landing = true;
  await ui.load();
  ui.button("Start").click();
  await flush();
  await flush();
  await flush();
  assert.equal(ui.state(AGENT_ID), "Stopping");
  assert.equal(ui.status.textContent, "this agent is stopping");
  assert.equal(ui.button("Start").disabled, true);
});

test("a refused Start with the stopping code stays Stopping", async () => {
  const ui = mount((path, init = {}) => {
    if ((init.method || "GET") === "GET") {
      return Promise.resolve({
        agents: [{ agent_id: AGENT_ID, display_name: "Helper", active: true }],
      });
    }
    return refusal("agent_stopping", "this agent is stopping");
  }, () => Promise.resolve("step-token"));
  await ui.load();
  ui.button("Start").click();
  await flush();
  await flush();
  await flush();
  assert.equal(ui.state(AGENT_ID), "Stopping");
  assert.equal(ui.button("Start").disabled, true);
  assert.equal(ui.status.textContent, "this agent is stopping");
});

test("reopening the page keeps Stopping until Home confirms the end", async () => {
  let stopping = true;
  const ui = mount(async () => ({ agents: [{ agent_id: AGENT_ID, active: true, stopping }] }));
  await ui.load();
  assert.equal(ui.state(AGENT_ID), "Stopping");
  assert.equal(ui.button("Start").disabled, true);
  stopping = false;
  await ui.later();
  assert.equal(ui.state(AGENT_ID), "On");
  assert.equal(ui.button("Start").disabled, false);
});

test("a reload clears Stopping because the list has no session", async () => {
  const ui = mount((path, init = {}) => {
    if ((init.method || "GET") === "GET") {
      return Promise.resolve({
        agents: [{ agent_id: AGENT_ID, display_name: "Helper", active: true }],
      });
    }
    return Promise.resolve({
      agent_id: AGENT_ID,
      stopped: [],
      stopping: [{ session_id: "session-1", status: "stopping" }],
    });
  }, () => Promise.resolve("step-token"));
  await ui.load();
  ui.button("Stop").click();
  await flush();
  await flush();
  assert.equal(ui.state(AGENT_ID), "Stopping");
  assert.equal(ui.button("Start").disabled, true);
  await ui.load();
  assert.equal(ui.state(AGENT_ID), "On");
  assert.equal(ui.button("Start").disabled, false);
});

test("an agent that is off has Stop and no Start", async () => {
  const calls = [];
  const ui = mount((path, init = {}) => {
    calls.push(callOf(path, init));
    if ((init.method || "GET") === "GET") {
      return Promise.resolve({
        agents: [{ agent_id: AGENT_ID, display_name: "Helper", active: false }],
      });
    }
    return Promise.resolve({
      agent_id: AGENT_ID,
      stopped: [{ session_id: "session-1", status: "stopped" }],
    });
  });
  await ui.load();
  assert.equal(ui.agentId(AGENT_ID), AGENT_ID);
  assert.equal(ui.button("Start"), null);
  assert.equal(ui.button("Turn on") !== null, true);
  assert.equal(ui.button("Stop") !== null, true);
  ui.button("Stop").click();
  await flush();
  await flush();
  const stopped = calls.filter((call) => call.path.endsWith("/stop"));
  assert.equal(stopped.length, 1);
  assert.deepEqual(stopped[0].body, { agent_id: AGENT_ID });
});

test("an empty list says agents stay on the Home where they were created", async () => {
  const ui = mount(() => Promise.resolve({ agents: [] }));
  await ui.load();
  assert.equal(ui.list.children.length, 1);
  assert.equal(
    ui.list.children[0].textContent,
    "You have no agents on this Home. Agents created on another Home stay there.",
  );
});

test("a build without agents does not show that sentence", async () => {
  const ui = mount(() => Promise.reject(new Error(`request failed: 409 ${NOT_BUILT}`)));
  await ui.load();
  assert.equal(ui.status.textContent, "Agents are not built into this Runtime");
  assert.equal(ui.list.children.length, 0);
  const shown = JSON.stringify(ui.list.children) + ui.status.textContent;
  assert.equal(shown.includes("another Home"), false);
});

test("the page's refusal sentences are the server's", () => {
  const rust = sourceLines(new URL("../elastos/crates/elastos-server/src/agents.rs", import.meta.url));
  const page = sourceLines(new URL("../capsules/home/browser/settings/agents-section.js", import.meta.url));
  const count = (lines, line) => lines.filter((item) => item === line).length;
  assert.equal(count(rust, `pub(crate) const FEATURE_OFF: &str = "${NOT_BUILT}";`), 1);
  assert.equal(count(rust, `pub(crate) const NOT_ENABLED: &str = "${NOT_ON}";`), 1);
  assert.equal(count(page, `const NOT_BUILT = "${NOT_BUILT}";`), 1);
  assert.equal(count(page, `const NOT_ON = "${NOT_ON}";`), 1);
  const files = spoken(readFileSync(new URL("../elastos/crates/elastos-server/src/api/gateway_agents.rs", import.meta.url), "utf8"));
  for (const said of [NOT_TEXT, NOT_OPENED]) assert.ok(files.includes(`"${said}".into()`), said);
  assert.ok(files.includes(`reason: "${NOT_THERE}"`), NOT_THERE);
});

test("the owner opens a file that the agent wrote, and closes the files again", async () => {
  const asked = [];
  const page = mount(async (path, init) => {
    if (path !== "/api/apps/system/agents/document") {
      return { agents: [{ agent_id: AGENT_ID, display_name: "Helper", active: true }, { agent_id: OTHER_ID, active: false }] };
    }
    const body = JSON.parse(init.body);
    asked.push(body);
    return body.path === "Documents/" ? { names: ["a.md", "b.md"] } : { path: body.path, content: "<b>Bread</b>\nand milk" };
  });
  const shown = () => query(page.list, `[data-agent-files="${AGENT_ID}"]`);
  await page.load();
  assert.equal(shown(), null);
  page.button("Files").click();
  await flush();
  assert.deepEqual(shown().children.map((node) => node.textContent), ["a.md", "b.md"]);
  assert.equal(query(page.list, `[data-agent-files="${OTHER_ID}"]`), null, "another agent's row shows these files");
  page.button("b.md").click();
  await flush();
  const text = shown().children.at(-1);
  assert.deepEqual([text.tag, text.textContent], ["pre", "<b>Bread</b>\nand milk"], "the text is shown as it is");
  assert.deepEqual(asked, ["Documents/", "Documents/b.md"].map((path) => ({ agent_id: AGENT_ID, path })));
  page.button("Close files").click();
  assert.equal(shown(), null);
});

test("an agent without files says so, and a refused file shows the server's reason", async () => {
  let names = [];
  const page = mount(async (path, init) => {
    if (path !== "/api/apps/system/agents/document") return { agents: [{ agent_id: AGENT_ID, active: true }] };
    if (JSON.parse(init.body).path === "Documents/") return { names };
    throw new Error(`request failed: 409 ${NOT_TEXT}`);
  });
  await page.load();
  page.button("Files").click();
  await flush();
  assert.equal(query(page.list, `[data-agent-files="${AGENT_ID}"]`).children[0].textContent, "This agent has written no files.");
  page.button("Close files").click();
  names = ["picture.png"];
  page.button("Files").click();
  await flush();
  page.button("picture.png").click();
  await flush();
  assert.equal(page.status.textContent, NOT_TEXT);
  assert.equal(page.retry.hidden, true);
});

const SCREEN = "/api/apps/system/agents/screen";
const paragraph = (text) => ({ kind: "paragraph", spans: [{ style: "plain", text }] });
const again = { kind: "button", action: "again", spans: [{ style: "plain", text: "Read my task" }], disabled: false };

function texts(node) {
  return [node.textContent, ...(node.children || []).flatMap(texts)].filter(Boolean);
}

test("the owner reads what a running agent says and presses its button", async () => {
  const calls = [];
  let answer = { running: true, revision: 4, nodes: [
    { kind: "status_badge", label: "No task", state: "nothing to do" },
    paragraph("I have no task yet. <b>Write</b> one."), { kind: "rule" }, again] };
  const page = mount(async (path, init) => {
    if (path !== SCREEN) return { agents: [{ agent_id: AGENT_ID, display_name: "Ada", active: true }] };
    calls.push(callOf(path, init));
    return answer;
  });
  await page.load();
  const box = () => texts(page.list).slice(texts(page.list).indexOf("Remove agent") + 1);
  assert.equal(calls.length, 0, "nothing is asked before somebody looks");
  page.button("What it says").click();
  await flush();
  assert.deepEqual(calls, [{ path: SCREEN, method: "POST", body: { agent_id: AGENT_ID } }]);
  // The agent's words stay words: no mark-up comes out of them.
  assert.deepEqual(box(), ["No task: nothing to do", "I have no task yet. <b>Write</b> one.", "Read my task"]);

  answer = { running: true, revision: 5, nodes: [paragraph("Done.")] };
  page.button("Read my task").click();
  await flush();
  assert.deepEqual(calls[1].body, { agent_id: AGENT_ID, press: { revision: 4, action: "again" } });
  assert.deepEqual(box(), ["Done."]);
  page.button("Close").click();
  assert.equal(page.button("Close"), null);
  assert.ok(page.button("What it says"));
});

test("an agent that is not running, says nothing or cannot be read is told in words", async () => {
  for (const [answer, says] of [
    [{ running: false, revision: 0, nodes: [] }, /is not running/],
    [{ running: true, revision: 0, nodes: [] }, /has not said anything yet/],
    [{ running: true, revision: 1, nodes: [{ kind: "media-surface" }] }, /has not said anything yet/],
    [{}, /did not answer/],
    [new TypeError("Failed to fetch"), /^The Home did not answer\.$/],
    [new Error("request failed: 409 this agent is not running"), /^this agent is not running$/],
  ]) {
    const page = mount(async (path) => {
      if (path !== SCREEN) return { agents: [{ agent_id: AGENT_ID, display_name: "Ada", active: true }] };
      if (answer instanceof Error) throw answer;
      return answer;
    });
    await page.load();
    page.button("What it says").click();
    await flush();
    assert.match(texts(page.list).at(-1), says);
  }
});

test("a late answer about one agent is not shown for another", async () => {
  const first = deferred();
  const page = mount((path, init) => {
    if (path !== SCREEN) return Promise.resolve({ agents: [
      { agent_id: AGENT_ID, display_name: "Ada", active: true }, { agent_id: OTHER_ID, display_name: "Bob", active: true }] });
    return callOf(path, init).body.agent_id === AGENT_ID ? first.promise
      : Promise.resolve({ running: true, revision: 1, nodes: [paragraph("Bob writes.")] });
  });
  await page.load();
  page.button("What it says").click();
  const rows = page.list.children;
  findButton(rows[rows.length - 1], "What it says").click();
  await flush();
  first.resolve({ running: true, revision: 1, nodes: [paragraph("Ada writes.")] });
  await flush();
  assert.ok(texts(page.list).includes("Bob writes."));
  assert.ok(!texts(page.list).includes("Ada writes."));
});

const DOCUMENT = "/api/apps/system/agents/document";
const MISSING = new Error("request failed: 409 agent document read refused (missing, invalid or too large)");
// As gateway_agents.rs says it.
const NO_TASK_YET = new Error('request failed: 409 {"code":"agent_document_missing","reason":"This file is not there."}');

// A Home whose agents have these files, by the id of the agent. A text that is
// an error is refused, and one that is a promise is waited for.
function withFiles(folders, screen = () => ({ running: false, revision: 0, nodes: [] }), atMost = Infinity) {
  const calls = [];
  const agents = Object.keys(folders).map((id, at) => ({ agent_id: id, display_name: ["Ada", "Bob"][at], active: true }));
  const page = mount(async (path, init) => {
    if (path === SCREEN) return screen();
    if (path !== DOCUMENT) return { agents };
    const { agent_id: id, path: file, content } = callOf(path, init).body;
    calls.push([id, file, content].filter((part) => part !== undefined));
    if (folders[id] instanceof Error) throw folders[id];
    if (file === "Documents") return { path: file, files: Object.keys(folders[id]).sort().slice(0, atMost) };
    const name = file.replace("Documents/", "");
    if (content !== undefined) folders[id][name] = content;
    const held = await folders[id][name];
    if (held === undefined) throw NO_TASK_YET;
    if (held instanceof Error) throw held;
    return { path: file, content: held };
  });
  const find = (tag, node = page.files) => (node.tag === tag ? node : (node.children || []).map((child) => find(tag, child)).find(Boolean));
  return {
    page, calls, agents, task: () => find("textarea"),
    press: (label) => (findButton(page.files, label) || findButton(page.list, label)).click(),
    says: () => texts(page.files),
    type(text) {
      find("textarea").value = text;
      for (const fn of find("textarea").handlers.input) fn();
    },
  };
}

// What is there can be read, and the answer to the next save waits.
function savesWait(files, answer) {
  const now = files["task.txt"];
  let saved = false;
  Object.defineProperty(files, "task.txt", { get: () => (saved ? answer : now), set() { saved = true; } });
}

test("System opens Task and documents for the selected agent and Start keeps the controls", async () => {
  const { homesOwnPageQuery } = await import("../capsules/home/browser/home-own-page.js");
  const home = withFiles({ [AGENT_ID]: {}, [OTHER_ID]: { "task.txt": "Pack", "answer.md": "Shoes" } });
  await home.page.load(homesOwnPageQuery("agents", AGENT_ID, "system").focus);
  assert.equal(home.page.doc.activeElement, home.page.button("Start"));
  assert.equal(home.page.files.hidden, true);
  await home.page.load(homesOwnPageQuery("agents", OTHER_ID, "system", true).focus);
  assert.equal(home.task()?.value, "Pack");
  assert.equal(home.page.doc.activeElement, home.task());
  home.press("Open answer.md");
  await flush();
  assert.ok(home.says().includes("Shoes"));
});

test("Assistant opens the selected agent's task and saves only to that agent", async () => {
  const { homesOwnPageQuery } = await import("../capsules/home/browser/home-own-page.js");
  const home = withFiles({ [AGENT_ID]: {}, [OTHER_ID]: { "task.txt": "Earlier task" } });
  const query = homesOwnPageQuery("agents", OTHER_ID, "assistant");
  await home.page.load(query.focus);
  await flush();
  assert.equal(home.task()?.value, "Earlier task");
  home.type("Summarize the reports");
  home.press("Save task");
  await flush();
  assert.deepEqual(home.calls, [
    [OTHER_ID, "Documents"], [OTHER_ID, "Documents/task.txt"],
    [OTHER_ID, "Documents/task.txt", "Summarize the reports"],
  ]);
});

test("Assistant opens the task after the Agents list replaces its focused button", async () => {
  const home = withFiles({ [AGENT_ID]: {}, [OTHER_ID]: { "task.txt": "Earlier task" } });
  await home.page.load(AGENT_ID);
  assert.equal(home.page.doc.activeElement, home.page.button("Start"));
  await home.page.load(`task:${OTHER_ID}`);
  assert.equal(home.task()?.value, "Earlier task");
  assert.equal(home.page.doc.activeElement, home.task());
});

test("Assistant moves focus from one agent's task to the next", async () => {
  const home = withFiles({ [AGENT_ID]: {}, [OTHER_ID]: { "task.txt": "Earlier task" } });
  await home.page.load(`task:${AGENT_ID}`);
  assert.equal(home.page.doc.activeElement, home.task());
  await home.page.load(`task:${OTHER_ID}`);
  assert.equal(home.task().value, "Earlier task");
  assert.equal(home.page.doc.activeElement, home.task());
});

test("Assistant opens the task but leaves focus where the owner moved it during load", async () => {
  const home = withFiles({ [AGENT_ID]: { "task.txt": "Earlier task" } });
  await home.page.load();
  const loading = home.page.load(`task:${AGENT_ID}`);
  home.page.name.focus();
  await loading;
  assert.equal(home.task()?.value, "Earlier task");
  assert.equal(home.page.doc.activeElement, home.page.name);
});

for (const otherOpen of [false, true]) {
  test(`Read my task explains a closed draft with ${otherOpen ? "another editor" : "no editor"} open`, async () => {
    const seen = [];
    const ada = { "task.txt": "Old task" };
    const home = withFiles({ [AGENT_ID]: ada, [OTHER_ID]: {} }, () => {
      seen.push(ada["task.txt"]);
      return { running: true, revision: 1, nodes: [again] };
    });
    await home.page.load(`task:${AGENT_ID}`);
    home.type("New task");
    home.press("Close task and documents");
    if (otherOpen) {
      await home.page.load(`task:${OTHER_ID}`);
      home.type("Other task");
    }
    home.press("What it says");
    await flush();
    home.press("Read my task");
    await flush();
    assert.deepEqual(seen, ["Old task"]);
    assert.deepEqual(home.calls.filter((call) => call.length === 3), []);
    if (otherOpen) assert.equal(home.task().value, "Other task");
    const notice = "Open Task and documents and save this task first.";
    assert.ok(texts(home.page.list).includes(notice));
    await home.page.later();
    assert.ok(texts(home.page.list).includes(notice));
    home.press("Task and documents");
    await flush();
    assert.equal(home.task().value, "New task");
    assert.ok(!texts(home.page.list).includes(notice));
    home.press("Read my task");
    await flush();
    assert.equal(seen.at(-1), "New task");
  });
}

test("Read my task waits for the edited task and skips the press if saving fails", async () => {
  const ada = { "task.txt": "Old" };
  const seen = [];
  const home = withFiles({ [AGENT_ID]: ada }, () => {
    seen.push(ada["task.txt"]);
    return { running: true, revision: 1, nodes: [again] };
  });
  await home.page.load();
  home.press("Task and documents");
  home.press("What it says");
  await flush();
  home.type("New");
  home.press("Read my task");
  await flush();
  assert.deepEqual(seen, ["Old", "New"]);
  home.type("  ");
  home.press("Read my task");
  await flush();
  assert.deepEqual(seen, ["Old", "New"]);
  assert.equal(home.task().value, "  ");
  assert.ok(home.says().includes("Write what this agent should do."));
  assert.ok(!texts(home.page.list).includes("Open Task and documents and save this task first."));
  const save = deferred();
  savesWait(ada, save.promise);
  home.type("Another task");
  home.press("Read my task");
  await flush();
  assert.equal(seen.length, 2, "the save has not been confirmed");
  save.reject(new Error("request failed: 409 task too large"));
  await flush();
  assert.equal(seen.length, 2);
  assert.equal(home.task().value, "Another task");
  assert.ok(home.says().includes("Not saved: task too large"));
  assert.ok(!texts(home.page.list).includes("Open Task and documents and save this task first."));
});

for (const change of ["closing", "switching"]) {
  test(`a confirmed task save counts after ${change} editors`, async () => {
    const save = deferred(), ada = {};
    const home = withFiles({ [AGENT_ID]: ada, [OTHER_ID]: { "task.txt": "Other" } });
    await home.page.load("task:" + AGENT_ID);
    home.type("New");
    savesWait(ada, save.promise);
    home.press("Save task");
    assert.deepEqual(home.calls.at(-1), [AGENT_ID, "Documents/task.txt", "New"]);
    home.press(change === "closing" ? "Close task and documents" : "Task and documents");
    await flush();
    const editor = home.task();
    assert.equal(editor?.value, change === "closing" ? undefined : "Other");
    save.resolve("New");
    await flush();
    assert.equal(home.task(), editor);
    assert.equal(editor?.value, change === "closing" ? undefined : "Other");
    // Nothing is left to save: the row does not send its owner to the box again.
    assert.ok(!texts(home.page.list).includes("Open Task and documents and save this task first."));
    home.page.bound.dispose();
  });

  test(`Read my task explains a failed save after ${change} editors`, async () => {
    const save = deferred(), ada = {};
    let screens = 0;
    const home = withFiles({ [AGENT_ID]: ada, [OTHER_ID]: { "task.txt": "Other" } }, () => {
      screens += 1;
      return { running: true, revision: 1, nodes: [again] };
    });
    await home.page.load("task:" + AGENT_ID);
    home.press("What it says");
    await flush();
    home.type("New");
    savesWait(ada, save.promise);
    home.press("Read my task");
    await flush();
    await flush();
    assert.deepEqual(home.calls.at(-1), [AGENT_ID, "Documents/task.txt", "New"]);
    home.press(change === "closing" ? "Close task and documents" : "Task and documents");
    await flush();
    assert.equal(home.task()?.value, change === "closing" ? undefined : "Other");
    save.reject(new Error("request failed: 409 task too large"));
    await flush();
    assert.equal(screens, 1);
    assert.ok(texts(home.page.list).includes("Open Task and documents and save this task first."));
  });
}

test("the owner writes the task on the Agents page and Home stores it", async () => {
  const ada = {};
  const home = withFiles({ [AGENT_ID]: ada });
  await home.page.load();
  assert.equal(home.page.files.hidden, true);
  home.press("Task and documents");
  assert.equal(home.page.files.hidden, false);
  assert.equal(home.task().disabled, true, "nobody types over a task that is still on its way");
  await flush();
  assert.ok(home.says().includes("Task for Ada"));
  assert.ok(home.says().includes("This agent has written no document yet."));
  assert.equal(home.task().disabled, false);
  home.type("Write a packing list into packing.md");
  assert.ok(home.says().includes("Not saved yet."));
  assert.deepEqual(ada, {}, "typing stores nothing");
  home.press("Save task");
  await flush();
  assert.equal(ada["task.txt"], "Write a packing list into packing.md");
  assert.deepEqual(home.calls, [[AGENT_ID, "Documents"], [AGENT_ID, "Documents/task.txt", "Write a packing list into packing.md"]]);
  assert.ok(home.says().some((text) => text.startsWith("Saved.")), home.says().join(" | "));

  // The stored task is there the next time.
  home.press("Close task and documents");
  assert.equal(home.page.files.hidden, true);
  assert.deepEqual(home.says(), []);
  home.press("Task and documents");
  await flush();
  assert.equal(home.task().value, "Write a packing list into packing.md");
  assert.equal(home.says().includes("Not saved yet."), false);
});

test("a document is in the list when the agent says that it is written, and opens", async () => {
  const ada = { "task.txt": "Pack" };
  let shown = { running: true, revision: 1, nodes: [paragraph("Waiting."), again] };
  const home = withFiles({ [AGENT_ID]: ada }, () => shown);
  await home.page.load();
  home.press("Task and documents");
  home.press("What it says");
  await flush();
  assert.ok(home.says().includes("This agent has written no document yet."), "the task is no document of the agent");
  home.type("Pack for two");
  const field = home.task();

  ada["packing.md"] = "<b>Shoes</b>";
  shown = { running: true, revision: 2, nodes: [paragraph("packing.md is written."), again] };
  home.press("Read my task");
  await flush();
  assert.ok(texts(home.page.list).includes("packing.md is written."));
  home.press("Open packing.md");
  await flush();
  assert.deepEqual(home.says().slice(-2), ["packing.md", "<b>Shoes</b>"], "the text stays text");
  // What the owner types stays where it is while the page around it changes.
  assert.equal(home.task(), field);
  assert.equal(field.value, "Pack for two");
});

test("a box that stays open shows the document that Home wrote after the yes", async () => {
  const none = "This agent has written no document yet.";
  const folders = { [AGENT_ID]: {}, [OTHER_ID]: {} };
  const home = withFiles(folders);
  await home.page.load();
  home.press("Task and documents");
  await flush();
  home.type("Pack");
  home.press("Save task");
  await flush();
  const field = home.task();
  await home.page.later();
  assert.ok(home.says().includes(none));

  // The yes is given in Inbox. Nobody touches the box, and "What it says" is closed.
  folders[AGENT_ID]["answer.md"] = "Shoes";
  await home.page.later();
  assert.equal(home.says().includes(none), false);
  home.press("Open answer.md");
  await flush();
  assert.deepEqual(home.says().slice(-2), ["answer.md", "Shoes"]);

  // The same names are not drawn anew, so a press and the keyboard keep their place.
  const same = findButton(home.page.files, "Open answer.md");
  await home.page.later();
  assert.equal(findButton(home.page.files, "Open answer.md"), same);
  assert.deepEqual(home.says().slice(-2), ["answer.md", "Shoes"], "the open document stays open");
  assert.equal(home.task(), field);

  // One answer that does not come ends nothing.
  const ada = folders[AGENT_ID];
  folders[AGENT_ID] = new Error("request failed: 409 agent documents cannot be listed");
  await home.page.later();
  assert.ok(home.says().includes("agent documents cannot be listed"));
  folders[AGENT_ID] = ada;
  await home.page.later();
  assert.ok(findButton(home.page.files, "Open answer.md"));

  // Only the open box asks: once for each time, and not after it is closed.
  home.calls.length = 0;
  home.press("Task and documents");
  await flush();
  await home.page.later();
  assert.deepEqual(home.calls, [[OTHER_ID, "Documents"], [OTHER_ID, "Documents"]]);
  home.press("Close task and documents");
  await home.page.later();
  await home.page.later();
  assert.equal(home.calls.length, 2);
});

test("coming back to Agents asks for the documents of an open box at once", async () => {
  const ada = {};
  const home = withFiles({ [AGENT_ID]: ada });
  await home.page.load();
  assert.deepEqual(home.calls, [], "a closed box asks for nothing");
  home.press("Task and documents");
  await flush();
  ada["answer.md"] = "Shoes";
  await home.page.load();
  await flush();
  assert.ok(findButton(home.page.files, "Open answer.md"));
});

test("a task that Home has not stored is not lost", async () => {
  const folders = { [AGENT_ID]: { "task.txt": "Old" }, [OTHER_ID]: {} };
  const home = withFiles(folders);
  await home.page.load();
  home.press("Task and documents");
  await flush();
  assert.equal(home.task().value, "Old");
  home.type("New");
  // The box of another agent, and back.
  home.press("Task and documents");
  await flush();
  assert.ok(home.says().includes("Task for Bob"));
  assert.equal(home.task().value, "");
  home.press("Task and documents");
  await flush();
  assert.equal(home.task().value, "New");
  assert.ok(home.says().includes("Not saved yet."));

  // Home refuses: the text stays, and the reason is there.
  Object.defineProperty(folders[AGENT_ID], "task.txt", { configurable: true, get: () => new Error("request failed: 409 agent task too large"), set() {} });
  home.press("Save task");
  await flush();
  assert.ok(home.says().includes("Not saved: agent task too large"), home.says().join(" | "));
  assert.equal(home.task().value, "New");
  // A lost answer: Home may have stored it, so the page does not say that it has not.
  Object.defineProperty(folders[AGENT_ID], "task.txt", { get: () => new Error("Failed to fetch"), set() {} });
  home.press("Save task");
  await flush();
  assert.ok(home.says().includes("Home did not confirm that this is saved. Please save it again."), home.says().join(" | "));
  home.press("Close task and documents");
  home.press("Task and documents");
  await flush();
  assert.equal(home.task().value, "New");
});

test("a lost reply keeps the owner's saved task until it can be read again", async () => {
  const lost = new TypeError("Failed to fetch");
  const folder = { "task.txt": lost, "plan.md": lost };
  const home = withFiles({ [AGENT_ID]: folder });
  await home.page.load("task:" + AGENT_ID);
  assert.ok(home.says().includes("The task could not be read. Close this and open it again."), home.says());
  assert.equal(home.task().disabled, true);
  assert.equal(findButton(home.page.files, "Save task").disabled, true);
  home.press("Open plan.md");
  await flush();
  assert.equal(home.says().at(-1), "It could not be opened: The Home did not answer.");
  home.press("Close task and documents");
  folder["task.txt"] = "Pack for four";
  home.press("Task and documents");
  await flush();
  assert.equal(home.task().value, "Pack for four");
  assert.equal(home.task().disabled, false);
  home.page.bound.dispose();
});

test("a task or a document that does not open is told in words", async () => {
  const home = withFiles({ [AGENT_ID]: { "task.txt": MISSING, "plan.md": MISSING } });
  await home.page.load();
  home.press("Task and documents");
  await flush();
  assert.ok(home.says().some((text) => text.startsWith("The task that is there could not be opened. Saving puts a new one in its place.")));
  assert.equal(home.task().value, "");
  assert.equal(home.task().disabled, false);
  home.press("Open plan.md");
  await flush();
  assert.match(home.says().at(-1), /^It could not be opened: agent document read refused/);

  // Without Home's answer nobody writes over a task that they have not seen.
  const silent = mount((path) => (path === DOCUMENT ? Promise.reject(new Error("")) : Promise.resolve({ agents: home.agents })));
  await silent.load();
  silent.button("Task and documents").click();
  await flush();
  assert.ok(texts(silent.files).includes("The task could not be read. Close this and open it again."));
  assert.equal(findButton(silent.files, "Save task").disabled, true);
});

test("the box of one agent shows no late answer about another and goes with its agent", async () => {
  const late = deferred();
  const home = withFiles({ [AGENT_ID]: { "task.txt": late.promise }, [OTHER_ID]: { "task.txt": "For Bob" } });
  await home.page.load();
  home.press("Task and documents");
  await flush();
  home.press("Task and documents");
  await flush();
  late.resolve("For Ada");
  await flush();
  assert.equal(home.task().value, "For Bob");
  assert.equal(home.says().includes("Task for Ada"), false);
  home.agents.pop();
  await home.page.load();
  assert.equal(home.page.files.hidden, true);
});

test("the agent's own words name the button that is on the page", () => {
  const program = spoken(readFileSync(new URL("../capsules/agent-host/src/program.rs", import.meta.url), "utf8"));
  const page = spoken(readFileSync(new URL("../capsules/home/browser/settings/agent-files.js", import.meta.url), "utf8"));
  assert.equal(program.match(/“Task and documents” in System/g)?.length, 3);
  assert.ok(page.includes('"Task and documents"'));
  assert.ok(agentsPage().includes('id="agent-files"'));
});

// What the Home answers for a file that is not there (gateway_agents.rs).
const NO_TASK = JSON.stringify({ code: "agent_document_missing", reason: "This file is not there." });

test("a saved task opens when a hundred drafts fill the list, and only Home's own word makes an empty field", async () => {
  // The Home sorts the names and gives the first hundred, so the task is not among them.
  const drafts = Object.fromEntries(Array.from({ length: 101 }, (none, at) => [`draft-${String(at).padStart(3, "0")}.md`, "A draft."]));
  const folders = { [AGENT_ID]: { ...drafts, "task.txt": "Write a letter about the heating." } };
  const home = withFiles(folders, undefined, 100);
  const again = async () => {
    home.press("Close task and documents");
    home.press("Task and documents");
    await flush();
  };
  await home.page.load();
  home.press("Task and documents");
  await flush();
  assert.equal(home.task().value, "Write a letter about the heating.");
  const warns = () => home.says().some((text) => text.startsWith("The task that is there could not be opened."));
  assert.equal(warns(), false);
  folders[AGENT_ID]["task.txt"] = new Error(`request failed: 409 ${NO_TASK}`);
  await again();
  assert.equal(home.task().value, "");
  assert.equal(warns(), false, "no task is there, so nothing is lost");
  folders[AGENT_ID]["task.txt"] = new Error("request failed: 409 Home could not open this file. It is damaged or too large.");
  await again();
  assert.equal(home.task().value, "");
  assert.ok(home.says().includes("The task that is there could not be opened. Saving puts a new one in its place. Home said: Home could not open this file. It is damaged or too large."), home.says().join(" | "));
});

test("the task is not among the agent's files", async () => {
  const page = mount(async (path) => (path === DOCUMENT ? { names: ["a.md", "task.txt"] } : { agents: [{ agent_id: AGENT_ID, active: true }] }));
  await page.load();
  page.button("Files").click();
  await flush();
  assert.deepEqual(query(page.list, `[data-agent-files="${AGENT_ID}"]`).children.map((node) => node.textContent), ["a.md"]);
});

test("Start keeps a task changed elsewhere beside the reopened draft until Save task", async () => {
  const folder = { "task.txt": "Original" };
  const home = withFiles({ [AGENT_ID]: folder });
  await home.page.load("task:" + AGENT_ID);
  home.type("Draft A");
  home.press("Close task and documents");
  folder["task.txt"] = "Saved B";
  await home.page.load("task:" + AGENT_ID);
  assert.equal(home.task().value, "Draft A");
  assert.ok(home.says().includes("Saved B"), "both texts stand there before anything is pressed");
  home.press("Start");
  await flush();
  assert.equal(folder["task.txt"], "Saved B");
  assert.equal(home.task().value, "Draft A");
  assert.ok(home.says().includes("Saved B"));
  assert.match(home.page.status.textContent, /task is not saved/);
  home.press("Save task");
  await flush();
  assert.equal(folder["task.txt"], "Draft A");
  assert.equal(home.page.bound.dirty(), false);
});

test("Start keeps a task that another window saved while this one stood open", async () => {
  const folder = { "task.txt": "Original" };
  const home = withFiles({ [AGENT_ID]: folder });
  await home.page.load("task:" + AGENT_ID);
  home.type("Draft A");
  folder["task.txt"] = "Saved B";
  home.press("Start");
  await flush();
  assert.equal(folder["task.txt"], "Saved B");
  assert.equal(home.task().value, "Draft A");
  assert.ok(home.says().includes("Saved B"), "both texts stand there");
  assert.match(home.page.status.textContent, /task is not saved/);
  home.press("Save task");
  await flush();
  assert.equal(folder["task.txt"], "Draft A");
});

test("Start waits for a task that still matches the draft after saving", async () => {
  const saving = deferred(), starting = deferred();
  const writes = [], starts = [], launches = [];
  let kept;
  const page = mount(async (path, init) => {
    const body = init?.body && JSON.parse(init.body);
    if (path === DOCUMENT) {
      if (body.path === "Documents") return { files: [] };
      if (body.content !== undefined) {
        writes.push(body.content);
        await saving.promise;
        kept = body.content;
      }
      if (kept === undefined) throw NO_TASK_YET;
      return { content: kept };
    }
    if (path.endsWith("/launch")) {
      launches.push(writes.at(-1));
      return { agent_id: AGENT_ID, session_id: "session-1" };
    }
    return { agents: [{ agent_id: AGENT_ID, active: true }] };
  }, () => { starts.push(writes.at(-1)); return starting.promise; });
  await page.load(`task:${AGENT_ID}`);
  const task = page.doc.querySelector("#agent-task");
  const write = (text) => { task.value = text; for (const input of task.handlers.input) input(); };
  write("First");
  page.button("Start").click();
  await flush();
  await flush();
  assert.deepEqual(writes, ["First"]);
  write("Second");
  saving.resolve();
  await flush();
  assert.ok(texts(page.files).includes("Not saved yet."));
  assert.deepEqual(starts, []);
  assert.deepEqual(launches, []);
  page.button("Start").click();
  await flush();
  await flush();
  assert.deepEqual(writes, ["First", "Second"]);
  assert.deepEqual(starts, ["Second"]);
  write("Third");
  starting.resolve("step-token");
  await flush();
  assert.deepEqual(launches, [], "the task changed after saving and before launch");
  page.button("Start").click();
  await flush();
  await flush();
  assert.deepEqual(writes, ["First", "Second", "Third"]);
  assert.deepEqual(launches, ["Third"]);
});

test("Start stops for a closed unsaved task and leaves another agent's form alone", async () => {
  const writes = [], launches = [];
  const page = mount(async (path, init) => {
    const body = callOf(path, init).body;
    if (path === DOCUMENT) {
      if (body.path === "Documents") return { files: ["task.txt"] };
      if (body.content) writes.push([body.agent_id, body.content]);
      return { content: body.content ?? "Old task" };
    }
    if (path.endsWith("/launch")) {
      launches.push(body.agent_id);
      return { agent_id: body.agent_id, session_id: "session-1" };
    }
    return { agents: [AGENT_ID, OTHER_ID].map((agent_id) => ({ agent_id, active: true })) };
  }, async () => "step-token");
  const edit = (value) => {
    const task = page.doc.querySelector("#agent-task");
    task.value = value;
    for (const input of task.handlers.input) input();
  };
  await page.load(`task:${AGENT_ID}`);
  edit("New task");
  page.button("Close task and documents").click();
  page.button("Start").click();
  await flush();
  assert.deepEqual(launches, []);
  assert.match(page.status.textContent, /task is not saved/);
  await page.load(`task:${OTHER_ID}`);
  edit("Other task");
  page.button("Start").click();
  await flush();
  assert.deepEqual(writes, []);
  assert.deepEqual(launches, []);
  await page.load(`task:${AGENT_ID}`);
  assert.equal(page.doc.querySelector("#agent-task").value, "New task");
  page.button("Start").click();
  await flush();
  assert.deepEqual(writes, [[AGENT_ID, "New task"]]);
  assert.deepEqual(launches, [AGENT_ID]);
});

test("words written for an agent stay when its form closes, and Start gives the agent what the form shows", async () => {
  let kept = "The old task", refuses = false;
  const calls = [];
  const page = mount(async (path, init) => {
    const body = init?.body ? JSON.parse(init.body) : null;
    if (body) calls.push([path.split("/").at(-1), body.content ?? body.path ?? ""]);
    if (path.endsWith("/launch")) return { agent_id: AGENT_ID, session_id: "session-1" };
    if (path !== DOCUMENT) return { agents: [{ agent_id: AGENT_ID, display_name: "Helper", active: true }] };
    if ("content" in body) {
      if (refuses) throw new Error("request failed: 409 This Home is full.");
      kept = body.content;
    }
    return body.path === "Documents" ? { path: body.path, files: ["task.txt"] } : { path: body.path, content: kept };
  }, async () => "step-token");
  const words = () => page.files.children.find((node) => node.tag === "textarea");
  const press = async (name) => { page.button(name).click(); await flush(); await flush(); await flush(); };
  const write = (value) => { words().value = value; for (const fn of words().handlers.input) fn(); };
  await page.load();
  await press("Task and documents");
  assert.equal(words().value, "The old task");
  write("The new task");
  await press("Close task and documents");
  assert.equal(page.files.hidden, true);
  await press("Task and documents");
  assert.equal(words().value, "The new task", "closing throws nothing away");
  assert.equal(kept, "The old task", "nobody saved it yet");
  // What the form shows cannot be saved: the agent does not start with the old words.
  refuses = true;
  calls.length = 0;
  await press("Start");
  const looks = ["document", "Documents/task.txt"];
  assert.deepEqual(calls, [looks, ["document", "The new task"]]);
  assert.equal(words().value, "The new task");
  refuses = false;
  calls.length = 0;
  await press("Start");
  assert.deepEqual(calls, [looks, ["document", "The new task"], ["launch", ""]]);
  assert.equal(kept, "The new task");
  // An untouched form saves nothing.
  calls.length = 0;
  await press("Stop");
  await press("Start");
  assert.equal(calls.some(([to]) => to === "document"), false);
});

test("returning to Settings follows an already running agent without a plan until Start is available", async () => {
  let reads = 0;
  const page = mount(async () => ({
    agents: [{ agent_id: AGENT_ID, active: true, running: ++reads === 1 }],
  }));
  await page.load();
  assert.equal(page.state(AGENT_ID), "Running");
  assert.equal(page.button("Start").disabled, true);
  await page.later();
  assert.equal(page.state(AGENT_ID), "On");
  assert.equal(page.button("Start").disabled, false);
  await page.later();
  assert.equal(reads, 2);
});

test("Files keeps hidden names and entries past the first hundred out of a refresh", async () => {
  const names = Array.from({ length: 101 }, (_, i) => `draft-${String(i).padStart(3, "0")}.md`);
  let plan;
  const page = mount(async (path, init) => {
    if (path !== DOCUMENT) return { agents: [{ agent_id: AGENT_ID, running: true, plan }] };
    const file = callOf(path, init).body.path;
    if (file === "Documents/") return { names: [] };
    if (file === `Documents/${names[99]}`) return { content: "Earlier document" };
    return { files: [".DS_Store", ".draft.tmp", ...names, "task.txt"] };
  });
  await page.load();
  page.button("Files").click();
  await flush();
  await page.later();
  const panel = query(page.list, `[data-agent-files="${AGENT_ID}"]`);
  assert.deepEqual(panel.children.map((node) => node.textContent), names.slice(0, 100));
  page.button(names[99]).click();
  await flush();
  plan = { text: "Done", open: false, file: names[100] };
  await page.later();
  const finished = query(page.list, `[data-agent-files="${AGENT_ID}"]`);
  assert.equal(finished.children.filter((node) => node.tag === "button").length, 100);
  assert.ok(page.button(names[100]));
  assert.ok(texts(finished).includes("Earlier document"));
});

test("Files leaves the reader attached when a poll changes no visible row", async () => {
  let polls = 0;
  const page = mount(async (path, init) => {
    if (path !== DOCUMENT) return { agents: [{ agent_id: AGENT_ID, running: true, updated_at: ++polls }] };
    const file = callOf(path, init).body.path;
    if (file === "Documents/") return { names: ["old.md"] };
    if (file === "Documents") return { files: ["old.md"] };
    return { content: "Selected text" };
  });
  await page.load();
  page.button("Files").click();
  await flush();
  page.button("old.md").click();
  await flush();
  const panel = query(page.list, `[data-agent-files="${AGENT_ID}"]`);
  assert.equal(panel.children.at(-1).textContent, "Selected text");
  await page.later();
  assert.equal(polls, 2);
  assert.ok(panel.isConnected, "replacing the panel clears the reader's selection");
});

test("Files shows progress and the new draft while an earlier document stays open", async () => {
  let plan = { text: "Waiting", open: true };
  let reads = 0;
  const page = mount(async (path, init) => {
    if (path !== DOCUMENT) return { agents: [{ agent_id: AGENT_ID, active: true, plan }] };
    const file = callOf(path, init).body.path;
    const names = ["task.txt", "old.md", ...(plan.text === "Waiting" ? [] : ["notes.md"]), ...(plan.file ? [plan.file] : [])];
    if (file === "Documents/") return { names };
    if (file === "Documents") return { files: names };
    assert.equal(file, "Documents/old.md");
    reads++;
    return { content: "Earlier document" };
  });
  await page.load();
  page.button("Files").click();
  await flush();
  page.button("old.md").click();
  await flush();
  const shown = () => query(page.list, `[data-agent-files="${AGENT_ID}"]`);
  const reader = shown().children.at(-1);
  assert.equal(reader.textContent, "Earlier document");
  plan = { text: "Writing", open: true };
  await page.later();
  assert.equal(query(page.list, `[data-agent-plan="${AGENT_ID}"]`).textContent, "Writing");
  assert.ok(page.button("notes.md"));
  plan = { text: "Done", open: false, file: "new.md" };
  await page.later();
  assert.equal(query(page.list, `[data-agent-plan="${AGENT_ID}"]`).textContent, "Done");
  assert.ok(page.button("new.md"));
  assert.equal(page.button("task.txt"), null);
  assert.ok(shown().contains(reader));
  assert.equal(reads, 1);
});

test("Files keeps the finished draft visible if the last folder refresh fails", async () => {
  let running = true;
  const page = mount(async (path, init) => {
    if (path !== DOCUMENT) {
      const plan = running ? undefined : { text: "Done", open: false, file: "new.md" };
      return { agents: [{ agent_id: AGENT_ID, active: true, running, plan }] };
    }
    if (callOf(path, init).body.path === "Documents/") return { names: ["old.md"] };
    throw new Error("Home did not answer");
  });
  await page.load();
  page.button("Files").click();
  await flush();
  running = false;
  await page.later();
  assert.ok(page.button("new.md"));
  assert.ok(page.button("old.md"));
});

test("Start checks the closed draft of its own agent even with another editor open", async () => {
  const launched = [];
  const page = mount(async (path, init) => {
    if (path === DOCUMENT) return callOf(path, init).body.path === "Documents"
      ? { files: ["task.txt"] } : { content: "Old" };
    if (path.endsWith("/launch")) {
      const { agent_id } = callOf(path, init).body;
      launched.push(agent_id);
      return { agent_id, session_id: "one" };
    }
    return { agents: [AGENT_ID, OTHER_ID].map(agent_id => ({ agent_id, active: true })) };
  }, async () => "confirmed");
  await page.load("task:" + AGENT_ID);
  const task = page.doc.querySelector("#agent-task");
  task.value = "New";
  task.handlers.input[0]();
  page.button("Close task and documents").click();
  for (const editor of ["", "task:" + OTHER_ID]) {
    if (editor) await page.load(editor);
    page.button("Start").click();
    await flush();
    assert.deepEqual(launched, []);
    assert.match(page.status.textContent, /task is not saved/);
  }
  findButton(page.list.children[1], "Start").click();
  await flush();
  assert.deepEqual(launched, [OTHER_ID]);
  await page.load("task:" + AGENT_ID);
  assert.equal(page.doc.querySelector("#agent-task").value, "New");
});

test("Read my task explains a closed draft even with another editor open", async () => {
  const notice = "Open Task and documents and save this task first.";
  const tasks = { [AGENT_ID]: { "task.txt": "Old" }, [OTHER_ID]: { "task.txt": "Other" } };
  const seen = [];
  const home = withFiles(tasks, () => {
    seen.push(tasks[AGENT_ID]["task.txt"]);
    return { running: true, revision: 1, nodes: [again] };
  });
  home.agents[0].running = true;
  await home.page.load("task:" + AGENT_ID);
  home.type("New");
  home.press("Close task and documents");
  for (const editor of ["", "task:" + OTHER_ID]) {
    if (editor) await home.page.load(editor);
    home.press("What it says");
    await flush();
    assert.ok(!texts(home.page.list).includes(notice));
    const before = seen.length;
    home.press("Read my task");
    await flush();
    assert.equal(seen.length, before);
    assert.ok(texts(home.page.list).includes(notice));
    await home.page.later();
    assert.ok(texts(home.page.list).includes(notice));
    if (!editor) home.press("Close");
  }
  assert.equal(home.task().value, "Other");
  await home.page.load("task:" + AGENT_ID);
  assert.equal(home.task().value, "New");
  home.press("Read my task");
  await flush();
  assert.equal(seen.at(-1), "New");
  assert.ok(!texts(home.page.list).includes(notice));
});

test("Save task clears the closed draft notice and a new edit does not bring it back", async () => {
  const notice = "Open Task and documents and save this task first.";
  const ada = { "task.txt": "Old" };
  const home = withFiles({ [AGENT_ID]: ada }, () => ({ running: true, revision: 1, nodes: [again] }));
  await home.page.load("task:" + AGENT_ID);
  home.type("New");
  home.press("Close task and documents");
  home.press("What it says");
  await flush();
  home.press("Read my task");
  await flush();
  assert.ok(texts(home.page.list).includes(notice));
  home.press("Task and documents");
  await flush();
  home.press("Save task");
  await flush();
  assert.equal(ada["task.txt"], "New");
  assert.ok(!texts(home.page.list).includes(notice));
  home.type("Next");
  home.press("Close task and documents");
  assert.ok(!texts(home.page.list).includes(notice));
  home.press("Read my task");
  await flush();
  assert.ok(texts(home.page.list).includes(notice));
});

test("reopening System follows a running agent until it stops", async () => {
  let running = true;
  const page = mount(async () => ({ agents: [{ agent_id: AGENT_ID, active: true, running,
    plan: { text: running ? "Previous" : "New result", open: false } }] }));
  await page.load();
  assert.equal(page.state(AGENT_ID), "Running");
  running = false;
  await page.later();
  assert.equal(page.button("Start").disabled, false);
  assert.ok(texts(page.list).includes("New result"));
});

test("Read my task refreshes the row even when the screen itself stays the same", async () => {
  let text = "Previous";
  const page = mount(async (path, init) => {
    if (path === SCREEN) {
      if (callOf(path, init).body.press) text = "Next task";
      return { running: true, revision: 1, nodes: [again] };
    }
    return { agents: [{ agent_id: AGENT_ID, running: true, plan: { text, open: false } }] };
  });
  await page.load();
  page.button("What it says").click();
  await flush();
  page.button("Read my task").click();
  await flush();
  assert.ok(texts(page.list).includes("Next task"));
});

test("a new completed plan refreshes both open copies of the same file once", async () => {
  let plan_id = "first", reads = 0;
  const page = mount(async (path, init) => {
    if (path !== DOCUMENT) return { agents: [{ agent_id: AGENT_ID, running: true,
      plan: { text: "Done", open: false, file: "draft.md", plan_id } }] };
    const file = callOf(path, init).body.path;
    if (file === "Documents") return { files: ["draft.md"] };
    if (file === "Documents/") return { names: ["draft.md"] };
    reads++;
    return { content: plan_id };
  });
  await page.load("task:" + AGENT_ID);
  const editor = page.doc.querySelector("#agent-task");
  findButton(page.files, "Open draft.md").click();
  page.button("Open the result").click();
  await flush();
  for (const view of [page.files, page.list]) assert.ok(texts(view).includes("first"));
  plan_id = "second";
  await page.later();
  for (const view of [page.files, page.list]) assert.ok(texts(view).includes("second"));
  assert.equal(reads, 3, "both views share the replacement read");
  const after = reads;
  const fileButton = page.button("draft.md");
  fileButton.focus();
  await page.later();
  assert.equal(reads, after);
  assert.equal(page.doc.activeElement === fileButton, true, "an unchanged row keeps keyboard focus");
  assert.equal(page.doc.querySelector("#agent-task"), editor);
});

test("a late replacement leaves a newly selected document on screen", async () => {
  const pending = deferred();
  const folder = { "draft.md": "First", "other.md": "Other" };
  const home = withFiles({ [AGENT_ID]: folder });
  const agent = home.agents[0];
  agent.running = true;
  agent.plan = { text: "Writing", open: true };
  await home.page.load("task:" + AGENT_ID);
  home.press("Open draft.md");
  await flush();
  folder["draft.md"] = pending.promise;
  home.agents[0] = { ...agent, plan: { text: "Done", open: false, file: "draft.md" } };
  await home.page.later();
  assert.equal(home.calls.filter(([, file]) => file === "Documents/draft.md").length, 2);
  home.press("Open other.md");
  await flush();
  pending.resolve("Second");
  await flush();
  assert.deepEqual(home.says().slice(-2), ["other.md", "Other"]);
});

test("the row of an agent says how far its plan is, and the page looks again until the plan ended", async () => {
  const says = ["Step 1 of 3 waits for your answer in Inbox.", "Home is at step 2 of 3.", "Its plan is done, all 3 steps."];
  let looks = 0;
  const later = [];
  const page = mount(async () => {
    const text = says[Math.min(looks, 2)];
    looks += 1;
    return { agents: [{ agent_id: AGENT_ID, active: true, plan: { text, open: text !== says[2] } }] };
  }, undefined, undefined, { setTimeout: (fn, ms) => { assert.equal(ms, 3000); return later.push(fn); } });
  const plan = () => query(page.list, `[data-agent-plan="${AGENT_ID}"]`).textContent;
  await page.load();
  assert.equal(plan(), says[0]);
  for (const text of says.slice(1)) {
    await later.shift()();
    assert.equal(plan(), text);
  }
  assert.equal(later.length, 0, "an ended plan is still looked at");
  assert.equal(looks, 3);
});

test("the owner reads along while the model writes, and opens the finished result with one press", async () => {
  const says = [
    { text: "Home is at step 2 of 3. The model is writing its answer.", open: true, writing: "Dear" },
    { text: "Home is at step 2 of 3. The model is writing its answer.", open: true, writing: "Dear <b>landlord</b>" },
    { text: "Its plan is done, all 3 steps.", open: false, file: "draft-new.md" },
  ];
  let looks = 0;
  const later = [], asked = [];
  const page = mount(async (path, init) => {
    if (path === "/api/apps/system/agents/apps") return { apps: [] };
    if (path === "/api/apps/system/agents") return { agents: [{ agent_id: AGENT_ID, active: true, plan: says[Math.min(looks++, 2)] }] };
    const body = JSON.parse(init.body);
    asked.push(body.path);
    return body.path === "Documents/" ? { names: ["a.md", "task.txt"] } : { path: body.path, content: "Dear landlord" };
  }, undefined, undefined, { setTimeout: (fn, ms) => { assert.equal(ms, 1000); return later.push(fn); } });
  const writing = () => query(page.list, `[data-agent-writing="${AGENT_ID}"]`);
  await page.load();
  assert.equal(writing().textContent, "Dear");
  assert.equal(page.button("Open the result"), null, "nothing is finished yet");
  await later.shift()();
  assert.deepEqual([writing().tag, writing().textContent], ["pre", "Dear <b>landlord</b>"], "the text is shown as it is");
  await later.shift()();
  assert.equal(writing(), null, "the finished plan shows no unfinished text");
  assert.equal(later.length, 0);
  page.button("Open the result").click();
  await flush();
  // The list can be cut at a hundred names. The result is in it all the same, once.
  const shown = query(page.list, `[data-agent-files="${AGENT_ID}"]`).children;
  assert.deepEqual(shown.map((node) => node.textContent), ["draft-new.md", "Dear landlord", "a.md"]);
  assert.deepEqual(asked.sort(), ["Documents/", "Documents/draft-new.md"]);
  page.button("Remove agent").click();
  await flush();
  assert.equal(page.button("Open the result"), null, "the question stands alone");
});

test("a later look leaves out a removed agent, and does not close a question", async () => {
  const later = [];
  const plan = { text: "Step 1 of 3 waits for your answer in Inbox.", open: true };
  const removed = { agent_id: OTHER_ID, active: false, retired_at: 1 };
  let looks = 0;
  const page = mount(async () => {
    looks += 1;
    return { agents: [{ agent_id: AGENT_ID, active: true, running: looks > 1, plan }, removed] };
  }, undefined, undefined, { setTimeout: (fn) => later.push(fn) });
  await page.load();
  await later.shift()();
  assert.equal(looks, 2);
  assert.equal(page.list.children.length, 1, "the removed agent has no row");
  assert.equal(page.state(AGENT_ID), "Running");
  page.button("Remove agent").click();
  await flush();
  await later.shift()();
  assert.equal(looks, 2, "the question whether to remove the agent stays");
  assert.match(page.state(AGENT_ID), /This cannot be undone\./);
});

test("the field for the app names one that this Home has", async () => {
  const page = mount(async () => ({ agents: [] }), undefined, () => Promise.resolve({ apps: ["helper"] }));
  await page.load();
  assert.equal(page.host.value, "helper");
});

test("when Helper is installed the form offers it for a model on this computer", async () => {
  const page = mount(async () => ({ agents: [] }), undefined,
    async () => ({ apps: ["agent-host", "helper"] }));
  await page.load();
  assert.equal(page.host.value, "helper");
  page.host.value = "";
  await page.load();
  assert.equal(page.host.value, "helper");
});

test("the app field explains local models and keeps an explicit choice on reload", async () => {
  const page = mount(async () => ({ agents: [] }), undefined,
    async () => ({ apps: ["agent-host", "helper"] }));
  await page.load();
  page.host.value = "agent-host";
  await page.load();
  assert.equal(page.host.value, "agent-host");
  assert.match(agentsPage(), /id="agent-host"[^>]*value="helper"/);
  const guide = readFileSync(new URL("../capsules/agent-host/README.md", import.meta.url), "utf8");
  assert.match(agentsPage(), /Helper and agent-host use the model you choose in Assistant\. If you have not chosen one, Home uses the first available text model on one of your devices/);
  assert.match(guide, /Choose a text model in Assistant/);
  assert.match(guide, /If you have not chosen one, Home uses the first available text model/);
  assert.match(guide, /Press "Task and documents"/);
});

test("Task and documents keeps the last selection when the first read finishes last", async () => {
  for (const late of ["Older result", MISSING]) {
    const first = deferred();
    const home = withFiles({ [AGENT_ID]: { "one.md": first.promise, "two.md": "Latest result" } });
    await home.page.load();
    home.press("Task and documents");
    await flush();
    home.press("Open one.md");
    home.press("Open two.md");
    await flush();
    assert.deepEqual(home.says().slice(-2), ["two.md", "Latest result"]);
    first.resolve(late);
    await flush();
    assert.deepEqual(home.says().slice(-2), ["two.md", "Latest result"]);
  }
});

test("the latest task request wins while the initial list is in flight", async () => {
  const list = deferred();
  const ids = [];
  const page = mount(async (path, init) => {
    if (path !== DOCUMENT) return list.promise;
    const { agent_id, path: file } = JSON.parse(init.body);
    ids.push(agent_id);
    return file === "Documents" ? { files: ["task.txt"] } : { content: "Latest" };
  });
  const first = page.load("task:" + AGENT_ID);
  const last = page.load("task:" + OTHER_ID);
  list.resolve({ agents: [AGENT_ID, OTHER_ID].map((agent_id) => ({ agent_id, active: true })) });
  await Promise.all([first, last]);
  assert.deepEqual(ids, [OTHER_ID, OTHER_ID]);
  assert.equal(page.doc.activeElement.value, "Latest");
});

test("closing the task and screen cancels both timers and returns focus to the named row", async () => {
  const home = withFiles({ [AGENT_ID]: {}, [OTHER_ID]: {} });
  const { page } = home;
  await page.load("task:" + OTHER_ID);
  findButton(page.list.children[1], "What it says").click();
  await flush();
  assert.equal(page.timers.size, 2);
  home.press("Close");
  assert.equal(page.timers.size, 1);
  home.press("Close task and documents");
  assert.equal(page.timers.size, 0);
  assert.equal(page.doc.activeElement, findButton(page.list.children[1], "Task and documents"));
});

test("a confirmed list drops only the retired agent's draft", async () => {
  const { page, agents, type, task } = withFiles({ [AGENT_ID]: {}, [OTHER_ID]: {} });
  await page.load(`task:${AGENT_ID}`);
  type("Ada's task");
  await page.load(`task:${OTHER_ID}`);
  type("Bob's task");
  agents[0].retired_at = 1;
  await page.load();
  assert.equal(task().value, "Bob's task");
  delete agents[0].retired_at;
  await page.load(`task:${AGENT_ID}`);
  assert.notEqual(task().value, "Ada's task");
  await page.load(`task:${OTHER_ID}`);
  assert.equal(task().value, "Bob's task");
  page.bound.dispose();
});

test("removing an agent clears its draft even if the next list fails", async () => {
  let retired = false, back = false;
  const page = localAgents(async (path) => {
    if (path.endsWith("/apps")) return { apps: ["helper"] };
    if (path === DOCUMENT) return { files: [] };
    if (path.endsWith("/retire")) {
      retired = true;
      return { agent_id: AGENT_ID, retired_at: 1 };
    }
    if (retired && !back) throw new Error("request failed: 503 Try again");
    return { agents: [{ agent_id: AGENT_ID, active: true }] };
  });
  await page.bound.navigate({ section: "agents", focus: `task:${AGENT_ID}` });
  const task = query(page.files, "#agent-task");
  task.value = "Ada's task";
  task.handlers.input[0]();
  page.button("Remove agent").click();
  page.button("Remove agent").click();
  await flush();
  assert.equal(page.status.textContent, "Try again");
  assert.equal(page.files.hidden, true);
  back = true;
  await page.bound.navigate({ section: "agents", focus: `task:${AGENT_ID}` });
  assert.equal(query(page.files, "#agent-task").value, "");
  page.bound.dispose();
});

test("the local panel asks Home to confirm Start for the selected agent", async () => {
  const calls = [];
  const page = localAgents(async (path, init) => {
    if (path.endsWith("/apps")) return { apps: ["helper"] };
    if (path.endsWith("/agents")) return { agents: [{ agent_id: AGENT_ID, active: true }] };
    calls.push(callOf(path, init));
    return { agent_id: AGENT_ID, session_id: "session" };
  }, async (operation, body) => {
    calls.push([operation, body]);
    return "step-token";
  });
  await page.load();
  page.button("Start").click();
  await flush();
  assert.deepEqual(calls, [
    ["agent.start", { agent_id: AGENT_ID }],
    { path: "/api/apps/system/agents/launch", method: "POST", body: { agent_id: AGENT_ID, step_up_token: "step-token" } },
  ]);
  page.bound.dispose();
});

function localAgents(request, confirmStepUp) {
  return mount(request, confirmStepUp, () => request("/api/apps/system/agents/apps"), {}, { visible: false });
}

test("the local panel keeps the named draft through progress, saves, stops and opens the result", async () => {
  const { homesOwnPageQuery } = await import("../capsules/home/browser/home-own-page.js");
  const ada = { agent_id: AGENT_ID, display_name: "Ada", active: true };
  const bob = { agent_id: OTHER_ID, display_name: "Bob", active: true, running: true };
  let agents = [ada, bob], refused = true;
  const changes = [];
  const page = localAgents(async (path, init) => {
    if (path.endsWith("/apps")) return { apps: ["helper"] };
    if (path.endsWith("/agents")) return { agents };
    const body = JSON.parse(init.body);
    assert.equal(body.agent_id, OTHER_ID);
    if (path === DOCUMENT) {
      if (body.path === "Documents") return { files: ["task.txt"] };
      if (body.path === "Documents/") return { names: ["task.txt", "result.md"] };
      if (body.path === "Documents/result.md") return { content: "Final answer" };
      assert.equal(body.path, "Documents/task.txt");
      if (body.content === undefined) return { content: "Original task" };
      changes.push(body.content);
      if (refused) throw new Error("request failed: 409 Try again");
      return { content: body.content };
    }
    changes.push(path);
    assert.equal(path, "/api/apps/system/agents/stop");
    agents = [{ ...bob, running: false, plan: { text: "Done", file: "result.md" } }, ada];
    return { agent_id: OTHER_ID, stopped: ["session"] };
  });
  const panel = page.bound;
  await page.load();
  assert.equal(page.nav.hidden, false);
  await panel.navigate({ section: "agents", focus: homesOwnPageQuery("agents", OTHER_ID, "assistant").focus });
  const task = query(page.files, "#agent-task");
  assert.equal(task.value, "Original task");
  assert.equal(page.doc.activeElement, task);
  task.value = "Revised task";
  task.handlers.input[0]();
  agents = [{ ...bob, plan: { text: "Writing", writing: "Draft result", open: true } }, ada];
  await page.later();
  assert.ok(texts(page.list).includes("Draft result"));
  assert.equal(query(page.files, "#agent-task"), task);
  assert.equal(task.value, "Revised task");
  assert.equal(page.doc.activeElement, task);
  findButton(page.files, "Save task").click();
  await flush();
  assert.ok(texts(page.files).includes("Original task"));
  assert.equal(task.value, "Revised task");
  refused = false;
  findButton(page.files, "Save task").click();
  await flush();
  page.button("Stop").click();
  await flush();
  page.button("Open the result").click();
  await flush();
  assert.ok(texts(page.list).includes("Final answer"));
  page.button("Close files").click();
  assert.equal(page.doc.activeElement, page.button("Files"));
  page.button("Remove agent").click();
  assert.match(page.state(OTHER_ID), /This cannot be undone/);
  page.button("Cancel").click();
  assert.equal(page.doc.activeElement, page.button("Remove agent"));
  assert.deepEqual(changes, ["Revised task", "Revised task", "/api/apps/system/agents/stop"]);
  panel.dispose();
  assert.equal(page.timers.size, 0);
});

test("a closed panel releases its controls and ignores old reads after reopening the same root", async () => {
  const late = deferred();
  const calls = [];
  const page = localAgents(async (path, init) => {
    calls.push({ path, signal: init.signal });
    if (path.endsWith("/apps")) return { apps: ["helper"] };
    if (path.endsWith("/agents")) return { agents: [{ agent_id: AGENT_ID, active: true, running: true }] };
    if (path === SCREEN || path === DOCUMENT) return late.promise;
    if (path.endsWith("/create")) return { agent_id: OTHER_ID, active: false };
    assert.fail(path);
  });
  await page.bound.navigate({ section: "agents" });
  page.button("What it says").click();
  page.button("Task and documents").click();
  assert.equal(page.timers.size, 1);
  page.bound.abort();
  page.bound.dispose();
  assert.equal(page.timers.size, 0);
  assert.equal(page.create.handlers.click.length, 0);
  assert.equal(page.retry.handlers.click.length, 0);
  assert.ok(calls.every(({ signal }) => signal.aborted));
  const next = page.bind();
  await next.navigate({ section: "agents" });
  const row = page.list.children[0];
  late.resolve({ files: ["task.txt"], running: true, nodes: [] });
  await flush();
  assert.equal(page.list.children[0], row);
  assert.equal(page.files.hidden, true);
  assert.equal(page.timers.size, 1);
  assert.equal(calls.filter(({ path }) => path === DOCUMENT).length, 1);
  page.name.value = "Bob";
  page.create.click();
  await flush();
  assert.equal(calls.filter(({ path }) => path.endsWith("/create")).length, 1);
  next.dispose();
  assert.equal(page.timers.size, 0);
  assert.equal(page.create.handlers.click.length, 0);
});

test("opening the local section uses the first list and keeps keyboard focus on the same agent after reorder", async () => {
  const bob = { agent_id: OTHER_ID, display_name: "Bob", active: true, running: true };
  const ada = { agent_id: AGENT_ID, display_name: "Ada", active: true };
  let reads = 0, agents = [ada, bob];
  const page = localAgents(async (path) => {
    if (path.endsWith("/apps")) return { apps: ["helper"] };
    reads++;
    return { agents };
  });
  await page.bound.navigate({ section: "agents", focus: OTHER_ID });
  assert.equal(page.doc.activeElement, findButton(page.list.children[1], "Turn off"));
  agents = [bob, ada];
  await page.later();
  assert.ok(page.doc.activeElement === findButton(page.list.children[0], "Turn off"), "Bob keeps the keyboard");
  assert.equal(reads, 2, "one initial list and one poll");
  page.bound.dispose();
});

test("an older result cannot replace a later plan's answer in the open reader", async () => {
  const slow = deferred();
  let plan_id = "first";
  const page = mount(async (path, init) => {
    if (path !== DOCUMENT) return { agents: [{ agent_id: AGENT_ID, running: true,
      plan: { text: "Done", open: false, file: "result.md", plan_id } }] };
    const { path: file } = JSON.parse(init.body);
    if (file === "Documents/") return { names: ["result.md"] };
    if (file === "Documents") return { files: ["result.md"] };
    return plan_id === "second" ? slow.promise : { content: plan_id };
  });
  await page.load();
  page.button("Open the result").click();
  await flush();
  plan_id = "second";
  await page.later();
  plan_id = "third";
  await page.later();
  assert.ok(texts(page.list).includes("third"));
  slow.resolve({ content: "second" });
  await flush();
  assert.ok(texts(page.list).includes("third"));
  page.bound.dispose();
});

test("closing individual views cancels outstanding reads and leaves a reopened task alone", async () => {
  const late = deferred();
  const signals = [];
  const page = localAgents(async (path, init) => {
    if (path.endsWith("/apps")) return { apps: ["helper"] };
    if (path.endsWith("/agents")) return { agents: [{ agent_id: AGENT_ID, active: true }] };
    signals.push(init.signal);
    if (signals.length <= 2) return late.promise;
    return JSON.parse(init.body).path === "Documents" ? { files: ["task.txt"] } : { content: "New task" };
  });
  await page.load();
  page.button("What it says").click();
  page.button("Task and documents").click();
  page.button("Close task and documents").click();
  page.button("Close").click();
  assert.deepEqual(signals.map((signal) => signal.aborted), [true, true]);
  page.button("Task and documents").click();
  await flush();
  late.resolve({ files: ["task.txt"], running: true, nodes: [] });
  await flush();
  assert.equal(query(page.files, "#agent-task").value, "New task");
  assert.equal(signals.length, 4);
  page.bound.dispose();
});

test("visiting another section stops polling and returning restores the draft for its owner", async () => {
  let requests = 0;
  const page = localAgents(async (path, init) => {
    requests++;
    if (path.endsWith("/apps")) return { apps: ["helper"] };
    if (path === SCREEN) return { running: true, revision: 1, nodes: [] };
    if (path === DOCUMENT) {
      const { path: file, agent_id } = JSON.parse(init.body);
      assert.equal(agent_id, OTHER_ID);
      return file === "Documents" ? { files: ["task.txt"] } : { content: "Previous" };
    }
    return { agents: [{ agent_id: AGENT_ID, active: true }, { agent_id: OTHER_ID, active: true, running: true }] };
  });
  const panel = page.bound;
  await page.load();
  await panel.navigate({ section: "agents", focus: "task:" + OTHER_ID });
  const task = query(page.files, "#agent-task");
  task.value = "Still writing";
  task.handlers.input[0]();
  findButton(page.list.children[1], "What it says").click();
  await flush();
  assert.equal(page.timers.size, 3);
  panel.navigate({ section: "about" });
  assert.equal(page.timers.size, 0);
  const before = requests;
  await page.later();
  assert.equal(requests, before);
  await panel.navigate({ section: "agents" });
  assert.equal(query(page.files, "#agent-task").value, "Still writing");
  assert.ok(findButton(page.list.children[1], "Close task and documents"));
  panel.dispose();
  assert.equal(page.timers.size, 0);
});

test("a status change during a press keeps Stop in place and returns focus on release", async () => {
  const reply = deferred();
  let calls = 0;
  const ui = mount(async () => {
    if (++calls === 2) return reply.promise;
    return { agents: [{ agent_id: AGENT_ID, active: true, running: calls === 1 }] };
  });
  await ui.load();
  const stop = ui.button("Stop");
  stop.focus();
  await ui.later();
  let pressed = true;
  ui.list.querySelector = selector => selector === "button:active" && pressed ? stop : null;
  reply.resolve({ agents: [{ agent_id: AGENT_ID, active: true, running: false }] });
  await flush();
  assert.equal(ui.button("Stop") === stop, true);
  pressed = false;
  await ui.later();
  assert.equal(ui.state(AGENT_ID), "On");
  assert.equal(ui.doc.activeElement === ui.button("Stop"), true);
});

test("Retry after a confirmed Start or Stop only reads the list", async () => {
  for (const action of ["Start", "Stop"]) {
    let posts = 0, lost = false;
    const page = mount(async (path, init) => {
      if (init.method === "POST") {
        posts++;
        lost = true;
        return { agent_id: AGENT_ID, session_id: "run", stopped: ["run"] };
      }
      if (lost) throw new Error("request failed: 503 List unavailable");
      return { agents: [{ agent_id: AGENT_ID, active: true, running: action === "Stop" && !posts }] };
    }, async () => "confirmed");
    await page.load();
    page.button(action).click();
    await flush();
    assert.equal(page.retry.hidden, false);
    if (action === "Start") assert.equal(page.button("Start").disabled, true);
    lost = false;
    page.retry.click();
    await flush();
    assert.equal(posts, 1, action);
    assert.equal(page.retry.hidden, true);
    page.bound.dispose();
  }
});

test("an unknown step stays named until its owner starts or removes that agent", async () => {
  const other = "agent-other";
  let list = [{ agent_id: AGENT_ID, active: true }, { agent_id: other, active: true }], lost = false;
  const page = mount(async (path, init) => {
    if (path.endsWith("/stop")) {
      lost = true;
      return { agent_id: AGENT_ID, stopped: ["run"], unknown: [{ request_id: "step-9", outcome: "unknown" }] };
    }
    if (path.endsWith("/launch")) return { agent_id: callOf(path, init).body.agent_id, session_id: "run" };
    if (lost) throw new Error("request failed: 503 List unavailable");
    return { agents: list };
  }, async () => "confirmed");
  await page.load();
  page.button("Stop").click();
  await flush();
  assert.equal(page.state(AGENT_ID), "Unknown step: step-9 unknown");
  lost = false;
  page.retry.click();
  await flush();
  assert.equal(page.retry.hidden, true);
  assert.equal(page.state(AGENT_ID), "Unknown step: step-9 unknown", "Retry took the note away");
  await page.load();
  assert.equal(page.state(AGENT_ID), "Unknown step: step-9 unknown", "a look took the note away");
  list = [{ agent_id: AGENT_ID, active: true, running: true }, list[1]];
  page.button("Start").click();
  await flush();
  assert.equal(page.state(AGENT_ID), "Running");
});

test("Create after a lost reply repeats the same request until confirmed", async () => {
  const sent = [];
  const page = mount(async (path, init) => {
    if (!path.endsWith("/create")) return { agents: [] };
    sent.push(callOf(path, init).body);
    if (sent.length === 1) throw new Error("Lost");
    return { agent_id: AGENT_ID, active: false };
  }, undefined, undefined, { crypto: { randomUUID: () => "request-" + sent.length } });
  await page.load();
  for (let i = 0; i < 3; i++) {
    page.name.value = "Ada";
    page.create.click();
    await flush();
  }
  assert.deepEqual(sent[1], sent[0]);
  assert.notEqual(sent[2].request_id, sent[1].request_id);
});

test("a reopened task shows the confirmed text when the earlier save finishes", async () => {
  for (const saveFirst of [true, false]) {
    const save = deferred(), read = deferred();
    let reads = 0;
    const page = mount(async (path, init) => {
      if (path !== DOCUMENT) return { agents: [{ agent_id: AGENT_ID, active: true }] };
      const { path: file, content } = callOf(path, init).body;
      if (file === "Documents") return { files: ["task.txt"] };
      if (content !== undefined) return save.promise;
      return ++reads === 1 ? { content: "Old" } : read.promise;
    });
    await page.load("task:" + AGENT_ID);
    const task = () => query(page.files, "#agent-task");
    task().value = "New";
    task().handlers.input[0]();
    findButton(page.files, "Save task").click();
    page.button("Close task and documents").click();
    page.button("Task and documents").click();
    await flush();
    assert.equal(reads, 2);
    const saved = () => save.resolve({ content: "New" });
    const loaded = () => read.resolve({ content: "Old" });
    for (const finish of saveFirst ? [saved, loaded] : [loaded, saved]) {
      finish();
      await flush();
    }
    assert.equal(task().value, "New");
    assert.equal(page.bound.dirty(), false);
    assert.ok(texts(page.files).some((line) => line.startsWith("Saved.")), texts(page.files));
    page.bound.dispose();
  }
});

test("reopening a task keeps a newer edit when the previous save completes", () => checkReopenedEdit(false, "First", "First"));
test("a reopened task keeps an edit made before closing while saving", () => checkReopenedEdit(true, "First", "First"));
test("a reply matching the newer draft cannot confirm the earlier write", () => checkReopenedEdit(true, "Second", "Original"));

async function checkReopenedEdit(editBeforeClose, reply, confirmed) {
  const save = deferred();
  const page = mount(async (path, init) => {
    if (path !== DOCUMENT) return { agents: [{ agent_id: AGENT_ID, active: true }] };
    const { path: file, content } = callOf(path, init).body;
    if (file === "Documents") return { files: ["task.txt"] };
    return content === undefined ? { content: "Original" } : save.promise;
  });
  await page.load("task:" + AGENT_ID);
  const edit = (value) => {
    const task = query(page.files, "#agent-task");
    task.value = value;
    task.handlers.input[0]();
  };
  edit("First");
  findButton(page.files, "Save task").click();
  if (editBeforeClose) edit("Second");
  page.button("Close task and documents").click();
  page.button("Task and documents").click();
  await flush();
  if (!editBeforeClose) edit("Second");
  save.resolve({ content: reply });
  await flush();
  assert.equal(query(page.files, "#agent-task").value, "Second");
  assert.equal(page.bound.dirty(), true);
  assert.ok(texts(page.files).includes("Not saved yet."));
  edit("");
  findButton(page.files, "Save task").click();
  assert.ok(texts(page.files).includes(confirmed), "show the last confirmed task beside the empty draft");
  page.bound.dispose();
}

// Another window writes "Third" while "First" is on its way to Home.
async function reopenedBesideAnotherWindow(later, saveFirst = true) {
  const save = deferred(), read = deferred();
  let reads = 0;
  const page = mount(async (path, init) => {
    if (path !== DOCUMENT) return { agents: [{ agent_id: AGENT_ID, active: true }] };
    const { path: file, content } = callOf(path, init).body;
    if (file === "Documents") return { files: ["task.txt"] };
    if (content !== undefined) return save.promise;
    reads += 1;
    if (reads === 1) return { content: "Original" };
    if (reads === 2) return read.promise;
    return later();
  });
  await page.load("task:" + AGENT_ID);
  const task = () => query(page.files, "#agent-task");
  task().value = "First";
  task().handlers.input[0]();
  findButton(page.files, "Save task").click();
  page.button("Close task and documents").click();
  page.button("Task and documents").click();
  await flush();
  assert.equal(reads, 2);
  const saved = () => save.resolve({ content: "First" });
  const loaded = () => read.resolve({ content: "Third" });
  for (const finish of saveFirst ? [saved, loaded] : [loaded, saved]) {
    finish();
    await flush();
  }
  return { page, task, reads: () => reads };
}

test("a reopened task keeps the newer text of another window when the earlier save finishes", async () => {
  for (const saveFirst of [true, false]) {
    const { page, task, reads } = await reopenedBesideAnotherWindow(() => ({ content: "Third" }), saveFirst);
    assert.equal(task().value, "Third");
    assert.equal(reads(), 3, "Home is asked again after the earlier save");
    assert.equal(page.bound.dirty(), false);
    assert.ok(!texts(page.files).some((line) => line.startsWith("Saved.")), texts(page.files));
    task().value = "";
    task().handlers.input[0]();
    findButton(page.files, "Save task").click();
    assert.ok(texts(page.files).includes("Third"), "the saved task beside the empty draft is the newer one");
    page.bound.dispose();
  }
});

test("a reopened task shows the earlier save when Home still holds it after another window wrote", async () => {
  const { page, task, reads } = await reopenedBesideAnotherWindow(() => ({ content: "First" }));
  assert.equal(reads(), 3, "Home is asked again after the earlier save");
  assert.equal(task().value, "First");
  assert.ok(texts(page.files).some((line) => line.startsWith("Saved.")), texts(page.files));
  page.bound.dispose();
});

test("a save that failed is not taken for the text that Home held before the next save", async () => {
  const first = deferred(), second = deferred(), read = deferred();
  let reads = 0;
  const page = mount(async (path, init) => {
    if (path !== DOCUMENT) return { agents: [{ agent_id: AGENT_ID, active: true }] };
    const { path: file, content } = callOf(path, init).body;
    if (file === "Documents") return { files: ["task.txt"] };
    if (content === "First") return first.promise;
    if (content === "Second") return second.promise;
    reads += 1;
    if (reads === 1) return { content: "Original" };
    return reads === 2 ? read.promise : { content: "First" };
  });
  const task = () => query(page.files, "#agent-task");
  const saveAndReopen = async (text) => {
    task().value = text;
    task().handlers.input[0]();
    findButton(page.files, "Save task").click();
    page.button("Close task and documents").click();
    page.button("Task and documents").click();
    await flush();
  };
  await page.load("task:" + AGENT_ID);
  await saveAndReopen("First");
  read.resolve({ content: "Original" });
  await flush();
  // The second save waits for the first, and the first fails. After the second
  // save another window writes the very words of the first.
  await saveAndReopen("Second");
  first.reject(new Error("request failed: 409 This task is in use."));
  await flush();
  second.resolve({ content: "Second" });
  await flush();
  assert.equal(task().value, "First", "the field shows what Home holds now");
  assert.equal(reads, 4, "Home is asked again after the later save");
  page.bound.dispose();
});

test("a reopened task that cannot be read again after the earlier save is not saved over", async () => {
  const { page, task } = await reopenedBesideAnotherWindow(() => { throw new TypeError("Failed to fetch"); });
  assert.equal(task().value, "Third");
  assert.equal(task().disabled, true);
  assert.equal(findButton(page.files, "Save task").disabled, true);
  assert.ok(texts(page.files).includes("The task could not be read. Close this and open it again."), texts(page.files));
  page.bound.dispose();
});

test("a reopened task keeps its own later save when the second read comes back late", async () => {
  const first = deferred(), late = deferred(), writes = [];
  let saved = "Original", reads = 0;
  const page = mount(async (path, init) => {
    if (path !== DOCUMENT) return { agents: [{ agent_id: AGENT_ID, active: true }] };
    const { path: file, content } = callOf(path, init).body;
    if (file === "Documents") return { files: ["task.txt"] };
    if (content !== undefined) {
      writes.push(content);
      if (content === "First") await first.promise;
      saved = content;
      return { content };
    }
    reads += 1;
    if (reads < 3) return { content: saved };
    const seen = saved;
    await late.promise;
    return { content: seen };
  });
  await page.load("task:" + AGENT_ID);
  const task = () => query(page.files, "#agent-task");
  const save = (text) => {
    task().value = text;
    task().handlers.input[0]();
    findButton(page.files, "Save task").click();
  };
  save("First");
  await flush();
  saved = "Third";
  page.button("Close task and documents").click();
  page.button("Task and documents").click();
  await flush();
  assert.equal(task().value, "First");
  save("Third");
  await flush();
  first.resolve();
  await flush();
  assert.equal(reads, 3, "Home is asked again after the earlier save");
  assert.deepEqual(writes, ["First", "Third"]);
  assert.equal(saved, "Third");
  late.resolve();
  await flush();
  assert.equal(task().value, "Third");
  assert.equal(page.bound.dirty(), false);
  assert.equal(findButton(page.files, "Save task").disabled, false);
  assert.ok(texts(page.files).some((line) => line.startsWith("Saved.")), texts(page.files));
  save("");
  assert.ok(texts(page.files).includes("Third"), "the saved task beside the empty draft is the later one");
  page.bound.dispose();
});

test("one rule reads the refusals of Home in System", async () => {
  const read = (name) => readFileSync(new URL(`../capsules/home/browser/settings/${name}`, import.meta.url), "utf8");
  const copies = ["agent-files.js", "agent-screen.js", "agents-section.js", "system.js"]
    .filter((name) => /request failed: \(?(\\d\{3\}|4\\d\\d)/.test(read(name)));
  assert.deepEqual(copies, ["agent-screen.js"]);
  const { agentReplyStatus } = await import("../capsules/home/browser/settings/agent-screen.js");
  assert.equal(agentReplyStatus(new Error("request failed: 409 No.")), 409);
  assert.equal(agentReplyStatus(new Error("request failed: 404")), 404);
  assert.equal(agentReplyStatus(new TypeError("Failed to fetch")), 0);
  assert.equal(agentReplyStatus(new Error("request failed: 409.foo")), 0);
  assert.equal(agentReplyStatus(new Error("request failed: 4090 No.")), 0);
});

test("a reopened task saves edits in order even if Home is still saving the first text", async () => {
  const first = deferred(), writes = [];
  let saved = "Original";
  const page = mount(async (path, init) => {
    if (path !== DOCUMENT) return { agents: [{ agent_id: AGENT_ID, active: true }] };
    const { path: file, content } = callOf(path, init).body;
    if (file === "Documents") return { files: ["task.txt"] };
    if (content !== undefined) {
      writes.push(content);
      if (content === "First") await first.promise;
      saved = content;
    }
    return { content: saved };
  });
  await page.load(`task:${AGENT_ID}`);
  const save = (text) => {
    const task = query(page.files, "#agent-task");
    task.value = text;
    task.handlers.input[0]();
    findButton(page.files, "Save task").click();
  };
  save("First");
  await flush();
  page.button("Close task and documents").click();
  page.button("Task and documents").click();
  await flush();
  save("Second");
  await flush();
  first.resolve();
  await flush();
  assert.deepEqual(writes, ["First", "Second"]);
  assert.equal(saved, "Second");
  assert.equal(page.bound.dirty(), false);
});

test("a finished draft opens even if Home cannot list the other documents", async () => {
  const plan = { text: "Done", open: false, file: "draft.md" };
  const page = mount(async (path, init) => {
    if (path !== DOCUMENT) return { agents: [{ agent_id: AGENT_ID, plan }] };
    if (callOf(path, init).body.path === "Documents/") throw new Error("request failed: 503 List unavailable");
    return { content: "The finished letter." };
  });
  await page.load();
  page.button("Open the result").click();
  await flush();
  assert.ok(texts(page.list).includes("The finished letter."));
  assert.ok(page.button("draft.md"));
});

test("a failed progress check says so until the next good list", async () => {
  let lost = false;
  const page = mount(async () => {
    if (lost) throw new Error("request failed: 503 Home cannot check progress.");
    return { agents: [{ agent_id: AGENT_ID, active: true, running: true }] };
  });
  await page.load();
  lost = true;
  await page.later();
  assert.equal(page.status.textContent, "Home cannot check progress.");
  assert.equal(page.button("Stop").disabled, false);
  lost = false;
  await page.later();
  assert.equal(page.status.textContent, "");
});
