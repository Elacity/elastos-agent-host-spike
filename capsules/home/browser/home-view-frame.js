// A Home view that is a sealed app, such as Terminal. Home draws its screen
// and does what a person presses in it. The view has no right of its own: it
// only names its buttons, and Home sends it the words to show
// (docs/HOME_SHELL_HOST_CONTRACT.md).
import "./words.js";
import { paintFrame, startHomeFrame } from "./home-frame.js?v=home-31-2";

const OPEN = /^home\.open\.([a-z0-9._-]{1,54})$/;
// Three empty or unavailable answers, two seconds apart: the view has ended.
const MISSES = 3;

// What a button of the view asks Home's page to do. Null: it is the view's own.
export function homeViewWish(action) {
  if (action === "home.sign-out") return { kind: "sign-out" };
  if (action === "home.view.home-desk" || action === "home.view.home-gui") return { kind: "desktop" };
  const target = OPEN.exec(action)?.[1];
  return target ? { kind: "open", target } : null;
}

// Every part of Home's summary that `home_view` in gateway_home_system.rs makes
// words of. When it changes, Home starts the view again, and the one that runs
// gets the new words.
export function homeViewFacts(summary) {
  const list = (value) => (Array.isArray(value) ? value : []);
  return JSON.stringify([
    summary?.authority?.principal_id,
    summary?.runtime?.version,
    summary?.identity?.profile?.display_name,
    summary?.identity?.profile_setup_display_name,
    summary?.notifications?.unread_count,
    list(summary?.targets).map((app) => [app.target, app.title, app.description]),
    list(summary?.notifications?.entries).map((entry) => [entry.id, entry.read, entry.created_at, entry.title, entry.body]),
    list(summary?.people?.contacts).map((contact) => [contact.contact_id, contact.display_name]),
  ]);
}

export function createHomeView(root, status, { read, press, submit, change, checkAuthority, act, again, failed, timers }) {
  if (!root) {
    const show = () => {
      throw new Error(say.english("home.this_page_has_no_place_for_a_view"));
    };
    return { shows: () => false, facts: "", show, hide() {} };
  }
  let shown = null;
  let refresh = () => {};
  const announce = (words) => {
    if (status) status.textContent = words;
  };
  const view = {
    shows: (target) => shown !== null && shown.target === target,
    get facts() {
      return shown ? shown.facts : "";
    },
    show({ target, app, title, facts }) {
      if (shown && shown.target === target && shown.app === app) {
        shown.facts = facts;
        refresh();
        return;
      }
      shown = { target, app, facts, misses: 0, asked: false, focused: false };
      root.dataset.app = app;
      root.dataset.title = title || target;
      root.dataset.frameEpoch = String(Number(root.dataset.frameEpoch || 0) + 1);
      announce("");
      refresh();
    },
    hide() {
      if (!shown) return;
      shown = null;
      delete root.dataset.app;
      root.dataset.frameEpoch = String(Number(root.dataset.frameEpoch || 0) + 1);
      paintFrame(root, { revision: 0, nodes: [] });
      announce("");
    },
  };
  const missed = (now) => {
    now.misses += 1;
    if (now.misses < MISSES) return;
    now.misses = 0;
    if (now.asked) {
      failed(now.target);
    } else {
      now.asked = true;
      now.facts = "";
      again();
    }
  };
  const watched = async (signal, after) => {
    const now = shown;
    if (!now) return { revision: 0, nodes: [] };
    let frame;
    try {
      frame = await read(now.app, signal, after);
    } catch (error) {
      if (shown === now) {
        now.lost = true;
        announce(say("home.home_does_not_answer_trying_again"));
        if (error?.status === 503) missed(now);
      }
      throw error;
    }
    if (shown !== now) return frame;
    if (Array.isArray(frame?.nodes) && frame.nodes.length > 0) {
      if (now.misses || now.lost || !now.focused) announce("");
      Object.assign(now, { misses: 0, asked: false, lost: false });
      if (!now.focused) {
        now.focused = true;
        // A keyboard is at hand where there is a mouse. On a phone it would cover the view.
        if (globalThis.matchMedia?.("(pointer: fine)").matches) {
          timers.setTimeout(() => shown === now && root.querySelector("textarea")?.focus({ preventScroll: true }), 0);
        }
      }
      return frame;
    }
    missed(now);
    return frame;
  };
  startHomeFrame(root, watched, 2000, {
    ...timers,
    checkAuthority,
    press: async (sent) => {
      const answer = await press(sent);
      const wish = answer?.ok ? homeViewWish(sent.action) : null;
      if (wish && shown?.app === sent.app) {
        act(wish).catch((error) => {
          console.error("home could not do what the view asked", error);
          announce(say("home.home_could_not_do_that_try_again"));
        });
      }
      return answer;
    },
    submit,
    change,
    status,
    onRefresh: (repoll) => {
      refresh = repoll;
    },
  });
  return view;
}
