import {
  baseName,
  canPublishObject,
  canPreviewObject,
  childUri,
  contentCid,
  decimalIntegerToHexQuantity,
  hasCapability,
  homeErrorText,
  inTrash,
  isArchiveObject,
  isBlockedObject,
  isDirectory,
  isLink,
  isRuntimeCustodyProtectable,
  isTrashRootUri,
  isTrashUri,
  isWebSpaceUri,
  LINK_TEXT,
  copiedText,
  libraryErrorText,
  movedText,
  nameKey,
  nextObjectName,
  outsideNameHtml,
  parentUri,
  publishFailureText,
  publishedLink,
  viewerForProtectedContent,
  viewerOptions,
} from "./model.js?v=home-sixth-1";

export function createLibraryActions({
  askSameName,
  clearSelection,
  closeSelf,
  confirmDestructive,
  confirmPublish,
  currentFolderReadOnly,
  deliverToTarget,
  documentsApi,
  downloadObjectRaw,
  loadCurrentFolder,
  loadRoots,
  navigate,
  offerDownload,
  openTarget,
  previewObject,
  providerApi,
  renderUploads,
  selectedObjects,
  setStatus,
  setUploadProgress,
  showMenuForObject,
  showObjectStatus,
  showProtectAndListDialog,
  showProperties,
  showPublishedLink,
  showSharedAccessReceipt,
  startCreateObject,
  state,
  uploadObject,
  writeResourceIdentifier,
  writeResourceUri,
}) {
  const RUNTIME_CUSTODY_METADATA_SCHEMA = "elastos.library.protected-content-identity/v1";
  // Chat accepts files up to 8 MiB; Library does not read a larger file for it.
  const CHAT_ATTACHMENT_MAX_BYTES = 8 * 1024 * 1024;
  // What Home takes: MAX_GATEWAY_FILE_SIZE, and MAX_SPACE_FILE_BYTES in a Space.
  const UPLOAD_LIMIT = { bytes: 100 * 1024 * 1024, text: "Larger than 100 MB." };
  const SPACE_LIMIT = { bytes: 8 * 1024 * 1024, text: "Larger than 8 MB, the limit of a Space." };
  // Documents reads a text of up to 16 KiB. Library shows a longer one itself.
  const DOCUMENTS_MAX_BYTES = 16 * 1024;
  const MINT_ID_HEX_RE = /^[0-9a-f]{64}$/;
  const protectAndListInFlight = new Map();
  const activeUploads = new Set();
  let uploadBatchId = 0;

  async function openObject(object) {
    if (!object) return;
    if (isDirectory(object)) {
      await navigate(object.uri);
      return;
    }
    if (isLink(object)) {
      setStatus(LINK_TEXT);
      return;
    }
    if (isBlockedObject(object)) {
      setStatus("This item is unavailable because it is not protected for this account.");
      showProperties(object);
      return;
    }
    if (isAttachMode()) {
      await attachObject(object);
      return;
    }
    if (isRuntimeCustodyProtected(object)) {
      if (openProtectedContent(object)) {
        return;
      }
      setStatus("Protected content is unavailable.");
      return;
    }
    if (isArchiveObject(object) && openWithViewer(object, "archive-manager")) {
      return;
    }
    const viewer = viewerOptions(object)[0];
    const tooLong = viewer?.id === "documents" && Number(object.size || 0) > DOCUMENTS_MAX_BYTES;
    if (viewer && !tooLong && openWithViewer(object, viewer.id)) {
      return;
    }
    if (canPreviewObject(object)) {
      await previewObject(object);
      return;
    }
    if (hasCapability(object, "download")) {
      if (await offerDownload(object)) {
        await downloadObject(object);
        setStatus(`Downloaded ${object.name}.`);
      }
      return;
    }
    setStatus("No installed app can open this item.");
    showProperties(object);
  }

  function isRuntimeCustodyProtected(object) {
    return object?.metadata?.protected_content?.schema === RUNTIME_CUSTODY_METADATA_SCHEMA;
  }

  function openProtectedContent(object) {
    const mintId = String(object?.metadata?.protected_content?.mint_id || "").trim();
    if (!MINT_ID_HEX_RE.test(mintId)) {
      return false;
    }
    return openTarget(viewerForProtectedContent(object), { mint_id: mintId });
  }

  function openWithViewer(object, viewer) {
    if (!viewer) return false;
    const query = {
      objectUri: object.uri,
      uri: object.uri,
      name: object.name || "",
      mime: object.mime || "application/octet-stream",
    };
    const localCid = contentCid(object);
    if (localCid) query.contentCid = localCid;
    return openTarget(viewer, query);
  }

  // Chat's Community posts a Library file by its address and revision, so it
  // gets no bytes for a file over the Chat limit; a local room still sends the
  // bytes it is given. Browser always gets the file's bytes.
  async function attachObject(object) {
    const targetLabel = state.returnTarget === "browser" ? "Browser" : "Chat Room";
    setStatus("Preparing attachment...");
    try {
      const chat = state.returnTarget === "chat-room";
      const raw = chat && Number(object.size || 0) > CHAT_ATTACHMENT_MAX_BYTES
        ? null
        : await downloadObjectRaw({ uri: object.uri });
      const payload = {
        type: chat ? "chat-room:attach-library-item" : "browser:file-picker-selection",
        fileName: object.name || raw?.filename || "Library item",
        mimeType: object.mime || raw?.blob?.type || "application/octet-stream",
        sizeBytes: raw?.blob?.size ?? Number(object.size || 0),
        title: object.name || "",
        objectUri: object.uri,
      };
      if (raw) payload.blob = raw.blob;
      if (chat) payload.revision = String(object.revision || "");
      if (await deliverToTarget(state.returnTarget, payload)) {
        setStatus(`Attached to ${targetLabel}.`);
        closeSelf();
        return;
      }
      setStatus(`${targetLabel} did not confirm this item. Check it before trying again.`);
    } catch (error) {
      setStatus(homeErrorText(error, "Could not attach this Library item."));
    }
  }

  async function createFolder() {
    if (currentFolderReadOnly()) {
      setStatus("This Space is read-only.");
      return;
    }
    startCreateObject("directory");
  }

  // Nothing that is there is written over: Home refuses that. The person says
  // whether an old file goes to Trash or the new one takes a free name.
  // A file that cannot be sent says so on its row, and the others go on.
  async function uploadFiles(files, folderUri = "", folders = new Set()) {
    const all = Array.from(files || []);
    if (!all.length) return;
    const destinationUri = folderUri || state.currentUri;
    const limit = isWebSpaceUri(destinationUri) ? SPACE_LIMIT : UPLOAD_LIMIT;
    const refusal = (file) => {
      if (folders.has(file)) return "Folders cannot be uploaded.";
      return Number(file.size) > limit.bytes ? limit.text : "";
    };
    const list = all.filter((file) => !refusal(file));
    const reasons = all.map(refusal).filter(Boolean);
    if (currentFolderReadOnly()) {
      setStatus("This Space is read-only.");
      return;
    }
    const there = (folderUri ? (await providerApi("list", { uri: folderUri })).objects : state.objects) || [];
    const sameName = (object, name) => nameKey(object.name) === nameKey(name);
    const inTheWay = there.filter((object) => list.some((file) => sameName(object, file.name)));
    const answer = inTheWay.length ? await askSameName(inTheWay) : "both";
    if (!answer) {
      setStatus("Nothing was uploaded.");
      return;
    }
    const replaced = new Set(answer === "replace" ? inTheWay : []);
    const taken = there.filter((object) => !replaced.has(object));
    const freeName = (objects, wanted) => {
      const [, base, extension] = wanted.match(/^([^]+?)(\.[^.]*)?$/);
      return nextObjectName(objects, base, extension);
    };
    const names = list.map((file) => {
      const name = freeName(taken, file.name.normalize("NFC"));
      taken.push({ name });
      return name;
    });
    const batch = ++uploadBatchId;
    const uploads = list.concat(all.filter(refusal)).map((file, index) => ({
      id: `${batch}:${index}`,
      name: names[index] || file.name,
      progress: 0,
      completed_bytes: 0,
      total_bytes: file.size,
      status: refusal(file) ? `Not uploaded. ${refusal(file)}` : "Queued",
      confirmed: false,
    }));
    // A new selection replaces old results while active batches keep their rows.
    state.uploads = state.uploads.filter((upload) => activeUploads.has(upload)).concat(uploads);
    for (const upload of uploads) activeUploads.add(upload);
    renderUploads();
    try {
      for (let index = 0; index < list.length; index += 1) {
        const file = list[index];
        const upload = uploads[index];
        const oldFiles = [...replaced].filter((object) => sameName(object, upload.name));
        // An old file keeps its place until the new one is there under a free name.
        const firstName = oldFiles.length ? freeName([...there, ...taken], upload.name) : upload.name;
        const firstUri = childUri(destinationUri, firstName);
        let stopped = "Upload not confirmed.";
        let whereNow = oldFiles.length ? "The old file is still there." : "Check the destination before retrying.";
        try {
          setStatus(`Uploading ${upload.name}...`);
          setUploadProgress(upload.id, { status: "Preparing", progress: 0 });
          await uploadObject({
            uri: firstUri,
            file,
            mime: file.type || "application/octet-stream",
            onProgress: (fraction) => {
              setUploadProgress(upload.id, {
                status: fraction >= 1 ? "Saving" : "Uploading",
                progress: Math.floor(Math.max(0, Math.min(1, fraction)) * 100),
                completed_bytes: Math.floor(Math.max(0, Math.min(1, fraction)) * file.size),
              });
            },
          });
          setUploadProgress(upload.id, {
            status: "Saving",
            progress: 100,
            completed_bytes: file.size,
          });
          for (const object of oldFiles) {
            stopped = "Replace did not finish.";
            whereNow = `The new file is there as "${firstName}". Look for the old file here and in Trash.`;
            await providerApi("trash", { uri: object.uri, if_revision: object.revision });
          }
          if (firstName !== upload.name) {
            whereNow = `The new file is there as "${firstName}". The old file is in Trash.`;
            await providerApi("rename", { uri: firstUri, name: upload.name });
          }
          setUploadProgress(upload.id, { status: "Complete", progress: 100, confirmed: true });
        } catch (error) {
          const reason = error?.refused ? homeErrorText(error).replace(/\.?$/, ".") : "";
          setUploadProgress(upload.id, {
            status: [stopped, reason, whereNow].filter(Boolean).join(" "),
          });
          if (reason) {
            reasons.push(reason);
            continue;
          }
          for (const pending of uploads.slice(index + 1, list.length)) {
            setUploadProgress(pending.id, { status: "Not started" });
          }
          throw error;
        }
      }
      const done = uploads.filter((upload) => upload.confirmed).length;
      const completedStatus = done === all.length
        ? `Uploaded ${done} file${done === 1 ? "" : "s"}.`
        : `Uploaded ${done} of ${all.length} file${all.length === 1 ? "" : "s"}.${reasons.length === 1 ? ` ${reasons[0]}` : ""}`;
      try {
        await loadCurrentFolder();
        setStatus(completedStatus);
      } catch {
        setStatus(`${completedStatus} Refresh Library to see the latest items.`);
      }
    } finally {
      for (const upload of uploads) activeUploads.delete(upload);
      window.setTimeout(() => {
        if (uploads.every((upload) => upload.confirmed)) {
          const completedIds = new Set(uploads.map((upload) => upload.id));
          state.uploads = state.uploads.filter((upload) => !completedIds.has(upload.id));
          renderUploads();
        }
      }, 1_200);
    }
  }

  // The name the person sees. The one in Home's answer has only plain letters.
  function downloadName(object, answered, folderEnding) {
    if (!object.name) return answered || "download";
    return isDirectory(object) ? `${object.name}${folderEnding}` : object.name;
  }

  async function downloadObject(object) {
    const data = await downloadObjectRaw({ uri: object.uri });
    saveDownloadBlob(data.blob, downloadName(object, data.filename, ".tar.gz"));
  }

  async function downloadObjectAsZip(object) {
    if (!isDirectory(object)) return;
    const data = await downloadObjectRaw({ uri: object.uri, archive: "zip" });
    saveDownloadBlob(data.blob, downloadName(object, data.filename, ".zip"));
    setStatus(`Downloaded ${object.name} as ZIP.`);
  }

  async function downloadSelectedObjects() {
    const objects = downloadableSelectedObjects();
    if (objects.length < 2) return;
    const data = await downloadObjectRaw({ uris: objects.map((object) => object.uri) });
    saveDownloadBlob(data.blob, data.filename || "Library Selection.tar.gz");
    setStatus(`Downloaded ${objects.length} selected items.`);
  }

  async function downloadSelectedObjectsAsZip() {
    const objects = downloadableSelectedObjects();
    if (objects.length < 2) return;
    const data = await downloadObjectRaw({
      uris: objects.map((object) => object.uri),
      archive: "zip",
    });
    saveDownloadBlob(data.blob, data.filename || "Library Selection.zip");
    setStatus(`Downloaded ${objects.length} selected items as ZIP.`);
  }

  async function compressObjectToZip(object) {
    if (!object || !hasCapability(object, "compress_archive")) return;
    setStatus(`Compressing ${object.name}...`);
    await providerApi("compress_archive", { uri: object.uri, if_revision: object.revision });
    await showAfterReload(`Compressed ${object.name} to ZIP.`);
  }

  async function compressSelectedObjectsToZip() {
    const objects = compressibleSelectedObjects();
    if (objects.length < 2) return;
    setStatus(`Compressing ${objects.length} selected items...`);
    await providerApi("compress_archive", { uris: objects.map((object) => object.uri) });
    await showAfterReload(`Compressed ${objects.length} selected items to ZIP.`);
  }

  async function extractArchiveObject(object) {
    setStatus(`Extracting ${object.name}...`);
    const result = await providerApi("extract_archive", { uri: object.uri, if_revision: object.revision });
    await showAfterReload([`Extracted ${object.name}.`, result?.note].filter(Boolean).join(" "));
  }

  function downloadableSelectedObjects() {
    return selectedObjects().filter((object) => (
      object &&
      !isBlockedObject(object) &&
      !inTrash(object) &&
      !isWebSpaceUri(object.uri) &&
      hasCapability(object, "download")
    ));
  }

  function compressibleSelectedObjects() {
    const objects = selectedObjects();
    const compressible = objects.filter((object) => (
      object &&
      !isBlockedObject(object) &&
      !inTrash(object) &&
      !isWebSpaceUri(object.uri) &&
      hasCapability(object, "compress_archive")
    ));
    if (compressible.length !== objects.length || compressible.length < 2) return [];
    const parent = parentUri(compressible[0].uri);
    return compressible.every((object) => parentUri(object.uri) === parent) ? compressible : [];
  }

  function saveDownloadBlob(blob, filename) {
    const url = URL.createObjectURL(blob);
    const link = document.createElement("a");
    link.href = url;
    link.download = filename;
    document.body.appendChild(link);
    link.click();
    link.remove();
    URL.revokeObjectURL(url);
  }

  // A shared file is in the local content store, not a Library folder. Read it
  // and save it like any Library download: a link to /content would navigate
  // this frame, and the gateway refuses that navigation. The gateway serves
  // content only to a request carrying this Home's token.
  async function downloadSharedFile(cid, name) {
    const response = await fetch(`/content/${encodeURIComponent(cid)}`, {
      cache: "no-store",
      headers: { "x-elastos-home-token": state.homeToken || "" },
    });
    if (!response.ok) throw new Error("Could not read the shared file. Open the link in Chat again.");
    saveDownloadBlob(await response.blob(), name || cid);
  }

  async function protectAndListObject(object) {
    if (!isRuntimeCustodyProtectable(object)) return;
    const operationKey = String(object.uri || "");
    const existing = protectAndListInFlight.get(operationKey);
    if (existing) {
      setStatus(`Protection for ${object.name} is already in progress.`);
      return existing;
    }
    const operation = (async () => {
      const decision = await showProtectAndListDialog(object);
      if (!decision) return;
      const copies = decimalIntegerToHexQuantity(decision.copies);
      const price = decimalIntegerToHexQuantity(decision.price);
      setStatus(
        `Protecting ${object.name} as ${decision.copies} ${decision.copies === "1" ? "copy" : "copies"} at ${decision.price} base units...`,
      );
      try {
        await providerApi("publish", {
          uri: object.uri,
          if_revision: object.revision,
          protection: {
            mode: "runtime_custody",
            copies,
            price,
          },
        });
      } catch (error) {
        setStatus(protectAndListFailureStatus(object, error));
        return;
      }
      await showAfterReload(`Protected and listed ${object.name}.`);
    })();
    protectAndListInFlight.set(operationKey, operation);
    try {
      return await operation;
    } finally {
      if (protectAndListInFlight.get(operationKey) === operation) {
        protectAndListInFlight.delete(operationKey);
      }
    }
  }

  function protectAndListFailureStatus(object, error) {
    if (error?.code === "copy_record_unreadable" || error?.code === "copy_record_failed") return libraryErrorText(error);
    const message = String(error?.message || error || "");
    if (/pending/i.test(message)) {
      return `Protection for ${object.name} is pending approval or confirmation.`;
    }
    if (/denied|forbidden|unauthorized|requires verified/i.test(message)) {
      return `Protection for ${object.name} was denied.`;
    }
    if (/unavailable|not configured|missing/i.test(message)) {
      return `Protection for ${object.name} is unavailable.`;
    }
    return `Protection for ${object.name} failed.`;
  }

  async function unpublishObject(object) {
    setStatus(`Stopping sharing ${object.name}...`);
    const result = await providerApi("unpublish", { uri: object.uri, if_revision: object.revision });
    await showAfterReload(withCopyResult(`Stopped sharing ${object.name}.`, result?.availability?.note));
  }

  // Takes back what an earlier release of Documents published of this file.
  async function unpublishDocument(object) {
    setStatus(`Unpublishing ${object.name}...`);
    await documentsApi("unpublish", { doc_did: object.published_document });
    await showAfterReload(withCopyResult(`Unpublished ${object.name}.`));
  }

  function withCopyResult(message, note) {
    return [message, note, "Copies others downloaded stay with them."].filter(Boolean).join(" ");
  }

  async function publishObject(object) {
    if (!canPublishObject(object)) return;
    if (!await confirmPublish({ files: [object], excluded: [] })) return;
    setStatus(`Sharing ${object.name}...`);
    try {
      await providerApi("publish", { uri: object.uri, if_revision: object.revision });
    } catch (error) {
      setStatus(publishFailureText(error, object.name));
      return;
    }
    await showAfterReload(`Shared ${object.name} with your contacts.`);
  }

  // Reloading the folder writes its own status, so a result shows after it.
  async function showAfterReload(status) {
    try {
      await loadCurrentFolder();
    } finally {
      setStatus(status);
    }
  }

  // One confirmation for the whole selection: it lists the files that will be
  // published and the items left out (folders, files already published).
  async function publishSelectedObjects() {
    const selection = selectedObjects().filter(Boolean);
    const files = selection.filter(canPublishObject);
    if (!files.length) {
      setStatus("Select files to share. Folders can't be shared.");
      return;
    }
    const excluded = selection.filter((object) => !files.includes(object));
    if (!await confirmPublish({ files, excluded })) return;
    const failed = [];
    for (const object of files) {
      setStatus(`Sharing ${object.name}...`);
      try {
        await providerApi("publish", { uri: object.uri, if_revision: object.revision });
      } catch (error) {
        failed.push({ object, text: publishFailureText(error, object.name) });
      }
    }
    clearSelection(false);
    const published = files.length - failed.length;
    const count = (value) => `${value} file${value === 1 ? "" : "s"}`;
    if (!failed.length) {
      await showAfterReload(`Shared ${count(published)} with your contacts.`);
      return;
    }
    const details = failed.map(({ object, text }) => `${object.name}: ${text}`).join(" ");
    await showAfterReload(`Shared ${published} of ${count(files.length)}. ${details}`);
  }

  // Copies the recorded publication link. When the clipboard refuses, the link
  // shows as selectable text so it can still be copied by hand.
  async function copyPublishedLink(object) {
    const link = publishedLink(object);
    if (!object?.published || !link) return;
    try {
      await writeResourceUri(link);
    } catch {
      showPublishedLink({ name: object.name, link });
      setStatus("Copying didn't work. Select the link to copy it.");
      return;
    }
    setStatus(`Copied the link to ${object.name}.`);
  }

  // Share again: the existing repair, for a shared file whose last repair
  // could not pin it.
  async function shareAgain(object) {
    setStatus(`Sharing ${object.name} again...`);
    let repaired;
    try {
      repaired = await providerApi("repair", { uri: object.uri });
    } catch (error) {
      setStatus(libraryErrorText(error) || `${object.name} couldn't be shared again. Try again later.`);
      return;
    }
    // Repair answers with the availability it reached; repair_needed means it failed.
    const availability = repaired?.availability;
    const failed = (typeof availability === "string" ? availability : availability?.status) === "repair_needed";
    await showAfterReload(failed
      ? `${object.name} couldn't be shared again. Try again later.`
      : `${object.name} is shared again.`);
  }

  async function repairObject(object) {
    setStatus(`Repairing availability for ${object.name}...`);
    await providerApi("repair", { uri: object.uri });
    await showAfterReload(`Repaired availability for ${object.name}.`);
  }

  async function showStatusObject(object) {
    setStatus(`Checking availability for ${object.name}...`);
    const status = await providerApi("status", { uri: object.uri });
    showObjectStatus(status);
    setStatus(`Availability ready for ${object.name}.`);
  }

  async function checkMyAccess(object) {
    const principalId = principalIdFromHomeToken(state.homeToken);
    if (!principalId) {
      setStatus("A signed Home principal is required to check recipient access.");
      return;
    }
    setStatus(`Checking access for ${object.name}...`);
    const access = await providerApi("shared_access", {
      uri: object.uri,
      recipient: principalId,
    });
    showSharedAccessReceipt(access);
    setStatus(`Access check ready for ${object.name}.`);
  }

  async function trashObject(object) {
    const result = await providerApi("trash", { uri: object.uri, if_revision: object.revision });
    await loadRoots?.();
    await showAfterReload(movedText(`Moved ${object.name} to Trash.`, [result]));
  }

  // An item whose old place Home does not know goes to Documents.
  function placedInDocuments(object, result) {
    return !object.metadata?.trash && baseName(parentUri(result?.object?.uri)) === "Documents";
  }

  async function restoreObject(object) {
    const name = object.name || baseName(object.uri);
    const result = await providerApi("restore", { uri: object.uri, if_revision: object.revision });
    await loadRoots?.();
    const said = placedInDocuments(object, result) ? `Restored ${name} to Documents.` : `Restored ${name}.`;
    await showAfterReload(movedText(said, [result]));
  }

  async function deleteObject(object) {
    const trash = inTrash(object);
    const confirmed = await confirmDestructive({
      title: "Delete permanently?",
      messageHtml: trash
        ? `${outsideNameHtml(object.name)} will be removed from Trash and cannot be restored.`
        : `${outsideNameHtml(object.name)} will be permanently removed from this location. This cannot be restored.`,
      confirmLabel: "Delete Permanently",
      targetUris: [object.uri],
    });
    if (!confirmed) return;
    await providerApi("delete_permanently", { uri: object.uri, if_revision: object.revision });
    await loadRoots?.();
    await showAfterReload(`Deleted ${object.name}.`);
  }

  async function runBatchAction(label, objects, action) {
    const list = objects.filter(Boolean);
    if (!list.length) return;
    setStatus(`${label} ${list.length} item${list.length === 1 ? "" : "s"}...`);
    let note;
    let confirmed = true;
    let older = false;
    const results = [];
    for (const object of list) {
      const result = await action(object);
      results.push(result);
      const next = result?.availability?.note || "";
      const olderNow = next === "An older copy of this file stays on this computer.";
      older ||= olderNow;
      confirmed &&= olderNow || next === "Home deleted the stored copy." || next === "Home kept the stored copy because another item uses it.";
      if (note === undefined) note = next;
      else if (note !== next || olderNow) note = !confirmed
        ? "Home could not confirm deletion for every item."
        : older
          ? "An older copy of at least one of these files stays on this computer."
          : "Home deleted some stored copies and kept others because another item uses them.";
    }
    clearSelection(false);
    const message = movedText(`${label} ${list.length} item${list.length === 1 ? "" : "s"}.`, results);
    await showAfterReload(label === "Stopped sharing" ? withCopyResult(message, note) : message);
  }

  async function unpublishSelectedObjects() {
    const objects = selectedObjects().filter((object) => !isDirectory(object) && !inTrash(object) && object.published && hasCapability(object, "unpublish"));
    await runBatchAction("Stopped sharing", objects, (object) => providerApi("unpublish", {
      uri: object.uri,
      if_revision: object.revision,
    }));
  }

  async function trashSelectedObjects() {
    const objects = selectedObjects().filter((object) => !inTrash(object) && hasCapability(object, "trash"));
    await runBatchAction("Moved to Trash", objects, (object) => providerApi("trash", {
      uri: object.uri,
      if_revision: object.revision,
    }));
    await loadRoots?.();
  }

  function setClipboard(op, objects) {
    const uris = objects
      .filter((object) => object && !isBlockedObject(object) && !inTrash(object) && hasCapability(object, op))
      .map((object) => object.uri);
    state.clipboard = {
      op,
      uris,
    };
    setStatus(`${op === "move" ? "Cut" : "Copied"} ${uris.length} item${uris.length === 1 ? "" : "s"}.`);
  }

  function canPasteInto(targetParentUri) {
    return !!(
      targetParentUri &&
      !isWebSpaceUri(targetParentUri) &&
      state.clipboard.uris.length &&
      !isTrashRootUri(targetParentUri) &&
      !isTrashUri(targetParentUri) &&
      (state.clipboard.op === "copy" || state.clipboard.op === "move")
    );
  }

  function transferText(op, count, results) {
    const items = `${count} item${count === 1 ? "" : "s"}.`;
    return op === "move" ? movedText(`Moved ${items}`, results) : copiedText(`Copied ${items}`, results);
  }

  async function pasteClipboardTo(targetParentUri) {
    if (!canPasteInto(targetParentUri)) return;
    const uris = [...state.clipboard.uris];
    const op = state.clipboard.op;
    const results = [];
    for (const uri of uris) {
      if (targetParentUri === uri || targetParentUri.startsWith(uri + "/")) {
        continue;
      }
      results.push(await providerApi(op === "move" ? "move" : "copy", {
        uri,
        target_parent_uri: targetParentUri,
      }));
    }
    if (op === "move") {
      state.clipboard = { op: "", uris: [] };
    }
    await showAfterReload(transferText(op, uris.length, results));
  }

  async function transferSelectedObjectsTo(targetParentUri, op) {
    if (!targetParentUri || isWebSpaceUri(targetParentUri) || isTrashRootUri(targetParentUri) || isTrashUri(targetParentUri)) return;
    const capability = op === "move" ? "move" : "copy";
    const objects = selectedObjects().filter((object) => (
      object &&
      !isBlockedObject(object) &&
      !inTrash(object) &&
      hasCapability(object, capability)
    ));
    const results = [];
    for (const object of objects) {
      if (targetParentUri === object.uri || targetParentUri.startsWith(object.uri + "/")) {
        continue;
      }
      if (op === "move" && parentUri(object.uri) === targetParentUri) {
        continue;
      }
      results.push(await providerApi(op, {
        uri: object.uri,
        target_parent_uri: targetParentUri,
        if_revision: object.revision,
      }));
    }
    if (results.length) {
      await showAfterReload(transferText(op, results.length, results));
    }
  }

  async function moveSelectedObjectsTo(targetParentUri) {
    await transferSelectedObjectsTo(targetParentUri, "move");
  }

  async function copySelectedObjectsTo(targetParentUri) {
    await transferSelectedObjectsTo(targetParentUri, "copy");
  }

  async function createTextDocument() {
    if (currentFolderReadOnly()) {
      setStatus("This Space is read-only.");
      return;
    }
    startCreateObject("file");
  }

  async function restoreSelectedObjects() {
    const objects = selectedObjects().filter(inTrash);
    let placed = 0;
    const results = [];
    await runBatchAction("Restored", objects, async (object) => {
      const result = await providerApi("restore", { uri: object.uri, if_revision: object.revision });
      placed += Number(placedInDocuments(object, result));
      results.push(result);
      return result;
    });
    await loadRoots?.();
    if (placed) setStatus(movedText(`Restored ${objects.length} item${objects.length === 1 ? "" : "s"}, ${placed} of them to Documents.`, results));
  }

  async function deleteSelectedObjects() {
    const objects = selectedObjects().filter((object) => (
      inTrash(object) || (!inTrash(object) && hasCapability(object, "delete_permanently"))
    ));
    if (!objects.length) return;
    const allTrash = objects.every(inTrash);
    const confirmed = await confirmDestructive({
      title: "Delete permanently?",
      messageHtml: allTrash
        ? `${describeObjectsHtml(objects)} will be removed from Trash and cannot be restored.`
        : `${describeObjectsHtml(objects)} will be permanently removed. This cannot be restored.`,
      confirmLabel: "Delete Permanently",
      targetUris: objects.map((object) => object.uri),
    });
    if (!confirmed) return;
    await runBatchAction("Deleted", objects, (object) => providerApi("delete_permanently", {
      uri: object.uri,
      if_revision: object.revision,
    }));
    await loadRoots?.();
  }

  async function emptyTrash() {
    const confirmed = await confirmDestructive({
      title: "Empty Trash?",
      message: "Every item in Trash will be permanently deleted. This cannot be restored.",
      confirmLabel: "Empty Trash",
    });
    if (!confirmed) return;
    const result = await providerApi("empty_trash", {});
    const count = Number(result?.deleted_count || 0);
    await loadRoots?.();
    await showAfterReload(`Emptied Trash${count ? ` (${count} item${count === 1 ? "" : "s"})` : ""}.`);
  }

  async function copyText(value, _label, purpose = "resource.uri") {
    if (purpose === "resource.identifier") {
      await writeResourceIdentifier(value);
    } else if (purpose === "resource.uri") {
      await writeResourceUri(value);
    } else {
      throw new Error("Library Clipboard purpose is denied.");
    }
    // The button names what was copied; the line says that it worked.
    setStatus("Copied.");
  }

  function isAttachMode() {
    return (
      state.mode === "attach" &&
      (state.returnTarget === "chat-room" || state.returnTarget === "browser")
    );
  }

  function principalIdFromHomeToken(token) {
    try {
      const decoded = JSON.parse(atob(base64Padding(String(token || "").replace(/-/g, "+").replace(/_/g, "/"))));
      // Runtime verifies authority. This read only supplies the access query.
      let payload = decoded?.payload;
      if (Object.hasOwn(decoded, "v")) {
        if (decoded.v !== 1 || typeof decoded.payload_b64 !== "string") return "";
        const binary = atob(base64Padding(decoded.payload_b64.replace(/-/g, "+").replace(/_/g, "/")));
        payload = JSON.parse(new TextDecoder("utf-8", { fatal: true }).decode(
          Uint8Array.from(binary, (byte) => byte.charCodeAt(0)),
        ));
      }
      return typeof payload?.principal_id === "string" ? payload.principal_id.trim() : "";
    } catch {
      return "";
    }
  }

  function base64Padding(value) {
    const remainder = value.length % 4;
    return remainder ? value + "=".repeat(4 - remainder) : value;
  }

  return {
    attachObject,
    canPasteInto,
    checkMyAccess,
    compressObjectToZip,
    compressSelectedObjectsToZip,
    copySelectedObjectsTo,
    copyPublishedLink,
    copyText,
    createFolder,
    createTextDocument,
    deleteObject,
    deleteSelectedObjects,
    downloadObject,
    downloadObjectAsZip,
    downloadSelectedObjects,
    downloadSelectedObjectsAsZip,
    downloadSharedFile,
    emptyTrash,
    extractArchiveObject,
    moveSelectedObjectsTo,
    openObject,
    openWithViewer,
    pasteClipboardTo,
    protectAndListObject,
    publishObject,
    publishSelectedObjects,
    repairObject,
    restoreObject,
    restoreSelectedObjects,
    setClipboard,
    shareAgain,
    showStatusObject,
    trashObject,
    trashSelectedObjects,
    unpublishDocument,
    unpublishObject,
    unpublishSelectedObjects,
    uploadFiles,
  };
}

function describeObjectsHtml(objects, limit = 3) {
  const count = `${objects.length} item${objects.length === 1 ? "" : "s"}`;
  const names = objects.slice(0, limit).map((object) => outsideNameHtml(object.name || object.uri));
  const more = objects.length - names.length;
  return `${count} (${names.join(", ")}${more ? ` and ${more} more` : ""})`;
}
