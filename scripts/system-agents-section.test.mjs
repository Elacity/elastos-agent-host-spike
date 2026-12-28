import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";

import { bindAgents } from "../capsules/system/browser/agents-section.js";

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
    append(...kids) {
      this.children.push(...kids);
    },
    replaceChildren(...kids) {
      this.children = kids;
    },
    addEventListener(type, fn) {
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
  const named = selector.match(/^\[data-agent-(task|plan)="(.*)"\]$/);
  if (named) return Boolean(node.dataset && node.dataset[named[1] === "task" ? "agentTask" : "agentPlan"] === named[2]);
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
function mount(request, confirmStepUp, installed = () => Promise.resolve({ apps: ["agent-host"] }), view = {}) {
  const nodes = {
    "#agent-apps": Object.assign(element("p"), { hidden: true }),
    "#agents-list": element("div"),
    "#agents-status": element("p"),
    "#agent-form": element("div"),
    "#agent-name": element("input"),
    "#agent-host": Object.assign(element("input"), { value: "agent-host" }),
    "#agent-create": element("button"),
    "#agent-allow-note": Object.assign(element("p"), { hidden: true }),
    "#agent-allow": Object.assign(element("button"), { hidden: true }),
    "#agent-retry": Object.assign(element("button"), { hidden: true }),
    "#agent-off": Object.assign(element("button"), { hidden: true }),
  };
  for (const [id, node] of Object.entries(nodes)) node.id = id.slice(1);
  const agentsNav = element("a");
  const doc = {
    defaultView: { crypto: { randomUUID: () => "11111111-1111-4111-8111-111111111111" }, ...view },
    createElement: element,
    querySelector: (selector) => nodes[selector] || query({ children: Object.values(nodes) }, selector),
    querySelectorAll: (selector) => (selector === '[data-settings="agents"]' ? [agentsNav] : []),
  };
  const ask = (path, init) => (path === "/api/apps/system/agents/apps" ? installed() : request(path, init));
  const bound = bindAgents(doc, ask, confirmStepUp);
  return {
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
    load: bound.load,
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
  const html = readFileSync(new URL("../capsules/system/browser/index.html", import.meta.url), "utf8");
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
    if ("content" in body) kept = body.content;
    return { path: body.path, content: kept };
  }, undefined, undefined, { crypto: { randomUUID: () => ids.shift() } });
  const words = () => query(page.list, `[data-agent-task="${AGENT_ID}"]`).children.find((node) => node.tag === "textarea");
  const press = async (button) => { button.click(); await flush(); await flush(); await flush(); };
  const write = (value) => { words().value = value; for (const fn of words().handlers.input) fn(); };
  await page.load();
  await press(page.button("Task"));
  write("Write to Ana.");
  await press(page.button("Save task"));
  assert.equal(page.retry.hidden, false);
  write("Write to Anna.");
  await press(page.retry);
  assert.deepEqual(sent.map(({ content }) => content), ["Write to Ana.", "Write to Anna."]);
  assert.equal(words().value, "Write to Anna.");
  // The form can be closed by then: its words are kept.
  write("Write to Anna and Ben.");
  await press(page.button("Close task"));
  lost = false;
  await press(page.retry);
  assert.equal(kept, "Write to Anna and Ben.");
  await press(page.button("Task"));
  assert.equal(words().value, "Write to Anna and Ben.");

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
  const html = readFileSync(new URL("../capsules/system/browser/index.html", import.meta.url), "utf8");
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
  return readFileSync(url, "utf8").split("\n");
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
  const page = sourceLines(new URL("../capsules/system/browser/agents-section.js", import.meta.url));
  const count = (lines, line) => lines.filter((item) => item === line).length;
  assert.equal(count(rust, `pub(crate) const FEATURE_OFF: &str = "${NOT_BUILT}";`), 1);
  assert.equal(count(rust, `pub(crate) const NOT_ENABLED: &str = "${NOT_ON}";`), 1);
  assert.equal(count(page, `const NOT_BUILT = "${NOT_BUILT}";`), 1);
  assert.equal(count(page, `const NOT_ON = "${NOT_ON}";`), 1);
  const files = readFileSync(new URL("../elastos/crates/elastos-server/src/api/gateway_agents.rs", import.meta.url), "utf8");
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

// What the Home answers for a file that is not there (gateway_agents.rs).
const NO_TASK = JSON.stringify({ code: "agent_document_missing", reason: "This file is not there." });

test("a saved task opens when a hundred drafts fill the list, and one that Home cannot open is not shown as empty", async () => {
  let damaged = false;
  const page = mount(async (path, init) => {
    if (path !== "/api/apps/system/agents/document") return { agents: [{ agent_id: AGENT_ID, active: true }] };
    const body = JSON.parse(init.body);
    // The Home sorts the names and gives the first hundred, so the task is not among them.
    if (body.path === "Documents/") return { names: Array.from({ length: 100 }, (none, at) => `draft-${String(at).padStart(3, "0")}.md`) };
    if (damaged) throw new Error("request failed: 409 Home could not open this file. It is damaged or too large.");
    return { path: body.path, content: "Write a letter about the heating." };
  });
  const form = () => query(page.list, `[data-agent-task="${AGENT_ID}"]`);
  await page.load();
  page.button("Task").click();
  await flush();
  assert.equal(form().children.find((node) => node.tag === "textarea").value, "Write a letter about the heating.");
  page.button("Close task").click();
  damaged = true;
  page.button("Task").click();
  await flush();
  assert.equal(form(), null, "a form over a task that is there would replace it");
  assert.equal(page.status.textContent, "Home could not open this file. It is damaged or too large.");
});

test("the owner writes the task of an agent, reads it again, and it is not among the agent's files", async () => {
  let kept = null;
  const sent = [];
  const page = mount(async (path, init) => {
    if (path !== "/api/apps/system/agents/document") return { agents: [{ agent_id: AGENT_ID, display_name: "Helper", active: true }] };
    const body = JSON.parse(init.body);
    if ("content" in body) {
      sent.push(body);
      kept = body.content;
    }
    if (body.path === "Documents/") return { names: kept === null ? ["a.md"] : ["a.md", "task.txt"] };
    if (kept === null) throw new Error(`request failed: 409 ${NO_TASK}`);
    return { path: body.path, content: kept };
  });
  const form = () => query(page.list, `[data-agent-task="${AGENT_ID}"]`);
  const words = () => form().children.find((node) => node.tag === "textarea");
  await page.load();
  page.button("Task").click();
  await flush();
  assert.equal(words().value, "");
  page.button("Save task").click();
  await flush();
  assert.equal(page.status.textContent, "Write what this agent should do.");
  assert.deepEqual(sent, []);
  words().value = "Write a letter about the heating.";
  for (const fn of words().handlers.input) fn();
  page.button("Save task").click();
  await flush();
  assert.deepEqual(sent, [{ agent_id: AGENT_ID, path: "Documents/task.txt", content: "Write a letter about the heating." }]);
  assert.equal(form(), null);
  assert.equal(page.status.textContent, "");
  page.button("Task").click();
  await flush();
  assert.equal(words().value, "Write a letter about the heating.");
  page.button("Files").click();
  await flush();
  assert.equal(form(), null);
  assert.deepEqual(query(page.list, `[data-agent-files="${AGENT_ID}"]`).children.map((node) => node.textContent), ["a.md"]);
});

test("words written for an agent stay when its form closes, and Start gives the agent what the form shows", async () => {
  let kept = "The old task", refuses = false;
  const calls = [];
  const page = mount(async (path, init) => {
    const body = init?.body ? JSON.parse(init.body) : null;
    if (body) calls.push([path.split("/").at(-1), body.content ?? body.path ?? ""]);
    if (path.endsWith("/launch")) return { agent_id: AGENT_ID, session_id: "session-1" };
    if (!path.endsWith("/document")) return { agents: [{ agent_id: AGENT_ID, display_name: "Helper", active: true }] };
    if ("content" in body) {
      if (refuses) throw new Error("request failed: 409 This Home is full.");
      kept = body.content;
    }
    return body.path === "Documents/" ? { names: ["task.txt"] } : { path: body.path, content: kept };
  }, async () => "step-token");
  const form = () => query(page.list, `[data-agent-task="${AGENT_ID}"]`);
  const words = () => form().children.find((node) => node.tag === "textarea");
  const press = async (name) => { page.button(name).click(); await flush(); await flush(); await flush(); };
  const write = (value) => { words().value = value; for (const fn of words().handlers.input) fn(); };
  await page.load();
  await press("Task");
  assert.equal(words().value, "The old task");
  write("The new task");
  for (const closes of ["Files", "Close task"]) {
    await press(closes);
    assert.equal(form(), null);
    await press("Task");
    assert.equal(words().value, "The new task", `${closes} throws nothing away`);
  }
  assert.equal(kept, "The old task", "nobody saved it yet");
  // What the form shows cannot be saved: the agent does not start with the old words.
  refuses = true;
  calls.length = 0;
  await press("Start");
  assert.deepEqual(calls, [["document", "The new task"]]);
  assert.equal(words().value, "The new task");
  refuses = false;
  calls.length = 0;
  await press("Start");
  assert.deepEqual(calls, [["document", "The new task"], ["launch", ""]]);
  assert.equal(kept, "The new task");
  // An untouched form saves nothing.
  await press("Task");
  calls.length = 0;
  await press("Stop");
  await press("Start");
  assert.equal(calls.some(([to]) => to === "document"), false);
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
