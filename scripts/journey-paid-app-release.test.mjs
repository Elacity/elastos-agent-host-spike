// Cross-package checks for path 22. The app tests exercise the actual screen and transitions.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import answers from "../capsules/home/browser/answers.js";
import { rustKeys } from "./words/rust.mjs";

const read = path => readFileSync(new URL("../" + path, import.meta.url), "utf8");
const server = file => read("elastos/crates/elastos-server/src/" + file + ".rs");
const rules = read("elastos/crates/elastos-frame-rules/src/v3/services.rs").split("Service::Catalog,")[1].split("Service::Assistant,")[0];
const catalog = server("api/gateway_catalog_service") + server("api/gateway_catalog_service/goods") + server("api/gateway_catalog_service/shown");
const path = read("scripts/v3-acceptance/path-22-paid-app.py");
const buyer = read("scripts/journey-paid-app.mjs");
const seller = read("scripts/journey-paid-app-sell.mjs");

for (const [operation, access, handler] of [
  ["passes", "R", "passes_on_sale"], ["paid-apps", "C", "paid_apps"],
  ["sell-pass", "C", "sell_pass"], ["pass-channels", "C", "pass_channels"],
]) test(`the sealed catalog uses the owner's existing ${handler} handler`, () => {
  assert.ok(rules.includes(`("${operation}", ${access})`));
  assert.ok(catalog.includes(`"${operation}"`) && catalog.includes(`${handler}(`));
});

test("Wallet distinguishes a sale from a purchase and a payment permission", () => {
  const words = server("api/gateway_wallet_service/words").split("fn purchase(")[1].split("fn could_take_money")[0];
  for (const key of ['"sell"', '"copies"', '"channel"', '"seller"', '"buy"']) assert.ok(words.includes(key), key);
});

test("Wallet Activity has both languages for each pass transaction", () => {
  const sent = server("api/gateway_wallet_service/words").split("fn sent(")[1].split("fn coin(")[0];
  const lines = rustKeys(sent).map(key => answers[key]);
  for (const [en, de] of [
    ["Pass for {app} · {price} to {seller} through {to} on {chainLabel}", "Pass für {app} · {price} an {seller} über {to} auf {chainLabel}"],
    ["Payment approval for {app} · {price} at {to} on {chainLabel}", "Zahlungsfreigabe für {app} · {price} bei {to} auf {chainLabel}"],
    ["Sale of passes for {app} · {price} each at {to} on {chainLabel}", "Verkauf von Pässen für {app} · je {price} bei {to} auf {chainLabel}"],
  ]) assert.equal(lines.find(line => line.en === en)?.de, de, en);
});

test("the offer shows a screenshot supplied by the publisher", () => {
  for (const source of [server("marketplace_capsule_publish"), catalog, read("capsules/marketplace/sealed/src/view/sheets.rs")])
    assert.ok(source.includes("screenshots"));
  assert.ok(buyer.includes("Screenshot"));
});

test("the buyer turns paid apps on from the offer before buying", () => {
  assert.ok(buyer.includes('button("Turn on paid apps")'));
  assert.ok(buyer.indexOf('button("Turn on paid apps")') < buyer.indexOf('button(`Buy for'));
});

test("the paid project names a dependency and the buyer gets it", () => {
  assert.ok(!server("marketplace_capsule_publish").includes("ensure!(admitted.pins.is_empty()"));
  assert.ok(path.includes("dependency") && path.includes("slots / dependency"));
});

test("the starter checks again without the pass independently of launch refusal", () => {
  const friend = path.slice(path.indexOf('five["refused"](sam'));
  let previous = -1;
  for (const action of ["launch(sam, cid)", "chain.holders.discard(lent)", 'five["press"](sam', "sam.frame(app, CLOSED)", "assert OPEN not in closed", "native_tests("]) {
    const next = friend.indexOf(action);
    assert.ok(next > previous, action);
    previous = next;
  }
  assert.ok(read("elastos/crates/elastos-server/src/init/starter_paid.rs.in").includes('contains("This app stays closed'));
});

test("all participants install release archives and use sealed Wallet and Marketplace", () => {
  assert.ok(path.includes("release_apps.install") && path.includes("release_apps.record"));
  assert.ok(!path.includes("ELASTOS_SEALED_MARKETPLACE"));
  for (const script of [seller, buyer]) {
    assert.doesNotMatch(script, /wallet-request|wallet-qr-address|open-paid-apps|paid-apps-dialog/);
    assert.ok(script.includes("paid-app-home.mjs"));
  }
});

test("both people use both screen sizes with fresh Homes", () => {
  assert.ok(path.includes('("desk", "phone")') && path.match(/size=size/g)?.length >= 2);
  for (const script of [seller, buyer]) assert.ok(script.includes("base, size)"));
});

test("the journey jobs are required even for a lane pull request", () => {
  const ci = read(".github/workflows/ci.yml");
  for (const name of ["programs-linux", "programs-macos", "linux", "macos"].map(part => "v3-journeys-" + part)) {
    const job = ci.split(`\n  ${name}:\n`)[1].split(/\n  [\w-]+:\n/)[0];
    assert.ok(!job.includes("spark/") && !/^    if:/m.test(job));
    assert.ok(!ci.split("full_proof = ")[1].split("failed = ")[0].includes(name));
  }
});

test("the maker reads and copies the build command without putting it in page prose", () => {
  const screen = read("capsules/marketplace/sealed/src/sale/screen.rs");
  assert.ok(screen.includes("marketplace.what_to_run_in_the_apps_folder"));
  assert.ok(screen.includes(".value(command)") && screen.includes(".copies(command)"));
  assert.ok(seller.includes("inputValue()") && seller.includes("What to run in the app's folder"));
});
