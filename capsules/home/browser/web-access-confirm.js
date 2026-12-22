// Home's own box before the passkey that allows addresses. The browser's
// passkey sheet cannot name them, and an app's page is not asked to: Home
// shows exactly the list that the passkey will sign.
export const WEB_ACCESS_OPERATION = "web-access.allow";
const APPS = { wallet: "Wallet", marketplace: "Marketplace" };

/// The addresses to show, or null when this is not a request Home understands.
export function requestedHosts(target, request) {
  const hosts = request?.hosts;
  if (!Object.hasOwn(APPS, target) || Object.keys(request || {}).join() !== "hosts") return null;
  if (!Array.isArray(hosts) || !hosts.length || hosts.length > 64) return null;
  return hosts.every((host) => typeof host === "string" && /^[a-z0-9.:[\]-]{1,253}$/i.test(host)) ? hosts : null;
}

/// True once the person agreed. Escape, Cancel or a box already open is a no.
export function confirmWebAccess(dialog, target, hosts) {
  if (dialog.open) return Promise.resolve(false);
  const part = (name) => dialog.querySelector(`#home-web-access-${name}`);
  part("copy").textContent = hosts.length === 1
    ? `${APPS[target]} asks to use this address:`
    : `${APPS[target]} asks to use these ${hosts.length} addresses:`;
  part("hosts").replaceChildren(...hosts.map((host) => {
    const row = document.createElement("li");
    row.textContent = host;
    return row;
  }));
  return new Promise((resolve) => {
    dialog.returnValue = "";
    part("allow").onclick = () => dialog.close("allow");
    part("cancel").onclick = () => dialog.close("");
    dialog.onclose = () => resolve(dialog.returnValue === "allow");
    dialog.showModal();
  });
}
