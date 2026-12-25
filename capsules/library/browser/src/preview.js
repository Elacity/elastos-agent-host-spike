import {
  base64ToBlob,
  escapeHtml,
  formatBytes,
  previewKind,
  shortUri,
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
  function revokePreviewUrl() {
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
    setStatus(`Loading preview for ${object.name}...`);
    const blob = await readObject(object, size);
    revokePreviewUrl();
    let previewMarkup = "";
    if (kind === "text") {
      const text = await blob.text();
      previewMarkup = `<pre class="preview-text">${escapeHtml(text)}</pre>`;
    } else {
      state.previewUrl = URL.createObjectURL(blob);
      const url = escapeHtml(state.previewUrl);
      if (kind === "image") {
        previewMarkup = `<img src="${url}" alt="${escapeHtml(object.name)}">`;
      } else if (kind === "video") {
        previewMarkup = `<video src="${url}" controls playsinline></video>`;
      } else if (kind === "audio") {
        previewMarkup = `<audio src="${url}" controls></audio>`;
      }
    }
    dialog.innerHTML = `
      <div class="dialog-card">
        <div>
          <p class="eyebrow">Preview</p>
          <h2>${escapeHtml(object.name)}</h2>
        </div>
        <div class="preview-frame">${previewMarkup}</div>
        <div class="details">
          <div><strong>Type</strong><br>${escapeHtml(object.mime || "application/octet-stream")}</div>
          <div><strong>Size</strong><br>${escapeHtml(formatBytes(object.size))}</div>
          <div><strong>Source</strong><br>${escapeHtml(shortUri(object.uri))}</div>
        </div>
        <div class="button-row">
          <button class="btn" type="button" data-dialog-action="properties">Properties</button>
          <button class="btn btn-primary" type="button" data-dialog-close>Close</button>
        </div>
      </div>
    `;
    dialog.dataset.previewUri = object.uri;
    dialog.classList.remove("hidden");
    setStatus(`Previewing ${object.name}.`);
  }

  return {
    previewObject,
    revokePreviewUrl,
  };
}
