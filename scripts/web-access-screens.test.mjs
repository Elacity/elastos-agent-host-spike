import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";

const source = readFileSync(new URL("../capsules/home/browser/gui/screen/mount.js", import.meta.url), "utf8");
const delivery = source.slice(source.indexOf("  const SERVICES ="), source.indexOf("  // -- the screen"));
const change = { scope: "web-access", kind: "web-access.changed" };

for (const service of ["wallet", "catalog", "settings"]) {
  test(`Web access changes reach the ${service} service once per batch`, () => {
    const heard = [];
    const changed = vm.runInNewContext(delivery + "\nchanged", {
      first: true, life: { live: () => true },
      sayer: { async say({ changed }) { heard.push(changed.service); } },
    });
    changed([change, change]);
    assert.equal(heard.filter(name => name === service).length, 1);
  });
}
