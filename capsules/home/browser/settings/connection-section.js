// The owner's choice of the one module that connects this Home. An empty value is the built-in connection.
import "./words.js";
import { moduleName } from "./connections-section.js";
export { moduleName };
const PATH = "/api/apps/system/connection";
const AGAIN = 4000;

/** `several` is told whether the owner switched two connections on, and `showAddresses` whether a module in use has some. */
export function bindConnection(root, fetchJson, shellHeaders, requestPasskeyStepUp,
  several = () => {}, showAddresses = () => {}, { signal, words = elastosWords } = {}) {
  const document = root.ownerDocument || root;
  const builtIn = words.say("system.built_in_connection");
  const directLine = { bundle_cid: "release:direct-line", name: words.say("system.direct_line"), publisher_did: "" };
  function reason(error) {
    try { return words.say.again(JSON.parse(error.detail).error || ""); } catch { return ""; }
  }

  const section = root.querySelector("#connection");
  const choice = section.querySelector("select");
  const save = section.querySelector("[data-connection=save]");
  const remove = section.querySelector("[data-connection=remove]");
  const now = section.querySelector("[data-connection=now]");
  const problem = section.querySelector("[data-connection=problem]");
  const warning = section.querySelector("[data-connection=warning]");
  const forget = section.querySelector("[data-connection=forget]");
  const pass = section.querySelector("[data-connection=pass]");
  const status = section.querySelector("[role=status]");
  let view = null;
  let timer;
  let stale = false;
  // Only the newest answer is shown.
  let newest = 0;

  // A saved Direct line still belongs to ElastOS when this program cannot load it.
  const moduleFor = (cid) => view.modules.find((entry) => entry.bundle_cid === cid)
    ?? (cid === directLine.bundle_cid ? directLine : null);
  const named = (cid) => {
    const module = moduleFor(cid);
    if (!module) return words.say("system.a_module_that_is_no_longer_approved");
    if (!module.publisher_did) return words.say("system.name_comes_with_elastos", { name: module.name });
    return words.say("system.name_publisher_publisher_did", { name: moduleName(module), publisher_did: module.publisher_did.replace(/^did:key:/, "").slice(0, 16) });
  };
  const changed = () => {
    // A saved choice that cannot be read shows as built-in and is saved anew. A module can be tried again.
    const retry = view.problem && !view.restart_needed && (view.supported || choice.value === "");
    save.disabled = choice.value === (view.chosen ?? "") && !retry;
    warning.hidden = choice.value === "";
    // The module that comes with ElastOS is a part of it, as its programs are.
    const selected = moduleFor(choice.value);
    remove.hidden = warning.hidden || (selected !== null && !selected.publisher_did);
    // What stands here is about the module that is selected now.
    const its = selected?.pass;
    pass.hidden = !its;
    pass.textContent = !its ? "" : its.held === true ? words.say("system.its_pass_is_in_your_wallet")
      : its.held === false ? words.say("system.its_pass_is_not_in_your_wallet") : words.say("system.home_does_not_know_whether_its_pass_is_in");
  };
  function show(next, background = false) {
    const previous = view;
    stale = false;
    // What the owner picked and has not saved stays, if it can still be picked.
    const picked = view && choice.value !== (view.chosen ?? "") ? choice.value : null;
    view = next;
    const missing = view.chosen && !view.modules.some((entry) => entry.bundle_cid === view.chosen);
    const known = view.supported ? view.modules.map((entry) => entry.bundle_cid) : [];
    const values = ["", ...known, ...(missing || (view.chosen && !view.supported) ? [view.chosen] : [])];
    choice.replaceChildren(...values.map((cid) => {
      const option = document.createElement("option");
      option.value = cid;
      option.textContent = cid ? named(cid) : builtIn;
      return option;
    }));
    choice.value = values.includes(picked) ? picked : view.chosen ?? "";
    now.textContent = view.in_use ? named(view.in_use) : view.problem ? words.say("system.not_connected") : builtIn;
    problem.hidden = !view.problem;
    // With two connections these words are about this one only, so they are true with and without a second one in use.
    const [meanwhile, again] = view.several
      ? [words.say("system.your_home_reaches_nobody_by_this_connection"), words.say("system.to_replace_it")]
      : [words.say("system.your_home_works_but_it_cannot_reach_other"), words.say("system.to_connect_again")];
    problem.textContent = view.problem
      ? `${words.say.again(view.problem)} ${meanwhile}${view.restart_needed ? "" : ` ${words.say("system.again_choose_the_built_in_connection_and", { again })}`}` : "";
    forget.hidden = !view.addresses_unread;
    status.textContent = view.restart_needed ? words.say("system.restart_home_to_use_your_choice")
      : view.supported ? "" : words.say.again(view.unsupported);
    changed();
    if (!background || previous?.several !== view.several) several(view.several === true);
    if (!background || previous?.addresses !== view.addresses) showAddresses(view.addresses === true);
  }
  choice.onchange = changed;
  async function change(work) {
    if (signal?.aborted || choice.disabled || !view) return;
    newest += 1;
    choice.disabled = save.disabled = remove.disabled = forget.disabled = true;
    try {
      const answer = await work();
      if (!signal?.aborted) show(answer);
    } catch (error) {
      if (signal?.aborted) return;
      status.textContent = reason(error) || words.say("system.home_did_not_save_the_change_try_again");
      if (view.restart_needed) {
        const saved = view.chosen ? named(view.chosen) : builtIn;
        status.textContent += ` ${words.say("system.after_the_next_restart")}: ${saved}`;
      }
      changed();
    } finally {
      if (!signal?.aborted) {
        choice.disabled = remove.disabled = forget.disabled = false;
        follow();
      }
    }
  }
  remove.onclick = () => change(() => fetchJson(`${PATH}/remove`, {
    method: "POST", headers: shellHeaders({ "content-type": "application/json" }),
    body: JSON.stringify({ bundle_cid: choice.value }),
  }));
  forget.onclick = () => change(() => fetchJson(`${PATH}/addresses/forget`, {
    method: "POST", headers: shellHeaders({ "content-type": "application/json" }), body: "{}",
  }));
  save.onclick = () => change(async () => {
    const intent = { bundle_cid: choice.value || null };
    if (intent.bundle_cid) status.textContent = words.say("system.confirm_the_module_with_your_passkey");
    const stepUpToken = intent.bundle_cid ? await requestPasskeyStepUp("system.connection.set", intent) : "";
    return fetchJson(PATH, {
      method: "POST", headers: shellHeaders({ "content-type": "application/json" }),
      body: JSON.stringify({ ...intent, step_up_token: stepUpToken }),
    });
  });
  // Home can stop a module even when it has no address list to follow.
  function follow() {
    clearTimeout(timer);
    if (signal?.aborted || !section.isConnected || section.hidden) return;
    timer = setTimeout(() => {
      if (signal?.aborted || !section.isConnected || section.hidden) return;
      if (document.hidden || section.offsetParent === null) follow();
      else load(true);
    }, AGAIN);
  }
  async function load(background = false) {
    if (signal?.aborted || choice.disabled) return;
    clearTimeout(timer);
    const own = ++newest;
    try {
      const answer = await fetchJson(PATH, { headers: shellHeaders() });
      if (own !== newest) return;
      // Leave an open selector and the result of the owner's last action alone.
      section.hidden = false;
      if (!background || stale || JSON.stringify(answer) !== JSON.stringify(view)) show(answer, background);
    } catch (error) {
      if (own !== newest) return;
      // Only a no of Home hides this. A look that failed keeps what was known.
      section.hidden = [401, 403, 404].includes(error.status);
      if (section.hidden) {
        several(false);
        showAddresses(false);
      }
      stale = true;
      status.textContent = reason(error) || words.say("system.home_could_not_look_just_now_what_stands_here");
    } finally {
      if (own === newest) follow();
    }
  }
  signal?.addEventListener("abort", () => {
    newest += 1;
    clearTimeout(timer);
    section.hidden = true;
    choice.disabled = remove.disabled = forget.disabled = false;
    choice.onchange = save.onclick = remove.onclick = forget.onclick = null;
  }, { once: true });
  return load;
}
