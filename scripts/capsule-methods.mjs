// Source inventory only. Runtime resolves installed bindings independently.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { readFileSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("../", import.meta.url));
const server = "elastos/crates/elastos-server/src/";
const gateway = name => server + "api/gateway_" + name + ".rs";
const inventory = new Map();
const sources = new Map();

function rows(apps, file, methods, kind = "A") {
  for (const app of apps.split(" ")) {
    for (const [id, anchor] of Object.entries(methods)) {
      const key = app + "/" + id;
      assert(!inventory.has(key), key);
      inventory.set(key, { kind, file, anchor });
    }
  }
}

function reserved(apps, names) {
  rows(apps, null, Object.fromEntries(names.split(" ").map(id => [id, null])), "OPEN");
}

rows("library/sealed", gateway("library_service"), {
  "objects.browse": '"list" if params["find"]', "object.open": '"show" => return asker.show',
});
rows("library/sealed", "capsules/home/browser/gui/screen/window.js", {
  "object.choose": "async function sendToBrowser(",
});
rows("documents", "capsules/documents/src/lib.rs", {"document.open": "fn accept_uri("});
rows("chat-room/app", gateway("chat_app"), {
  "room.view": "ChatCall::News { seen,", "message.send": "ChatCall::Send {",
});
reserved("chat-room/app", "guest.approve");
rows("inbox/sealed", gateway("inbox_service"), {"requests.list": "async fn list("});
reserved("inbox/sealed", "request.approve request.deny");
rows("people", gateway("people_app"), {
  "people.summary": "PeopleCall::Summary {", "contacts.remove": "PeopleCall::Remove {",
  "profile.update": "PeopleCall::Profile {",
});
rows("people", gateway("collaboration_presence"), {
  "presence.read": "fn people_collaboration_presence(",
});
rows("_next/people", gateway("people_service"), {
  "presence.read": '(Service::Contacts, "nearby")',
  "people.summary": '(Service::Contacts, "list")', "contacts.remove": '(Service::Contacts, "remove")',
  "profile.update": '(Service::Profile, "rename")', "contacts.block": '(Service::Contacts, "block")',
});

rows("marketplace/sealed", gateway("catalog_service"), {
  "capsules.browse": "async fn offers(", "capsule.install": "async fn install(",
});
rows("marketplace/sealed", "capsules/marketplace/sealed/src/view/sheets.rs", {"capsule.inspect": "fn offer_sheet("}, "C");
const preparation = server + "api/capsule_inventory/preparation.rs";
for (const op of ["use", "status", "cancel", "retention", "reclaim"]) {
  const apps = ["retention", "reclaim"].includes(op) ? " assistant/sealed" : "";
  rows("system marketplace/sealed" + apps, preparation, {["content." + op]: `Some("${op}") => {`});
}
rows("assistant/sealed", gateway("provider_proxy"), {
  "offers.list": '"offers_list" => {', "run.create": "let parsed = serde_json::from_value::<ModelRunsCreateGatewayRequest>",
  "run.get": "let parsed = serde_json::from_value::<ModelRunAccessGatewayRequest>",
  "run.events": "let parsed = serde_json::from_value::<ModelRunEventsGatewayRequest>",
  "run.cancel": "let parsed = serde_json::from_value::<ModelRunAccessGatewayRequest>",
});
rows("system", gateway("system_app"), {
  "shells.list": "async fn views(", "shell.switch": "Change::View { id } =>",
});
// These combined operations include account details and approval requests.
reserved("system", "home.look home.change");
rows("system", gateway("app_services"), {"settings.update": '"appearance" => {'});
rows("system services", gateway("sharing"), {
  "offers.list": "SharingCall::List(asked) =>", "offer.change": "SharingCall::Change(change) =>",
});

rows("home-desk home-cli", gateway("capsule_catalog"), {
  "capsule.open": "fn dispatch_capsule_launch_affordance(",
});
rows("home home-desk home-cli", gateway("home_system"), {"shell.switch": "fn home_active_shell_update("});
rows("home", gateway("home_system"), {"shell.resolve": "fn home_active_shell_get("}, "C");
reserved("home", "auth.unlock");
rows("home-cli", "capsules/home-cli/src/view/lib.rs", {"facts.search": "fn command("}, "B");
rows("home-desk", "capsules/home-desk/src/guest.rs", {"desktop.render": "async fn run("}, "C");
rows("archive-manager", "capsules/archive-manager/src/app.rs", {
  "archive.open": "fn read(", "entry.extract": "archive.extract()",
});
rows("file-viewer", gateway("home_runtime"), {"file.open": "async fn open_file("});
rows("media-viewer", "capsules/media-viewer/src/viewer.rs", {"file.open": "async fn open<"});
rows("gba-emulator", "capsules/gba-emulator/src/games.rs", {"game.open": "async fn open<"});
rows("gba-nonogram", "capsules/gba-emulator/src/games.rs", {"asset.open": "async fn open<"});
rows("helper", "capsules/helper/src/lib.rs", {"task.plan": "fn plan("});
// The read includes the admin and consent state (gateway_public_ipfs.rs, PublicIpfsView).
reserved("creator", "creator.public_ipfs.read");
rows("browser browser/sealed", gateway("browser"), {
  "page.open": "fn browser_app_open(", "page.input": "fn browser_app_page_input(",
  "page.close": "fn browser_app_page_close(", "display.attach": "fn browser_app_page_webrtc(",
  "profile.reset": "fn browser_app_profile_reset(",
});
rows("browser browser/sealed", gateway("browser_app/deeds"), {
  "page.navigate": "async fn open(", "exit.select": "async fn choose(self:",
});
rows("browser/sealed", gateway("browser_app/deeds"), {
  "tab.open": "async fn new_tab(", "download.read": "async fn read_download(",
});
reserved("browser browser/sealed", "wallet.request");
reserved("custody", "custody.signing_key.create custody.served_pool.confirm_publisher");
// The summary and served pools report the signing key fingerprint or custody of shares.
// Changes in this group require a separate passkey check.
reserved("custody", "custody.summary custody.served_pools.read custody.local_node.include custody.local_node.remove custody.pool.install custody.messages.enable custody.known_pool.add custody.served_pool.remove");
const custody = "node_card.read node_card.fetch pool.check pool.verify pool.notify pool.read pool.health node.register offer.read offer.set nodes.find node_requests.send node_requests.dismiss known_pools.read";
for (const id of custody.split(" ")) {
  const fn = {"node.register": "member_register", "node_requests.send": "node_request_send",
    "node_requests.dismiss": "node_request_send"}[id] ?? id.replace(".", "_");
  const anchor = id === "node_requests.dismiss" ? "return custody_owner_requests::dismiss_request" : "fn custody_" + fn + "(";
  rows("custody", gateway("custody"), {["custody." + id]: anchor});
}
reserved("wallet _next/wallet", "approval.sign approval.review");
// Wallet's read combines the accounts with sign-in and connection choices.
reserved("wallet _next/wallet", "accounts.view");
reserved("wallet-walletconnect wallet-walletconnect/sealed", "method.connect approval.review");
reserved("did-provider", "get_did resolve sign_chat_message verify verify_did_recovery get_persona_did");
reserved("chain-provider", "erc1271_is_valid_signature prepare_transaction broadcast_transaction");

const variant = id => id.split("_").map(word => word[0].toUpperCase() + word.slice(1)).join("");
function provider(app, names, kind) {
  for (const id of names.split(" ")) {
    rows(app, "capsules/" + app + "/src/main.rs", {[id]: "Request::" + variant(id)}, kind);
  }
}
provider("availability-provider", "ensure status", "C");
provider("content-block-graph-provider", "export_graph import_graph status", "C");
provider("browser-engine-adapter", "status readiness launch attach_stream close_page page_status diagnostics inspect input webrtc_signal", "C");
provider("exit-provider", "status discover_remote_carrier_exits quote open_stream close_stream http_fetch", "C");
provider("net-provider", "status resolve connect stream http", "C");
provider("operator-drive-adapter", "status metadata_index read_bytes write_bytes", "C");
provider("tunnel-provider", "start stop status ping", "C");
provider("wallet-provider", "status", "C");
provider("webspace-provider", "resolve read list stat exists ping", "C");
provider("ipfs-provider", "add_bytes add_path add_directory cat cat_to_path get_bytes ls download_directory pin unpin ensure_started health status", "A");
provider("chain-provider", "networks status block_number sync_health balance transaction receipt proof node_lifecycle", "A");
provider("did-provider", "get_nickname set_nickname", "A");
for (const id of ["offers_list", "runs_get", "runs_create", "runs_cancel", "runs_events"]) {
  rows("model-provider", "capsules/model-provider/src/state.rs", {[id]: "fn handle_" + id + "("});
}
function object(apps, id, operation = id) {
  rows(apps, server + "library.rs", {[id]: "ObjectProviderRequest::" + variant(operation) + " {"});
}
for (const op of "roots list stat read download write mkdir rename move copy trash restore delete_permanently empty_trash status events publish unpublish repair list_runtime_custody buy open_viewer read_viewer close_viewer".split(" ")) {
  object("object-provider", op);
}
// Share sets recipient grants and the key release policy.
reserved("object-provider", "share");
for (const op of ["open", "read", "close"]) object("elacity-reader elacity-player", "viewer." + op, op + "_viewer");
object("creator", "library.roots", "roots");
object("creator", "library.stat", "stat");
object("creator", "content.protect_and_list", "publish");
for (const op of ["buy", "import", "list"]) {
  object("marketplace/sealed", "content." + op, op === "buy" ? op : op + "_runtime_custody");
}

function location({file, anchor}) {
  if (!sources.has(file)) sources.set(file, readFileSync(resolve(root, file), "utf8").split("\n"));
  const lines = sources.get(file);
  let after = 0;
  if (file.endsWith("chain-provider/src/main.rs")) {
    after = lines.findIndex(line => line.includes("fn answer("));
  } else if (file === "capsules/ipfs-provider/src/main.rs") {
    after = lines.findIndex(line => line.trim() === "match req {");
  } else if (file === server + "library.rs" && !/::(Publish|Unpublish|Repair) /.test(anchor)) {
    const custody = /::(ListRuntimeCustody|ImportRuntimeCustody|Buy|OpenViewer|ReadViewer|CloseViewer) /.test(anchor);
    const start = custody ? "fn handle_runtime_custody_library_request(" : "fn handle_library_request_in_context(";
    after = lines.findIndex(line => line.includes(start));
    after = lines.findIndex((line, i) => i > after && line.includes("match request {"));
  }
  assert(after >= 0, file);
  const line = lines.findIndex((text, i) => i >= after && text.includes(anchor)) + 1;
  assert(line, file + " no longer contains " + anchor);
  return `[${file.split("/").pop()}:${line}](../${file}#L${line})`;
}

export function scan() {
  // Only the source inventory and parser tests read these examples. Released
  // manifests keep their signed text and any existing viewer selectors.
  const examples = readFileSync(resolve(root, "docs/legacy-capsule-methods.json"), "utf8");
  const legacy = new Map(Object.entries(JSON.parse(examples)));
  const files = execFileSync("git", ["ls-files", "-co", "--exclude-standard", "-z", "capsules"],
    {cwd: root, encoding: "utf8"}).split("\0").filter(path => path.endsWith("/capsule.json")).sort();
  const methods = new Map();
  for (const path of files) {
    const app = path.slice("capsules/".length, -"/capsule.json".length);
    const manifest = JSON.parse(readFileSync(resolve(root, path)));
    for (const entry of manifest.interfaces ?? []) {
      for (const method of entry.methods) {
        const key = app + "/" + method.id;
        assert(!methods.has(key), "Ambiguous method " + key);
        assert(inventory.has(key), "Classify the new method and describe its call: " + key);
        const row = inventory.get(key);
        const fromDocs = !manifest.asks?.length && ["A", "B"].includes(row.kind);
        if (fromDocs) {
          const example = legacy.get(key);
          assert(example, "Missing legacy description for " + key);
          const fields = row.kind === "A" ? ["input_schema", "output_schema"] : [];
          assert.deepEqual(Object.keys(example).sort(), ["description", ...fields], key);
          method.description = example.description;
          for (const field of fields) {
            const schema = method[field] ?? {};
            for (const name of Object.keys(example[field])) assert(!Object.hasOwn(schema, name), key);
            method[field] = {...schema, ...example[field]};
          }
          legacy.delete(key);
        }
        methods.set(key, {app, method, ...row, fromDocs});
      }
    }
  }
  for (const key of inventory.keys()) assert(methods.has(key), "Stale method " + key);
  assert.deepEqual([...legacy.keys()], [], "Descriptions without a method");
  return {files, methods};
}

export function table({files, methods}) {
  const counts = {A: 0, B: 0, C: 0, OPEN: 0};
  const entries = [];
  const reserved = [];
  const remaining = new Map();
  let described = 0;
  for (const [key, row] of methods) {
    counts[row.kind]++;
    if (row.kind === "OPEN") {
      reserved.push("`" + key + "`");
      continue;
    }
    const {app, method, kind} = row;
    const shapes = method.input_schema && method.output_schema ? "Both" :
      method.input_schema ? "Input" : method.output_schema ? "Output" : "—";
    if (kind === "A") {
      if (shapes === "Both") described++;
      else remaining.set(app, (remaining.get(app) ?? 0) + 1);
    }
    const source = row.fromDocs ? `[${shapes}](legacy-capsule-methods.json)` : shapes;
    entries.push(`| [${app}](../capsules/${app}/capsule.json) | \`${method.id}\` | ${kind} | ${location(row)} | ${source} |`);
  }
  return `# Capsule method inventory

Generated by \`node scripts/capsule-methods.mjs\` from ${files.length} manifests and ${methods.size} methods under \`capsules/\`.
Each folder is a separate source variant. Installation and current availability depend on the Home.

* **A** (${counts.A}) An app, agent or person can use the indicated path, subject to its existing checks.
* **B** (${counts.B}) The name remains for compatibility. The link shows where the path ends.
* **C** (${counts.C}) Home draws the view or uses the helper internally.
* **OPEN** (${counts.OPEN}) These entries have no path in this table yet. They are listed separately below.

The last column counts schema fields, including older viewer filters. Links in that column point to
examples kept outside the signed manifest. Only the inventory and parser tests read those examples.
The [interface contract](CAPSULE_INTERFACE_CONTRACT.md) explains which calls the generic route can execute.
Inputs describe the indicated operation, without the outer transport fields. Results describe success data.
A description grants nothing.

## Callable methods with an incomplete description

${described} of ${counts.A} Class A methods have both schemas. The [OPEN methods](#open) are counted separately.${remaining.size ? ` The other ${counts.A - described} are in these folders.

${[...remaining].map(([app, count]) => `* [${app}](../capsules/${app}/capsule.json) (${count})`).join("\n")}` : ""}

## Method paths

| Manifest folder | Method | Class | Handler or stopping point | Schemas |
| --- | --- | --- | --- | --- |
${entries.join("\n")}

## Names kept for compatibility

The [product check](../scripts/check-product-data.mjs#L147) requires Terminal's search name.
Terminal resolves commands and app names. The [Home search route](../${gateway("search")}#L219) searches files.
The released [Terminal contract](https://github.com/elastos/elastos-runtime/blob/v2.0.2/scripts/check-product-data.mjs#L128) also names this method.

## OPEN

The wallet view includes sign-in choices (${location({file: gateway("wallet_service"), anchor: "async fn read(&self, After"})}).
Creator reports consent and administrator status (${location({file: gateway("public_ipfs"), anchor: "struct PublicIpfsView {"})}).
Sharing a file sets recipient permissions and a key release policy (${location({file: server + "library.rs", anchor: "ObjectProviderRequest::Share {"})}).
Custody reports the signing key fingerprint and the shares held for each pool
(${location({file: server + "custody_pool_setup.rs", anchor: "struct SigningKeyView {"})},
${location({file: server + "custody_pool_setup.rs", anchor: "struct ServedPoolItem {"})}).
Some custody changes require a separate passkey check (${location({file: gateway("custody"), anchor: "use crate::custody_surface::{"})}).

${reserved.join(",\n")}.
`;
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  writeFileSync(resolve(root, "docs/CAPSULE_METHODS.md"), table(scan()));
}
