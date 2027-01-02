// Home owns the visible response for senders whose web Documents receiver retired.
import "./words.js";
export function refuseDocumentsAttachment(documentRef = document) {
  const existing = documentRef.querySelector("#documents-attachment-refusal");
  if (existing) { existing.focus(); return false; }
  const previous = documentRef.activeElement;
  const dialog = documentRef.createElement("dialog");
  dialog.id = "documents-attachment-refusal";
  dialog.setAttribute("aria-labelledby", "documents-attachment-refusal-title");
  const title = documentRef.createElement("h2");
  title.id = "documents-attachment-refusal-title";
  title.textContent = say("home.open_attachment_in_documents");
  const body = documentRef.createElement("p");
  body.textContent = say("home.documents_cannot_open_chat_room_or_assistant");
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
