// Home's own box beside the passkey that allows addresses. The browser's passkey
// sheet cannot name them, and an app's page is not asked to: Home shows exactly
// the list that the passkey signs. The person pressed the question in the app, so
// the box asks nothing a second time: the passkey is the yes, Cancel is the no.
export const WEB_ACCESS_OPERATION = "web-access.allow";
const APPS = { wallet: "Wallet", marketplace: "Marketplace" };

/// The addresses to show, or null when this is not a request Home understands.
export function requestedHosts(target, request) {
  const hosts = request?.hosts;
  if (!Object.hasOwn(APPS, target) || Object.keys(request || {}).join() !== "hosts") return null;
  if (!Array.isArray(hosts) || !hosts.length || hosts.length > 64) return null;
  return hosts.every((host) => typeof host === "string" && /^[a-z0-9.:[\]-]{1,253}$/i.test(host)) ? hosts : null;
}

/// What `ask(signal)` answers while the box stands there. Escape, Cancel, or a
/// box already open is a no, and a passkey that arrives after it counts nothing.
export async function askWebAccess(dialog, target, hosts, ask) {
  if (dialog.open) throw notAllowed();
  const part = (name) => dialog.querySelector(`#home-web-access-${name}`);
  part("copy").textContent = hosts.length === 1
    ? `${APPS[target]} asks to use this address:`
    : `${APPS[target]} asks to use these ${hosts.length} addresses:`;
  part("hosts").replaceChildren(...hosts.map((host) => {
    const row = document.createElement("li");
    row.textContent = host;
    return row;
  }));
  const question = new AbortController();
  part("cancel").onclick = () => dialog.close();
  dialog.onclose = () => question.abort();
  dialog.showModal();
  try {
    const answer = await ask(question.signal);
    if (question.signal.aborted) throw notAllowed();
    return answer;
  } finally {
    dialog.onclose = null;
    if (!question.signal.aborted) dialog.close();
  }
}

const notAllowed = () => new Error("Web access was not allowed.");
