import "../words.js";
import { createTransferProgress, announceTransferProgress } from "../transfer-progress.js?v=download-progress-20261112";
import { escapeHtml } from "./model.js?v=home-sixth-1";
import { isPhotosUri } from "./photo-model.js";

// Home's language may change while a file is on its way, so a row keeps its
// stage and not only the words for it.
const STAGES = {
  queued: () => say("library.queued"),
  preparing: () => say("library.preparing"),
  uploading: () => say("library.uploading"),
  saving: () => say("library.saving"),
  complete: () => say("library.complete"),
};
const stageNamed = (words) => Object.keys(STAGES).find((stage) => STAGES[stage]() === words) || "";
const stageOf = (upload) => upload.stage ?? stageNamed(upload.status);
const isComplete = (upload) => stageOf(upload) === "complete";
const isMoving = (upload) => !!stageOf(upload) && !isComplete(upload);

// In Photos the photos themselves appear, so one row stands for all of them.
// A file that did not arrive keeps a row of its own.
export function photoUploadRows(uploads) {
  const arrived = uploads.filter(isComplete);
  const together = uploads.filter((upload) => isMoving(upload) || isComplete(upload));
  if (together.length < 2) return uploads;
  const sum = (key) => together.reduce((all, upload) => all + (upload[key] || 0), 0);
  return [{
    name: say("library.adding_count_photos", { count: together.length.toLocaleString() }),
    status: say("library.count_of_count2", { count: arrived.length.toLocaleString(), count2: together.length.toLocaleString() }),
    moving: together.length > arrived.length,
    completed_bytes: sum("completed_bytes"),
    total_bytes: sum("total_bytes"),
  }, ...uploads.filter((upload) => !together.includes(upload))];
}

export function createLibraryUploads({ container, perf, state }) {
  let uploadRenderFrame = 0;

  container.onclick = (event) => {
    const button = event.target.closest("[data-upload-answer]");
    const upload = state.uploads.find((entry) => entry.id === button?.dataset.uploadId);
    if (!upload?.answer) return;
    if (button.dataset.uploadAnswer === "room") return upload.makeRoom();
    upload.answer(button.dataset.uploadAnswer === "again");
  };

  function answerButtons(upload) {
    if (!upload.answer) return "";
    const button = (answer, text) => `<button class="btn" type="button" data-upload-id="${escapeHtml(upload.id)}" data-upload-answer="${answer}">${text}</button>`;
    return `<div class="button-row">${button("room", say("library.make_room"))}${button("again", say("library.save_again"))}${button("cancel", say("library.cancel"))}</div>`;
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
      announceTransferProgress(container.parentElement, null, null, say("library.file_upload"));
      return;
    }
    container.classList.remove("hidden");
    // Another row that moves on takes the keyboard from none of the buttons.
    const { uploadId, uploadAnswer } = container.ownerDocument?.activeElement?.dataset || {};
    const rows = isPhotosUri(state.currentUri) ? photoUploadRows(state.uploads) : state.uploads;
    container.innerHTML = rows.map((upload) => `
      <div class="upload-row">
        <div>
          <div class="upload-name">${escapeHtml(upload.name)}</div>
          <div>${escapeHtml(STAGES[upload.stage]?.() || upload.status)}</div>
          ${answerButtons(upload)}
        </div>
        <div class="upload-meter"></div>
      </div>
    `).join("");
    if (uploadAnswer) {
      container.querySelector(`[data-upload-id="${uploadId}"][data-upload-answer="${uploadAnswer}"]`)?.focus();
    }
    const active = state.uploads.filter(upload => upload.total_bytes !== 0 && isMoving(upload));
    announceTransferProgress(container.parentElement, active.length ? active.reduce((sum, upload) => sum + (upload.completed_bytes || 0), 0) : null,
      active.every(upload => Number.isFinite(upload.total_bytes)) ? active.reduce((sum, upload) => sum + upload.total_bytes, 0) : null, say("library.file_upload"));
    container.querySelectorAll(".upload-meter").forEach((meter, index) => {
      const upload = rows[index];
      meter.hidden = !(upload.moving ?? isMoving(upload)) || upload.total_bytes === 0;
      if (!meter.hidden) meter.append(createTransferProgress(upload.completed_bytes, upload.total_bytes, say("library.upload_progress_for_name", { name: upload.name })));
    });
  }

  function setUploadProgress(id, patch) {
    const upload = state.uploads.find((entry) => entry.id === id);
    if (!upload) return;
    Object.assign(upload, patch, patch.status === undefined ? {} : { stage: stageNamed(patch.status) });
    scheduleUploadRender();
  }

  return {
    renderUploads,
    setUploadProgress,
  };
}
