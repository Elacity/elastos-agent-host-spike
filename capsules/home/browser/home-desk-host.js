// The Desktop on Home's page. Its view is a sealed app that decides, and a part of
// this page draws it (docs/HOME_DESK.md). This file starts both, passes their
// messages on, and gives the part the screens of the apps that a person opened in
// its windows.
import "./words.js";
import { peopleProfileId } from "./home-frame.js?v=home-31-2";
import { createDeskRelay } from "./home-desk-relay.js?v=home-desk-1";
import { lateFile } from "./home-later-part.js";

export const HOME_DESK_SHELL_ID = "home-desk";
const DESKTOP = "home-gui";
const inviteFile = lateFile((again) => import(`./home-invite.js?v=home-invite-3${again}`));
// A view that ends twice in this time is not started a third time.
const AGAIN_MS = 60_000;
const READ_MS = 5_000;
const INPUTS = new Set(["submit", "change", "picker"]);
// An app counts as on the screen this long after it was read. A read waits up
// to READ_MS for something new, and the next one comes two seconds later.
const SHOWN_MS = 8_000;
// So long one app is asked whether it waits for an answer, then the next.
const TURN_MS = 1_500;

const has = (message, keys) => {
  const actual = Object.keys(message).sort();
  const expected = [...keys].sort();
  return actual.length === expected.length && actual.every((key, at) => key === expected[at]);
};

export function createHomeDesk({
  launch, desktop, fetch, token, post, read, press, send, copy, choose, failed, timers, now = () => globalThis.performance.now(),
  document = null,
}) {
  let endedAt = -Infinity;
  let turn = 0;
  // The turn whose view ended and is being started again, or null.
  let starting = null;
  // The apps in the windows that Home draws: the name of a running one, with
  // the app it is and what its window showed last.
  const screens = new Map();
  let asked = { id: "", since: 0 };
  const relay = createDeskRelay({ fetch, token, post, timers, document, ended: () => void again() });

  async function view(options) {
    const launched = await launch(HOME_DESK_SHELL_ID, options);
    if (launched?.attach_kind !== "component" || launched.launch_status !== "launched" || !launched.capsule_id) {
      throw new Error(launched?.launch_detail || say.english("home.the_view_did_not_start"));
    }
    return launched.capsule_id;
  }

  // The view ended by itself. The page and the apps in its windows are still
  // there, so it is started again and hears what stands where.
  async function again() {
    const mine = turn;
    const soon = now() - endedAt < AGAIN_MS;
    endedAt = now();
    starting = mine;
    try {
      if (soon) throw new Error(say.english("home.the_view_ended_again"));
      const app = await view({});
      if (turn !== mine) return;
      relay.show(app);
      post({ type: "home:desk-again" });
    } catch (error) {
      if (turn === mine) failed(error);
    } finally {
      if (starting === mine) starting = null;
    }
  }

  async function frameCall({ kind, body }) {
    const app = typeof body?.app === "string" ? body.app : "";
    const shown = screens.get(app);
    if (!shown) return { ok: false, status: 403, text: say("home.this_app_is_in_no_window") };
    try {
      if (kind === "unused" && has(body, ["app"])) {
        // A second launch may have joined before either window got its answer.
        if (shown.at !== -Infinity) return { ok: true };
        shown.pending -= 1;
        if (shown.pending > 0) return { ok: true };
        screens.delete(app);
        // A small screen stays resident. One background read lets Runtime
        // reclaim it like any other closed window (Openers::makes_room).
        // Nothing is drawn, counted as in front or offered a question.
        await read(app, AbortSignal.timeout(READ_MS), undefined, true, false);
        return { ok: true };
      }
      if (kind === "press") return await press({ ...body, app: shown.app }, app);
      if (kind === "read") {
        shown.at = now();
        // Home says when this run has ended, and hears whether the person has it
        // in front of them.
        const frame = await read(app, AbortSignal.timeout(READ_MS), body.after, true, body.front === true);
        shown.at = now();
        if (Number.isSafeInteger(frame?.revision)) shown.revision = frame.revision;
        return { ok: true, body: frame };
      }
      // The person's own ID and their invite are for somebody else. The page names
      // the window only, and Home reads there what it copies.
      if ((kind === "copy-id" || kind === "copy-invite") && shown.app === "people") {
        const { nodes } = await read(app, AbortSignal.timeout(READ_MS)) || {};
        let text = peopleProfileId(nodes);
        if (kind === "copy-invite") {
          const { readInvite } = await inviteFile();
          text = Array.isArray(nodes) ? nodes.find((node) => node?.kind === "code" && readInvite(node.text))?.text : "";
        }
        if (text && screens.get(app) === shown) {
          await copy(text);
          return { ok: true, body: {} };
        }
      }
      // Home's own window for choosing a file lies over the whole desktop.
      if (kind === "choose" && typeof body.action === "string") {
        choose({
          app: shown.title,
          ask: async (choice) => {
            if (screens.get(app) !== shown) throw new Error(say.english("home.the_app_shows_something_else_now"));
            const { revision } = shown;
            const answer = await send("picker", { app, revision, action: body.action, choice });
            // Only Home sees the file. The window needs to know which button has had its answer.
            if (choice.kind !== "browse" && screens.get(app) === shown) {
              post({ type: "home:picker-answered", app, revision, action: body.action });
            }
            return answer;
          },
        });
        return { ok: true, body: {} };
      }
      if (kind === "shown") {
        const answer = await fetch("/api/apps/home/frame/shown", {
          method: "POST",
          headers: { "content-type": "application/json", "x-elastos-home-token": token() },
          body: JSON.stringify({ app }),
        });
        return { ok: answer.ok, status: answer.status };
      }
      if (INPUTS.has(kind)) return { ok: true, body: await send(kind, body) };
    } catch (error) {
      return { ok: false, status: Number(error?.status || 0), text: error?.message || say("home.home_did_not_take_it") };
    }
    return { ok: false, status: 400, text: say("home.home_does_not_know_this") };
  }

  return {
    // The view first: without it there is nothing to draw. `desktop()` names the
    // part of the page that draws it.
    async launch(options) {
      const mine = (turn += 1);
      endedAt = -Infinity;
      const app = await view(options);
      return { ...desktop(), shown: () => turn === mine && relay.show(app) };
    },
    hide() {
      turn += 1;
      screens.clear();
      relay.hide();
    },
    // An app without a page was started for one of the windows.
    opened(launched) {
      const id = launched?.opening || launched?.capsule_id;
      const app = launched?.capsule_id || launched?.target || "";
      // A running one that hears something new keeps what Home knows of its window.
      if (!id) return;
      const known = screens.get(id);
      if (!known) screens.set(id, { app, title: launched.title || app, revision: 0, at: -Infinity, pending: 1 });
      else if (known.at === -Infinity) known.pending += 1;
    },
    // The app on the screen that Home asks for its question to the person. One
    // that is `held`, because its question is open, stays; else one that is `due`
    // comes first, and else they take turns.
    asked(held, due) {
      const here = [...screens].filter(([, shown]) => now() - shown.at < SHOWN_MS).map(([id]) => id);
      if (due && !held) {
        const first = here.includes(asked.id) && due(asked.id) ? asked.id : here.find(due);
        if (first) {
          asked = { id: first, since: now() };
          return first;
        }
      }
      const stays = here.includes(asked.id) && (held || now() - asked.since < TURN_MS);
      if (!stays) asked = { id: here[(here.indexOf(asked.id) + 1) % here.length] || "", since: now() };
      return asked.id;
    },
    // True when the message was for this file.
    message(context, data, reply) {
      if (!["home:desk-turn", "home:frame-call"].includes(data.type)) return false;
      const mine = context.kind === "shell-frame" && context.targetId === DESKTOP
        && /^[A-Za-z0-9-]{1,64}$/.test(String(data.requestId));
      if (mine && data.type === "home:desk-turn" && has(data, ["type", "requestId", "homeToken", "turn"])
        && data.turn && typeof data.turn === "object" && has(data.turn, ["turn", "told"])) {
        // Until the view is back nobody can hear it. `home:desk-again` says when.
        if (starting === turn) reply({ ok: false, again: false, begins: true });
        else void relay.tell(data.turn).then(reply);
      } else if (mine && data.type === "home:frame-call"
        && has(data, ["type", "requestId", "homeToken", "kind", "body"])) {
        void frameCall(data).then(reply);
      } else {
        reply(null, new Error(say.english("home.home_denied_the_desktop_message")));
      }
      return true;
    },
  };
}
