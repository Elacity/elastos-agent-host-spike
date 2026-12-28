import { escapeHtml, formatBytes, shortUri } from "./model.js?v=home-sixth-1";

/** The window that shows a file. preview.js asks for it with the first preview. */
export function previewMarkup(object, kind, address, text) {
  const url = escapeHtml(address);
  const shown = kind === "text" ? `<pre class="preview-text">${escapeHtml(text)}</pre>`
    : kind === "image" ? `<img src="${url}" alt="${escapeHtml(object.name)}">`
    : kind === "video" ? `<video src="${url}" controls playsinline></video>`
    : kind === "audio" ? `<audio src="${url}" controls></audio>` : "";
  return `
      <div class="dialog-card">
        <div>
          <p class="eyebrow">Preview</p>
          <h2>${escapeHtml(object.name)}</h2>
        </div>
        <div class="preview-frame">${shown}</div>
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
}
