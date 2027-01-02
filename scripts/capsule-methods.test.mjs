import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { runInNewContext } from "node:vm";
import { kindOf } from "../capsules/file-viewer/browser/kinds.js";
import { scan, table } from "./capsule-methods.mjs";

const read = path => readFileSync(new URL("../" + path, import.meta.url), "utf8");
const api = file => read("elastos/crates/elastos-server/src/api/" + file + ".rs");
const inventory = scan();
const method = key => inventory.methods.get(key).method;

test("every manifest method has a current classification and source link", () => {
  const actual = read("docs/CAPSULE_METHODS.md").split("\n");
  const generated = table(inventory).split("\n");
  const hint = "Run node scripts/capsule-methods.mjs";
  for (const [index, line] of generated.entries()) {
    assert.equal(actual[index], line, `Line ${index + 1}. ${hint}`);
  }
  assert.equal(actual.length, generated.length, hint);
});

test("IPFS links open the dispatch arms for cat and health", () => {
  const file = "capsules/ipfs-provider/src/main.rs";
  const lines = read(file).split("\n");
  const rows = table(inventory).split("\n");
  for (const [name, arm] of [["cat", "Request::Cat {"], ["health", "Request::Health => self.health(),"]]) {
    const row = rows.find(line => line.includes("| `" + name + "` |") && line.includes(file));
    const target = Number(row.match(/#L(\d+)/)[1]);
    assert.equal(lines[target - 1].trim(), arm, name);
  }
});

const apps = new Set(["library/sealed", "documents", "chat-room/app", "inbox/sealed",
  "people", "_next/people", "assistant/sealed", "marketplace/sealed",
  "services", "system", "file-viewer", "home", "home-cli", "home-desk",
  "archive-manager", "media-viewer", "gba-emulator", "gba-nonogram",
  "helper", "creator", "elacity-reader", "elacity-player", "did-provider", "model-provider",
  "ipfs-provider", "object-provider", "chain-provider", "custody", "browser", "browser/sealed"]);

function shape(schema, label) {
  assert(schema && typeof schema === "object" && !Array.isArray(schema), label);
  if (schema.oneOf) {
    assert(schema.oneOf.length >= 2, label);
    for (const alternative of schema.oneOf) shape(alternative, label);
    return;
  }
  assert(["object", "string", "null"].includes(schema.type), label);
  if (schema.type === "object") {
    assert(schema.properties, label);
    assert(Object.keys(schema.properties).length || schema.additionalProperties === false, label);
    for (const name of schema.required ?? []) assert(Object.hasOwn(schema.properties, name), label + "." + name);
  }
}

test("each callable method in a covered app describes input, result, cost, sending and deletion", () => {
  for (const [key, {app, kind, method: m}] of inventory.methods) {
    if (kind === "B") assert.match(m.description, /not available yet/, key);
    if (!apps.has(app) || kind !== "A") continue;
    assert.match(m.description, /free|charge|cost/i, key);
    assert.match(m.description, /shar|send|tell|receive|contact|request|service|pay|can see|ask other/i, key);
    assert.match(m.description, /delet|discard|remove|clear|replace/i, key);
    assert.doesNotMatch(m.description, /\b(internet|network|carrier|did)\b/i, key);
    shape(m.input_schema, key + " input");
    shape(m.output_schema, key + " output");
  }
});

test("shared operations keep the same schema in every projection", () => {
  const seen = new Map();
  for (const [key, {app, kind, method: m}] of inventory.methods) {
    if (kind !== "A" || !apps.has(app)) continue;
    if (!/^localhost:\/\/(object|capsules|model|services)\//.test(m.resource)) continue;
    const operation = m.resource + " " + m.operation;
    const schemas = [m.input_schema, m.output_schema];
    if (seen.has(operation)) assert.deepEqual(schemas, seen.get(operation), key);
    seen.set(operation, schemas);
  }
});

// Serde accepts a missing optional field. Compare the whole set as well as
// testing generated calls in the Rust readers, so removing one also fails.
function record(source, declaration) {
  const at = source.indexOf(declaration);
  assert(at >= 0, declaration);
  const body = source.slice(at + declaration.length).split(/\n\s*}/, 1)[0];
  const fields = [...body.matchAll(/^\s*(?:pub(?:\(crate\))? )?(\w+): ([^,\n]+)/gm)];
  assert(fields.length, declaration);
  return fields.map(([, name]) => name).sort();
}

test("descriptions include optional fields read by the production types", () => {
  const check = (key, file, type, branch) => {
    const shape = method(key).input_schema;
    const input = branch === undefined ? shape : shape.oneOf[branch];
    assert.deepEqual(Object.keys(input.properties).sort(), record(api(file), type + " {"), key);
  };
  check("library/sealed/objects.browse", "gateway_library_service", "struct Listed", 0);
  check("library/sealed/objects.browse", "gateway_library_service", "struct Sought", 1);
  check("library/sealed/object.open", "gateway_library_service", "struct Shown");
  check("chat-room/app/message.send", "gateway_chat_app", "    Send");
  check("chat-room/app/room.view", "gateway_chat_app", "    News");
  check("people/people.summary", "gateway_people_app", "    Summary");
  check("people/profile.update", "gateway_people_app", "    Profile");
  check("people/contacts.remove", "gateway_people_app", "    Remove");
  check("_next/people/profile.update", "gateway_people_service", "struct Name");
  for (const id of ["contacts.remove", "contacts.block"]) {
    check("_next/people/" + id, "gateway_people_service", "struct Id");
  }
  check("_next/people/people.summary", "gateway_people_service", "struct Part");
  check("_next/people/presence.read", "gateway_people_service", "struct Part");
  check("system/offers.list", "gateway_sharing", "struct SharingPage");
  check("system/offer.change", "gateway_home_system", "struct ServicesOfferUpdateRequest");
  const appearance = api("gateway_app_services").split('"appearance" => {')[1].split("];")[0];
  const names = [...appearance.matchAll(/"(\w+)"/g)].map(([, field]) => field);
  assert.deepEqual(Object.keys(method("system/settings.update").input_schema.properties).sort(), names.sort());
  check("assistant/sealed/run.create", "gateway_provider_proxy", "struct ModelRunsCreateGatewayRequest");
  check("assistant/sealed/run.events", "gateway_provider_proxy", "struct ModelRunEventsGatewayRequest");
  for (const op of ["get", "cancel"]) {
    check("assistant/sealed/run." + op, "gateway_provider_proxy", "struct ModelRunAccessGatewayRequest");
  }
});

test("catalog and presence reads use GET with no method arguments", () => {
  const routes = api("gateway").replace(/\s+/g, "");
  for (const [key, path, handler] of [
    ["people/presence.read", "people/presence", "people_collaboration_presence"],
  ]) {
    assert(routes.includes(`"/api/apps/${path}",get(${handler})`), key);
    assert.deepEqual(method(key).input_schema, {type: "object", properties: {}, additionalProperties: false});
  }
});

test("typed replies include the fields that Home returns", () => {
  const model = read("capsules/model-provider/src/contract.rs");
  for (const op of ["create", "get", "cancel", "events"]) {
    const fields = record(model, "pub struct " + (op === "events" ? "RunEventsPage" : "RunView") + " {");
    assert.deepEqual(Object.keys(method("assistant/sealed/run." + op).output_schema.properties).sort(), fields);
  }
  for (const [key, file, name] of [
    ["people/presence.read", "gateway_collaboration_presence", "PeopleCollaborationPresenceSnapshot"],
  ]) {
    assert.deepEqual(Object.keys(method(key).output_schema.properties).sort(), record(api(file), "struct " + name + " {"));
  }
});

const kind = v => v === null ? "null" : Array.isArray(v) ? "array" : Number.isInteger(v) ? "integer" : typeof v;

// Select a branch for one reply before checking coverage across replies.
function matchesOutput(schema, value) {
  if (schema.oneOf) return schema.oneOf.filter(branch => matchesOutput(branch, value)).length === 1;
  if (![].concat(schema.type).includes(kind(value))) return false;
  if (schema.enum && !schema.enum.includes(value)) return false;
  if (typeof value === "number" && value < schema.minimum) return false;
  if (Array.isArray(value)) return value.every(item => matchesOutput(schema.items, item));
  if (value === null || typeof value !== "object") return true;
  if (schema.required?.some(key => !Object.hasOwn(value, key))) return false;
  return Object.entries(value).every(([key, field]) => {
    if (!Object.hasOwn(schema.properties ?? {}, key)) return schema.additionalProperties !== false;
    const child = schema.properties[key];
    return (key === "data" && !Object.keys(child).length) || matchesOutput(child, field);
  });
}

// Rust validates each reply. Check the reverse direction as well. Every
// documented field, including optional fields and nulls, needs a witness.
function coveredOutput(schema, values, path) {
  assert(values.length, path);
  if (schema.oneOf) {
    const groups = schema.oneOf.map(branch => ({branch, replies: []}));
    for (const value of values) {
      const matches = groups.filter(({branch}) => matchesOutput(branch, value));
      assert.equal(matches.length, 1, path);
      matches[0].replies.push(value);
    }
    for (const {branch, replies} of groups) coveredOutput(branch, replies, path);
    return;
  }
  if (path.endsWith("/run.events.events[].data") || path === "model-provider/runs_events.events[].data") {
    assert.deepEqual(schema, {}, path); // Run event data can be any JSON value.
    assert(values.some(v => typeof v === "string"), path);
    assert(values.some(v => v && typeof v === "object" && !Array.isArray(v)), path);
    return;
  }
  assert.deepEqual(new Set(values.map(kind)), new Set([].concat(schema.type)), path);
  // The cold store has no address list. A null list has no elements,
  // while a null inside an actual list still has to match its item type.
  if (schema.items) coveredOutput(schema.items, values.filter(v => v !== null).flat(), path + "[]");
  for (const value of values) {
    if (schema.enum) assert(schema.enum.includes(value), path);
    if (typeof value === "number" && schema.minimum !== undefined) assert(value >= schema.minimum, path);
  }
  if (schema.properties) {
    for (const key of schema.required ?? []) assert(values.every(v => Object.hasOwn(v, key)), path + "." + key);
    assert.deepEqual(new Set(values.flatMap(Object.keys)), new Set(Object.keys(schema.properties)), path);
    for (const [key, field] of Object.entries(schema.properties)) {
      coveredOutput(field, values.filter(v => Object.hasOwn(v, key)).map(v => v[key]), path + "." + key);
    }
  }
}

test("oneOf distinguishes replies with the same required key and rejects ambiguous replies", () => {
  const branch = value => ({type: "object", properties: {value}, required: ["value"], additionalProperties: false});
  const yes = branch({type: "string", enum: ["yes"]});
  const no = branch({type: "string", enum: ["no"]});
  const count = branch({type: "integer", minimum: 0});
  const detail = {...yes, properties: {...yes.properties, note: {type: "string"}}, required: ["value", "note"]};
  const schema = {oneOf: [yes, no, count, detail]};
  const replies = [{value: "yes"}, {value: "no"}, {value: 0}, {value: "yes", note: "done"}];
  coveredOutput(schema, replies, "choice");
  for (const wrong of [{value: "maybe"}, {value: -1}, {value: false}, {value: 0, extra: true}]) {
    assert.throws(() => coveredOutput(schema, [...replies, wrong], "choice"), assert.AssertionError);
  }
  const ambiguous = {oneOf: [yes, branch({type: "string"})]};
  assert.throws(() => coveredOutput(ambiguous, replies.slice(0, 2), "choice"), assert.AssertionError);
});

test("a stopped store has a null list, while each address in a list is a string", () => {
  const list = method("ipfs-provider/status").output_schema.properties.swarm_addrs;
  assert.deepEqual(list, {type: ["array", "null"], items: {type: "string"}});
  coveredOutput(list, [null, ["address"]], "addresses");
  for (const wrong of [[null, [null]], [null, []], [["address"]], [null, ["address", null]]]) {
    assert.throws(() => coveredOutput(list, wrong, "addresses"), assert.AssertionError);
  }
});

test("reply examples cover every Class-A output in the described apps", () => {
  const groups = JSON.parse(read("elastos/crates/elastos-server/src/api/method_replies.json"));
  const expected = [...inventory.methods].filter(([, m]) => apps.has(m.app) && m.kind === "A");
  assert.deepEqual(groups.flatMap(g => g.methods).sort(), expected.map(([key]) => key).sort());
  for (const {methods, replies} of groups) {
    for (const key of methods) coveredOutput(method(key).output_schema, replies, key);
  }
});

test("Viewer reads a supported file name from either Home launch field", () => {
  const {input_schema: input, output_schema: output} = method("file-viewer/file.open");
  const names = input.anyOf.map(branch => branch.required[0]);
  const reader = api("gateway_home_runtime").split("async fn open_file(")[1].split("query.retain")[0];
  assert.deepEqual(names, [...reader.matchAll(/query\.remove\("(\w+)"\)/g)].map(([, name]) => name));
  for (const name of names) {
    const uri = input.properties[name].examples[0];
    assert.equal(kindOf(uri.split("/").at(-1)), "pdf");
    assert.equal(kindOf(uri + ".unknown"), "");
  }
  assert.equal(output.type, "null");
});

test("Documents keeps its viewer filters and accepts one local address", () => {
  const m = method("documents/document.open");
  assert.deepEqual(m.input_schema.accepts, [
    {kind: "library_object", extensions: [".md", ".txt"], mime: ["text/plain", "text/markdown"]},
  ]);
  const pattern = new RegExp(m.input_schema.pattern);
  assert.match(m.input_schema.examples[0], pattern);
  for (const wrong of ["localhost://", "other://file", "localhost://a\0b"]) assert.doesNotMatch(wrong, pattern);
  assert.equal(m.output_schema.type, "null");
});

test("the Library picker reads the described request before it asks Home to open", () => {
  // Exercise just the two pure request checks with a local handoff in place of a window.
  const source = read("capsules/home/browser/home-shell-host.js");
  const start = source.indexOf("function openLibraryPicker(");
  const end = source.indexOf("function acceptLibraryPicker(", start);
  assert(start >= 0 && end > start);
  const context = {homeToken: "test", source: {}, targetId: "chat-room"};
  const parse = runInNewContext(source.slice(start, end) + "\nopenLibraryPicker", {
    launchedAppContexts: new Map([["test", context]]),
    cancelLibraryPicker() {},
    openTargetFromHomeGui: target => target,
    crypto: {randomUUID: () => "selection"},
    say: {english: () => "invalid request"},
  });
  const make = schema => schema.enum?.[0] ?? (schema.type === "string" ? "sample" :
    Object.fromEntries(schema.required.map(k => [k, make(schema.properties[k])])));
  for (const app of ["library/sealed"]) {
    const key = app + "/object.choose";
    assert.equal(inventory.methods.get(key).kind, "A", key);
    const shape = method(key).input_schema;
    const targets = shape.properties.query.properties.returnTarget.enum;
    assert.deepEqual(targets, ["browser"]);
    for (const target of targets) {
      const request = make(shape);
      request.query.returnTarget = context.targetId = target;
      context.pickerRequest = null;
      assert.equal(parse(context, request), "library");
      for (const name of shape.required) {
        const wrong = {...request};
        delete wrong[name];
        assert.throws(() => parse(context, wrong), /invalid request/);
      }
      assert.throws(() => parse(context, {...request, requestId: 3}), /invalid request/);
    }
  }
});

test("every callable method has a reply check, including new folders", () => {
  for (const [key, row] of inventory.methods) {
    if (row.kind === "A") assert(apps.has(row.app), key);
  }
});

test("the native model offer includes local limits and hosted terms when present", () => {
  const model = read("capsules/model-provider/src/contract.rs");
  const offer = method("model-provider/offers_list").output_schema.properties.offers.items;
  assert.deepEqual(Object.keys(offer.properties).sort(), record(model, "pub struct OfferSummary {"));
});

test("native inputs cover the fields read after Home adds the call context", () => {
  const types = {
    "chain-provider": read("capsules/chain-provider/src/protocol.rs"),
    "did-provider": read("capsules/did-provider/src/main.rs"),
    "ipfs-provider": read("capsules/ipfs-provider/src/main.rs"),
    "object-provider": read("elastos/crates/elastos-server/src/library.rs"),
  };
  const binding = ["executable_actor", "launch_id", "proof_binding_id", "session_id", "grant_id"];
  for (const [key, {app, kind, method: m}] of inventory.methods) {
    if (kind !== "A" || !Object.hasOwn(types, app)) continue;
    const name = m.id.split("_").map(w => w[0].toUpperCase() + w.slice(1)).join("");
    const source = types[app].split(app === "object-provider" ? "enum ObjectProviderRequest {" : "enum Request {")[1];
    const variant = source.match(new RegExp("^    " + name + "(,| \\{)", "m"));
    assert(variant, key);
    const context = app === "object-provider" ? ["principal_id"] : ["_runtime_invocation"];
    if (app === "object-provider" && m.id.endsWith("_viewer")) context.push(...binding);
    const params = variant[1] === "," || source.slice(variant.index).startsWith("    " + name + " {}")
      ? [] : record(source, variant[0]).filter(field => !context.includes(field));
    assert.deepEqual(Object.keys(m.input_schema.properties).sort(), params, key);
  }
});

test("Home, Custody, game and media calls match their readers", () => {
  const fields = (schema, source, type) =>
    assert.deepEqual(Object.keys(schema.properties).sort(), record(source, "struct " + type + " {"), type);
  for (const app of ["home", "home-cli", "home-desk"]) {
    const m = method(app + "/shell.switch");
    fields(m.input_schema, api("gateway_models"), "HomeActiveShellUpdate");
    fields(m.output_schema, api("gateway_models"), "HomeActiveShellSummary");
    fields(m.output_schema.properties.candidates.items, api("gateway_models"), "HomeActiveShellCandidate");
  }
  for (const [id, type] of [["node_card.read", "CardRead"], ["node_card.fetch", "CardFetch"],
    ["offer.set", "Offer"], ["pool.check", "Check"]]) {
    fields(method("custody/custody." + id).input_schema, api("gateway_custody"), "Custody" + type + "Request");
  }
  for (const [id, file, type] of [["pool.read", "pool_setup", "PoolView"],
    ["pool.verify", "pool_setup", "VerifyView"], ["pool.notify", "pool_notices", "PoolNoticesView"],
    ["offer.read", "consent", "OfferView"], ["offer.set", "consent", "OfferView"]]) {
    fields(method("custody/custody." + id).output_schema,
      read("elastos/crates/elastos-server/src/custody_" + file + ".rs"), type);
  }
  const start = read("capsules/gba-emulator/src/start.rs");
  for (const key of ["gba-emulator/game.open", "gba-nonogram/asset.open"]) {
    const input = method(key).input_schema.properties;
    fields(input.game, start, "Offer");
    const file = input.game.properties.file;
    fields(file, start, "Handed");
    assert.deepEqual(file.anyOf, [{required: ["grant"]}, {required: ["resource"]}]);
    assert.deepEqual(file.properties.size, {type: "integer", minimum: 1, maximum: 64 * 1024 * 1024});
    fields(input.now, start, "Now");
    assert.equal(method(key).output_schema.type, "null");
  }
  fields(method("media-viewer/file.open").input_schema.properties.file,
    read("capsules/media-viewer/src/viewer.rs"), "Handed");
});

test("both Browser projections use the gateway body fields and keep each signal distinct", () => {
  const source = read("elastos/crates/elastos-common/src/browser_protocol.rs");
  for (const app of ["browser", "browser/sealed"]) {
    for (const [op, type] of [["page.open", "Open"], ["page.close", "PageClose"],
      ["page.input", "Input"], ["display.attach", "WebrtcSignal"]]) {
      const input = method(app + "/" + op).input_schema;
      const fields = record(source, "pub struct Browser" + type + "Request {");
      const names = (input.oneOf ?? [input]).flatMap(shape => Object.keys(shape.properties));
      assert.deepEqual([...new Set(names)].sort(), fields.map(k => k === "signal_type" ? "type" : k).sort(), op);
    }
    const branches = method(app + "/display.attach").input_schema.oneOf;
    assert.deepEqual(branches.map(branch => branch.properties.type.enum[0]).sort(),
      ["answer", "candidate", "display_attach", "end_of_candidates", "offer"]);
  }
});

test("the catalog returns only a successful launch or a route without a runtime launch", () => {
  const catalog = api("gateway_capsule_catalog");
  const dispatch = catalog.split("async fn dispatch_capsule_launch_affordance(")[1].split("async fn finish_catalog_launch")[0];
  const output = catalog.split("fn catalog_launch_output(")[1].split("fn runtime_launch_refusal(")[0];
  // An app that Home draws has its run and its right beside that.
  const drawn = output.split("Some(HomeLaunchDrawn {")[1].split("})")[0];
  const fields = [...output.matchAll(/^\s*"(\w+)":/gm), ...drawn.matchAll(/^\s*(\w+):(?! None)/gm)].map(([, name]) => name).sort();
  const groups = JSON.parse(read("elastos/crates/elastos-server/src/api/method_replies.json"));
  assert.match(dispatch, /\.input\s*\.get\("target"\)/);
  assert.match(catalog, /"launched" => None/);
  for (const app of ["home-cli", "home-desk"]) {
    const key = app + "/capsule.open";
    assert.deepEqual(method(key).input_schema.required, ["target"]);
    assert.deepEqual(Object.keys(method(key).output_schema.properties).sort(), fields);
    const {replies} = groups.find(g => g.methods.includes(key));
    assert.deepEqual(new Set(replies.map(r => r.launch_status)), new Set(["launched", null]));
  }
});

test("Library reports the number of links left behind after it finishes a move", () => {
  const library = read("elastos/crates/elastos-server/src/library.rs");
  const finish = library.split("fn place_moved_links(")[1].split("fn refresh_revision_after_links(")[0];
  assert.match(finish, /answer\.remove\(LEFT_LINKS\), answer\.remove\(LEFT_FOLDERS\)/);
  assert.match(finish, /answer\.insert\("links_left_behind"\.into\(\), \(count - placed\)\.into\(\)\)/);
  for (const op of ["rename", "move", "trash", "restore"]) {
    const out = method("object-provider/" + op).output_schema;
    assert.deepEqual(out.properties.links_left_behind, {type: "integer", minimum: 1}, op);
    assert(!out.required.includes("links_left_behind"), op);
    for (const field of ["_left_links", "_left_folders"]) assert(!Object.hasOwn(out.properties, field), op);
  }
});
