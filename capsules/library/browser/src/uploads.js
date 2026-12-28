import { createTransferProgress, announceTransferProgress } from "../transfer-progress.js?v=download-progress-20261112";
import { escapeHtml } from "./model.js?v=home-sixth-1";

export function createLibraryUploads({ container, perf, state }) {
  let uploadRenderFrame = 0;

  container.onclick = (event) => {
    const button = event.target.closest("[data-upload-answer]");
    const upload = state.uploads.find((entry) => entry.id === button?.dataset.uploadId);
    upload?.answer?.(button.dataset.uploadAnswer === "again");
  };

  function answerButtons(upload) {
    if (!upload.answer) return "";
    const button = (answer, text) => `<button class="btn" type="button" data-upload-id="${escapeHtml(upload.id)}" data-upload-answer="${answer}">${text}</button>`;
    return `<div class="button-row">${button("again", "Save again")}${button("cancel", "Cancel")}</div>`;
  }

  function cancelUploadRender() {
    if (!uploadRenderFrame) return;
    window.cancelAnimationFrame(uploadRenderFrame);
    uploadRenderFrame = 0;
  }

  function scheduleUploadRender() {
    if (uploadRenderFrame) return;
    perf.uploadRenderScheduledCount += 1;
    uploadRenderFrame = window.requestAnimationFrame(() => {
      uploadRenderFrame = 0;
      renderUploads();
    });
  }

  function renderUploads() {
    cancelUploadRender();
    perf.uploadRenderCount += 1;
    if (!state.uploads.length) {
      container.classList.add("hidden");
      container.innerHTML = "";
      announceTransferProgress(container.parentElement, null, null, "File upload");
      return;
    }
    container.classList.remove("hidden");
    // Another row that moves on takes the keyboard from none of the buttons.
    const { uploadId, uploadAnswer } = container.ownerDocument?.activeElement?.dataset || {};
    container.innerHTML = state.uploads.map((upload) => `
      <div class="upload-row">
        <div>
          <div class="upload-name">${escapeHtml(upload.name)}</div>
          <div>${escapeHtml(upload.status)}</div>
          ${answerButtons(upload)}
        </div>
        <div class="upload-meter"></div>
      </div>
    `).join("");
    if (uploadAnswer) {
      container.querySelector(`[data-upload-id="${uploadId}"][data-upload-answer="${uploadAnswer}"]`)?.focus();
    }
    const active = state.uploads.filter(upload => upload.total_bytes !== 0 && ["Queued", "Preparing", "Uploading", "Saving"].includes(upload.status));
    announceTransferProgress(container.parentElement, active.length ? active.reduce((sum, upload) => sum + (upload.completed_bytes || 0), 0) : null,
      active.every(upload => Number.isFinite(upload.total_bytes)) ? active.reduce((sum, upload) => sum + upload.total_bytes, 0) : null, "File upload");
    container.querySelectorAll(".upload-meter").forEach((meter, index) => {
      const upload = state.uploads[index];
      const active = ["Queued", "Preparing", "Uploading", "Saving"].includes(upload.status);
      meter.hidden = !active || upload.total_bytes === 0;
      if (!meter.hidden) meter.append(createTransferProgress(upload.completed_bytes, upload.total_bytes, `Upload progress for ${upload.name}`));
    });
  }

  function setUploadProgress(id, patch) {
    const upload = state.uploads.find((entry) => entry.id === id);
    if (!upload) return;
    Object.assign(upload, patch);
    scheduleUploadRender();
  }

  return {
    renderUploads,
    setUploadProgress,
  };
}
