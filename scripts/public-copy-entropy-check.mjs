#!/usr/bin/env node

import { capsuleManifestPath } from "./check-product-data.mjs";
import { readFileSync } from "node:fs";
import { BANNED_PUBLIC_COPY as bannedPublicCopy } from "./lib/banned-public-copy.mjs";
import { assertCommunityRecoveryCopy } from "./lib/community-recovery-copy.mjs";
import { spoken } from "./words.mjs";

const root = new URL("../", import.meta.url);
const surfaces = [
  "home",
  "home-desk",
  "home-cli",
  "system",
  "marketplace",
  "people",
  "services",
  "inbox",
  "library",
  "documents",
  "wallet",
  "browser",
];
function read(path) {
  return spoken(readFileSync(new URL(path, root), "utf8"));
}

function fail(message, details = "") {
  console.error(`FAIL public-copy entropy: ${message}`);
  if (details) console.error(details);
  process.exit(1);
}

function assert(condition, message, details = "") {
  if (!condition) fail(message, details);
}

function assertPlain(label, value) {
  const text = String(value || "").trim();
  assert(!bannedPublicCopy.test(text), `${label} contains internal narration`, text);
}

function collectPublicDescriptions(value, path = "manifest", output = []) {
  if (!value || typeof value !== "object") return output;
  if (Array.isArray(value)) {
    value.forEach((entry, index) => collectPublicDescriptions(entry, `${path}[${index}]`, output));
    return output;
  }
  for (const [key, entry] of Object.entries(value)) {
    if ((key === "description" || key === "summary") && typeof entry === "string") {
      output.push([`${path}.${key}`, entry]);
    }
    collectPublicDescriptions(entry, `${path}.${key}`, output);
  }
  return output;
}

for (const path of ["docs/COLLABORATION_NETWORK_PROFILE.md", "docs/TROUBLESHOOTING.md"]) {
  assertCommunityRecoveryCopy(path, read(path));
}

for (const surface of surfaces) {
  const manifest = JSON.parse(read(capsuleManifestPath("capsules", surface)));
  for (const [path, value] of collectPublicDescriptions(manifest, surface)) {
    assertPlain(path, value);
  }
}

const commandContract = JSON.parse(read("capsules/home-cli/src/commands.json"));
const homeCliMain = [
  "main.rs",
  "runtime_io.rs",
  "line_views.rs",
  "line_help.rs",
  "tui_state.rs",
  "tui_render.rs",
  "view_models.rs",
].map((file) => read(`capsules/home-cli/src/${file}`)).join("\n");
for (const command of commandContract.commands || []) {
  if (command.name === "debug") continue;
  assertPlain(`Home CLI ${command.name} summary`, command.summary);
  assertPlain(`Home CLI ${command.name} description`, command.description);
}
for (const control of commandContract.controls || []) {
  assertPlain(`Home CLI ${control.key} control`, control.description);
}
assert(
  !homeCliMain.includes('println!("  capsules  {}"')
    && homeCliMain.includes('"  Status    {wallet_available}"')
    && homeCliMain.includes('"  Requests  {wallet_entries}"'),
  "Home CLI Wallet restored capsule inventory in ordinary output",
);

function visibleHtml(path, { stripTechnicalDetails = false } = {}) {
  let html = read(path)
    .replace(/<script\b[^>]*>[\s\S]*?<\/script>/gi, " ")
    .replace(/<style\b[^>]*>[\s\S]*?<\/style>/gi, " ");
  if (stripTechnicalDetails) {
    html = html.replace(/<section\b[^>]*aria-labelledby=["']technical-title["'][^>]*>[\s\S]*?<\/section>/gi, " ");
  }
  return html
    .replace(/<[^>]+>/g, " ")
    .replace(/&amp;/g, "&")
    .replace(/&nbsp;/g, " ")
    .replace(/\s+/g, " ")
    .trim();
}

for (const [path, options] of [
  ["capsules/home/browser/index.html", {}],
  ["capsules/home/browser/settings/index.html", { stripTechnicalDetails: true }],
  ["scripts/fixtures/former-pages/marketplace/browser/index.html", {}],
  ["scripts/fixtures/former-pages/inbox/browser/index.html", {}],
  ["scripts/fixtures/former-pages/library/browser/index.html", {}],
  ["elastos/crates/elastos-server/src/documents-static.html", {}],
  ["capsules/wallet/browser/index.html", {}],
  ["capsules/browser/browser/index.html", {}],
]) {
  assertPlain(path, visibleHtml(path, options));
}

// The desktop stands in Home's page: what its parts say is in this markup and in the sentences of its view.
assertPlain("The desktop's markup", visibleHtml("capsules/home/browser/gui/desk/markup.js"));
const desktopWords = ["home-desk", "home-gui"].flatMap((area) => Object.entries(JSON.parse(readFileSync(new URL(`words/en/${area}.json`, root), "utf8"))));
assert(desktopWords.length > 300, "The desktop's sentences were not found", desktopWords.length);
// What a person may type to find a page of System. Search shows none of it.
const typed = new Set([...readFileSync(new URL("capsules/home/browser/gui/shell-search.js", root), "utf8")
  .matchAll(/\bwords: say\("([^"]+)"\)/g)].map(([, key]) => key));
for (const [key, words] of desktopWords) if (!typed.has(key)) assertPlain(key, words);

const marketplaceHtml = read("scripts/fixtures/former-pages/marketplace/browser/index.html");
const marketplaceJs = read("scripts/fixtures/former-pages/marketplace/browser/marketplace.js");
assert(
  !/Staff Picks|Featured Apps|Popular Apps/.test(marketplaceHtml + marketplaceJs),
  "Marketplace restored fabricated or duplicate recommendation sections",
);
assert(
  marketplaceJs.includes("<summary class=\"modal-section-title\">Technical details</summary>"),
  "Marketplace technical fields must remain behind Technical details",
);
assert(
  !marketplaceJs.includes("No provider authority declared")
    && !marketplaceJs.includes("Installed Runtime apps")
    && !marketplaceJs.includes("Marketplace catalog unavailable")
    && marketplaceJs.includes("runtime|capsules?|providers?|projection|schema|derived facts?|boundary")
    && marketplaceJs.includes("function publicTitle(capsule)")
    && marketplaceJs.includes("sourceSummary")
    && marketplaceJs.includes("Available actions")
    && !marketplaceJs.includes("technicalDependencies")
    && !marketplaceJs.includes("Repository:")
    && !marketplaceJs.includes("install_path")
    && !marketplaceJs.includes("installPath")
    && !marketplaceJs.includes("release_path")
    && !marketplaceJs.includes("releasePath")
    && !marketplaceJs.includes("source_path")
    && !marketplaceJs.includes("sourcePath")
    && !marketplaceJs.includes("Requires:"),
  "Marketplace restored internal empty or error copy",
);

const homeRuntime = read("elastos/crates/elastos-server/src/api/gateway_home_runtime.rs")
  + read("elastos/crates/elastos-server/src/api/gateway_home_summaries.rs");
const catalogReadModel = read("elastos/crates/elastos-server/src/api/gateway_capsule_catalog/read_model.rs");
assert(
  homeRuntime.includes('CHAT_ROOM_CAPSULE_ID => "Send messages and join conversations."')
    && homeRuntime.includes('"Find apps, viewers, content and models you can open or get."')
    && !homeRuntime.includes("Browse installed apps, services, viewers, and content")
    && homeRuntime.includes('INBOX_CAPSULE_ID => "Review messages, requests, and approvals."')
    && homeRuntime.includes('BROWSER_CAPSULE_ID => "Browse websites from this Home."')
    && !homeRuntime.includes("Open web sites through the ElastOS Browser boundary")
    && !homeRuntime.includes("Browse installed capsules, providers, viewers, and content"),
  "Runtime restored internal app descriptions used by public catalogs",
);
assert(
  catalogReadModel.includes('"object-provider" => Some("Storage")')
    && catalogReadModel.includes('"browser-engine-adapter" => Some("Browser Engine")')
    && catalogReadModel.includes('"did-provider" => Some("Identity")')
    && catalogReadModel.includes('"net-provider" => Some("Connection")')
    && catalogReadModel.includes('"wallet-provider" => Some("Wallet Security")'),
  "Runtime public catalog must expose service names separately from technical capsule ids",
);

const systemHtml = read("capsules/home/browser/settings/index.html");
const systemJs = read("capsules/home/browser/settings/system.js");
assert(
  systemHtml.includes('<div id="technical-details"')
    && !/<(?:details|summary)\b/i.test(systemHtml),
  "System Technical Details stays visible without a disclosure",
);
assert(
  !systemHtml.includes("Capsules and providers")
    && !systemHtml.includes("Capability-scoped object surfaces")
    && !systemHtml.includes("Configured chain providers"),
  "System restored internal narration outside Technical Details",
);
// Storage counts in words of a person: no list of parts, no addresses.
const storageSection = (systemHtml.match(/<section\b[^>]*data-settings="storage"[^]*?(?=<section class="settings-content"|$)/) || [""])[0];
assert(
  !/webspace|provider|capsule|localhost|adapter|\bCIDs?\b|<(?:pre|code|table)\b/i.test(storageSection)
    && !systemJs.includes("renderWebspaceDetails")
    && !systemJs.includes('empty.textContent = "No capsules or providers discovered."')
    && systemJs.includes("function publicSystemError(")
    && systemJs.includes('publicSystemError(error, "This Home could not be loaded.")')
    && !systemJs.includes("actions.push(description.replace"),
  "System must keep technical inspection explicit",
);
// Marketplace lists what you can open or get; Technical Details lists every
// component. System keeps no third inventory.
assert(
  !systemHtml.includes('data-settings="catalog"')
    && !systemHtml.includes("Apps &amp; Services")
    && !systemHtml.includes('id="capsule-catalog"')
    && !systemJs.includes("/api/capsules/interfaces")
    && !systemJs.includes("refreshCapsuleCatalog"),
  "System restored its Apps & Services inventory",
);

const libraryDialog = read("scripts/fixtures/former-pages/library/browser/src/dialog.js");
const libraryActions = read("scripts/fixtures/former-pages/library/browser/src/actions.js");
const libraryApp = read("scripts/fixtures/former-pages/library/browser/src/app.js");
const libraryRender = read("scripts/fixtures/former-pages/library/browser/src/render.js");
assert(!libraryDialog.includes("Visibility Contract"), "Library Properties must not name the visibility contract");
assert(
  !libraryActions.includes("provider-owned location")
    && !libraryActions.includes(" object${")
    && !libraryActions.includes("Runtime provider")
    && !libraryActions.includes("selected objects")
    && !libraryActions.includes("Every object in Trash")
    && libraryApp.includes('"Choose an item for Browser."')
    && libraryApp.includes('"Choose an item for Chat."')
    && !libraryApp.includes("Choose an object")
    && libraryRender.includes('title: "No matching items"')
    && libraryRender.includes('title: "This space is empty"')
    && libraryRender.includes('body: "Everybody on this Home sees what is in a Space. It is not encrypted."')
    && libraryRender.includes('(visible === 1 ? `${prefix}${visible} item` : `${prefix}${visible} items`)')
    && libraryRender.includes('const currentCrumb = elements.breadcrumbs.querySelector(".crumb-current");')
    && libraryRender.includes('elements.footerRight.textContent = currentCrumb?.textContent || "Library";')
    && !libraryRender.includes("shortUri(state.currentUri)")
    && !libraryRender.includes("Localhost is your signed local object space"),
  "Library restored implementation nouns in ordinary actions",
);
const libraryDialogFunction = (name) => {
  const start = libraryDialog.indexOf(`  function ${name}(`);
  const end = libraryDialog.indexOf("\n  function ", start + 1);
  return start < 0 ? "" : libraryDialog.slice(start, end < 0 ? undefined : end);
};
for (const name of ["showObjectStatus", "showSharedAccessReceipt"]) {
  const source = libraryDialogFunction(name);
  assert(
    /<details class="details-json">\s*<summary>Technical details<\/summary>/.test(source)
      && !/<details\b[^>]*\bopen\b/.test(source),
    `Library ${name} must keep implementation details in a closed Technical details section`,
  );
}
assert(
  !libraryDialog.includes("Runtime checked this object")
    && !libraryDialog.includes("Choose a Runtime share policy")
    && !libraryDialog.includes("Recipient-scoped access requires Runtime recipient proof"),
  "Library share flows must keep implementation details collapsed",
);

const homeHost = read("capsules/home/browser/home-shell-host.js");
const homeWindows = ["contents.js", "mount.js"].map((file) => read(`capsules/home/browser/gui/desk/${file}`)).join("\n");
// People draws its screens from these texts, and Home words its refusals.
// The app with the larger screen, and the one it follows.
const peopleWords = [
  ...["view.rs", "lib.rs", "summary.rs"].map((file) => `capsules/people/src/${file}`),
  ...["view.rs", "lib.rs", "answers.rs"].map((file) => `capsules/_next/people/src/${file}`),
]
  .map((file) => read(file).split("#[cfg(test)]")[0])
  .join("\n")
  .replace(/^\s*\/\/.*$/gm, "")
  .match(/"(?:[^"\\]|\\[^])*"/g)
  .filter((text) => / /.test(text));
assert(peopleWords.length > 30, "People's texts were not found");
for (const words of peopleWords) {
  assertPlain("People", words);
  assert(!/\b(internet|network|carrier)\b/i.test(words) && !/\bDID\b/.test(words), "People names a technical word", words);
}
const peopleAnswers = read("elastos/crates/elastos-server/src/api/gateway_people_service.rs");
assert(
  !homeHost.includes("Home event channel returned an invalid schema")
    && !homeHost.includes("Switching shells requires an explicit shell launch token")
    && !homeHost.includes("return error.message || String(error)"),
  "Home restored raw contract errors",
);
assert(
  !homeWindows.includes("Home asked the runtime to open this item")
    && !homeWindows.includes('subjectLabel: "Item ID"')
    && !homeWindows.includes("/api/apps/people/")
    && peopleAnswers.includes("match words.is_empty() || technical(&words)"),
  "The desktop restored raw launch or People errors",
);

// Sharing has no page: Home paints what the app says. The app's own test
// `no_page_uses_a_word_that_people_do_not_know` reads its screens.
const sharing = read("capsules/services/src/sharing.rs");
assertPlain("Sharing's words", (sharing.split("#[cfg(test)]")[0].match(/"[^"\\]*"/g) ?? []).join("\n"));
assert(
  !sharing.includes("provider grant")
    && !sharing.includes("private route ticket")
    && !sharing.includes("missing an offer id")
    && sharing.includes("fn no_page_uses_a_word_that_people_do_not_know()"),
  "Sharing restored provider implementation copy",
);

const inbox = read("scripts/fixtures/former-pages/inbox/browser/index.html") +
  read("scripts/fixtures/former-pages/inbox/browser/inbox.js");
const documents = read("elastos/crates/elastos-server/src/documents-static.html");
const documentsRenderer = read("elastos/crates/elastos-server/src/documents.rs");
const walletCreate = read("capsules/wallet/browser/wallet-create-account-flow.js");
const walletSend = read("capsules/wallet/browser/wallet-send-flow.js");
const walletRender = read("capsules/wallet/browser/wallet-render.js");
const walletFlows = read("capsules/wallet/browser/wallet-flows.js");
assert(inbox.includes("publicInboxText"), "Inbox must sanitize request and error copy");
assertPlain("Documents static page", visibleHtml("elastos/crates/elastos-server/src/documents-static.html"));
assert(!/<script\b|\bon[a-z]+\s*=|\b(?:src|href)\s*=/i.test(documents)
  && documents.includes("default-src 'none'")
  && documentsRenderer.includes("fn documents_escape_html(")
  && documentsRenderer.includes("documents_escape_html(&span.text)")
  && documentsRenderer.includes("documents_escape_html(&text)")
  && !documents.includes("Documents provider request failed"),
"Documents must escape document text and publish a static page without scripts, remote resources or provider errors");
assert(!walletCreate.includes("Chains are provider routes") && !walletCreate.includes('placeholder=\'{"schema"'), "Wallet must not expose route or schema instructions");
assert(!walletSend.includes("chain-provider") && !walletSend.includes("from this Runtime"), "Wallet send must use device-level copy");
assert(walletRender.includes("export function publicWalletText(") && walletFlows.includes("publicWalletText(message)"), "Wallet must sanitize status and modal errors");
assert(read("scripts/fixtures/former-pages/library/browser/src/model.js").includes("TECHNICAL_TEXT.test(judged) ? \"Library action could not be completed.\"")
  && read("scripts/fixtures/former-pages/library/browser/src/app.js").includes("setStatus(homeErrorText(error))"), "Library must sanitize ordinary action errors");

const browserStatus = read("capsules/browser/browser/browser-status.js");
const browserJs = read("capsules/browser/browser/browser.js");
const browserDisplay = read("capsules/browser/browser/browser-remote-display.js");
assert(!browserStatus.includes("Browser failed closed") && browserStatus.includes("public") === false, "Browser must not show fail-closed implementation narration");
assert(!browserJs.includes("Browser Engine Adapter returned an invalid") && !browserDisplay.includes("Browser Engine Adapter returned an invalid"), "Browser must not show adapter contract failures");


const consentSource = read("elastos/crates/elastos-server/src/public_metadata_consent.rs");
const consentMatch = consentSource.match(
  /pub\(crate\)\s+const\s+CONSENT_WORDING:\s*&str\s*=\s*"((?:[^"\\]|\\.|\\\r?\n)*)"/,
);
assert(consentMatch, "Could not locate CONSENT_WORDING in public_metadata_consent.rs");
const consentWording = consentMatch[1]
  .replace(/\\\r?\n\s*/g, "")
  .replace(/\\n/g, "\n")
  .replace(/\\"/g, '"');
assert(
  consentWording.length <= 300 && consentWording.split("\n").length <= 3,
  `CONSENT_WORDING exceeds Inbox card copy budget (len=${consentWording.length}, lines=${consentWording.split("\n").length})`,
  consentWording,
);
assert(
  !/^Publish your assets' metadata on IPFS\n/.test(consentWording),
  "CONSENT_WORDING must not repeat the card title as a 13-line header",
  consentWording,
);

const notificationsSource = read("elastos/crates/elastos-server/src/notifications.rs")
  + read("elastos/crates/elastos-server/src/notifications/public_metadata.rs");
assert(
  !notificationsSource.includes("Publish your assets' metadata on IPFS\\n"),
  "notifications.rs restored bloated consent copy",
);

console.log("PASS public-copy entropy check");
