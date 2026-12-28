const OFF = "Off until you turn it on";
const ON = "On";
const NOT_BUILT = "agents are not built into this Runtime";
const NOT_ON = "agents are not turned on for this Home";
const HOME_OFF = "Agents are off for this Home";
// What an agent is to do. Its owner writes it here, and the agent reads it.
const TASK = "task.txt";
const NO_FILE = "agent_document_missing";
const LOOK_AGAIN_MS = 3000;

function text(value) {
  return typeof value === "string" ? value.trim() : "";
}

function refusal(error) {
  const found = text(error && error.message).match(/^request failed: \d{3}\s+([\s\S]+)$/);
  const body = (found && found[1].trim()) || "";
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
  return { code: "", text: body || "The Home did not answer." };
}

function reason(error) {
  return refusal(error).text;
}

// A bad reply is this page's refusal. 422 keeps Retry off. A lost answer has no
// status, and a real 5xx still comes from the server as 500 or higher.
function pageRefusal(message) {
  return new Error(`request failed: 422 ${message}`);
}

function retryable(error) {
  const code = text(error && error.message).match(/^request failed: (\d{3})\b/);
  return !code || Number(code[1]) >= 500;
}

function stateText(agent, pending) {
  if (pending) return pending;
  if (agent.active === true) return ON;
  if (agent.active === false) return OFF;
  return "The Home did not say whether this agent is on.";
}

function el(doc, tag, className, textContent) {
  const node = doc.createElement(tag);
  if (className) node.className = className;
  if (textContent) node.textContent = textContent;
  return node;
}

export function bindAgents(doc, request, confirmStepUp) {
  const [listNode, statusNode, formNode, nameInput, hostInput, createButton, allowButton, retryButton] = [
    "#agents-list", "#agents-status", "#agent-form", "#agent-name", "#agent-host", "#agent-create", "#agent-allow", "#agent-retry",
  ].map((id) => doc.querySelector(id));
  if (!listNode || !statusNode || !formNode || !nameInput || !hostInput || !createButton || !allowButton || !retryButton) return { load() {} };
  const noAppsNode = doc.querySelector("#agent-apps");
  const allowNote = doc.querySelector("#agent-allow-note");
  const offButton = doc.querySelector("#agent-off");
  // Null until the Home says which installed apps an agent can be made from.
  let apps = null;
  // The files of one agent: their names, and the one that is open.
  let files = null;
  // The task of one agent, while its owner writes it.
  let task = null;
  // What was written for an agent and not saved. Closing its form keeps it here.
  const unsaved = new Map();
  let agents = [], pendingId = "", pendingLabel = "", failure = "", retry = null, busy = false, gate = "wait", stopping = new Set(), running = new Set(), unknownNotes = new Map(), removing = "";

  function paint() {
    const banner = failure || (["create", "allow", "off"].includes(pendingId) ? pendingLabel : "");
    // Hidden until this Home's list says agents are on or waiting to be
    // allowed, or a read fails: then the page stands with the reason. A
    // default build stays hidden, including the first paint.
    for (const node of doc.querySelectorAll('[data-settings="agents"]')) {
      node.hidden = gate === "wait" || gate === "missing";
    }
    // Whoever stands in another section stays there.
    if (gate === "missing" && !doc.querySelector('.settings-sidebar-item.active:not([data-settings="agents"])')) {
      const account = doc.querySelector('.settings-sidebar-item[data-settings="account"]');
      if (account) {
        for (const item of doc.querySelectorAll(".settings-sidebar-item, .settings-content")) {
          const on = item.dataset && item.dataset.settings === "account";
          if (item.classList) item.classList.toggle("active", on);
        }
      }
    }
    statusNode.textContent = banner || (gate === "missing" ? "Agents are not built into this Runtime" : gate === "off" ? HOME_OFF : "");
    const noApps = Array.isArray(apps) && !apps.length && (gate === "ready" || gate === "off");
    if (noAppsNode) noAppsNode.hidden = !noApps;
    formNode.hidden = gate !== "ready" || noApps;
    allowButton.hidden = gate !== "off";
    if (allowNote) allowNote.hidden = gate !== "off";
    allowButton.disabled = busy;
    if (offButton) {
      offButton.hidden = gate !== "ready";
      offButton.disabled = busy;
    }
    retryButton.hidden = !retry;
    createButton.disabled = busy || gate !== "ready";
    const rows = agents.map((agent) => {
      const pending = pendingId === agent.agent_id ? pendingLabel : "";
      const named = unknownNotes.get(agent.agent_id);
      const label = pending || (named ? `${stopping.has(agent.agent_id) ? "Stopping. " : ""}Unknown step: ${named}` : stopping.has(agent.agent_id) ? "Stopping" : running.has(agent.agent_id) ? "Running" : stateText(agent, ""));
      const state = el(doc, "div", "pc2-card-sublabel", label);
      state.dataset.agentState = agent.agent_id;
      const agentId = el(doc, "div", "pc2-card-sublabel", text(agent.agent_id));
      agentId.dataset.agentId = agent.agent_id;
      const button = el(doc, "button", "pc2-btn pc2-btn-secondary", agent.active === true ? "Turn off" : "Turn on");
      button.type = "button";
      button.disabled = busy || (agent.active !== true && agent.active !== false);
      button.addEventListener("click", () => run(turnJob(agent, agent.active !== true)));
      const actions = el(doc, "div");
      actions.append(button);
      if (agent.active === true) {
        const start = el(doc, "button", "pc2-btn pc2-btn-secondary", "Start");
        start.type = "button";
        start.disabled = busy || stopping.has(agent.agent_id) || running.has(agent.agent_id);
        start.addEventListener("click", () => run(startJob(agent)));
        actions.append(start);
      }
      // Stop stays while the agent is off, so a guest that is already running
      // can be ended without turning the agent back on.
      const stop = el(doc, "button", "pc2-btn pc2-btn-secondary", "Stop");
      stop.type = "button";
      stop.disabled = busy;
      stop.addEventListener("click", () => run(stopJob(agent)));
      const open = files?.id === agent.agent_id;
      const look = el(doc, "button", "pc2-btn pc2-btn-secondary", open ? "Close files" : "Files");
      look.type = "button";
      look.disabled = busy;
      look.addEventListener("click", () => {
        if (!open) return run(filesJob(agent));
        files = null;
        paint();
      });
      const writing = task?.id === agent.agent_id;
      const give = el(doc, "button", "pc2-btn pc2-btn-secondary", writing ? "Close task" : "Task");
      give.type = "button";
      give.disabled = busy;
      give.addEventListener("click", () => {
        if (!writing) return run(taskJob(agent));
        task = null;
        paint();
      });
      const remove = el(doc, "button", "pc2-btn pc2-btn-secondary", "Remove agent");
      remove.type = "button";
      remove.disabled = busy;
      actions.append(stop, give, look, remove);
      if (removing === agent.agent_id && !busy) {
        // Cancel stands last, where the first press was.
        state.textContent = "Remove this agent? You can no longer open its files. This cannot be undone.";
        const cancel = el(doc, "button", "pc2-btn pc2-btn-secondary", "Cancel");
        cancel.type = "button";
        cancel.addEventListener("click", () => ask(""));
        remove.addEventListener("click", () => run(removeJob(agent)));
        actions.replaceChildren(remove, cancel);
      } else {
        remove.addEventListener("click", () => ask(agent.agent_id));
      }
      const copy = el(doc, "div");
      copy.append(el(doc, "div", "pc2-card-label", text(agent.display_name) || "Unnamed agent"), agentId, state);
      if (text(agent.plan?.text)) {
        const plan = el(doc, "div", "pc2-card-sublabel", text(agent.plan.text));
        plan.dataset.agentPlan = agent.agent_id;
        copy.append(plan);
      }
      const row = el(doc, "div", "pc2-card-row");
      row.append(copy, actions);
      return [row, ...(writing ? [taskForm(agent)] : []), ...(open ? [fileList(agent)] : [])];
    }).flat();
    for (const [id, named] of unknownNotes) {
      if (agents.some((agent) => agent.agent_id === id)) continue;
      const state = el(doc, "div", "pc2-card-sublabel", `Unknown step: ${named}`);
      state.dataset.agentState = id; rows.push(state);
    }
    if (gate === "ready" && !rows.length && !failure && pendingId !== "create") rows.push(el(doc, "p", "pc2-card-sublabel", "You have no agents on this Home. Agents created on another Home stay there."));
    listNode.replaceChildren(...rows);
  }

  function taskForm(agent) {
    const form = el(doc, "div", "agent-task");
    form.dataset.agentTask = agent.agent_id;
    const label = el(doc, "label", "pc2-card-label", "What should this agent do?");
    label.htmlFor = "agent-task-text";
    const words = el(doc, "textarea", "pc2-input");
    words.id = "agent-task-text";
    words.rows = 4;
    words.maxLength = 4000;
    words.value = task.text;
    words.disabled = busy;
    words.addEventListener("input", () => {
      task.text = words.value;
      unsaved.set(agent.agent_id, words.value);
    });
    const save = el(doc, "button", "pc2-btn", "Save task");
    save.type = "button";
    save.disabled = busy;
    save.addEventListener("click", () => run(saveTaskJob(agent)));
    form.append(label, words, save);
    return form;
  }

  function fileList(agent) {
    const list = el(doc, "div", "agent-files");
    list.dataset.agentFiles = agent.agent_id;
    if (!files.names.length) list.append(el(doc, "p", "pc2-card-sublabel", "This agent has written no files."));
    for (const name of files.names) {
      const button = el(doc, "button", "pc2-btn pc2-btn-secondary", name);
      button.type = "button";
      button.disabled = busy;
      button.addEventListener("click", () => run(fileJob(agent, name)));
      list.append(button);
      if (files.name === name) list.append(el(doc, "pre", "agent-file-text", files.content));
    }
    return list;
  }

  function ask(id) {
    removing = id;
    paint();
  }

  async function run(job) {
    if (busy || !job) return;
    busy = true;
    removing = "";
    failure = "";
    retry = null;
    paint();
    try {
      await job();
    } catch (error) {
      failure = reason(error);
      if (retryable(error)) retry = job;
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
      if (!body || !Array.isArray(body.agents)) throw pageRefusal("The Home did not list agents.");
    } catch (error) {
      const why = reason(error);
      if (why === NOT_BUILT || why === NOT_ON) {
        gate = why === NOT_ON ? "off" : "missing";
        agents = [];
        if (gate === "off") await loadApps();
        return;
      }
      // Whoever may not manage agents has no page for them.
      if (gate === "wait" && !/^request failed: 40[13]\b/.test(text(error && error.message))) gate = "failed";
      throw error;
    }
    agents = present(body.agents);
    gate = "ready";
    files = null;
    await loadApps();
    // The field names an app that this Home has.
    if (apps?.length && !apps.includes(text(hostInput.value))) hostInput.value = apps[0];
    // The list says which agent runs. It does not say which one is stopping,
    // so a reload clears that mark.
    stopping.clear();
    running = new Set(agents.filter((agent) => agent.running === true).map((agent) => agent.agent_id));
    unknownNotes.clear();
  }

  /** Without the agents that their owner removed. */
  function present(list) {
    return list.filter((agent) => !Number.isInteger(agent.retired_at));
  }

  // An agent that was started here hands in its plan later, and a plan goes on
  // without this page. So the page looks again, and leaves alone what its
  // reader has open here.
  const started = new Set();
  let lookingAgain = 0;
  function lookAgain() {
    const view = doc.defaultView;
    if (lookingAgain || typeof view?.setTimeout !== "function") return;
    if (!started.size && !agents.some((agent) => agent.plan?.open === true)) return;
    lookingAgain = view.setTimeout(async () => {
      lookingAgain = 0;
      try {
        const free = () => !busy && !task && !files && !removing;
        if (free() && doc.visibilityState !== "hidden") {
          const body = await request("/api/apps/system/agents");
          if (free() && Array.isArray(body?.agents)) {
            agents = present(body.agents);
            running = new Set(agents.filter((agent) => agent.running === true).map((agent) => agent.agent_id));
            paint();
          }
        }
      } catch (ignored) {
        // The next look, or the reader's next press, says what is wrong.
        text(ignored);
      }
      lookAgain();
    }, LOOK_AGAIN_MS);
  }

  function post(id, label, path, body, accept) {
    return async () => {
      pendingId = id;
      pendingLabel = label;
      paint();
      const reply = await request(path, { method: "POST", body: body ? JSON.stringify(body) : undefined });
      if (!accept(reply)) throw pageRefusal("The Home did not confirm that change.");
      if (id === "create" && text(nameInput.value) === body.display_name) nameInput.value = "";
      await load();
    };
  }

  function createJob() {
    let sent = {}, made = false;
    return async () => {
      const [display_name, agent_host] = [nameInput, hostInput].map((input) => text(input.value));
      // Retry is the same request as long as the fields say the same, and once Home has made the agent.
      if (!made && (sent.display_name !== display_name || sent.agent_host !== agent_host)) {
        const crypto = doc.defaultView && doc.defaultView.crypto;
        const raw = crypto && crypto.randomUUID ? crypto.randomUUID() : `r${Date.now()}`;
        const request_id = String(raw).replace(/[^A-Za-z0-9_.:-]/g, "").slice(0, 128) || "request";
        sent = { display_name, agent_host, request_id };
      }
      await post("create", "Creating", "/api/apps/system/agents/create", sent,
        (created) => (made = Boolean(created && typeof created.agent_id === "string" && created.active === false)))();
    };
  }

  function turnJob(agent, active) {
    return post(agent.agent_id, active ? "Turning on" : "Turning off", "/api/apps/system/agents/activate", {
      agent_id: agent.agent_id,
      active,
    }, (updated) => updated && updated.agent_id === agent.agent_id && updated.active === active);
  }

  async function agentDocument(agent, path) {
    pendingId = agent.agent_id;
    pendingLabel = "Opening";
    paint();
    return request("/api/apps/system/agents/document", {
      method: "POST",
      body: JSON.stringify({ agent_id: agent.agent_id, path }),
    });
  }

  function filesJob(agent) {
    return async () => {
      const reply = await agentDocument(agent, "Documents/");
      if (!Array.isArray(reply?.names)) throw pageRefusal("The Home did not list this agent's files.");
      files = { id: agent.agent_id, names: reply.names.filter((name) => name !== TASK) };
      task = null;
    };
  }

  function taskJob(agent) {
    return async () => {
      // The list of files is cut at a hundred. So only Home's own word that
      // there is no such file makes an empty form.
      const kept = await agentDocument(agent, `Documents/${TASK}`).catch((error) => {
        if (refusal(error).code === NO_FILE) return { content: "" };
        throw error;
      });
      if (typeof kept?.content !== "string") throw pageRefusal("The Home did not open this agent's task.");
      task = { id: agent.agent_id, text: unsaved.get(agent.agent_id) ?? kept.content };
      files = null;
    };
  }

  function saveTaskJob(agent) {
    const shown = task.text;
    return async () => {
      // Retry saves what is written by then.
      const content = text(unsaved.get(agent.agent_id) ?? shown);
      if (!content) throw pageRefusal("Write what this agent should do.");
      pendingId = agent.agent_id;
      pendingLabel = "Saving the task";
      paint();
      const reply = await request("/api/apps/system/agents/document", {
        method: "POST",
        body: JSON.stringify({ agent_id: agent.agent_id, path: `Documents/${TASK}`, content }),
      });
      if (reply?.content !== content) throw pageRefusal("The Home did not keep this task.");
      unsaved.delete(agent.agent_id);
      task = null;
    };
  }

  function fileJob(agent, name) {
    return async () => {
      const reply = await agentDocument(agent, `Documents/${name}`);
      if (typeof reply?.content !== "string") throw pageRefusal("The Home did not open this file.");
      files = { ...files, name, content: reply.content };
    };
  }

  // Off needs no passkey. Every agent stays on the Home, stopped.
  function offJob() {
    return post("off", "Turning agents off", "/api/apps/system/agents/disable", undefined, (reply) => reply && reply.enabled === false);
  }

  function removeJob(agent) {
    return post(agent.agent_id, "Removing", "/api/apps/system/agents/retire", { agent_id: agent.agent_id },
      (removed) => removed && removed.agent_id === agent.agent_id && Number.isInteger(removed.retired_at));
  }

  function askPasskey(operation, body) {
    if (typeof confirmStepUp !== "function") {
      throw pageRefusal("Open System from Home to verify your passkey.");
    }
    return confirmStepUp(operation, body);
  }

  // Signed in is not a decision: turning agents on asks for the passkey.
  function allowJob() {
    return async () => {
      pendingId = "allow";
      pendingLabel = "Allowing";
      paint();
      const stepUpToken = await askPasskey("agents.enable", { enabled: true });
      await post("allow", "Allowing", "/api/apps/system/agents/enable", { step_up_token: stepUpToken }, (reply) => reply && reply.enabled === true)();
    };
  }

  function startJob(agent) {
    const id = agent.agent_id;
    return async () => {
      // The agent does what stands in the open form, not what stood there before.
      if (task?.id === id && unsaved.has(id)) await saveTaskJob(agent)();
      pendingId = id;
      pendingLabel = `Start ${id}`;
      paint();
      const stepUpToken = await askPasskey("agent.start", { agent_id: id });
      let reply;
      try {
        reply = await request("/api/apps/system/agents/launch", {
          method: "POST",
          body: JSON.stringify({ agent_id: id, step_up_token: stepUpToken }),
        });
      } catch (error) {
        const found = refusal(error);
        if (found.code === "agent_stopping") stopping.add(id);
        if (found.code === "agent_already_running") running.add(id);
        throw error;
      }
      if (!reply || reply.agent_id !== id || typeof reply.session_id !== "string") {
        throw pageRefusal("The Home did not confirm that change.");
      }
      started.add(id);
      await load();
    };
  }

  function stopJob(agent) {
    const id = agent.agent_id;
    return async () => {
      pendingId = id;
      pendingLabel = "Stopping";
      paint();
      let reply;
      try {
        reply = await request("/api/apps/system/agents/stop", { method: "POST", body: JSON.stringify({ agent_id: id }) });
      } catch (error) {
        const found = refusal(error);
        if (found.code === "agent_already_stopped" || found.code === "agent_no_session") {
          stopping.delete(id);
          running.delete(id);
          started.delete(id);
        }
        throw error;
      }
      const stopped = reply && Array.isArray(reply.stopped) ? reply.stopped : [];
      const still = reply && Array.isArray(reply.stopping) ? reply.stopping : [];
      const unknown = reply && Array.isArray(reply.unknown) ? reply.unknown : [];
      if (!reply || reply.agent_id !== id || (!stopped.length && !still.length && !unknown.length)) {
        throw pageRefusal("The Home did not confirm that change.");
      }
      const note = unknown.map((step) => `${text(step.request_id)} ${text(step.outcome)}`.trim()).filter(Boolean).join(", ");
      try { await load(); } catch (error) { if (note) unknownNotes.set(id, note); if (still.length) stopping.add(id); else stopping.delete(id); throw error; }
      if (note) unknownNotes.set(id, note);
      if (still.length) stopping.add(id);
      else stopping.delete(id);
      running.delete(id);
      started.delete(id);
    };
  }

  createButton.addEventListener("click", () => { if (gate === "ready") run(createJob()); });
  allowButton.addEventListener("click", () => { if (gate === "off") run(allowJob()); });
  if (offButton) offButton.addEventListener("click", () => { if (gate === "ready") run(offJob()); });
  retryButton.addEventListener("click", () => run(retry));
  paint();
  return { load: () => run(load) };
}
