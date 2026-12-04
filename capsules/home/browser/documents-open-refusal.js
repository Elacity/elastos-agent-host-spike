// Home owns the visible response for senders whose web Documents receiver retired.
export function refuseDocumentsAttachment(documentRef = document) {
  const existing = documentRef.querySelector("#documents-attachment-refusal");
  if (existing) { existing.focus(); return false; }
  const previous = documentRef.activeElement;
  const dialog = documentRef.createElement("dialog");
  dialog.id = "documents-attachment-refusal";
  dialog.setAttribute("aria-labelledby", "documents-attachment-refusal-title");
  const title = documentRef.createElement("h2");
  title.id = "documents-attachment-refusal-title";
  title.textContent = "Open attachment in Documents";
  const body = documentRef.createElement("p");
  body.textContent = "Documents cannot open Chat Room or Assistant attachments yet. Save the attachment to Library, then open the saved text file in Documents.";
  const dismiss = documentRef.createElement("button");
  dismiss.type = "button";
  dismiss.textContent = "OK";
  dismiss.addEventListener("click", () => dialog.close());
  dialog.addEventListener("close", () => { dialog.remove(); previous?.focus(); }, { once: true });
  dialog.append(title, body, dismiss);
  documentRef.body.append(dialog);
  dialog.showModal();
  dismiss.focus();
  return false;
}
