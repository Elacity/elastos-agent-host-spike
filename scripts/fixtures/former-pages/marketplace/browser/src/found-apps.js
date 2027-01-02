// Apps that other people published and this Home found. Home checks and signs
// nothing here: Runtime verified each announcement, and checks the app again
// when it is installed.
import "../words.js";
const LIST = "/api/apps/marketplace/capsules";

export function foundApps(body) {
  const rows = Array.isArray(body?.capsules) ? body.capsules : [];
  const apps = rows
    .filter((row) => row && typeof row.bundle_cid === "string" && typeof row.name === "string" && row.announcement)
    .map((row) => ({
      // Two publishers can offer the very same files, so the offer is named by both.
      id: `found:${row.publisher_did}:${row.bundle_cid}`,
      cid: row.bundle_cid,
      name: row.name,
      version: String(row.version || ""),
      // Home describes a new version that only the publisher's list names. Those are its own words.
      description: typeof row.announcement.update === "string" ? say.again(String(row.description || ""))
        : String(row.description || say("marketplace.the_publisher_gave_no_description")),
      publisher: String(row.publisher_did || ""),
      fingerprint: String(row.publisher_fingerprint || ""),
      trusted: row.trust_state === "trusted",
      asked: row.trust_state === "asked",
      installState: String(row.install_state || "available"),
      asks: sentences(row.human_asks, say("marketplace.it_asks_for_nothing")),
      // A service has no window. Apps use it under this name.
      service: typeof row.service?.name === "string" ? row.service.name : "",
      incompatible: String(row.incompatible || ""),
      // A WebSpace has no window either. Library shows it, under Spaces.
      webspace: typeof row.webspace?.about?.name === "string" ? row.webspace.about.name : "",
      needs: (Array.isArray(row.needs) ? row.needs : [])
        .filter((need) => need && typeof need.service === "string")
        .map((need) => ({ service: need.service, word: String(need.word || ""), key: String(need.publisher_key || ""), here: need.here === true })),
      // The app opens only for a person who holds its pass.
      paid: Boolean(row.access),
      // Its copies have numbers, and a test register keeps them instead of a chain.
      numbered: row.access?.chain === "owned-copies-test",
      announcement: row.announcement,
    }));

  // A publisher may offer several bundles. Prefer one for this Home.
  const services = new Map();
  for (const app of apps) {
    if (app.service && (!services.has(app.service) || services.get(app.service).incompatible)) {
      services.set(app.service, app);
    }
  }
  for (const app of apps) {
    app.unavailable = app.incompatible;
    for (const need of app.needs) {
      if (need.here) continue;
      const offer = services.get(need.service);
      need.incompatible = offer?.incompatible || "";
      app.unavailable ||= offer ? need.incompatible : say("marketplace.nobody_offers_it_now_so_this_app_cannot_be");
    }
  }
  return apps;
}

function sentences(text, none) {
  const lines = String(text || "").split("\n").map((line) => line.replace(/^[\s•-]+/, "").trim()).filter(Boolean);
  return lines.length ? lines : [none];
}

// "Open" belongs to the installed app itself, so a found app has no button then.
export function foundAction(app) {
  if (app.unavailable || app.installState === "installed" || app.installState === "waiting") return "";
  return app.installState === "update" ? say("marketplace.update") : say("marketplace.install");
}

// The found apps and services, and the services that are on this Home, from one answer.
export async function readMarket({ fetch, token }) {
  const response = await fetch(LIST, { headers: { "x-elastos-home-token": token }, signal: AbortSignal.timeout(6e4) });
  if (!response.ok) throw new Error(say.english("marketplace.published_apps_are_not_available_right_now"));
  const body = await response.json();
  // Other Homes repeat their offers only now and then. A Home without a way to them waits for nothing.
  // Another name in `lists` than before: something was installed, updated, withdrawn or offered.
  return { apps: foundApps(body), services: servicesHere(body), webspaces: webspacesHere(body), lists: String(body?.lists || ""), looking: body?.looking === true && body.other_homes !== false };
}

export async function readFoundApps(from) {
  const { apps, looking } = await readMarket(from);
  return { apps, looking };
}

// The WebSpaces of other people that are guests on this Home.
export function webspacesHere(body) {
  const rows = Array.isArray(body?.webspaces) ? body.webspaces : [];
  return rows.filter((row) => row && typeof row.name === "string" && typeof row.sha256 === "string")
    .map((row) => ({
      id: row.name,
      sha256: row.sha256,
      title: String(row.title || row.name),
      about: String(row.about || say("marketplace.the_publisher_gave_no_description")),
      version: String(row.version || ""),
      publisher: String(row.publisher_did || ""),
      fingerprint: String(row.publisher_key || ""),
      state: String(row.state || ""),
      words: (Array.isArray(row.words) ? row.words : []).map(String),
    }));
}

// The owner ends the stay of the one the page showed. Another one stays.
export async function removeWebspace({ fetch, token, webspace }) {
  const response = await fetch(`${LIST}/remove-webspace`, {
    method: "POST",
    headers: { "x-elastos-home-token": token, "content-type": "application/json" },
    body: JSON.stringify({ name: webspace.id, sha256: webspace.sha256 }),
  });
  const body = await response.json().catch(() => ({}));
  if (response.ok) return { done: true, message: String(body.message || say("marketplace.the_webspace_is_removed")) };
  return { failed: true, message: response.status === 403
    ? ownerOnly(body, say("marketplace.only_the_owner_of_this_home_can_end_a"))
    : String(body.error || body.message || say("marketplace.the_webspace_was_not_removed_close_it_and")) };
}

export function servicesHere(body) {
  const rows = Array.isArray(body?.services) ? body.services : [];
  return rows.filter((row) => row && typeof row.service === "string" && typeof row.bundle_cid === "string")
    .map((row) => ({
      id: row.service,
      cid: row.bundle_cid,
      word: String(row.word || ""),
      version: String(row.version || ""),
      publisher: String(row.publisher_did || ""),
      fingerprint: String(row.publisher_key || ""),
      about: String(row.about || say("marketplace.the_publisher_gave_no_description")),
      state: serviceState(row),
      words: (Array.isArray(row.words) ? row.words : []).map(String),
      savedBytes: Number(row.saved_bytes) || 0,
      usedBy: (Array.isArray(row.used_by) ? row.used_by : []).filter((app) => app && typeof app.app_name === "string"),
    }));
}

function serviceState(row) {
  if (row.state === "waiting") return say("marketplace.it_waits_for_your_yes_in_inbox");
  if (row.state === "withdrawn") return say("marketplace.its_publisher_withdrew_it_home_does_not_run");
  const running = row.state === "running" ? say("marketplace.it_runs") : say("marketplace.it_does_not_run_now_note", { note: row.note || say("marketplace.home_starts_it_again_soon") });
  return row.update ? say("marketplace.running_version_update_waits_for_your_yes_in", { running, update: row.update }) : running;
}

// The services an app needs and that are not here, each with the offer that
// brings it, or with none when nobody offers it now.
export function missingServices(app, found) {
  return app.needs.filter((need) => !need.here)
    .map((need) => ({ ...need, offer: found.find((row) => row.service === need.service && !row.incompatible) || null }));
}

const REFUSALS = {
  offer_ended: say("marketplace.this_app_is_no_longer_offered"),
  invalid_announcement: say("marketplace.this_offer_is_not_what_its_publisher"),
  announcement_manifest_mismatch: say("marketplace.this_app_is_not_what_its_publisher_announced"),
  publisher_mismatch: say("marketplace.someone_else_signed_this_app_it_was_not"),
  resident_name_reserved: say("marketplace.home_keeps_this_name_for_its_own_apps_like"),
  installed_from_another_publisher: say("marketplace.this_app_is_installed_from_another_publisher"),
  install_store_full: say("marketplace.this_home_has_no_room_for_another_app_remove"),
  publisher_not_reached: say("marketplace.the_app_was_not_installed_its_publisher_may"),
  publisher_busy: say("marketplace.the_publishers_home_is_busy_the_app_was_not"),
  transfer_failed: say("marketplace.the_app_did_not_arrive_completely_it_was_not"),
  app_requires_bus_v2: say("marketplace.this_app_was_made_for_an_older_version_of"),
  app_cannot_open: say("marketplace.this_app_cannot_open_on_this_home_it_was_not"),
  service_not_here: say("marketplace.this_service_is_not_on_this_home_any_more"),
};

/** Why Home does not take an app, from its answer. */
export function installRefusal(body) {
  return REFUSALS[body?.code] || body?.message
    || say("marketplace.the_app_was_not_installed_something_went");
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
  if (response.ok && app.service) {
    return { done: true, asks: body.waits === true, message: body.waits === true
      ? say("marketplace.home_asks_you_in_inbox_if_you_want_to_use_the", { name: app.name })
      : say("marketplace.the_service_name_is_up_to_date", { name: app.name }) };
  }
  if (response.ok && app.webspace) {
    return { done: true, message: say("marketplace.name_is_here_now_open_it_in_library", { name: app.webspace }) };
  }
  if (response.ok) {
    return { done: true, message: say("marketplace.name_is_installed", { name: app.name }) };
  }
  if (body.code === "publisher_trust_required") {
    return { waiting: true, message: app.service
      ? say("marketplace.home_asks_if_you_trust_this_publisher_the")
      : say("marketplace.home_asks_if_you_trust_this_publisher_the_app_2") };
  }
  if (body.code === "app_update_pending") {
    return { done: true, message: say("marketplace.this_version_asks_for_more_review_it_in_inbox") };
  }
  if (response.status === 403) return { failed: true, message: ownerOnly(body, say("marketplace.only_the_owner_of_this_home_can_install_apps")) };
  // The sentences are about an app, and a service is not one.
  const told = installRefusal(body);
  return { failed: true, message: app.service ? told.replace(/\bapp\b/g, "service") : told };
}

// After the owner took an approval back. Home asks as for a new publisher.
export async function askForPublisher({ fetch, token, app }) {
  const response = await fetch(`${LIST}/ask-publisher`, {
    method: "POST",
    headers: { "x-elastos-home-token": token, "content-type": "application/json" },
    body: JSON.stringify({ publisher_did: app.publisher_did, app_name: app.app_name }),
  });
  if (response.ok) return { done: true, message: say("marketplace.home_asks_if_you_trust_this_publisher_the_app_3") };
  const body = await response.json().catch(() => ({}));
  return { failed: true, message: response.status === 403
    ? ownerOnly(body, say("marketplace.only_the_owner_of_this_home_can_approve_a"))
    : say("marketplace.home_could_not_ask_about_this_publisher_try") };
}

export async function removeInstalledApp({ fetch, token, app }) {
  const response = await fetch(`${LIST}/remove`, {
    method: "POST",
    headers: { "x-elastos-home-token": token, "content-type": "application/json" },
    body: JSON.stringify({ publisher_did: app.publisher_did, app_name: app.app_name, install_number: app.install_number }),
  });
  const body = await response.json().catch(() => ({}));
  return response.ok
    ? { done: true, message: String(body.message || say("marketplace.the_app_is_removed")) }
    : { failed: true, message: response.status === 403
      ? ownerOnly(body, say("marketplace.only_the_owner_of_this_home_can_remove_apps"))
      : String(body.message || say("marketplace.the_app_was_not_removed_close_it_and_try")) };
}

// The owner removes a service with the apps that use it, as the page showed
// them. When they changed since, Home removes nothing.
export async function removeService({ fetch, token, service, deleteFiles }) {
  const response = await fetch(`${LIST}/remove-service`, {
    method: "POST",
    headers: { "x-elastos-home-token": token, "content-type": "application/json" },
    body: JSON.stringify({
      service: service.id, bundle_cid: service.cid, delete_files: deleteFiles === true,
      apps: service.usedBy.map((app) => ({
        publisher_did: app.publisher_did, app_name: app.app_name, install_number: app.install_number })),
    }),
  });
  const body = await response.json().catch(() => ({}));
  if (response.ok) return { done: true, message: String(body.message || say("marketplace.the_service_is_removed")) };
  if (response.status === 403) return { failed: true, message: say("marketplace.only_the_owner_of_this_home_can_remove") };
  return { failed: true, message: REFUSALS[body.code] || String(body.error || body.message
    || say("marketplace.the_service_was_not_removed_close_it_and_try")) };
}
