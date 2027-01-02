// The screens of sealed apps inside the desktop's windows. Such an app has no
// page: Home reads its typed screen and draws it. Every read and every input
// goes through Home's own page, which has the session.
import "../words.js";
import { handOn, startHomeFrame } from "/apps/home/home-frame.js?v=home-31-2";
import { lateFile } from "/apps/home/home-later-part.js";

const inviteFile = lateFile((again) => import(`/apps/home/home-invite.js?v=home-invite-3${again}`));
// Home's own apps that speak English and are said again here.
const SAID_AGAIN = ["people", "services", "documents"];

// The painter raises a window by changing its z-index, not its place in the
// page. Subtract each higher window from the app body. Even a thin strip of
// the screen that remains counts as exposed.
function exposed(holder, view) {
  const own = holder.parentElement;
  if (!own?.dataset.window) return true; // An app beside the windows.
  if (own.dataset.spaceVisible === "false") return false;
  const body = holder.getBoundingClientRect();
  const screen = {
    left: Math.max(0, body.left), right: Math.min(view.innerWidth, body.right),
    top: Math.max(0, body.top), bottom: Math.min(view.innerHeight, body.bottom),
  };
  if (screen.left >= screen.right || screen.top >= screen.bottom) return false;
  let visible = [screen];
  for (const other of own.parentElement.children) {
    if (!other.dataset.window || other.dataset.spaceVisible !== "true"
        || Number(other.style.zIndex) <= Number(own.style.zIndex)) continue;
    const cover = other.getBoundingClientRect();
    visible = visible.flatMap((area) => {
      const left = Math.max(area.left, cover.left);
      const right = Math.min(area.right, cover.right);
      const top = Math.max(area.top, cover.top);
      const bottom = Math.min(area.bottom, cover.bottom);
      if (left >= right || top >= bottom) return [area];
      const rest = [];
      if (area.top < top) rest.push({ left: area.left, right: area.right, top: area.top, bottom: top });
      if (bottom < area.bottom) rest.push({ left: area.left, right: area.right, top: bottom, bottom: area.bottom });
      if (area.left < left) rest.push({ left: area.left, right: left, top, bottom });
      if (right < area.right) rest.push({ left: right, right: area.right, top, bottom });
      return rest;
    });
    if (!visible.length) return false;
  }
  return true;
}

// Of Home's 16 places, leave one for the desktop, one for the next launch
// and room for the memory that resting apps still hold (component/places.rs).
const POLLED_APPS = 16 - 3;

export function createScreens({ ask, doc = document, view = window, loadAnswers = elastosWords.answers }) {
  const windows = new Map();
  const pickers = new WeakMap();
  // What each window drew last.
  const drew = new WeakMap();
  const visible = holder => holder.isConnected && holder.getClientRects().length > 0 && exposed(holder, view);
  function seen(holder) {
    if (doc.hidden || !visible(holder)) return false;
    const own = holder.parentElement;
    if (!own?.dataset.window || windows.size <= POLLED_APPS) return true;
    // Raising a window gives it a turn again, even where the windows overlap
    // only in part. Home decides which idle workers can actually rest.
    const above = new Set();
    for (const [other, app] of windows) {
      if (app === windows.get(holder) || above.has(app)) continue;
      const win = other.parentElement;
      if (!win?.dataset.window || Number(win.style.zIndex) <= Number(own.style.zIndex)) continue;
      if (visible(other)) above.add(app);
      if (above.size >= POLLED_APPS) return false;
    }
    return true;
  }
  const sent = async (kind, body) => {
    const answer = await ask(kind, body);
    if (answer?.ok) return answer.body ?? answer;
    throw Object.assign(new Error(answer?.text || say.english("home-gui.home_did_not_take_it")), { status: answer?.status || 0 });
  };
  // An invite of People is a card with a picture to scan. What draws it comes
  // with the first one; without it the message and Copy stay.
  const drawInvite = async (parts) => {
    if (!parts.text.includes("\n")) return;
    try {
      (await inviteFile()).drawInvite(parts);
    } catch (error) {
      console.warn("The invite could not be drawn", error);
    }
  };
  return {
    pickerAnswered({ app, revision, action }) {
      for (const [holder, opening] of windows) {
        if (opening === app) pickers.get(holder)?.(revision, action);
      }
    },
    unused(opening) {
      void sent("unused", { app: opening }).catch(error => console.warn(error));
    },
    // `app` is what it is called, `opening` the running one in this window.
    // `openedAs` is what the person opened. The next run of it in this window goes
    // on with what they wrote there and did not send.
    mount(holder, app, opening, { title, ended, openedAs = app }) {
      const mine = (body) => ({ ...body, app: opening });
      const forPeople = (use) => (of) => (of === "people" ? use : undefined);
      const root = doc.createElement("section");
      root.className = "desk-screen";
      // Two of them on one desktop are named each by their own heading.
      root.id = `desk-screen-${opening}`;
      root.setAttribute("role", "region");
      root.setAttribute("aria-label", title);
      root.dataset.app = app;
      root.dataset.target = app;
      root.dataset.opening = opening;
      root.dataset.openedAs = openedAs;
      root.dataset.title = title;
      const status = doc.createElement("p");
      status.className = "desk-screen-status";
      status.setAttribute("role", "status");
      holder.append(root, status);
      if (drew.has(holder)) handOn(drew.get(holder), root);
      drew.set(holder, root);
      const waiting = say("home-gui.target_title_is_still_opening", { targetTitle: title });
      // The app has ended, and what stood here is gone too.
      let ends = false;
      let finished = false;
      windows.set(holder, opening);
      const poll = startHomeFrame(root, async (signal, after) => {
        const front = seen(holder) && Boolean(holder.closest?.(".window-active"));
        const frame = await sent("read", { app: opening, front, ...(after === undefined ? {} : { after }) });
        // Home's page read it, so nothing here has loaded the words for it.
        if (frame?.ended || SAID_AGAIN.includes(app)) await loadAnswers();
        if (finished || signal?.aborted || !root.dataset.app) return frame;
        if (frame?.ended) {
          if (!ends) {
            ends = true;
            windows.delete(holder);
            status.textContent = "";
            ended(String(frame.ended));
          }
          // The window tells it. What stood here goes.
          return { revision: 0, nodes: [] };
        }
        if (!status.textContent || status.textContent === waiting) {
          status.textContent = frame?.nodes?.length ? "" : waiting;
        }
        return frame;
      }, 2000, {
        watchMedia: true,
        onAvailability: () => { finished = ends; },
        onPainted: (app) => { void ask("shown", { app }).catch(() => {}); },
        press: (body) => ask("press", mine(body)),
        submit: (body) => sent("submit", mine(body)),
        change: (body) => sent("change", mine(body)),
        picker: (body) => sent("picker", mine(body)),
        onPickerAnswered: (answered) => pickers.set(holder, answered),
        // Home's page opens the window and gives the app the answer.
        chooser(choice) {
          void sent("choose", { app: opening, action: choice.action })
            .catch(() => { status.textContent = say("home-gui.home_did_not_take_it"); })
            .finally(() => choice.closed());
          return { close() {} };
        },
        // Home reads the text itself, from the screen of this window.
        copyFrom: forPeople((text) => sent(text.includes("\n") ? "copy-invite" : "copy-id", { app: opening })),
        drawFrom: forPeople(drawInvite),
        status,
        hidden: () => finished || !seen(holder),
        setInterval: (run, ms) => view.setInterval(run, ms),
        setTimeout: (run, ms) => view.setTimeout(run, ms),
        clearTimeout: (timer) => view.clearTimeout(timer),
      });
      return () => {
        windows.delete(holder);
        view.clearInterval(poll);
        delete root.dataset.app;
      };
    },
  };
}
