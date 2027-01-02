// The agents of this Home: made here, turned on, started with the passkey, and read along.
import "./words.js";
import { bindAgentFiles, FOLDER, NAMES_AT_MOST } from "./agent-files.js";
import { agentReply, agentReplyStatus, bindAgentScreen } from "./agent-screen.js";

// What the Runtime answers. It speaks English in every language of the page.
const NOT_BUILT = say.english("system.agents_are_not_built_into_this_runtime");
const NOT_ON = say.english("system.agents_are_not_turned_on_for_this_home");
// What an agent is to do. Its owner writes it in the box of agent-files.js.
const TASK = "task.txt";
const LOOK_AGAIN_MS = 3000;
// While the model writes for an agent, its owner reads along.
const READ_ALONG_MS = 1000;

function text(value) {
  return typeof value === "string" ? value.trim() : "";
}

function refusal(error, own) {
  const body = agentReply(error);
  if (body.charAt(0) === "{") {
    try {
      const parsed = JSON.parse(body);
      if (parsed && typeof parsed.code === "string") {
        const sentence = text(parsed.reason);
        return { code: parsed.code, text: sentence || body };
      }
    } catch (ignored) {
      text(ignored);
    }
  }
  return { code: "", text: body || own.say("system.the_home_did_not_answer") };
}

// A bad reply is this page's refusal. 422 keeps Retry off. A lost answer has no
// status, and a real 5xx still comes from the server as 500 or higher.
function pageRefusal(message) {
  return new Error(say.english("system.request_failed_422_message", { message }));
}

function retryable(error) {
  const code = agentReplyStatus(error);
  return !code || code >= 500;
}

function stateText(agent, own) {
  if (agent.active === true) return own.say("system.on");
  if (agent.active === false) return own.say("system.off_until_you_turn_it_on");
  return own.say("system.the_home_did_not_say_whether_this_agent_is_on");
}

function el(doc, tag, className, textContent) {
  const node = doc.createElement(tag);
  if (className) node.className = className;
  if (textContent) node.textContent = textContent;
  return node;
}

/** `signal` ends it with the page, and `visible` says whether the person sees it already.
    `load(focus)` reads the list, and `navigate` hears of each section that they go to. */
export function bindAgents(root, send, confirmStepUp, { signal: ofPage, visible = true } = {}) {
  const doc = root.ownerDocument || root;
  const own = globalThis.elastosWords;
  const lifetime = new AbortController();
  const { signal } = lifetime;
  const active = () => root.activeElement || doc.activeElement;

  function focus(node) {
    if (!node || signal.aborted) return;
    node.focus?.({ preventScroll: true });
  }

  // A transport can finish even after Home has closed this panel.
  async function request(path, init) {
    // Each open view aborts its own signal, including on section disposal.
    const scope = init?.signal || signal;
    scope.throwIfAborted();
    const reply = await send(path, { ...init, signal: scope });
    scope.throwIfAborted();
    return reply;
  }

  const [listNode, statusNode, formNode, nameInput, hostInput, createButton, retryButton, filesNode] = [
    "#agents-list", "#agents-status", "#agent-form", "#agent-name", "#agent-host", "#agent-create", "#agent-retry", "#agent-files",
  ].map((id) => root.querySelector(id));
  if (!listNode || !statusNode || !formNode || !nameInput || !hostInput || !createButton || !retryButton || !filesNode) return { load() {} };
  const noAppsNode = root.querySelector("#agent-apps");
  const allowButton = root.querySelector("#agent-allow");
  const allowNote = root.querySelector("#agent-allow-note");
  const offButton = root.querySelector("#agent-off");
  // Null until the Home says which installed apps an agent can be made from.
  let apps = null;
  // The files that one agent wrote: their names, and the one that is open.
  let written = null;
  let agents = [], pendingId = "", pendingLabel = "", failure = "", retry = null, busy = false, gate = "wait", stopping = new Set(), running = new Set(), unknownNotes = new Map(), removing = "";

  // Where each agent stands, and what it can do next.
  const places = new Map();

  let navigation = 0, progressError = "";
  let rowsLifetime;
  const files = bindAgentFiles(doc, filesNode, request, (closed) => {
    paint();
    if (closed) focus(places.get(closed)?.task);
  }, own.say);
  // A list requested before a press, a stop or a reload can still say Running.
  let listVersion = 0;
  // An agent that wrote a document says so on its screen. The list of its
  // documents is asked for again with every new word there.
  const screens = bindAgentScreen(doc, request, ({ stopped, again, closed } = {}) => {
    if (stopped && running.delete(stopped)) listVersion += 1;
    paint();
    if (closed) return focus(places.get(closed)?.screen);
    files.look();
    if (again) refresh();
  }, files, own.say);

  function listen(node, press) {
    node.addEventListener("click", press, { signal: rowsLifetime.signal });
  }

  function paint() {
    if (signal.aborted) return;
    rowsLifetime?.abort();
    rowsLifetime = new AbortController();
    const banner = failure || (["create", "allow", "off"].includes(pendingId) ? pendingLabel : "");
    // Hidden until this Home's list says agents are on or waiting to be
    // allowed, or a read fails: then the page stands with the reason. A
    // default build stays hidden, including the first paint.
    for (const node of root.querySelectorAll('[data-settings="agents"]')) {
      node.hidden = gate === "wait" || gate === "missing";
    }
    // Whoever stands in another section stays there.
    if (gate === "missing" && !root.querySelector('.settings-sidebar-item.active:not([data-settings="agents"])')) {
      const account = root.querySelector('.settings-sidebar-item[data-settings="account"]');
      if (account) {
        for (const item of root.querySelectorAll(".settings-sidebar-item, .settings-content")) {
          const on = item.dataset && item.dataset.settings === "account";
          if (item.classList) item.classList.toggle("active", on);
        }
      }
    }
    statusNode.textContent = banner || progressError || (gate === "missing" ? own.say("system.agents_are_not_built_into_this_runtime_2") : gate === "off" ? own.say("system.agents_are_off_for_this_home") : "");
    const noApps = Array.isArray(apps) && !apps.length && (gate === "ready" || gate === "off");
    if (noAppsNode) noAppsNode.hidden = !noApps;
    formNode.hidden = gate !== "ready" || noApps;
    if (allowButton) {
      allowButton.hidden = gate !== "off";
      allowButton.disabled = busy;
    }
    if (allowNote) allowNote.hidden = gate !== "off";
    if (offButton) {
      offButton.hidden = gate !== "ready";
      offButton.disabled = busy;
    }
    retryButton.hidden = !retry;
    createButton.disabled = busy || gate !== "ready";
    screens.keep(agents);
    const current = active();
    const prior = current && [...places].find(([, place]) => place.row.contains?.(current));
    places.clear();
    const rows = agents.map((agent) => {
      const pending = pendingId === agent.agent_id ? pendingLabel : "";
      const named = unknownNotes.get(agent.agent_id);
      const label = pending || (named ? (stopping.has(agent.agent_id) ? own.say("system.stopping_unknown_step_named", { named }) : own.say("system.unknown_step_named", { named })) : stopping.has(agent.agent_id) ? own.say("system.stopping") : running.has(agent.agent_id) ? own.say("system.running") : stateText(agent, own));
      const state = el(doc, "div", "pc2-card-sublabel", label);
      state.dataset.agentState = agent.agent_id;
      const agentId = el(doc, "div", "pc2-card-sublabel", text(agent.agent_id));
      agentId.dataset.agentId = agent.agent_id;
      const button = el(doc, "button", "pc2-btn pc2-btn-secondary", agent.active === true ? own.say("system.turn_off") : own.say("system.turn_on"));
      button.type = "button";
      button.disabled = busy || (agent.active !== true && agent.active !== false);
      listen(button, () => run(turnJob(agent, agent.active !== true)));
      const actions = el(doc, "div");
      actions.append(button);
      let start, result;
      if (agent.active === true) {
        start = el(doc, "button", "pc2-btn pc2-btn-secondary", own.say("system.start"));
        start.type = "button";
        start.disabled = busy || stopping.has(agent.agent_id) || running.has(agent.agent_id);
        listen(start, () => run(startJob(agent)));
        actions.append(start);
      }
      // Stop stays while the agent is off, so a guest that is already running
      // can be ended without turning the agent back on.
      const stop = el(doc, "button", "pc2-btn pc2-btn-secondary", own.say("system.stop"));
      stop.type = "button";
      stop.disabled = busy;
      listen(stop, () => run(stopJob(agent)));
      const open = written?.id === agent.agent_id;
      const look = el(doc, "button", "pc2-btn pc2-btn-secondary", open ? own.say("system.close_files") : own.say("system.files"));
      look.type = "button";
      look.disabled = busy;
      listen(look, () => {
        if (!open) return run(filesJob(agent));
        written = null;
        paint();
        focus(places.get(agent.agent_id)?.look);
      });
      const remove = el(doc, "button", "pc2-btn pc2-btn-secondary", own.say("system.remove_agent"));
      remove.type = "button";
      remove.disabled = busy;
      const task = files.button(agent, busy, rowsLifetime.signal);
      const screen = screens.button(agent.agent_id, busy, rowsLifetime.signal);
      actions.append(stop, look, task, screen);
      const exchange = el(doc, "button", "pc2-btn pc2-btn-secondary", own.say("system.exchange_stolen_key"));
      exchange.type = "button";
      exchange.disabled = busy;
      listen(exchange, () => run(exchangeKeyJob(agent)));
      actions.append(exchange);
      actions.append(remove);
      let cancel;
      if (removing === agent.agent_id && !busy) {
        // Cancel stands last, where the first press was.
        state.textContent = own.say("system.remove_this_agent_you_can_no_longer_open_its");
        cancel = el(doc, "button", "pc2-btn pc2-btn-secondary", own.say("system.cancel"));
        cancel.type = "button";
        listen(cancel, () => ask(""));
        listen(remove, () => run(removeJob(agent)));
        actions.replaceChildren(remove, cancel);
      } else {
        listen(remove, () => ask(agent.agent_id));
      }
      const copy = el(doc, "div");
      copy.append(el(doc, "div", "pc2-card-label", text(agent.display_name) || own.say("system.unnamed_agent")), agentId, state);
      if (text(agent.plan?.text)) {
        const plan = el(doc, "div", "pc2-card-sublabel", text(agent.plan.text));
        plan.dataset.agentPlan = agent.agent_id;
        copy.append(plan);
        const writing = text(agent.plan.writing);
        if (writing) {
          const sofar = el(doc, "pre", "agent-file-text", writing);
          sofar.dataset.agentWriting = agent.agent_id;
          copy.append(el(doc, "div", "pc2-card-sublabel", own.say("system.not_finished_yet")), sofar);
        }
        if (text(agent.plan.file) && removing !== agent.agent_id) {
          result = el(doc, "button", "pc2-btn pc2-btn-secondary", own.say("system.open_the_result"));
          result.type = "button";
          result.disabled = busy;
          listen(result, () => run(resultJob(agent, agent.plan.file)));
          actions.prepend(result);
        }
      }
      const row = el(doc, "div", "pc2-card-row");
      row.append(copy, actions);
      places.set(agent.agent_id, { row, start, button, stop, look, task, screen, exchange, remove, cancel, result });
      return [row, ...(open ? [fileList(agent)] : []), ...screens.rows(agent.agent_id, rowsLifetime.signal)];
    }).flat();
    for (const [id, named] of unknownNotes) {
      if (agents.some((agent) => agent.agent_id === id)) continue;
      const state = el(doc, "div", "pc2-card-sublabel", own.say("system.unknown_step_named", { named }));
      state.dataset.agentState = id; rows.push(state);
    }
    if (gate === "ready" && !rows.length && !failure && pendingId !== "create") rows.push(el(doc, "p", "pc2-card-sublabel", own.say("system.you_have_no_agents_on_this_home_agents")));
    listNode.replaceChildren(...rows);
    if (prior && !busy) {
      const [id, place] = prior;
      const key = Object.keys(place).find((key) => place[key] === current);
      const next = places.get(id)?.[key];
      if (next && !next.disabled) focus(next);
      else standAt(id);
    }
  }

  function fileList(agent) {
    const list = el(doc, "div", "agent-files");
    list.dataset.agentFiles = agent.agent_id;
    if (!written.names.length) list.append(el(doc, "p", "pc2-card-sublabel", own.say("system.this_agent_has_written_no_files")));
    for (const name of written.names) {
      const button = el(doc, "button", "pc2-btn pc2-btn-secondary", name);
      button.type = "button";
      button.disabled = busy;
      listen(button, () => run(fileJob(agent, name)));
      list.append(button);
      if (written.name === name) list.append(written.reader);
    }
    return list;
  }

  function ask(id) {
    const place = id || removing;
    removing = id;
    paint();
    focus(places.get(place)?.[id ? "cancel" : "remove"]);
  }

  /** The keyboard goes to what this agent can do next, and starts nothing. */
  function standAt(id) {
    const found = places.get(id);
    found?.row.scrollIntoView?.({ block: "nearest" });
    if (found) focus([found.start, found.button, found.look].find((button) => button && !button.disabled));
  }

  let inFlight;
  function run(job) {
    if (signal.aborted || !job) return;
    if (!busy) inFlight = perform(job);
    return inFlight;
  }

  async function perform(job) {
    listVersion += 1;
    busy = true;
    removing = "";
    failure = "";
    progressError = "";
    retry = null;
    paint();
    try {
      await job();
    } catch (error) {
      failure = refusal(error, own).text;
      if (retryable(error)) retry ??= job;
    } finally {
      busy = false;
      pendingId = "";
      pendingLabel = "";
      paint();
      lookAgain();
    }
  }

  async function loadApps() {
    try {
      const body = await request("/api/apps/system/agents/apps");
      apps = body && Array.isArray(body.apps) ? body.apps : null;
    } catch (ignored) {
      text(ignored);
      apps = null;
    }
  }

  async function load() {
    let body;
    try {
      body = await request("/api/apps/system/agents");
      if (!body || !Array.isArray(body.agents)) throw pageRefusal(say.english("system.the_home_did_not_list_agents"));
    } catch (error) {
      if (signal.aborted) return;
      const why = refusal(error, own).text;
      if (why === NOT_BUILT || why === NOT_ON) {
        gate = why === NOT_ON ? "off" : "missing";
        agents = [];
        files.close();
        if (gate === "off") await loadApps();
        return;
      }
      // Whoever may not manage agents has no page for them.
      if (gate === "wait" && ![401, 403].includes(agentReplyStatus(error))) gate = "failed";
      throw error;
    }
    written = null;
    updateAgents(body.agents);
    gate = "ready";
    await loadApps();
    // The field names an app that this Home has.
    if (signal.aborted) return;
    if (apps?.length && !apps.includes(text(hostInput.value))) {
      hostInput.value = apps.includes("helper") ? "helper" : apps[0];
    }
  }

  /** Without the agents that their owner removed. */
  function updateAgents(list) {
    listVersion += 1;
    const previous = new Map(agents.map((agent) => [agent.agent_id, agent.plan]));
    agents = list.filter((agent) => !Number.isInteger(agent.retired_at));
    files.keep(agents);
    running = new Set(agents.filter((agent) => agent.running === true).map((agent) => agent.agent_id));
    for (const id of running) started.delete(id);
    stopping = new Set(agents.filter((agent) =>
      agent.stopping === true || (agent.running === true && stopping.has(agent.agent_id))
    ).map((agent) => agent.agent_id));
    for (const { agent_id: id, plan } of agents) {
      const before = previous.get(id);
      if (!plan?.file || plan.open || (before?.file === plan.file && before.plan_id === plan.plan_id)) continue;
      if (written?.id !== id || written.name !== plan.file) {
        files.reload(id, plan.file);
        continue;
      }
      // The same document again: the open reader takes the new words.
      const panel = written;
      panel.reader.textContent = own.say("system.opening");
      panel.planId = plan.plan_id;
      files.reload(id, plan.file, (content) => {
        if (written === panel && panel.planId === plan.plan_id) panel.reader.textContent = content;
      });
    }
  }

  // Replacing unchanged rows would clear the selection in the open reader.
  function visibleRows() {
    return JSON.stringify([written?.names, agents.map(({ agent_id, display_name, active, plan }) => [
      agent_id, display_name, active, running.has(agent_id), stopping.has(agent_id),
      plan?.text, plan?.writing, plan?.file,
    ])]);
  }

  // An agent that was started here hands in its plan later, and a run or a
  // plan goes on without this page. So the page looks again, and leaves alone what its
  // reader has open here.
  const started = new Set();
  let lookingAgain = 0;
  // The new rows would take away the button that a finger is on, and the press with it.
  const pressed = () => listNode.querySelector?.("button:active");
  async function refresh() {
    const free = () => visible && !signal.aborted && !busy && !removing && !pressed();
    let version;
    try {
      if (free() && doc.visibilityState !== "hidden") {
        version = ++listVersion;
        const body = await request("/api/apps/system/agents");
        if (version === listVersion && free()) {
          if (!Array.isArray(body?.agents)) throw pageRefusal(say.english("system.the_home_did_not_list_agents"));
          const recovered = Boolean(progressError);
          progressError = "";
          const before = visibleRows();
          updateAgents(body.agents);
          for (const agent of agents) {
            if (!agent.running && agent.plan?.open === false) started.delete(agent.agent_id);
          }
          const panel = written;
          const agent = panel && agents.find((item) => item.agent_id === panel.id);
          const result = agent?.plan?.file;
          if (!agent) written = null;
          // The last plan update can arrive even if the folder lookup fails.
          if (agent) includeFile(panel.names, result, panel.name);
          if (recovered || visibleRows() !== before) paint();
          if (agent) await refreshFiles(panel, result);
        }
      }
    } catch (error) {
      if (version === listVersion && free()) {
        const message = refusal(error, own).text;
        if (progressError !== message) {
          progressError = message;
          paint();
        }
      }
    }
    lookAgain();
  }

  function lookAgain() {
    const view = doc.defaultView;
    if (signal.aborted || typeof view?.setTimeout !== "function") return;
    if (!visible || gate !== "ready" || (!started.size && !running.size && !stopping.size && !agents.some((agent) => agent.plan?.open === true))) {
      view.clearTimeout?.(lookingAgain);
      lookingAgain = 0;
      return;
    }
    if (lookingAgain) return;
    lookingAgain = view.setTimeout(() => {
      lookingAgain = 0;
      return refresh();
    }, agents.some((agent) => text(agent.plan?.writing)) ? READ_ALONG_MS : LOOK_AGAIN_MS);
  }

  // At the limit, keep both the open document and the finished draft.
  function includeFile(names, name, other) {
    if (!name || name === TASK || names.includes(name)) return;
    if (names.length === NAMES_AT_MOST) names.splice(names.at(-1) === other ? -2 : -1, 1);
    names.unshift(name);
  }

  // Use the same quiet folder listing as Task and documents. A late reply
  // belongs only to the panel that asked, even if another agent is now open.
  async function refreshFiles(panel, result) {
    const reply = await request("/api/apps/system/agents/document", {
      method: "POST",
      body: JSON.stringify({ agent_id: panel.id, path: FOLDER }),
    });
    if (!visible || written !== panel || busy || removing || pressed() || !Array.isArray(reply?.files)) return;
    const names = reply.files.filter((name) => !name.startsWith("."))
      .slice(0, NAMES_AT_MOST).filter((name) => name !== TASK);
    includeFile(names, panel.name, result);
    includeFile(names, result, panel.name);
    if (names.length === panel.names.length && names.every((name, i) => name === panel.names[i])) return;
    panel.names = names;
    paint();
  }

  // Home confirmed the change. Only the list is still missing.
  async function reloadAfterChange() {
    try {
      await load();
    } catch (error) {
      if (retryable(error)) retry = load;
      throw error;
    }
  }

  function post(id, label, path, body, accept) {
    return async () => {
      pendingId = id;
      pendingLabel = label;
      paint();
      const reply = await request(path, { method: "POST", body: body ? JSON.stringify(body) : undefined });
      if (signal.aborted) return;
      if (!accept(reply)) throw pageRefusal(say.english("system.the_home_did_not_confirm_that_change"));
      if (id === "create" && text(nameInput.value) === body.display_name) nameInput.value = "";
      await reloadAfterChange();
    };
  }

  let creation;
  async function createJob() {
    const [display_name, agent_host] = [nameInput, hostInput].map((input) => text(input.value));
    // Both Create and Retry can follow a lost answer.
    if (creation?.display_name !== display_name || creation.agent_host !== agent_host) {
      const crypto = doc.defaultView && doc.defaultView.crypto;
      const raw = crypto && crypto.randomUUID ? crypto.randomUUID() : `r${Date.now()}`;
      const request_id = String(raw).replace(/[^A-Za-z0-9_.:-]/g, "").slice(0, 128) || "request";
      creation = { display_name, agent_host, request_id };
    }
    await post("create", own.say("system.creating"), "/api/apps/system/agents/create", creation, (created) => {
      if (typeof created?.agent_id !== "string" || created.active !== false) return false;
      creation = null;
      return true;
    })();
  }

  function turnJob(agent, active) {
    return post(agent.agent_id, active ? own.say("system.turning_on") : own.say("system.turning_off"), "/api/apps/system/agents/activate", {
      agent_id: agent.agent_id,
      active,
    }, (updated) => updated && updated.agent_id === agent.agent_id && updated.active === active);
  }

  async function agentDocument(agent, path) {
    pendingId = agent.agent_id;
    pendingLabel = own.say("system.opening");
    paint();
    return request("/api/apps/system/agents/document", {
      method: "POST",
      body: JSON.stringify({ agent_id: agent.agent_id, path }),
    });
  }

  function filesJob(agent) {
    return async () => {
      const reply = await agentDocument(agent, "Documents/");
      if (!Array.isArray(reply?.names)) throw pageRefusal(say.english("system.the_home_did_not_list_this_agents_files"));
      written = { id: agent.agent_id, names: reply.names.filter((name) => name !== TASK) };
    };
  }

  function fileJob(agent, name) {
    return async () => {
      const reply = await agentDocument(agent, `Documents/${name}`);
      if (typeof reply?.content !== "string") throw pageRefusal(say.english("system.the_home_did_not_open_this_file"));
      written = { ...written, name, reader: el(doc, "pre", "agent-file-text", reply.content) };
    };
  }

  /** What the finished plan wrote last, with one press. */
  function resultJob(agent, name) {
    return async () => {
      const [list, reply] = await Promise.all([
        agentDocument(agent, "Documents/").catch(() => null),
        agentDocument(agent, `Documents/${name}`),
      ]);
      if (typeof reply?.content !== "string") throw pageRefusal(say.english("system.the_home_did_not_open_this_file"));
      const names = (Array.isArray(list?.names) ? list.names : []).filter((other) => other !== TASK && other !== name);
      written = { id: agent.agent_id, names: [name, ...names], name, reader: el(doc, "pre", "agent-file-text", reply.content) };
    };
  }

  // Off needs no passkey. Every agent stays on the Home, stopped.
  function offJob() {
    return post("off", own.say("system.turning_agents_off"), "/api/apps/system/agents/disable", undefined, (reply) => reply && reply.enabled === false);
  }

  function removeJob(agent) {
    return post(agent.agent_id, own.say("system.removing"), "/api/apps/system/agents/retire", { agent_id: agent.agent_id },
      (removed) => {
        if (removed?.agent_id !== agent.agent_id || !Number.isInteger(removed.retired_at)) return false;
        unknownNotes.delete(agent.agent_id);
        updateAgents(agents.filter((item) => item.agent_id !== agent.agent_id));
        return true;
      });
  }

  // For a stolen key. The agent stays the same one; what the old key signed and still waits is closed.
  function exchangeKeyJob(agent) {
    const id = agent.agent_id;
    return async () => {
      pendingId = id;
      pendingLabel = own.say("system.exchanging_the_key");
      paint();
      const stepUpToken = await askPasskey("system.agent.exchange_key", { agent_id: id });
      await post(id, own.say("system.exchanging_the_key"), "/api/apps/system/agents/exchange-key", { agent_id: id, step_up_token: stepUpToken },
        (reply) => reply && reply.agent_id === id && reply.key_exchanges > (agent.key_exchanges ?? 0))();
    };
  }

  function askPasskey(operation, body) {
    if (typeof confirmStepUp !== "function") {
      throw pageRefusal(say.english("system.open_system_from_home_to_verify_your_passkey"));
    }
    return confirmStepUp(operation, body);
  }

  // Signed in is not a decision: turning agents on asks for the passkey.
  function allowJob() {
    return async () => {
      pendingId = "allow";
      pendingLabel = own.say("system.allowing");
      paint();
      const stepUpToken = await askPasskey("agents.enable", { enabled: true });
      await post("allow", own.say("system.allowing"), "/api/apps/system/agents/enable", { step_up_token: stepUpToken }, (reply) => reply && reply.enabled === true)();
    };
  }

  function startJob(agent) {
    const id = agent.agent_id;
    return async () => {
      // The agent does what stands in the open form, not what stood there before.
      const unsaved = () => pageRefusal(say.english("system.the_task_is_not_saved_so_the_agent_did_not"));
      if (!await files.settle(id)) throw unsaved();
      pendingId = id;
      pendingLabel = own.say("system.start_id", { id });
      paint();
      signal.throwIfAborted();
      const stepUpToken = await askPasskey("agent.start", { agent_id: id });
      if (!files.saved(id)) throw unsaved();
      let reply;
      try {
        reply = await request("/api/apps/system/agents/launch", {
          method: "POST",
          body: JSON.stringify({ agent_id: id, step_up_token: stepUpToken }),
        });
      } catch (error) {
        const found = refusal(error, own);
        if (found.code === "agent_stopping") stopping.add(id);
        if (found.code === "agent_already_running") running.add(id);
        throw error;
      }
      if (!reply || reply.agent_id !== id || typeof reply.session_id !== "string") {
        throw pageRefusal(say.english("system.the_home_did_not_confirm_that_change"));
      }
      started.add(id);
      running.add(id);
      unknownNotes.delete(id);
      await reloadAfterChange();
    };
  }

  function stopJob(agent) {
    const id = agent.agent_id;
    return async () => {
      pendingId = id;
      pendingLabel = own.say("system.stopping");
      paint();
      let reply;
      try {
        reply = await request("/api/apps/system/agents/stop", { method: "POST", body: JSON.stringify({ agent_id: id }) });
      } catch (error) {
        const found = refusal(error, own);
        if (found.code === "agent_already_stopped" || found.code === "agent_no_session") {
          stopping.delete(id);
          running.delete(id);
          started.delete(id);
        }
        throw error;
      }
      // Home returns an empty stopped list when the session has already ended.
      if (reply?.agent_id !== id || !Array.isArray(reply.stopped)
          || (reply.stopping !== undefined && !Array.isArray(reply.stopping))
          || (reply.unknown !== undefined && !Array.isArray(reply.unknown))) {
        throw pageRefusal(say.english("system.the_home_did_not_confirm_that_change"));
      }
      const { stopping: still = [], unknown = [] } = reply;
      const note = unknown.map((step) => `${text(step.request_id)} ${text(step.outcome)}`.trim()).filter(Boolean).join(", ");
      started.delete(id);
      // The list can still show a finishing step after the session ended.
      if (!still.length) stopping.delete(id);
      try {
        await reloadAfterChange();
      } finally {
        if (note) unknownNotes.set(id, note);
        if (still.length) stopping.add(id);
        running.delete(id);
      }
    };
  }

  function dispose() {
    if (signal.aborted) return;
    lifetime.abort();
    rowsLifetime?.abort();
    doc.defaultView?.clearTimeout?.(lookingAgain);
    screens.close();
    files.dispose();
    listNode.replaceChildren();
    statusNode.textContent = "";
    nameInput.value = "";
    hostInput.value = hostInput.defaultValue ?? "";
  }

  createButton.addEventListener("click", () => { if (gate === "ready") run(createJob); }, { signal });
  if (allowButton) allowButton.addEventListener("click", () => { if (gate === "off") run(allowJob()); }, { signal });
  if (offButton) offButton.addEventListener("click", () => { if (gate === "ready") run(offJob()); }, { signal });
  retryButton.addEventListener("click", () => run(retry), { signal });
  ofPage?.addEventListener("abort", dispose, { once: true, signal });
  if (ofPage?.aborted) dispose();
  paint();

  // Each destination reads the list anew. Only the last one moves the keyboard.
  async function visit(wanted = "") {
    if (signal.aborted) return;
    const mine = ++navigation;
    const before = active();
    const stillHere = () => !signal.aborted && mine === navigation;
    const unmoved = () => active() === before || (before && !before.isConnected && active() === doc.body);
    files.look();
    await run(load);
    if (!wanted || !stillHere()) return;
    if (!wanted.startsWith("task:")) {
      if (unmoved()) standAt(wanted);
      return;
    }
    const agent = agents.find((item) => item.agent_id === wanted.slice(5));
    if (!agent || failure || busy) return;
    const task = await files.openTask(agent);
    if (stillHere() && unmoved()) focus(task);
  }

  return {
    load: visit,
    navigate({ section, focus }) {
      if (signal.aborted) return undefined;
      if (section === "agents") {
        visible = true;
        screens.resume();
        return visit(focus);
      }
      // What nobody sees is not asked for. The drafts stay.
      if (!visible) return undefined;
      visible = false;
      navigation += 1;
      listVersion += 1;
      lookAgain();
      screens.pause();
      files.pause();
      return undefined;
    },
    /** Whether a task that the person wrote is not saved. */
    dirty: files.dirty,
    dispose,
  };
}
