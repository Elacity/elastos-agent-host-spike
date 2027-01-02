import assert from "node:assert/strict";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { BrowserTabs, browserDownloadInput } from "./browser-selkies-control-service.mjs";

function downloads(t) {
  const tabs = new BrowserTabs({});
  const cancelled = [];
  tabs.browser = { async request(command, { guid }) { cancelled.push([command, guid]); } };
  tabs.downloadDir = mkdtempSync(join(tmpdir(), "download-limit-"));
  t.after(() => rmSync(tabs.downloadDir, { recursive: true, force: true }));
  const begin = n => tabs.downloadBegins({ guid: String(n), suggestedFilename: n + ".txt" });
  return { tabs, begin, cancelled };
}

test("Stop checks the current download before removing its file", async t => {
  const { tabs, begin, cancelled } = downloads(t);
  const page = { tabs, browserPage: {} };
  begin(1);
  const [shown] = tabs.state().downloads;
  assert.equal(shown.state, "running");
  writeFileSync(join(tabs.downloadDir, "1"), "keep");
  tabs.downloadMoves({ guid: "1", state: "completed", receivedBytes: 4, totalBytes: 4 });
  const stop = id => browserDownloadInput(page, { command: "stop", id });
  assert.equal((await stop(shown.id)).accepted, true);
  assert.equal(tabs.readDownload({ id: shown.id, from: 0, max: 4 }).part, "a2VlcA==");
  begin(2);
  assert.equal((await stop("download:2")).accepted, true);
  assert.deepEqual(cancelled, [["Browser.cancelDownload", "2"]]);
  assert.equal(tabs.state().downloads.length, 1);
  assert.equal((await browserDownloadInput(page, { command: "drop", id: shown.id })).accepted, true);
  assert.deepEqual(tabs.state().downloads, []);
});

test("the 51st download gives notice without losing an earlier file", t => {
  const { tabs, begin, cancelled } = downloads(t);
  for (let n = 1; n <= 50; n++) begin(n);
  const kept = tabs.state().downloads;
  assert.equal(kept.length, 50);
  begin(51);
  assert.deepEqual(cancelled, [["Browser.cancelDownload", "51"]]);
  assert.deepEqual(tabs.state().downloads, kept);
  assert.equal(tabs.state().notice, "too_many_downloads");
  tabs.dropDownload(kept[0].id);
  assert.equal(tabs.state().notice, null);
  begin(52);
  assert.equal(tabs.state().downloads.length, 50);
  assert.equal(tabs.state().downloads.at(-1).state, "running");
});

test("deleting a download releases its share of the byte limit", t => {
  const { tabs, begin } = downloads(t);
  const reserve = (n, bytes) => {
    begin(n);
    tabs.downloadMoves({ guid: String(n), totalBytes: bytes, receivedBytes: 0, state: "inProgress" });
    return tabs.state().downloads.at(-1);
  };
  for (let n = 1; n <= 3; n++) assert.equal(reserve(n, 100 * 1024 * 1024).state, "running");
  assert.equal(reserve(4, 1).why, "no_room");
  tabs.dropDownload("download:1");
  assert.equal(reserve(5, 1).state, "running");
});
