// What an app in a browser tab of its own talks to, for tests without a Home:
// the openings of gateway_home_tab.rs, with Home's side of each in the test.
import { randomUUID } from "node:crypto";
import { readFileSync } from "node:fs";

const RULES = JSON.parse(readFileSync(new URL("../fixtures/tab-rules.json", import.meta.url), "utf8"));

/** The rules under which Home at this address serves such an app: a document without
    an origin. A test of browser_capsules.rs holds the list to what Home sends. */
export const tabRules = (app, home) => RULES[app].replaceAll("HOME", home);
export const TAB_APPS = Object.keys(RULES);

export function createOpenings() {
  const rows = new Map();
  const said = (row) => ({ opening: row.opening, status: row.status, acknowledged: row.acknowledged });
  return {
    rows,
    /** A launch of `target`: the address of its tab, and what became of it. */
    open(target, start = {}, source = "Library") {
      const opening = `tab-${randomUUID()}`;
      const row = { opening, target, start, source, status: "pending", acknowledged: false, visit: "", choice: null, asks: [] };
      rows.set(opening, row);
      row.address = `/apps/${target}/#opening=${opening}`;
      /** Home's yes, with its result, or its no. */
      row.answers = (ok, result) => {
        const ask = row.asks.find((it) => !it.answer);
        ask.answer = { ask: ask.id, ok, ...(ok && result && { result }) };
      };
      return row;
    },
    /** One POST of Home's page. */
    home({ opening, action, ask, ok, result }) {
      const row = rows.get(opening);
      if (!row) return [200, { opening, status: "ended", acknowledged: false }];
      if (action === "answer") {
        const its = row.asks.find((it) => it.id === ask && !it.answer);
        if (!its) return [409, { error: "nothing waits for this answer" }];
        its.answer = { ask, ok, ...(ok && result && { result }) };
      } else if (action === "cancel" || (action === "retry" && !row.acknowledged)) row.status = "ended";
      const next = action === "retry" && !row.acknowledged ? this.open(row.target, row.start, row.source) : null;
      const asks = row.asks.filter((it) => !it.answer).map(({ id, wish }) => ({ id, wish }));
      return [200, { ...said(row), ...(asks.length && { asks }), ...(row.choice && { choice: row.choice }),
        ...(next && { next: { destination: "tab", target: next.target, title: next.target, opening: next.opening } }) }];
    },
    /** One POST of the tab: [status, answer]. `token` is what it named itself. */
    tab({ opening, action, visit, choice, ask, ...wish }, token) {
      const row = rows.get(opening);
      if (!row || row.status === "ended") return [200, { opening, status: "ended", acknowledged: false }];
      if (token !== opening) return [403, { error: "open the item again from Home" }];
      if (action === "start") {
        Object.assign(row, { visit: randomUUID(), left: false });
        return [200, { ...said(row), target: row.target, start: row.start, source: row.source, visit: row.visit }];
      }
      if (visit !== row.visit) return [200, { opening, status: "ended", acknowledged: false, elsewhere: row.left ? "left" : "open" }];
      let more = {};
      if (action === "ready") Object.assign(row, { status: "ready", acknowledged: true });
      else if (action === "failed" && !row.acknowledged) row.status = "failed";
      else if (action === "done") Object.assign(row, { status: "ended", choice });
      else if (action === "leave") row.left = true;
      else if (action === "take_back") row.asks = row.asks.filter((it) => it.id !== ask);
      else if (action === "request") {
        const id = randomUUID();
        row.asks.push({ id, wish });
        more = { ask: id };
      } else if (action === "status") {
        row.left = false;
        const answers = row.asks.filter((it) => it.answer).map((it) => it.answer);
        row.asks = row.asks.filter((it) => !it.answer);
        if (answers.length) more = { answers };
      }
      return [200, { ...said(row), ...more }];
    },
  };
}
