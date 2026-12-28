// What lib/update-hop-seen.mjs accepts as the words of the update card.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { AVAILABLE, readDone, readOffer, updated, UP_TO_DATE } from "./lib/update-hop-seen.mjs";

const card = ({ heading = "Update to ElastOS 3.0.1", status = AVAILABLE, title = "WHAT'S NEW", news = "Fixture next",
  publisher = "did:key:z6MksYrZzad7EnByyws8hXBqPEvE3apwtqpj15dwebAymbZd", button = "Update and restart Home" } = {}) =>
  [heading, status, title, news, "Publisher", publisher, button].join("\n\n");
const offer = (changed) => () => readOffer(card(changed), "3.0.1", "Fixture next");

test("an offer names the release, says what happens, what is new, and has its button", () => {
  assert.equal(offer()()[0], "Update to ElastOS 3.0.1");
  for (const [changed, said] of [
    [{ heading: "Update to ElastOS 3.0.0" }, /offered version/],
    [{ heading: "ElastOS update" }, /offered version/],
    [{ status: UP_TO_DATE }, /that an update is available/],
    [{ status: "The downloaded update did not match what the publisher signed." }, /that an update is available/],
    [{ news: "Fixture tampered-binary" }, /what is new/],
    [{ title: "Changes" }, /what is new/],
    [{ button: "Waiting for update status" }, /no button/],
    [{ news: "Fixture next over the internet" }, /transport jargon/],
    [{ status: "Check again when Carrier is connected." }, /transport jargon/],
  ]) assert.throws(offer(changed), said, JSON.stringify(changed));
});

test("after the update the card says so and offers nothing", () => {
  readDone(`ElastOS update\n${updated("3.0.1")}`, "3.0.1");
  readDone(`ElastOS update\n${UP_TO_DATE}`, "3.0.1");
  assert.throws(() => readDone(`ElastOS update\n${updated("3.0.0")}`, "3.0.1"), /does not say that the update is done/);
  assert.throws(() => readDone("ElastOS update\nChecking for updates.", "3.0.1"), /does not say that the update is done/);
  assert.throws(() => readDone(`${updated("3.0.1")}\nUpdate and restart Home`, "3.0.1"), /still offers/);
});

test("these are the sentences that System writes", () => {
  const system = readFileSync(new URL("../capsules/system/browser/system.js", import.meta.url), "utf8");
  assert(system.includes(`"${AVAILABLE}"`));
  assert(readFileSync(new URL("update-hop-compare.py", import.meta.url), "utf8").includes(`CLI_OFFERED = "${AVAILABLE}"`));
  assert(system.includes("`Updated to ${readText(controller.new_version)}. Reload Home to finish.`"));
  assert(readFileSync(new URL("../elastos/crates/elastos-server/src/update_controller.rs", import.meta.url), "utf8").includes(`"${UP_TO_DATE}"`));
});
