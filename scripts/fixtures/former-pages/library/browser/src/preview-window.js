import "../words.js";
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
          <p class="eyebrow">${say("library.preview")}</p>
          <h2>${escapeHtml(object.name)}</h2>
        </div>
        <div class="preview-frame">${shown}</div>
        <div class="details">
          <div><strong>${say("library.type")}</strong><br>${escapeHtml(object.mime || "application/octet-stream")}</div>
          <div><strong>${say("library.size")}</strong><br>${escapeHtml(formatBytes(object.size))}</div>
          <div><strong>${say("library.source")}</strong><br>${escapeHtml(shortUri(object.uri))}</div>
        </div>
        <div class="button-row">
          <button class="btn" type="button" data-dialog-action="properties">${say("library.properties")}</button>
          <button class="btn btn-primary" type="button" data-dialog-close>${say("library.close")}</button>
        </div>
      </div>
    `;
}
