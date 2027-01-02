// What the window of an app says when Home refuses to open it: how the owner gets it
// back, and never the technical cause.
import assert from "node:assert/strict";
import test from "node:test";
import "./words.mjs";
import { refusalOf } from "../capsules/home/browser/gui/desk/contents.js";
import { signInRefused } from "../capsules/home/browser/gui/shell-system.js";

const visitors = "Visitors cannot open installed apps on this Home.";
const advice = "The files of this app now carry another publisher's signature. Get the app again from the publisher with the key ab12-cd34. Your saved data is still there.";
const changedPart = "A part of Home was changed or is damaged: notes-app. Close Home, then start it again. Home puts this part back by itself.";
const leftRunning = "Runtime gave no answer for 120 seconds. It was left running, and so were the open apps. Try again in a moment. If this goes on, save your work and restart Home.";
const errorOf = ({ refused, launch_status: launchStatus, launch_detail: launchDetail }) => (refused
  ? Object.assign(new Error(`request failed: ${refused.status} Refused ${refused.detail}`), { status: refused.status })
  : { launchStatus, launchDetail });

test("the window tells the owner how to get an app back, and hides technical causes", () => {
  for (const [answer, expected] of [
    ...["was changed after the app was signed", "is missing"].map((reason) => {
      const words = `The app's part "greeting" ${reason}.`;
      return [{ launch_status: "part_refused", launch_detail: words }, words];
    }),
    [{ launch_status: "publisher_changed", launch_detail: advice }, advice],
    [{ launch_status: "closed_to_visitors", launch_detail: visitors }, visitors],
    [{ launch_status: "failed", launch_detail: "app_worker_unavailable:" },
      "Home could not start the program that runs apps. The disk may be full, or a file of Home was changed."],
    [{ launch_status: "failed", launch_detail: "v2 resident cap" },
      "Too many apps are open. Close one that you do not need. One that nobody looks at makes room: yours after 2 minutes, somebody else's after an hour."],
    [{ launch_status: "failed", launch_detail: "v2 places are busy" },
      "Home could not make room for this app in time. Close the window of one, or wait a moment. Then try again."],
    [{ launch_status: "failed", launch_detail: "v2 person share" },
      "You have as many apps open as this Home keeps for one person. Close the window of one that you do not need. After 2 minutes it makes room for another one."],
    [{ launch_status: "failed", launch_detail: "app_too_large:" }, "This app is too large to open."],
    [{ launch_status: "failed", launch_detail: "app_not_prepared:" },
      "This app could not be prepared. Open it again."],
    [{ launch_status: "runtime_left_running", launch_detail: leftRunning }, leftRunning],
    [{ refused: { status: 403, detail: JSON.stringify({ code: "capsule_admission_refused",
      error: "bundle_cid_mismatch: private detail", message: changedPart }) } }, changedPart],
    [{ launch_status: "failed", launch_detail: "runtime launch failed (400): bundle_store_io" },
      "Runtime refused to open this app."],
    // Signing in again opens none of these, so the person stays where they are.
    [{ refused: { status: 403, detail: JSON.stringify({ code: "capsule_admission_refused", error: "private detail" }) } },
      "Runtime refused to open this app."],
    [{ refused: { status: 403, detail: JSON.stringify({ code: "no_screen", error: "This app has no screen." }) } },
      "This app has no screen."],
  ]) {
    assert.equal(refusalOf(errorOf(answer), "Notes App").words, expected);
    // Signing in again opens none of these, so the person stays where they are.
    assert.equal(signInRefused(errorOf(answer)), false, expected);
  }
});

test("a refusal that a sign-in can settle still asks for one", () => {
  assert.equal(signInRefused(errorOf({ refused: { status: 403, detail: JSON.stringify({ error: "home_page_only" }) } })), true);
});
