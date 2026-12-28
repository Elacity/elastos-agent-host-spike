// Marketplace asks for an address only when Home refuses it. Home names the
// addresses; this page only puts them in a sentence and carries the owner's yes.
const PATH = "/api/apps/marketplace/web-access";

const LIST_FULL = "The list of allowed addresses is full. Remove one in System > Models > Web access, then try again.";
const NOT_A_NAME = "Home can allow names like example.com, but not an address with brackets or colons. Nothing was changed.";
const PUBLISHERS_FULL = "Home can use 16 publisher addresses. Remove one first, in System > Models > Web access.";

/// What to say when an address was not added.
export function notAllowedText(error) {
  return [LIST_FULL, NOT_A_NAME, PUBLISHERS_FULL].includes(error?.message)
    ? error.message
    : "Nothing was changed. Confirm with an owner's passkey to allow this.";
}

/// Throws unless Home now allows every address that was asked for.
export function requireSaved(response) {
  if (response.status === 400) throw new Error(NOT_A_NAME);
  if (response.status === 409) throw new Error(LIST_FULL);
  if (response.status === 422) throw new Error(PUBLISHERS_FULL);
  if (!response.ok) throw new Error("not saved");
}

export function joinNames(names) {
  const unique = [...new Set(names)];
  return unique.length < 2
    ? unique.join("")
    : `${unique.slice(0, -1).join(", ")} and ${unique.at(-1)}`;
}

/// What to ask for, or null when Home allows everything Marketplace needs.
export function webAccessRequest(answer) {
  const needs = Array.isArray(answer?.needs) ? answer.needs : [];
  const items = needs.filter((need) => need.purpose === "items").map((need) => need.host);
  const purchases = needs.filter((need) => need.purpose === "purchases").map((need) => need.host);
  const apps = needs.filter((need) => need.purpose === "apps").map((need) => need.host);
  const hosts = [...new Set([...items, ...purchases, ...apps])];
  if (!hosts.length) return null;
  const canAllow = answer.can_allow === true;
  const wants = [
    ...(items.length ? [`show other people's items from ${joinNames(items)}`] : []),
    ...(purchases.length ? [`check prices and purchases at ${joinNames(purchases)}`] : []),
    ...(apps.length ? [`get apps from ${joinNames(apps)}`] : []),
  ];
  // Titles and covers come from Homes that hold them, not from these addresses.
  const seen = items.length ? " Homes that offer these items, and the ElastOS publisher's server, can see which ones you look at." : "";
  return {
    hosts,
    canAllow,
    // Whether the items and the channel list wait for this permission. If not, a failed read can be tried again.
    items: items.length > 0,
    text: canAllow
      ? `Marketplace needs your permission to ${wants.join(", and to ")}.${seen}`
      : "Marketplace cannot check items and purchases yet. An owner of this Home can allow it in Marketplace.",
  };
}

export function createWebAccess({ getHomeToken, parentOrigin }) {
  // Home renews the token while the page is open, so it is read for each use.
  const headers = () => ({ accept: "application/json", "x-elastos-home-token": getHomeToken() });

  async function load() {
    const response = await fetch(PATH, { headers: headers() });
    if (!response.ok) throw new Error("unavailable");
    return webAccessRequest(await response.json());
  }

  async function allow(hosts) {
    const stepUpToken = await requestPasskey("web-access.allow", { hosts });
    const response = await fetch(PATH, {
      method: "POST",
      headers: { ...headers(), "content-type": "application/json" },
      body: JSON.stringify({ hosts, step_up_token: stepUpToken }),
    });
    requireSaved(response);
  }

  function requestPasskey(operation, request) {
    const homeToken = getHomeToken();
    if (!homeToken || window.top === window || !parentOrigin) {
      return Promise.reject(new Error("Open Marketplace from Home to verify your passkey."));
    }
    const requestId = window.crypto?.randomUUID?.()
      || `passkey-${Date.now()}-${Math.random().toString(16).slice(2)}`;
    return new Promise((resolve, reject) => {
      const finish = (settle, value) => {
        window.clearTimeout(timeout);
        window.removeEventListener("message", onResult);
        settle(value);
      };
      const timeout = window.setTimeout(
        () => finish(reject, new Error("Passkey verification timed out.")), 120_000);
      const onResult = (event) => {
        const result = event.data;
        if (event.source !== window.top || event.origin !== parentOrigin
          || result?.type !== "elastos.home.passkey-step-up.result/v1" || result.requestId !== requestId) return;
        if (typeof result.stepUpToken === "string" && result.stepUpToken) finish(resolve, result.stepUpToken);
        else finish(reject, new Error("Passkey verification failed."));
      };
      window.addEventListener("message", onResult);
      window.top.postMessage({
        type: "elastos.home.passkey-step-up.request/v1", requestId, homeToken, operation, request,
      }, parentOrigin);
    });
  }

  return { load, allow };
}
