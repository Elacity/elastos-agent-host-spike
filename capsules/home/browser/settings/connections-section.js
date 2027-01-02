// Advanced: a second connection beside the first, which of the two carries messages, and which one each message used.
// There only while the owner switched it on (docs/SEVERAL_CONNECTIONS.md).
import "./words.js";
const PATH = "/api/apps/system/connections";
const BUILT_IN = "built-in";

export function moduleName(module) {
  return module.version ? `${module.name} ${module.version} · …${module.bundle_cid.slice(-10)}` : module.name;
}

function reason(error, words) {
  try { return words.say.again(JSON.parse(error.detail).error || ""); } catch { return ""; }
}

/** What Home calls a connection. */
export function connectionName(view, id, words = elastosWords) {
  if (id === BUILT_IN) return words.say("system.built_in_connection");
  const module = view.modules.find((entry) => entry.bundle_cid === id);
  return module ? moduleName(module) : words.say("system.a_module_that_is_no_longer_approved");
}

const appName = (id, words) => id === "chat-room" ? words.say("system.chat") : id;

/** The choices for a message: first one and then the other, or only one. */
export function choices(view, words = elastosWords) {
  const [one, other] = [view.first, view.second];
  const text = (first, second) => words.say("system.connection_name_then_connection_name2", { connectionName: connectionName(view, first, words), connectionName2: connectionName(view, second, words) });
  return [
    { value: JSON.stringify({ connection: one, only: false }), text: text(one, other) },
    { value: JSON.stringify({ connection: other, only: false }), text: text(other, one) },
    { value: JSON.stringify({ connection: one, only: true }), text: words.say("system.only_connection_name", { connectionName: connectionName(view, one, words) }) },
    { value: JSON.stringify({ connection: other, only: true }), text: words.say("system.only_connection_name", { connectionName: connectionName(view, other, words) }) },
  ];
}

/** What became of one message, in one line. */
export function messageLine(view, message, time, words = elastosWords) {
  time ??= new Date(message.at * 1000).toLocaleTimeString(words.locale(), { hour: "2-digit", minute: "2-digit" });
  const who = message.person || words.say("system.somebody_who_is_no_longer_a_contact");
  const by = message.connection && connectionName(view, message.connection, words);
  const became = {
    arrived: words.say("system.arrived_by_by", { by }),
    refused: words.say("system.was_refused_by_the_other_home_by_by", { by }),
    unknown: words.say("system.was_sent_by_by_no_answer_yet", { by }),
    not_sent: words.say("system.is_not_sent_yet"),
  }[message.became];
  const instead = message.instead_of
    ? words.say("system.connection_gave_no_answer", { connection: connectionName(view, message.instead_of, words) }) : "";
  return words.say("system.time_app_name_to_who_became_instead", { time, appName: appName(message.app, words), who, became, instead });
}

export function bindConnections(root, fetchJson, shellHeaders, requestPasskeyStepUp, { signal, words = elastosWords } = {}) {
  const document = root.ownerDocument || root;
  const part = root.querySelector("#connections");
  const at = (name) => part.querySelector(`[data-connections=${name}]`);
  const second = at("second"), open = at("open"), close = at("close"), warning = at("warning");
  const problem = at("problem"), status = at("status"), rules = at("rules"), messages = at("messages");
  const everything = at("everything");
  const alone = root.querySelector("#connection-alone"), beside = root.querySelector("#connection-beside");
  let view = null;
  let busy = false;
  let newest = 0;
  const selectors = [];
  function clearRules() {
    for (const select of selectors) select.onchange = null;
    selectors.length = 0;
    everything.onchange = null;
  }

  const option = (value, text) => {
    const made = document.createElement("option");
    made.value = value;
    made.textContent = text;
    return made;
  };
  const changed = () => {
    open.disabled = busy || !second.value || second.value === view.second_in_use;
    warning.hidden = !second.value || second.value === BUILT_IN;
  };
  const waits = (rule) => rule?.only && ![view.first, view.second_in_use].includes(rule.connection);
  /** One line: whom the choice is for, and the choice. */
  function chooser(select, rule, none) {
    const offered = choices(view, words);
    const saved = rule && JSON.stringify({ connection: rule.connection, only: rule.only });
    select.replaceChildren(...(none ? [option("", none)] : []), ...offered.map((entry) => option(entry.value, entry.text)));
    select.value = saved || (none ? "" : offered[0].value);
    select.disabled = busy;
  }
  function line(label, entry, change) {
    const row = document.createElement("label");
    row.className = "pc2-card-row connections-choice";
    const name = document.createElement("span");
    name.className = "pc2-card-label";
    name.textContent = waits(entry.rule) ? words.say("system.label_messages_wait_this_connection_is_not_in", { label }) : label;
    const select = document.createElement("select");
    select.className = "pc2-input";
    chooser(select, entry.rule, words.say("system.as_for_everything"));
    selectors.push(select);
    select.onchange = () => save({ ...change, rule: select.value ? JSON.parse(select.value) : null });
    row.append(name, select);
    return row;
  }
  function show(next, preservePick = true) {
    const picked = preservePick && view && second.value !== (view.second ?? "") ? second.value : null;
    view = next;
    const known = view.supported ? view.modules.map((entry) => entry.bundle_cid) : [];
    const offered = [BUILT_IN, ...known].filter((id) => id !== view.first);
    if (view.second && !offered.includes(view.second)) offered.push(view.second);
    second.replaceChildren(option("", words.say("system.none")), ...offered.map((id) => option(id, connectionName(view, id, words))));
    second.value = picked === "" || offered.includes(picked) ? picked : view.second ?? "";
    second.disabled = busy;
    alone.hidden = Boolean(view.second_in_use);
    beside.hidden = !view.second_in_use;
    beside.textContent = view.second_in_use ? ` ${words.say("system.and_connection_name", { connectionName: connectionName(view, view.second_in_use, words) })}` : "";
    // A saved choice that cannot be read names no second connection. The way back saves a new one.
    close.hidden = !view.second && !view.problem;
    close.disabled = busy;
    problem.hidden = !view.problem;
    problem.textContent = view.problem ? words.say.again(view.problem) : "";
    rules.hidden = !view.second;
    clearRules();
    if (view.second) {
      chooser(everything, view.everything, "");
      everything.onchange = () => save({ change: "everything", rule: JSON.parse(everything.value) });
      at("apps").replaceChildren(...view.apps.map((app) => line(appName(app.id, words), app, { change: "app", app: app.id })));
      at("people").replaceChildren(...view.people.map((person) => line(person.name, person, { change: "person", person: person.id })));
      at("nobody").hidden = view.people.length > 0;
    }
    messages.replaceChildren(...view.messages.map((message) => {
      const item = document.createElement("li");
      item.textContent = messageLine(view, message, undefined, words);
      return item;
    }));
    at("none").hidden = view.messages.length > 0;
    changed();
  }
  second.onchange = changed;
  const more = at("more"), body = at("body");
  more.onclick = () => {
    body.hidden = !body.hidden;
    more.setAttribute("aria-expanded", String(!body.hidden));
  };
  async function work(change, done, preservePick = false) {
    if (signal?.aborted || busy || !view) return;
    const own = ++newest;
    busy = true;
    show(view);
    let result = done;
    let next = view;
    try {
      next = await change();
    } catch (error) {
      result = reason(error, words) || words.say("system.home_did_not_save_the_change_try_again");
    }
    if (own === newest) {
      busy = false;
      show(next, preservePick);
      status.textContent = result;
    }
  }
  const post = (body) => fetchJson(PATH, {
    method: "POST", headers: shellHeaders({ "content-type": "application/json" }), body: JSON.stringify(body),
  });
  const save = (change) => work(() => post(change), words.say("system.saved_it_counts_from_the_next_message_on"), true);
  open.onclick = () => {
    const intent = { connection: second.value };
    return work(async () => {
      status.textContent = words.say("system.confirm_the_second_connection_with_your");
      const stepUpToken = await requestPasskeyStepUp("system.connections.second", intent);
      return fetchJson(PATH, {
        method: "POST", headers: shellHeaders({ "content-type": "application/json" }),
        body: JSON.stringify({ change: "second", ...intent, step_up_token: stepUpToken }),
      });
    }, words.say("system.the_second_connection_is_in_use"));
  };
  close.onclick = () => work(() => post({ change: "second", connection: null }), words.say("system.your_home_uses_one_connection_again"));

  function hide() {
    newest += 1;
    busy = false;
    view = null;
    part.hidden = true;
    alone.hidden = false;
    beside.hidden = true;
    beside.textContent = "";
    body.hidden = true;
    more.setAttribute("aria-expanded", "false");
    clearRules();
  }
  signal?.addEventListener("abort", () => {
    hide();
    second.onchange = more.onclick = open.onclick = close.onclick = null;
  }, { once: true });

  return async (several) => {
    if (signal?.aborted) return;
    if (!several) return hide();
    if (busy) return;
    const own = ++newest;
    try {
      const answer = await fetchJson(PATH, { headers: shellHeaders() });
      if (own !== newest) return;
      show(answer);
      status.textContent = "";
      part.hidden = false;
    } catch (error) {
      if (own !== newest) return;
      if (error.status !== 503) return hide();
      part.hidden = false;
      status.textContent = reason(error, words) || words.say("system.home_could_not_look_just_now_what_stands_here");
    }
  };
}
