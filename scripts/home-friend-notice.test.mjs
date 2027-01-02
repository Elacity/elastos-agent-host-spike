// The quiet hours, in which a friend's message makes no notice. The notice itself
// is the desktop view's (capsules/home-desk/src/news.rs).
import assert from "node:assert/strict";
import test from "node:test";
import { quietNow } from "../capsules/home/browser/gui/shell-friend-notice.js";

const at = (hour, minute = 0) => new Date(2026, 11, 24, hour, minute);
const night = { from: 22 * 60, to: 7 * 60 };

test("Quiet hours reach over midnight and end on the minute", () => {
  assert.deepEqual([at(21, 59), at(22), at(0), at(6, 59), at(7), at(12)].map((now) => quietNow(night, now)),
    [false, true, true, true, false, false]);
  const noon = { from: 720, to: 780 };
  assert.deepEqual([at(12), at(12, 59), at(13), at(0)].map((now) => quietNow(noon, now)), [true, true, false, false]);
  for (const none of [null, undefined, {}, { from: 60, to: 60 }, { from: -1, to: 60 }, { from: 0, to: 1440 }]) {
    assert.equal(quietNow(none, at(0, 30)), false);
  }
});
