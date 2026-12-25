// The owner's choice of the one module that connects this Home. An empty value is the built-in connection.
const PATH = "/api/apps/system/connection";
const BUILT_IN = "Built-in connection";

function reason(error) {
  try { return JSON.parse(error.detail).error || ""; } catch { return ""; }
}

export function bindConnection(document, fetchJson, shellHeaders, requestPasskeyStepUp) {
  const section = document.querySelector("#connection");
  const choice = section.querySelector("select");
  const save = section.querySelector("[data-connection=save]");
  const remove = section.querySelector("[data-connection=remove]");
  const now = section.querySelector("[data-connection=now]");
  const problem = section.querySelector("[data-connection=problem]");
  const warning = section.querySelector("[data-connection=warning]");
  const status = section.querySelector("[role=status]");
  let view = null;

  const named = (cid) => {
    const module = view.modules.find((entry) => entry.bundle_cid === cid);
    if (!module) return "A module that is no longer approved";
    return `${module.name} (publisher ${module.publisher_did.replace(/^did:key:/, "").slice(0, 16)}…)`;
  };
  const changed = () => {
    // A saved choice that cannot be read shows as built-in and is saved anew. A module can be tried again.
    save.disabled = choice.value === (view.chosen ?? "") && !view.problem;
    warning.hidden = remove.hidden = choice.value === "";
  };
  function show(next) {
    view = next;
    const missing = view.chosen && !view.modules.some((entry) => entry.bundle_cid === view.chosen);
    const known = view.supported ? view.modules.map((entry) => entry.bundle_cid) : [];
    const values = ["", ...known, ...(missing || (view.chosen && !view.supported) ? [view.chosen] : [])];
    choice.replaceChildren(...values.map((cid) => {
      const option = document.createElement("option");
      option.value = cid;
      option.textContent = cid ? named(cid) : BUILT_IN;
      return option;
    }));
    choice.value = view.chosen ?? "";
    now.textContent = view.in_use ? named(view.in_use) : view.problem ? "Not connected" : BUILT_IN;
    problem.hidden = !view.problem;
    problem.textContent = view.problem
      ? `${view.problem} Your Home works, but it cannot reach other people.${view.restart_needed ? "" : " To connect again, choose the built-in connection and restart Home."}` : "";
    status.textContent = view.restart_needed ? "Restart Home to use your choice."
      : view.supported ? "" : "The ElastOS program on this computer cannot load connection modules.";
    changed();
  }
  choice.onchange = changed;
  async function change(work) {
    choice.disabled = save.disabled = remove.disabled = true;
    try {
      show(await work());
    } catch (error) {
      status.textContent = reason(error) || "Home did not save the change. Try again.";
      save.disabled = false;
    } finally {
      choice.disabled = remove.disabled = false;
    }
  }
  remove.onclick = () => change(() => fetchJson(`${PATH}/remove`, {
    method: "POST", headers: shellHeaders({ "content-type": "application/json" }),
    body: JSON.stringify({ bundle_cid: choice.value }),
  }));
  save.onclick = () => change(async () => {
    const intent = { bundle_cid: choice.value || null };
    if (intent.bundle_cid) status.textContent = "Confirm the module with your passkey.";
    const stepUpToken = intent.bundle_cid ? await requestPasskeyStepUp("system.connection.set", intent) : "";
    return fetchJson(PATH, {
      method: "POST", headers: shellHeaders({ "content-type": "application/json" }),
      body: JSON.stringify({ ...intent, step_up_token: stepUpToken }),
    });
  });
  return async () => {
    if (choice.disabled) return;
    try {
      show(await fetchJson(PATH, { headers: shellHeaders() }));
      section.hidden = false;
    } catch (error) {
      section.hidden = error.status !== 503;
      if (error.status === 503) status.textContent = reason(error);
    }
  };
}
