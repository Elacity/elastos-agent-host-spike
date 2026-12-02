const BASE = "/api/home/publisher-trust";
const OPERATION = "home.publisher-trust.approve";

// Dependencies keep this Home-only UI testable without a browser or a passkey device.
export function createPublisherTrustPrompt({ document, post, stepUp, schedule, unschedule }) {
  const panel = document.querySelector("#home-publisher-trust-prompt");
  const title = document.querySelector("#home-publisher-trust-title");
  const copy = document.querySelector("#home-publisher-trust-copy");
  const rows = document.querySelector("#home-publisher-trust-rows");
  const status = document.querySelector("#home-publisher-trust-status");
  const dismiss = document.querySelector("#home-publisher-trust-dismiss");
  const manage = document.querySelector("#home-publisher-trust-manage");
  const instructions = document.querySelector("#home-publisher-trust-instructions");
  let timer = null;
  let busy = false;
  let generation = 0;
  let shown = "";
  let dismissed = "";
  let previousFocus = null;
  const message = (text) => { status.textContent = text; status.hidden = !text; };
  const hide = () => {
    message("");
    panel.hidden = true;
    panel.setAttribute("aria-hidden", "true");
    if (previousFocus?.isConnected) previousFocus.focus();
    previousFocus = null;
  };
  function button(parent, label, action) {
    const node = document.createElement("button");
    node.type = "button";
    node.className = "home-prompt-button";
    node.textContent = label;
    node.addEventListener("click", () => run(action));
    parent.appendChild(node);
  }
  async function run(action) {
    if (busy) return;
    busy = true;
    const current = generation;
    const controls = [...panel.querySelectorAll("button")];
    controls.forEach((node) => { node.disabled = true; });
    message("Waiting for your answer…");
    try {
      const result = await action(() => current === generation);
      if (current === generation) {
        message(result);
        shown = "";
      }
    } catch (error) {
      if (current === generation) {
        const detail = error.message || "Home could not save your answer.";
        message(/publisher request (is not waiting|unavailable)/.test(detail)
          ? "This publisher request ended. Start it again in your terminal."
          : `${detail} Try again or cancel.`);
      }
    } finally {
      busy = false;
      controls.forEach((node) => { node.disabled = false; });
      if (current === generation) await refresh();
    }
  }
  function identity(parent, row) {
    const name = document.createElement("p");
    name.textContent = row.app_name || "Approved publisher";
    parent.appendChild(name);
    const fingerprint = document.createElement("p");
    fingerprint.className = "home-publisher-fingerprint";
    fingerprint.textContent = `Fingerprint: ${row.fingerprint}`;
    parent.appendChild(fingerprint);
    const did = document.createElement("p");
    did.className = "home-publisher-did";
    did.textContent = row.did;
    parent.appendChild(did);
    if (row.app_name) {
      const label = document.createElement("p");
      label.textContent = "App name supplied by the requester (unverified).";
      parent.appendChild(label);
    }
  }
  async function refresh(open = false) {
    if (!panel || busy) return;
    const current = generation;
    try {
      const data = await post("waiting", {});
      if (current !== generation || busy) return;
      if (shown.startsWith("error:")) message("");
      const requests = data.requests || [];
      const trusted = data.trusted_publishers || [];
      const key = JSON.stringify([requests, trusted]);
      if (manage) manage.hidden = !(requests.length || trusted.length);
      if (!open && (key === shown || key === dismissed)) return;
      shown = key;
      dismissed = "";
      if (instructions) instructions.hidden = !requests.length;
      const restoreRowFocus = rows.contains(document.activeElement);
      if (title) title.textContent = requests.length ? "Approve a publisher" : "Publisher approvals";
      if (copy) copy.textContent = requests.length
        ? "A publisher requests your approval. Check its key before you approve."
        : trusted.length ? "Home trusts the publishers shown below. Undo removes the saved approval."
        : "Home has no saved publisher approvals.";
      rows.replaceChildren();
      for (const row of requests) {
        const item = document.createElement("section");
        identity(item, row);
        button(item, "Trust publisher", async (active) => {
          const intent = { request_id: row.request_id, did: row.did, fingerprint: row.fingerprint };
          const token = await stepUp(OPERATION, intent);
          if (!active()) return "";
          await post("approve", { request_id: row.request_id, step_up_token: token });
          return "Publisher approved. Use Undo approval to remove this trust.";
        });
        button(item, "Cancel", async () => {
          await post("cancel", { request_id: row.request_id });
          return "Publisher request cancelled.";
        });
        rows.appendChild(item);
      }
      for (const row of trusted) {
        const item = document.createElement("section");
        identity(item, row);
        button(item, "Undo approval", async () => {
          await post("revoke", { did: row.did });
          return "Publisher approval removed.";
        });
        rows.appendChild(item);
      }
      // Keep the result and Close control visible after cancel or undo.
      if (requests.length || open || !panel.hidden || !status.hidden) {
        if (panel.hidden) {
          previousFocus = document.activeElement;
          panel.hidden = false;
          panel.setAttribute("aria-hidden", "false");
          (rows.querySelector("button") || dismiss).focus();
        } else if (restoreRowFocus) (rows.querySelector("button") || dismiss).focus();
      } else hide();
    } catch (error) {
      if (current === generation && (error.status === 401 || error.status === 403)) { stop(); return; }
      if (current === generation) {
        const detail = `${error.message || "Home is unavailable."} Home will try again.`;
        const key = `error:${detail}`;
        if (manage) manage.hidden = false;
        if (!open && panel.hidden) return;
        if (!open && dismissed === key) return;
        shown = key;
        message(detail);
        if (panel.hidden) {
          previousFocus = document.activeElement;
          panel.hidden = false;
          panel.setAttribute("aria-hidden", "false");
          dismiss.focus();
        }
      }
    }
  }
  manage?.addEventListener("click", () => { if (!busy) refresh(true); });
  dismiss?.addEventListener("click", () => { if (!busy) { dismissed = shown; hide(); } });
  panel?.addEventListener("keydown", (event) => {
    if (event.key === "Escape" && !busy) { dismissed = shown; hide(); }
    if (event.key !== "Tab") return;
    const controls = [...panel.querySelectorAll("button")].filter((node) => !node.disabled);
    const first = controls[0];
    const last = controls.at(-1);
    if (event.shiftKey && document.activeElement === first) { event.preventDefault(); last?.focus(); }
    else if (!event.shiftKey && document.activeElement === last) { event.preventDefault(); first?.focus(); }
  });
  function stop() {
    generation += 1;
    if (timer !== null) unschedule(timer);
    timer = null;
    shown = dismissed = "";
    if (manage) manage.hidden = true;
    if (panel) { message(""); hide(); }
  }
  return {
    refresh,
    start() {
      if (!panel || timer !== null) return;
      generation += 1;
      refresh();
      timer = schedule(() => refresh(), 2000);
    },
    stop,
  };
}

export function publisherTrustPost(fetchJson) {
  return (action, body, options = {}) => fetchJson(`${BASE}/${action}`, { method: "POST", body: JSON.stringify(body), ...options });
}
