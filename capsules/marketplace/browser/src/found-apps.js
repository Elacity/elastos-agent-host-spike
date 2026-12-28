// Apps that other people published and this Home found. Home checks and signs
// nothing here: Runtime verified each announcement, and checks the app again
// when it is installed.
const LIST = "/api/apps/marketplace/capsules";

export function foundApps(body) {
  const rows = Array.isArray(body?.capsules) ? body.capsules : [];
  return rows
    .filter((row) => row && typeof row.bundle_cid === "string" && typeof row.name === "string" && row.announcement)
    .map((row) => ({
      // Two publishers can offer the very same files, so the offer is named by both.
      id: `found:${row.publisher_did}:${row.bundle_cid}`,
      cid: row.bundle_cid,
      name: row.name,
      version: String(row.version || ""),
      description: String(row.description || "The publisher gave no description."),
      publisher: String(row.publisher_did || ""),
      fingerprint: String(row.publisher_fingerprint || ""),
      trusted: row.trust_state === "trusted",
      asked: row.trust_state === "asked",
      installState: String(row.install_state || "available"),
      asks: sentences(row.human_asks, "It asks for nothing."),
      // The app opens only for a person who holds its pass.
      paid: Boolean(row.access),
      announcement: row.announcement,
    }));
}

function sentences(text, none) {
  const lines = String(text || "").split("\n").map((line) => line.replace(/^[\s•-]+/, "").trim()).filter(Boolean);
  return lines.length ? lines : [none];
}

// "Open" belongs to the installed app itself, so a found app has no button then.
export function foundAction(app) {
  if (app.installState === "installed") return "";
  return app.installState === "update" ? "Update" : "Install";
}

export async function readFoundApps({ fetch, token }) {
  const response = await fetch(LIST, { headers: { "x-elastos-home-token": token }, signal: AbortSignal.timeout(6e4) });
  if (!response.ok) throw new Error("Published apps are not available right now.");
  const body = await response.json();
  // Other Homes repeat their offers only now and then. A Home without a way to them waits for nothing.
  return { apps: foundApps(body), looking: body?.looking === true && body.other_homes !== false };
}

const REFUSALS = {
  offer_ended: "This app is no longer offered.",
  invalid_announcement: "This offer is not what its publisher announced. The app was not installed.",
  announcement_manifest_mismatch: "This app is not what its publisher announced. It was not installed.",
  publisher_mismatch: "Someone else signed this app. It was not installed.",
  resident_name_reserved: "Home keeps this name for its own apps, like every name that starts with “home” or “wallet”. The app was not installed.",
  installed_from_another_publisher: "This app is installed from another publisher. Remove that one first. Its saved data stays.",
  install_store_full: "This Home has no room for another app. Remove one first.",
  publisher_not_reached: "The app was not installed. Its publisher may be offline. Try again later.",
  publisher_busy: "The publisher's Home is busy. The app was not installed. Try again later.",
  transfer_failed: "The app did not arrive completely. It was not installed. Try again later.",
  app_requires_bus_v2: "This app was made for an older version of Home. It was not installed.",
  app_cannot_open: "This app cannot open on this Home. It was not installed.",
};

/** Why Home does not take an app, from its answer. */
export function installRefusal(body) {
  return REFUSALS[body?.code] || body?.message
    || "The app was not installed. Something went wrong on this Home. Try again later.";
}

// An owner who signed in with a wallet is told to use the passkey. Anybody else is not the owner.
const ownerOnly = (body, words) => body.code === "passkey_sign_in" && body.message ? body.message : words;

// What happened, and whether the page should keep asking for the owner's answer.
export async function installFoundApp({ fetch, token, app }) {
  const response = await fetch(`${LIST}/install`, {
    method: "POST",
    headers: { "x-elastos-home-token": token, "content-type": "application/json" },
    body: JSON.stringify(app.announcement),
  });
  const body = await response.json().catch(() => ({}));
  if (response.ok) {
    return { done: true, message: `${app.name} is installed.` };
  }
  if (body.code === "publisher_trust_required") {
    return { waiting: true, message: "Home asks if you trust this publisher. The app installs when you agree. Keep Marketplace open." };
  }
  if (body.code === "app_update_pending") {
    return { done: true, message: "This version asks for more. Review it in Inbox. The version you have stays." };
  }
  if (response.status === 403) return { failed: true, message: ownerOnly(body, "Only the owner of this Home can install apps.") };
  return { failed: true, message: installRefusal(body) };
}

// After the owner took an approval back. Home asks as for a new publisher.
export async function askForPublisher({ fetch, token, app }) {
  const response = await fetch(`${LIST}/ask-publisher`, {
    method: "POST",
    headers: { "x-elastos-home-token": token, "content-type": "application/json" },
    body: JSON.stringify({ publisher_did: app.publisher_did, app_name: app.app_name }),
  });
  if (response.ok) return { done: true, message: "Home asks if you trust this publisher. The app opens again when you agree." };
  const body = await response.json().catch(() => ({}));
  return { failed: true, message: response.status === 403
    ? ownerOnly(body, "Only the owner of this Home can approve a publisher.")
    : "Home could not ask about this publisher. Try again later." };
}

export async function removeInstalledApp({ fetch, token, app }) {
  const response = await fetch(`${LIST}/remove`, {
    method: "POST",
    headers: { "x-elastos-home-token": token, "content-type": "application/json" },
    body: JSON.stringify({ publisher_did: app.publisher_did, app_name: app.app_name, install_number: app.install_number }),
  });
  const body = await response.json().catch(() => ({}));
  return response.ok
    ? { done: true, message: String(body.message || "The app is removed.") }
    : { failed: true, message: response.status === 403
      ? ownerOnly(body, "Only the owner of this Home can remove apps.")
      : String(body.message || "The app was not removed. Close it and try again.") };
}
