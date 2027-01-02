import "./words.js";
import "./yes-no-sheet.js?v=yes-no-sheet-1";

/* A film or a sound that no app in Home opens. Home's own page plays it, so the
 * app that asked gets none of its bytes and hears nothing of it.
 *
 * `load` brings the file as a Blob. It gets a signal that ends with the player,
 * so a person who closes it does not wait for the rest. */

const NO_SOUND_OR_PICTURE = () => say("home.home_cant_play_this_kind_of_file_download_it");
const NOT_LOADED = () => say("home.the_file_could_not_be_loaded_close_this_and");

export function createHomeMediaPlayer({ documentRef = globalThis.document, urlRef = globalThis.URL } = {}) {
  let current = null;

  function close() {
    const player = current;
    if (!player) return;
    current = null;
    player.end.abort();
    // Stops the sound at once, also where the browser keeps the element.
    player.media?.pause?.();
    player.media?.removeAttribute?.("src");
    player.media?.load?.();
    if (player.url) urlRef.revokeObjectURL(player.url);
    if (player.dialog.open) player.dialog.close();
    player.dialog.remove();
  }

  async function play({ name, mediaType, load }) {
    const kind = String(mediaType || "").split("/")[0];
    if (kind !== "video" && kind !== "audio") throw new TypeError(say.english("home.home_plays_films_and_sounds"));
    close();
    const dialog = documentRef.createElement("dialog");
    dialog.className = "home-prompt-card home-media-player";
    const title = documentRef.createElement("h1");
    title.id = "home-media-title";
    elastosSheet.fill(title, [{ name: String(name || say("home.file")) }], documentRef);
    dialog.setAttribute("aria-labelledby", title.id);
    const status = documentRef.createElement("p");
    status.setAttribute("role", "status");
    status.textContent = say("home.loading");
    const button = documentRef.createElement("button");
    button.type = "button";
    button.className = "home-prompt-button home-prompt-button-secondary";
    button.textContent = say("home.close");
    button.addEventListener("click", close);
    dialog.append(title, status, button);
    const player = { dialog, media: null, url: "", end: new AbortController() };
    current = player;
    // Escape closes a dialog by itself, and so does a lock of Home.
    dialog.addEventListener("close", () => { if (current === player) close(); });
    documentRef.body.append(dialog);
    dialog.showModal();
    button.focus();
    let blob;
    try {
      blob = await load(player.end.signal);
    } catch {
      if (current === player) status.textContent = NOT_LOADED();
      return;
    }
    if (current !== player) return;
    const media = documentRef.createElement(kind);
    player.media = media;
    player.url = urlRef.createObjectURL(blob);
    media.controls = true;
    media.playsInline = true;
    media.setAttribute("aria-label", elastosSheet.clean(name || say("home.file")));
    media.addEventListener("error", () => {
      if (current !== player) return;
      media.remove();
      status.hidden = false;
      status.textContent = NO_SOUND_OR_PICTURE();
    });
    media.src = player.url;
    status.textContent = "";
    status.hidden = true;
    dialog.insertBefore(media, button);
  }

  return { play, close };
}
