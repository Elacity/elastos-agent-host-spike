import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { bindSpeed, speedAdvice, speedRows } from "../capsules/home/browser/settings/speed-section.js";

const row = (limit, value, most, unit = "MiB", state = "holds") => ({ limit, value, most, unit, state, title: "x", readings: 1 });
const report = rows => ({ version: "3.1.0", rows });
const well = [row("open", 312, 500, "ms"), row("helper", 3.4, 24), row("package", 0.3, 2), row("idle", 118, 250)];

test("a person reads each limit in seconds and megabytes", () => {
  const rows = speedRows(report(well));
  assert.deepEqual(rows.map(one => [one.name, one.value]), [
    ["Opening an app", "0.31 s of at most 0.50 s"],
    ["Home without open apps", "123.7 MB of at most 262.1 MB"],
    ["The program each app runs in", "3.6 MB of at most 25.2 MB"],
    ["The largest app", "314.6 KB of at most 2.1 MB"],
  ]);
  assert.ok(rows.every(one => one.note === "" && !one.lost));
  assert.equal(speedAdvice(rows), "");
});

test("a limit without a reading is never said to hold", () => {
  const rows = speedRows(report([row("open", null, 500, "ms", "unread"), row("helper", null, 24, "MiB", "unread"), row("idle", null, 250, "MiB", "unread")]));
  assert.deepEqual(rows.map(one => [one.limit, one.value, one.note]), [
    ["open", "Not known yet", "Open an app, then look here again."],
    ["idle", "Not known yet", "Home could not read this."],
    ["helper", "Not known yet", "No app is open."],
  ]);
});

test("Home's own memory is not known while an app runs, and the page says why", () => {
  const programs = [{ name: "elastos", bytes: 300 << 20 }, { name: "elastos-component-worker", bytes: 4 << 20 }];
  const rows = speedRows({ ...report([row("helper", 4, 24), row("idle", null, 250, "MiB", "unread")]), programs });
  assert.deepEqual([rows[0].value, rows[0].note, rows[0].lost], ["Not known yet", "Home reads this while no app runs.", false]);
  assert.equal(speedAdvice(rows), "");
});

test("a lost or tight limit says so, and only a lost one gives advice", () => {
  const tight = speedRows(report([row("idle", 240, 250, "MiB", "tight")]));
  assert.equal(tight[0].note, "Close to the most it should need.");
  assert.equal(speedAdvice(tight), "");
  for (const [limit, words] of [["open", /restart Home/], ["idle", /Restart Home/], ["package", /publisher/], ["helper", /publisher/]]) {
    const lost = speedRows(report([row(limit, 999, 1, "MiB", "lost")]));
    assert.equal(lost[0].note, "More than it should need.");
    assert.match(speedAdvice(lost), words);
  }
});

test("an answer of another shape shows nothing instead of a wrong number", () => {
  for (const answer of [null, {}, { rows: "no" }, report([null, { limit: "open" }, row("other", 1, 2)])]) {
    assert.deepEqual(speedRows(answer), []);
  }
});

function page() {
  const node = () => ({ children: [], dataset: {}, textContent: "", hidden: true,
    append(...more) { this.children.push(...more); }, replaceChildren(...more) { this.children = more; } });
  const parts = { dl: node(), "[role=status]": node() };
  const section = { hidden: true, querySelector: name => parts[name] };
  return { section, parts, document: { querySelector: name => (assert.equal(name, "#speed"), section), createElement: node } };
}

test("the section shows what Home says and stays hidden when Home says nothing", async () => {
  const { section, parts, document } = page();
  let answer = async () => report(well);
  const asked = [];
  const load = bindSpeed(document, (url, init) => { asked.push([url, init.headers]); return answer(); }, () => ({ token: "t" }));
  await load();
  assert.deepEqual(asked, [["/api/apps/system/speed", { token: "t" }]]);
  assert.equal(section.hidden, false);
  assert.equal(parts.dl.children.length, 4);
  assert.equal(parts.dl.children[0].children[1].textContent, "0.31 s of at most 0.50 s");
  answer = async () => { throw new Error("request failed: 403"); };
  await load();
  assert.equal(section.hidden, true);
});

test("System's page has the section, and no word of it names a wire", () => {
  const read = name => readFileSync(new URL(`../capsules/home/browser/settings/${name}`, import.meta.url), "utf8");
  const html = read("index.html").match(/<div id="speed"[\s\S]*?<\/dl>[\s\S]*?<\/div>/)[0];
  assert.match(html, /<dl class="system-fields"><\/dl>/);
  assert.match(html, /role="status"/);
  assert.match(read("system.js"), /if \(tab === "about"\) loadSpeed\(\);/);
  assert.doesNotMatch(html + read("speed-section.js"), /Internet|network|Carrier|\bDID\b/);
});

test("German speed and size readings keep their precision and decimal comma", (t) => {
  const before = elastosWords.language();
  t.after(() => elastosWords.set(before));
  elastosWords.set("de");
  const rows = speedRows(report(well));
  assert.equal(rows[0].name, "Eine App öffnen");
  assert.equal(speedRows(report([row("open", 999, 500, "ms", "lost")]))[0].note, "Mehr, als sie brauchen sollte.");
  assert.match(rows[0].value, /0,31 s .*0,50 s/);
  assert.match(rows[1].value, /123,7 MB .*262,1 MB/);
});

test("a slow cold start is visible beside the usual opening time", () => {
  const rows = speedRows(report([...well, row("cold", 620, 500, "ms", "lost")]));
  const cold = rows.find(one => one.limit === "cold");
  assert.equal(cold.name, "Slowest cold start");
  assert.equal(cold.value, "0.62 s of at most 0.50 s");
  assert.equal(cold.lost, true);
  assert.equal(speedAdvice(rows), speedAdvice(speedRows(report([row("open", 620, 500, "ms", "lost")]))));
});

test("a prepared opening leaves the cold start unread", () => {
  const rows = speedRows(report([...well, row("cold", null, 500, "ms", "unread")]));
  const cold = rows.find(one => one.limit === "cold");
  assert.equal(cold.value, "Not known yet");
  assert.match(cold.note, /compiled when you opened it/);
  assert.equal(cold.lost, false);
  assert.equal(speedAdvice(rows), "");
});

test("a reopened speed panel keeps its own report and words when the first read finishes", async () => {
  const { document, section, parts } = page();
  const root = { ownerDocument: document, querySelector: document.querySelector };
  const late = Promise.withResolvers();
  const requests = [];
  const home = {
    words: { say: (key, values) => key === "system.opening_an_app" ? "Start" : say(key, values), locale: () => "de" },
    formatBytes: (bytes) => (bytes / 1e6).toLocaleString("de", { maximumFractionDigits: 1 }) + " MB",
    shellHeaders: () => ({}),
    fetchJson(url, init) {
      requests.push(init);
      return requests.length === 1 ? late.promise : report(well);
    },
  };
  function open() {
    const lifetime = new AbortController();
    const load = bindSpeed(root, home.fetchJson, home.shellHeaders, lifetime.signal, home.words, home.formatBytes);
    return { load, ready: load(), close: () => lifetime.abort() };
  }
  const first = open();
  void first.load();
  assert.equal(requests.length, 1);
  first.close();
  assert.ok(requests[0].signal.aborted);
  const second = open();
  await second.ready;
  late.reject(new Error("old failure"));
  await first.ready;
  assert.equal(requests.length, 2);
  assert.equal(section.hidden, false);
  assert.deepEqual(parts.dl.children[0].children.map(node => node.textContent), ["Start", "0,31 s of at most 0,50 s"]);
  assert.equal(parts.dl.children[1].children[1].textContent, "123,7 MB of at most 262,1 MB");
  second.close();
  await second.load();
  assert.equal(requests.length, 2);
});
