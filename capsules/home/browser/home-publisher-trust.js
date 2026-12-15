const BASE = "/api/home/publisher-trust";
const OPERATION = "home.publisher-trust.approve";

// Gateway admission uses these plain-text 403 bodies for a refused Home token.
// Route policy errors (for example resident_name_reserved) keep their own recovery.
export function isHomeGatewayAuthExpired(error) {
  return error?.status === 403 && (
    error.responseBody === "home_page_only"
    || error.responseBody === "Gateway request requires an admitted host and caller"
  );
}

// Dependencies keep this Home-only UI testable without a browser or a passkey device.
export function createPublisherTrustPrompt({
  document,
  post,
  stepUp,
  schedule,
  unschedule,
  fetchJson,
  onAuthExpired,
  onOwnerDenied,
}) {
  const panel = document.querySelector("#home-publisher-trust-prompt");
  const title = document.querySelector("#home-publisher-trust-title");
  const copy = document.querySelector("#home-publisher-trust-copy");
  const rows = document.querySelector("#home-publisher-trust-rows");
  const status = document.querySelector("#home-publisher-trust-status");
  const dismiss = document.querySelector("#home-publisher-trust-dismiss");
  const manage = document.querySelector("#home-publisher-trust-manage");
  const instructions = document.querySelector("#home-publisher-trust-instructions");
  const didInput = document.querySelector("#home-publisher-trust-did");
  const appInput = document.querySelector("#home-publisher-trust-app");
  const ask = document.querySelector("#home-publisher-trust-ask");
  const requestForm = document.querySelector("#home-publisher-trust-request");
  const cidInput = document.querySelector("#home-publisher-trust-cid");
  const startButton = document.querySelector("#home-publisher-trust-start");
  const result = document.querySelector("#home-publisher-trust-result");
  const frame = document.querySelector("#home-publisher-trust-frame");
  const refreshFrame = document.querySelector("#home-publisher-trust-refresh");
  const launchBox = document.querySelector("#home-publisher-trust-launch");
  let timer = null;
  let busy = false;
  let generation = 0;
  let shown = "";
  let dismissed = "";
  let previousFocus = null;
  let trustedCount = 0;
  let residentId = "";
  const message = (text) => { status.textContent = text; status.hidden = !text; };
  const hide = () => {
    message("");
    panel.hidden = true;
    panel.setAttribute("aria-hidden", "true");
    if (previousFocus?.isConnected) previousFocus.focus();
    previousFocus = null;
  };
  function expireAuth() {
    stop();
    if (typeof onAuthExpired === "function") onAuthExpired();
  }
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
      if (current === generation && isHomeGatewayAuthExpired(error)) {
        expireAuth();
        return;
      }
      if (current === generation) {
        const detail = error.message || "";
        if (error.stage === "launch") {
          message(/resident_name_reserved/.test(detail)
            ? "This CID cannot start because its app name is reserved by Home."
            : "This CID cannot start. Check the staged app and try again.");
        } else if (error.stage === "frame") {
          message(`Home could not read the resident frame: ${detail || "request failed."} Use Refresh to try again.`);
        } else {
          const fallback = detail || "Home could not save your answer.";
          message(/publisher request (is not waiting|unavailable)/.test(fallback)
            ? "This publisher request ended. Request it again in Home."
            : `${fallback} Try again or cancel.`);
        }
      }
    } finally {
      // Keep Start locked until Undo's refreshed approval list is applied.
      if (current === generation) await refresh(false, true);
      if (current === generation) {
        busy = false;
        controls.forEach((node) => { node.disabled = false; });
        panel.querySelectorAll("button").forEach((node) => { node.disabled = false; });
      }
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
  async function refresh(open = false, duringAction = false) {
    if (!panel || (busy && !duringAction)) return;
    const current = generation;
    try {
      const data = await post("waiting", {});
      if (current !== generation || (busy && !duringAction)) return;
      if (!duringAction && shown.startsWith("error:")) message("");
      const requests = data.requests || [];
      const trusted = data.trusted_publishers || [];
      trustedCount = trusted.length;
      const key = JSON.stringify([requests, trusted]);
      if (manage) manage.hidden = false;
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
      if (current === generation && isHomeGatewayAuthExpired(error)) {
        expireAuth();
        return;
      }
      if (current === generation && error?.status === 403) {
        stop();
        if (typeof onOwnerDenied === "function") onOwnerDenied();
        return;
      }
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
  function requesterSecretBytes() {
    const bytes = new Uint8Array(32);
    crypto.getRandomValues(bytes);
    let raw = "";
    for (const byte of bytes) raw += String.fromCharCode(byte);
    return btoa(raw).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
  }
  function launchState(name) {
    launchBox?.setAttribute("data-state", name);
  }
  function showText(node, text) {
    if (!node) return;
    node.hidden = !text;
    node.textContent = text;
  }
  function frameNodeText(node) {
    if (!node || typeof node !== "object") return "";
    const parts = [];
    if (Array.isArray(node.spans)) {
      const inline = node.spans
        .map((span) => (typeof span?.text === "string" ? span.text : ""))
        .join("");
      if (inline) parts.push(inline);
    }
    if (typeof node.text === "string" && node.text) parts.push(node.text);
    if (node.kind === "image" && typeof node.resource === "string" && node.resource) {
      parts.push(`[image: ${node.resource}]`);
    }
    if (Array.isArray(node.items)) {
      for (const item of node.items) {
        const text = frameNodeText(item);
        if (text) parts.push(text);
      }
    }
    if (Array.isArray(node.blocks)) {
      for (const child of node.blocks) {
        const text = frameNodeText(child);
        if (text) parts.push(text);
      }
    }
    return parts.join("\n");
  }
  function frameText(body) {
    const lines = [];
    for (const node of Array.isArray(body?.nodes) ? body.nodes : []) {
      const text = frameNodeText(node);
      if (text) lines.push(text);
    }
    return lines.join("\n");
  }
  async function stagedFetch(stage, url, init) {
    try {
      return await fetchJson(url, init);
    } catch (error) {
      error.stage = stage;
      throw error;
    }
  }
  async function readFrame(active) {
    const body = await stagedFetch("frame", "/api/apps/home/frame?app=" + encodeURIComponent(residentId));
    if (!active()) return "";
    const text = frameText(body);
    showText(frame, text);
    if (text) launchState("frame");
    return text;
  }
  function signedOut() {
    if (timer !== null) return false;
    message("Sign in to Home.");
    return true;
  }
  requestForm?.addEventListener("submit", (event) => {
    event.preventDefault();
    ask?.click();
  });
  ask?.addEventListener("click", () => {
    if (signedOut() || busy) return;
    run(async () => {
      const did = didInput?.value.trim() ?? "";
      const appName = appInput?.value.trim() ?? "";
      if (!did || !appName) return "Enter the signer DID and the app name.";
      const secret = requesterSecretBytes();
      await post("request", { requester_secret: secret, did, app_name: appName });
      return "Compare the full DID and the fingerprint with the signing result, then approve.";
    });
  });
  startButton?.addEventListener("click", () => {
    if (signedOut() || busy) return;
    run(async (active) => {
      if (!trustedCount) return "Approve the publisher before starting a staged app.";
      const cid = cidInput?.value.trim() ?? "";
      if (!cid) return "Enter the staged app CID.";
      const body = await stagedFetch("launch", "/api/apps/home/launch/resident", {
        method: "POST",
        body: JSON.stringify({ cid }),
      });
      if (!active()) return "";
      const id = typeof body?.id === "string" ? body.id.trim() : "";
      if (!id || /[\u0000-\u001f]/.test(id)) {
        const error = new Error("invalid resident response");
        error.stage = "launch";
        error.status = 400;
        throw error;
      }
      residentId = id;
      showText(frame, "");
      showText(result, `Resident ${id}`);
      launchState("result");
      const text = await readFrame(active);
      if (!active()) return "";
      return text ? "The app frame is showing." : "Resident started. Use Refresh for its frame.";
    });
  });
  refreshFrame?.addEventListener("click", () => {
    if (signedOut() || busy) return;
    run(async (active) => {
      if (!residentId) return "Start a staged app first.";
      const text = await readFrame(active);
      if (!active()) return "";
      return text ? "Frame updated." : "The frame has no text yet. Use Refresh to try again.";
    });
  });
  launchState("start");
  manage?.addEventListener("click", () => { if (!busy) refresh(true); });
  dismiss?.addEventListener("click", () => { if (!busy) { dismissed = shown; hide(); } });
  panel?.addEventListener("keydown", (event) => {
    if (event.key === "Escape" && !busy) { dismissed = shown; hide(); }
    if (event.key !== "Tab") return;
    const controls = [...panel.querySelectorAll("button, input")].filter((node) => !node.disabled && !node.hidden);
    const first = controls[0];
    const last = controls.at(-1);
    if (!first) return;
    if (event.shiftKey && document.activeElement === first) { event.preventDefault(); last.focus(); }
    else if (!event.shiftKey && document.activeElement === last) { event.preventDefault(); first.focus(); }
  });
  function stop() {
    generation += 1;
    busy = false;
    panel?.querySelectorAll("button").forEach((node) => { node.disabled = false; });
    if (timer !== null) unschedule(timer);
    timer = null;
    trustedCount = 0;
    residentId = "";
    shown = dismissed = "";
    if (didInput) didInput.value = "";
    if (appInput) appInput.value = "";
    if (cidInput) cidInput.value = "";
    showText(result, "");
    showText(frame, "");
    launchState("start");
    rows?.replaceChildren();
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
