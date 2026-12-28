import "./yes-no-sheet.js?v=yes-no-sheet-1";
import { isTopQuestion } from "./home-top-question.js";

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
  // Ends on Escape, Close, a person switch and a lock.
  const work = elastosSheet.run(() => stop());
  let generation = 0;
  let stops = 0;
  let shown = "";
  let dismissed = "";
  // Only a passkey session answers. An owner who signed in with a wallet reads that instead.
  let noted = false;
  let previousFocus = null;
  let pendingIds = [];
  // What Home did with the last answer. A failed list read is added to it.
  let saved = "";
  const message = (text) => { status.textContent = text; status.hidden = !text; };
  const hide = () => {
    message(saved = "");
    panel.hidden = true;
    panel.setAttribute("aria-hidden", "true");
    if (previousFocus?.isConnected) previousFocus.focus();
    previousFocus = null;
  };
  function button(parent, label, action, press = () => run(action)) {
    const node = document.createElement("button");
    node.type = "button";
    node.className = "home-prompt-button";
    node.textContent = label;
    node.addEventListener("click", press);
    parent.appendChild(node);
  }
  async function run(action) {
    if (work.busy) return;
    const current = work.begin();
    const controls = [...panel.querySelectorAll("button")].filter((node) => node !== dismiss);
    controls.forEach((node) => { node.disabled = true; });
    saved = "";
    message("Waiting for your answer…");
    try {
      const result = await action(current);
      if (current.live()) {
        message(saved = result);
        shown = "";
      }
    } catch (error) {
      if (current.live()) {
        const detail = error.message || "Home could not save your answer.";
        message(/publisher request (is not waiting|unavailable)/.test(detail)
          ? "This request ended. Start the installation again."
          : `${detail} Try again or cancel.`);
      }
    } finally {
      controls.forEach((node) => { node.disabled = false; });
      if (current.live()) {
        current.done();
        await refresh();
      }
    }
  }
  function identity(parent, row) {
    const name = document.createElement("p");
    if (row.app_name) {
      name.appendChild(elastosSheet.nameNode(row.app_name, document));
    } else {
      name.textContent = "Approved publisher";
    }
    parent.appendChild(name);
    const fingerprint = document.createElement("p");
    fingerprint.className = "home-publisher-fingerprint";
    fingerprint.textContent = `Publisher key: ${row.fingerprint}`;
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
  function appNames(parent, before, apps, after) {
    const line = document.createElement("p");
    elastosSheet.fill(line, [before, ...apps.flatMap((name, at) => [at ? ", " : "", { name }]), after], document);
    parent.appendChild(line);
  }
  async function refresh(open = false) {
    if (!panel || work.busy) return;
    const current = generation;
    try {
      const data = await post("waiting", {});
      if (current !== generation || work.busy) return;
      if (shown.startsWith("error:")) message(saved);
      const requests = data.requests || [];
      pendingIds = requests.map((row) => row.request_id).filter(Boolean);
      const trusted = data.trusted_publishers || [];
      const signIn = data.sign_in || "";
      const key = JSON.stringify([requests, trusted, signIn]);
      if (noted && !signIn) hide();
      noted = Boolean(signIn);
      if (manage) manage.hidden = !(requests.length || trusted.length);
      if (!open && (key === shown || key === dismissed)) return;
      shown = key;
      dismissed = "";
      if (instructions) instructions.hidden = !requests.length;
      const restoreRowFocus = rows.contains(document.activeElement);
      if (title) title.textContent = requests.length || signIn ? "Approve a publisher" : "Publisher approvals";
      if (copy) copy.textContent = signIn ? `A publisher is waiting for your answer. ${signIn}`
        : requests.length
        ? "A publisher requests your approval. Check its key before you approve."
        : trusted.length ? "Home trusts the publishers shown below. Undo removes the saved approval."
        : "Home has no saved publisher approvals.";
      rows.replaceChildren();
      for (const row of requests) {
        const item = document.createElement("section");
        identity(item, row);
        button(item, "Trust publisher", async (current) => {
          const intent = { request_id: row.request_id, did: row.did, fingerprint: row.fingerprint };
          const began = stops;
          const token = await stepUp(OPERATION, intent, { signal: current.signal });
          if (!current.live()) return "";
          await post("approve", { request_id: row.request_id, step_up_token: token });
          pendingIds = pendingIds.filter((id) => id !== row.request_id);
          const done = "Publisher approved. Use Undo approval to remove this trust.";
          // Closed too late: Home did save it, so the same person is told so.
          // Nothing is written after the refresh, when the person may be another.
          if (!current.live() && began === stops && !work.busy) {
            message(saved = done);
            await refresh(true);
          }
          return done;
        });
        button(item, "Cancel", async () => {
          await post("cancel", { request_id: row.request_id });
          return "Publisher request cancelled.";
        });
        rows.appendChild(item);
      }
      for (const row of trusted) {
        const item = document.createElement("section");
        const apps = row.apps || [];
        const undo = async () => {
          await post("revoke", { did: row.did });
          return "Publisher approval removed.";
        };
        // Installed apps stop, so the first press only says which ones.
        const ask = () => {
          if (work.busy) return;
          item.replaceChildren();
          identity(item, row);
          appNames(item, "These apps stop and do not open until you approve this publisher again: ", apps, ". Their saved data stays.");
          button(item, "Keep approval", null, () => { shown = ""; refresh(true); });
          button(item, "Undo and stop the apps", undo);
          item.querySelector("button").focus();
        };
        identity(item, row);
        if (apps.length) appNames(item, "Installed: ", apps, "");
        button(item, "Undo approval", undo, apps.length ? ask : undefined);
        rows.appendChild(item);
      }
      // Keep the result and Close control visible after cancel or undo.
      if (requests.length || signIn || open || !panel.hidden || !status.hidden) {
        if (panel.hidden) {
          previousFocus = document.activeElement;
          panel.hidden = false;
          panel.setAttribute("aria-hidden", "false");
          const cancel = [...rows.querySelectorAll("button")].find((node) => node.textContent === "Cancel");
          (cancel || dismiss).focus();
        } else if (restoreRowFocus) {
          const cancel = [...rows.querySelectorAll("button")].find((node) => node.textContent === "Cancel");
          (cancel || dismiss).focus();
        }
      } else hide();
    } catch (error) {
      if (current === generation && (error.status === 401 || error.status === 403)) { stop(); return; }
      if (current === generation && !work.busy) {
        const detail = `${error.message || "Home is unavailable."} Home will try again.`;
        const key = `error:${detail}`;
        if (manage) manage.hidden = false;
        if (!open && panel.hidden) return;
        if (!open && dismissed === key) return;
        shown = key;
        message(`${saved} ${detail}`.trim());
        if (panel.hidden) {
          previousFocus = document.activeElement;
          panel.hidden = false;
          panel.setAttribute("aria-hidden", "false");
          dismiss.focus();
        }
      }
    }
  }
  manage?.addEventListener("click", () => { if (!work.busy) refresh(true); });
  const refuse = () => {
    generation += 1;
    work.end();
    const ids = pendingIds.slice();
    pendingIds = [];
    dismissed = shown;
    hide();
    for (const request_id of ids) post("cancel", { request_id }).catch(() => {});
  };
  dismiss?.addEventListener("click", () => { refuse(); });
  const onPanelKey = (event) => {
    if (event.key === "Escape") {
      event.stopImmediatePropagation?.();
      refuse();
    }
    if (event.key !== "Tab") return;
    const controls = [...panel.querySelectorAll("button")].filter((node) => !node.disabled);
    const first = controls[0];
    const last = controls.at(-1);
    if (event.shiftKey && document.activeElement === first) { event.preventDefault(); last?.focus(); }
    else if (!event.shiftKey && document.activeElement === last) { event.preventDefault(); first?.focus(); }
  };
  const hostWindow = document.defaultView;
  hostWindow?.addEventListener("keydown", (event) => {
    if (!panel || panel.hidden || !isTopQuestion(panel, document)) return;
    onPanelKey(event);
  });
  // Nothing is sent here: the next person must not answer for this one.
  function stop() {
    generation += 1;
    stops += 1;
    work.end();
    pendingIds = [];
    if (timer !== null) unschedule(timer);
    timer = null;
    shown = dismissed = "";
    noted = false;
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
