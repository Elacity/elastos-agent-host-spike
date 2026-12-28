import {
  base64ToBlob,
  isTaken,
  previewKind,
} from "./model.js?v=home-sixth-1";

const PREVIEW_MAX_BYTES = 8 * 1024 * 1024;
const TEXT_PREVIEW_MAX_BYTES = 1 * 1024 * 1024;

export function createLibraryPreview({
  dialog,
  downloadObjectRaw,
  providerApi,
  setStatus,
  showProperties,
  state,
}) {
  // What waits for Home, by the number of its press, and the last press that opened.
  const waits = new Map();
  let presses = 0, opened = 0, said = 0, left = 0;
  // The window comes with its first press. After a load that failed the next one asks anew.
  let tries = 0;
  const loadWindow = () => import(tries ? `./preview-window.js?try=${tries}` : "./preview-window.js").catch((error) => {
    tries += 1;
    throw error;
  });

  const line = () => dialog.ownerDocument.querySelector("#status-text")?.textContent;

  // Library calls this whenever it shows another folder.
  function leaveFolder() {
    left += 1;
  }

  // Library calls this whenever a question or a window of it closes.
  function revokePreviewUrl() {
    left += 1;
    if (state.previewUrl) {
      URL.revokeObjectURL(state.previewUrl);
      state.previewUrl = "";
    }
  }

  // A large picture, video or song comes the way a download does.
  async function readObject(object, size) {
    if (size > PREVIEW_MAX_BYTES) {
      const { blob } = await downloadObjectRaw({ uri: object.uri });
      return blob.slice(0, blob.size, object.mime);
    }
    const data = await providerApi("read", { uri: object.uri });
    return base64ToBlob(data.data, data.object?.mime || object.mime);
  }

  // Does what a window waits for. Null when the person has left it, or something else
  // stands there or was asked for since: nothing opens, and a failure says nothing.
  // Work that answers `true` opens nothing here, so it takes no older one away.
  // `first` is what Library was opened with: older than any press.
  async function whileAwaited(saying, work, first) {
    const mine = first ? 0 : ++presses, seen = first ? 0 : left;
    if (saying) {
      said = mine;
      setStatus(saying);
    }
    const doing = (async () => work())();
    const ended = doing.catch(() => {}).then((done) => {
      waits.delete(mine);
      if (done !== true) opened = Math.max(opened, mine);
    });
    waits.set(mine, ended);
    for (let wait = ended; wait; wait = opened <= mine && [...waits].find(([press]) => press > mine)?.[1]) await wait;
    if (opened <= mine && seen === left && !isTaken(dialog)) return doing;
    if (said === mine && line() === saying) setStatus("");
    return null;
  }

  async function previewObject(object) {
    const kind = previewKind(object);
    if (!kind) {
      showProperties(object);
      return;
    }
    const size = Number(object.size || 0);
    if (kind === "text" && size > TEXT_PREVIEW_MAX_BYTES) {
      setStatus(`${object.name} is too large to show here. Download it to read it.`);
      showProperties(object);
      return;
    }
    const saying = `Loading preview for ${object.name}...`;
    const read = await whileAwaited(saying, async () => {
      const [blob, { previewMarkup }] = await Promise.all([readObject(object, size), loadWindow()]);
      return { blob, markup: previewMarkup, text: kind === "text" ? await blob.text() : "" };
    });
    if (!read) return null;
    const { blob, markup, text } = read;
    revokePreviewUrl();
    if (kind !== "text") state.previewUrl = URL.createObjectURL(blob);
    dialog.innerHTML = markup(object, kind, state.previewUrl, text);
    dialog.dataset.previewUri = object.uri;
    dialog.classList.remove("hidden");
    // What was said meanwhile, of something that was given up, is news.
    if (line() === saying) setStatus(`Previewing ${object.name}.`);
  }

  return {
    leaveFolder,
    previewObject,
    revokePreviewUrl,
    whileAwaited,
  };
}
