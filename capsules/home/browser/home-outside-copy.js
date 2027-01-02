import "./words.js";
import { sharedFileName } from "./home-external-link.js?v=home-person-switch-5";
import "./yes-no-sheet.js?v=yes-no-sheet-1";

/* "Open in another program": the second way to open a file, when Home cannot
 * show it or a person wants its own program.
 *
 * Home starts no program of the computer. It asks in its own page, and says
 * what happens: a copy leaves Home. Then the person's browser saves the copy,
 * so that the computer treats it like every other download, or a phone offers
 * the apps it has. Home never hears which app it was.
 *
 * `load` brings the file as a Blob. An app that has the file gives it along;
 * Home's own page can fetch it for an app that has not. */

const NOT_LOADED = () => say("home.the_file_could_not_be_loaded_close_this_and");
// A press that a person began before the question appeared is no answer to it.
export const OUTSIDE_COPY_GUARD_MS = 500;

/** A file as this device's own apps can take it, or null where they cannot. */
function forApps(blob, name, navigatorRef, FileRef) {
  if (typeof navigatorRef?.share !== "function" || typeof navigatorRef.canShare !== "function") return null;
  const file = new FileRef([blob], name, { type: blob.type || "application/octet-stream" });
  return navigatorRef.canShare({ files: [file] }) ? file : null;
}

export function createHomeOutsideCopy({
  documentRef = globalThis.document,
  urlRef = globalThis.URL,
  navigatorRef = globalThis.navigator,
  FileRef = globalThis.File,
  // A finger means a phone or a tablet: there another app opens the file.
  byFinger = () => globalThis.matchMedia?.("(pointer: coarse)").matches === true,
  now = () => globalThis.performance.now(),
  otherSheetShown = () => false,
} = {}) {
  let current = null;

  function close() {
    const sheet = current;
    if (!sheet) return;
    current = null;
    sheet.end.abort();
    if (sheet.dialog.open) sheet.dialog.close();
    sheet.dialog.remove();
  }

  /* `owner` names the window that asked; the question goes when it does. */
  function offer({ name, load, owner = "" }) {
    if (current || otherSheetShown()) return false;
    const shown = sharedFileName(String(name || "")) || say("home.file");
    const finger = byFinger();
    const dialog = documentRef.createElement("dialog");
    dialog.className = "home-prompt-card home-outside-copy";
    const make = (tag, className, text = "") => {
      const element = documentRef.createElement(tag);
      if (className) element.className = className;
      element.textContent = text;
      return element;
    };
    const title = make("h1", "");
    title.id = "home-outside-title";
    elastosSheet.fill(title, finger ? say.parts("home.open_file_in_another_app", { file: { name: shown } })
      : say.parts("home.open_file_in_another_program", { file: { name: shown } }), documentRef);
    dialog.setAttribute("aria-labelledby", title.id);
    const first = make("p", "", finger
      ? say("home.the_app_you_choose_gets_a_copy_of_the_file")
      : say("home.a_copy_is_saved_on_this_computer_usually_in"));
    const second = make("p", "", finger
      ? say("home.home_does_not_lock_the_copy_what_you_change")
      : say("home.home_does_not_lock_the_copy_what_you_change_2"));
    const status = make("p", "home-outside-status");
    status.setAttribute("role", "status");
    status.hidden = true;
    const actions = make("div", "home-prompt-actions");
    const cancel = make("button", "home-prompt-button home-prompt-button-secondary", say("home.cancel"));
    const go = make("button", "home-prompt-button", finger ? say("home.choose_an_app") : say("home.save_a_copy"));
    cancel.type = "button";
    go.type = "button";
    actions.append(cancel, go);
    dialog.append(title, first, second, status, actions);
    const sheet = { dialog, owner, end: new AbortController(), blob: null, busy: false };
    current = sheet;
    const since = now();
    const announce = (words) => {
      status.textContent = words;
      status.hidden = !words;
    };
    cancel.addEventListener("click", close);
    // Escape closes a dialog by itself, and so does a lock of Home.
    dialog.addEventListener("close", () => { if (current === sheet) close(); });

    // The file is fetched while the person reads, because a phone takes it
    // only in the moment of the press.
    const loading = Promise.resolve().then(() => load(sheet.end.signal)).then((blob) => {
      if (!(blob instanceof Blob)) throw new TypeError(say.english("home.no_file"));
      sheet.blob = blob;
    });
    loading.catch(() => {
      if (current !== sheet) return;
      announce(NOT_LOADED());
      go.disabled = true;
    });

    function save() {
      const address = urlRef.createObjectURL(sheet.blob);
      const link = documentRef.createElement("a");
      link.href = address;
      link.download = shown;
      link.rel = "noopener";
      dialog.append(link);
      link.click();
      link.remove();
      // The browser reads the address after this turn; a minute is plenty.
      globalThis.setTimeout(() => urlRef.revokeObjectURL(address), 60_000);
      if (finger) first.textContent = say("home.a_copy_is_saved_on_this_device_open_it_there");
      // Home gave the copy to the browser. Whether it is kept is between the
      // browser and the person, so Home does not say that it is.
      announce(say("home.your_browser_is_saving_the_copy_now"));
      go.remove();
      cancel.textContent = say("home.done");
      cancel.focus();
    }

    async function act() {
      const file = finger ? forApps(sheet.blob, shown, navigatorRef, FileRef) : null;
      if (!file) return save();
      try {
        await navigatorRef.share({ files: [file] });
        if (current === sheet) close();
      } catch (error) {
        if (current !== sheet) return undefined;
        // The person closed the list of apps. The question stays.
        if (error?.name === "AbortError") return undefined;
        return save();
      }
      return undefined;
    }

    go.addEventListener("click", async (event) => {
      if (event.isTrusted === false || sheet.busy || current !== sheet || now() - since < OUTSIDE_COPY_GUARD_MS) return;
      sheet.busy = true;
      try {
        if (!sheet.blob) {
          announce(say("home.loading_the_file"));
          await loading;
          if (current !== sheet) return;
          announce("");
        }
        await act();
      } catch {
        if (current === sheet) announce(NOT_LOADED());
      } finally {
        sheet.busy = false;
      }
    });
    documentRef.body.append(dialog);
    dialog.showModal();
    cancel.focus();
    return true;
  }

  return {
    offer,
    close,
    /** The window that asked is gone. */
    retire(owner) { if (current && owner && current.owner === owner) close(); },
    /** The window that asked goes on under a new grant. */
    transfer(from, to) { if (current && from && current.owner === from) current.owner = to; },
    get shown() { return current !== null; },
  };
}
