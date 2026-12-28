import {
  baseName,
  canPublishObject,
  canPreviewObject,
  childUri,
  contentCid,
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
  itemsText,
  LINK_TEXT,
  copiedText,
  libraryErrorText,
  markPublishedDocuments,
  movedText,
  nameKey,
  nameOfItsOwn,
  nextObjectName,
  outsideNameHtml,
  parentUri,
  publishFailureText,
  publishedLink,
  viewerForProtectedContent,
  viewerOptions,
} from "./model.js?v=home-sixth-1";

export const CREATOR_HANDOFF_URI_PREFIX = "localhost://";
export const CREATOR_HANDOFF_URI_MAX_LEN = 512;
const CREATOR_HANDOFF_CONTROL_CHARS = /[\x00-\x1F\x7F-\u009F]/;

/** Total URI length including the `localhost://` prefix (max 512). */
export function creatorHandoffUriWithinBounds(uri) {
  if (typeof uri !== "string" || uri.length > CREATOR_HANDOFF_URI_MAX_LEN) {
    return false;
  }
  if (uri.length <= CREATOR_HANDOFF_URI_PREFIX.length) {
    return false;
  }
  if (!uri.startsWith(CREATOR_HANDOFF_URI_PREFIX)) {
    return false;
  }
  if (CREATOR_HANDOFF_CONTROL_CHARS.test(uri)) {
    return false;
  }
  const path = uri.slice(CREATOR_HANDOFF_URI_PREFIX.length);
  if (!path || path.startsWith("/") || /(?:^|\/)\.\.(?:\/|$)/.test(path)) {
    return false;
  }
  return true;
}

/** Return a bounded Creator handoff query, or null when Home would refuse it. */
export function creatorHandoffQueryWithinHomeBounds(query) {
  if (!query || typeof query !== "object" || Array.isArray(query)) {
    return null;
  }
  const keys = Object.keys(query);
  if (keys.length === 0) {
    return {};
  }
  const allowedKeys = new Set(["library_uri", "library_revision", "library_name"]);
  if (keys.some((key) => !allowedKeys.has(key))) {
    return null;
  }
  const uri = query.library_uri;
  if (!creatorHandoffUriWithinBounds(uri)) {
    return null;
  }
  const revision = String(query.library_revision ?? "").trim();
  if (!revision || revision.length > 128) {
    return null;
  }
  const bounded = { library_uri: uri, library_revision: revision };
  if (query.library_name !== undefined) {
    const name = String(query.library_name).trim();
    if (!name || name.length > 256) {
      return null;
    }
    bounded.library_name = name;
  }
  return bounded;
}

/** Query Creator reads on launch after a Library protect-and-list handoff. */
export function buildCreatorHandoffQuery(object) {
  const uri = String(object?.uri || "").trim();
  if (!creatorHandoffUriWithinBounds(uri)) {
    return null;
  }
  const revision = String(object?.revision || "").trim();
  if (!revision || revision.length > 128) {
    return null;
  }
  const query = { library_uri: uri, library_revision: revision };
  const name = String(object?.name || "").trim();
  if (name) {
    if (name.length > 256) {
      return null;
    }
    query.library_name = name;
  }
  return creatorHandoffQueryWithinHomeBounds(query);
}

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
  showObjectStatus,
  showProtectAndListDialog,
  showProperties,
  showPublishedLink,
  showSharedAccessReceipt,
  startCreateObject,
  state,
  uploadObject,
  whileAwaited,
  writeResourceIdentifier,
  writeResourceUri,
}) {
  const RUNTIME_CUSTODY_METADATA_SCHEMA = "elastos.library.protected-content-identity/v1";
  // Chat accepts files up to 8 MiB; Library does not read a larger file for it.
  const CHAT_ATTACHMENT_MAX_BYTES = 8 * 1024 * 1024;
  // What Home takes: MAX_GATEWAY_FILE_SIZE, and MAX_SPACE_FILE_BYTES in a Space.
  const UPLOAD_LIMIT = { bytes: 100 * 1024 * 1024, text: "Larger than 100 MB." };
  const SPACE_LIMIT = { bytes: 8 * 1024 * 1024, text: "Larger than 8 MB, the limit of a Space." };
  const MINT_ID_HEX_RE = /^[0-9a-f]{64}$/;
  const protectAndListInFlight = new Map();
  const activeUploads = new Set();
  let uploadBatchId = 0;

  // Null when the person went on during `work`: a newer question of theirs stays then.
  async function stays(work) {
    const here = whileAwaited("", () => Promise.resolve(work).catch(() => {}));
    await work;
    return here;
  }

  // Null when the person did not wait for it.
  async function openObject(object) {
    if (!object) return;
    if (isDirectory(object)) return stays(navigate(object.uri));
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
      return stays(attachObject(object));
    }
    const isProtected = isRuntimeCustodyProtected(object);
    // Home may say only later that the app did not open.
    const opened = await whileAwaited("", async () => {
      if (isProtected) return openProtectedContent(object);
      if (isArchiveObject(object) && (await openWithViewer(object, "archive-manager"))) return true;
      const viewer = viewerOptions(object)[0];
      return Boolean(viewer && (await openWithViewer(object, viewer.id)));
    });
    if (opened !== false) return opened;
    if (isProtected) {
      setStatus("Protected content is unavailable.");
      return;
    }
    if (canPreviewObject(object)) return previewObject(object);
    if (hasCapability(object, "download")) {
      const yes = await offerDownload(object);
      return stays(yes && downloadObject(object).then(() => setStatus(`Downloaded ${object.name}.`)));
    }
    setStatus("No installed app can open this item.");
    showProperties(object);
  }

  function isRuntimeCustodyProtected(object) {
    return object?.metadata?.protected_content?.schema === RUNTIME_CUSTODY_METADATA_SCHEMA;
  }

  async function openProtectedContent(object) {
    const mintId = String(object?.metadata?.protected_content?.mint_id || "").trim();
    if (!MINT_ID_HEX_RE.test(mintId)) {
      return false;
    }
    return Boolean(await openTarget(viewerForProtectedContent(object), { mint_id: mintId }));
  }

  async function openWithViewer(object, viewer) {
    if (!viewer) return false;
    const query = {
      objectUri: object.uri,
      uri: object.uri,
      name: object.name || "",
      mime: object.mime || "application/octet-stream",
    };
    const localCid = contentCid(object);
    if (localCid) query.contentCid = localCid;
    return Boolean(await openTarget(viewer, query));
  }

  async function showArchiveSupport(object) {
    const archiveViewer = viewerOptions(object).find((viewer) => viewer?.id === "archive-manager");
    const opened = await whileAwaited("", () => Boolean(archiveViewer) && openWithViewer(object, archiveViewer.id));
    if (opened === null) return;
    if (opened) {
      setStatus(`Opening ${object.name || "archive"} in Archive.`);
      return;
    }
    showProperties(object);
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

  // The disk was full. What Home has of the file waits with it for the person,
  // who makes room and goes on, or ends it. True to go on.
  function askToSaveAgain(upload) {
    setStatus(`${upload.name} waits for free space.`);
    return new Promise((resolve) => {
      setUploadProgress(upload.id, {
        status: "Not saved yet. There is not enough free space on this computer. Make room, then choose Save again.",
        answer(again) {
          setStatus(`Saving ${upload.name}...`);
          setUploadProgress(upload.id, { status: "Saving", answer: null });
          resolve(again);
        },
      });
    });
  }

  function isReadOnly() {
    if (!currentFolderReadOnly()) return false;
    setStatus("This Space is read-only.");
    return true;
  }

  async function createFolder() {
    if (!isReadOnly()) startCreateObject("directory");
  }

  // Documents only reads, so Library shows what an earlier release published
  // from it and takes it back. Those files are directly in Documents.
  async function documentsOf(uri, objects) {
    if (uri !== state.roots.find((root) => root.id === "documents")?.uri || objects.every(isDirectory)) return [];
    return (await documentsApi("summary")).documents;
  }

  // Home writes over nothing. The person says whether an old file goes to Trash or
  // the new one takes a free name. What cannot be sent says so on its row.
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
    if (isReadOnly()) return;
    const listed = async () => (await providerApi("list", { uri: destinationUri })).objects || [];
    // What another upload brings has its name already, unless Home refused it.
    const onTheWay = () => [...activeUploads].filter((upload) => upload.folder === destinationUri);
    let there = (folderUri ? await listed() : state.objects || []).concat(onTheWay());
    const sameName = (object, name) => nameKey(object.name) === nameKey(name);
    const inTheWay = there.filter((object) => list.some((file) => sameName(object, file.name)));
    const answer = inTheWay.length ? await askSameName(inTheWay, documentsOf(destinationUri, inTheWay)
      .then((documents) => { markPublishedDocuments(inTheWay, documents); return true; }).catch(() => false)) : "both";
    if (!answer) {
      setStatus("Nothing was uploaded.");
      return;
    }
    // Another upload may have taken the next free name meanwhile.
    if (inTheWay.length && answer === "both") there = there.concat(onTheWay(), await listed().catch(() => []), onTheWay());
    const replaced = new Set(answer === "replace" ? inTheWay : []);
    const taken = there.filter((object) => !replaced.has(object) && object.folder !== false);
    const names = list.map((file) => {
      const [, base, extension] = file.name.normalize("NFC").match(/^([^]+?)(\.[^.]*)?$/);
      const name = nextObjectName(taken, base, extension);
      taken.push({ name });
      return name;
    });
    const batch = ++uploadBatchId;
    const uploads = list.concat(all.filter(refusal)).map((file, index) => ({
      id: `${batch}:${index}`,
      name: names[index] || file.name,
      folder: !refusal(file) && destinationUri,
      capabilities: [],
      progress: 0,
      completed_bytes: 0,
      total_bytes: file.size,
      status: refusal(file) ? `Not uploaded. ${refusal(file)}` : "Queued",
      confirmed: false,
    }));
    // A selection replaces older results, but no active batch.
    state.uploads = state.uploads.filter((upload) => activeUploads.has(upload)).concat(uploads);
    for (const upload of uploads) activeUploads.add(upload);
    renderUploads();
    try {
      for (let index = 0; index < list.length; index += 1) {
        const file = list[index];
        const upload = uploads[index];
        const oldFiles = [...replaced].filter((object) => sameName(object, upload.name));
        // An old file stays until the new one is there, under a name of its own: Home
        // says "saved" too if another window's file there has the same bytes.
        const firstName = oldFiles.length ? nameOfItsOwn(upload.name) : upload.name;
        const firstUri = childUri(destinationUri, firstName);
        let stopped = "Upload not confirmed.";
        let whereNow = oldFiles.length ? "The old file is still there." : "Check the destination before retrying.";
        try {
          setStatus(`Uploading ${upload.name}...`);
          setUploadProgress(upload.id, { status: "Preparing", progress: 0 });
          let send = () => uploadObject({
            uri: firstUri,
            file,
            mime: file.type || "application/octet-stream",
            onProgress: (fraction) => {
              const part = Math.max(0, Math.min(1, fraction)), status = part < 1 ? "Uploading" : "Saving";
              setUploadProgress(upload.id, { status, progress: Math.floor(part * 100), completed_bytes: Math.floor(part * file.size) });
            },
          });
          let made;
          for (;;) {
            try {
              made = await send();
              break;
            } catch (error) {
              if (error?.code !== "not_enough_space") throw error;
              if (!await askToSaveAgain(upload)) {
                await error.giveUp?.();
                throw error;
              }
              send = error.again || send;
            }
          }
          // An old file goes only when Home names the new one: its place and its state.
          const { uri: madeUri, revision } = made?.object || {};
          if (!madeUri || !revision?.replace?.(/[\s\x85]/g, "") || (oldFiles.length && madeUri !== firstUri)) throw new Error("Library could not read what Home answered.");
          setUploadProgress(upload.id, { status: "Saving", progress: 100, completed_bytes: file.size });
          for (const object of oldFiles) {
            stopped = "Replace did not finish.";
            whereNow = `The new file is there as "${firstName}". Look for the old file here and in Trash.`;
            await providerApi("trash", asShown(object));
          }
          if (firstName !== upload.name) {
            whereNow = `The new file is there as "${firstName}". The old file is in Trash.`;
            // Only what was uploaded here gets the old name.
            await providerApi("rename", { uri: firstUri, name: upload.name, if_revision: revision }).catch((error) => {
              if (error?.code === "stale_revision") whereNow = `"${firstName}" is not what you uploaded any more. The old file is in Trash.`;
              throw error;
            });
          }
          setUploadProgress(upload.id, { status: "Complete", progress: 100, confirmed: true });
        } catch (error) {
          const reason = error?.refused ? homeErrorText(error).replace(/\.?$/, ".") : "";
          if (error?.code === "not_enough_space") {
            stopped = "Not uploaded.";
            whereNow = `${homeErrorText(error)}${oldFiles.length ? ` ${whereNow}` : ""}`;
          }
          setUploadProgress(upload.id, { status: [stopped, reason, whereNow].filter(Boolean).join(" ") });
          if (reason) {
            upload.folder = false;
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
      const files = `${all.length} file${all.length === 1 ? "" : "s"}.`;
      const completedStatus = done === all.length
        ? `Uploaded ${files}`
        : `Uploaded ${done} of ${files}${reasons.length === 1 ? ` ${reasons[0]}` : ""}`;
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
          state.uploads = state.uploads.filter((upload) => !uploads.includes(upload));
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

  async function downloadSelection(zip) {
    const objects = selectedObjects().filter(storable("download"));
    if (objects.length < 2) return;
    const data = await downloadObjectRaw({ uris: objects.map((object) => object.uri), ...(zip && { archive: "zip" }) });
    saveDownloadBlob(data.blob, data.filename || `Library Selection.${zip ? "zip" : "tar.gz"}`);
    setStatus(`Downloaded ${objects.length} selected items${zip ? " as ZIP" : ""}.`);
  }
  const downloadSelectedObjects = () => downloadSelection();
  const downloadSelectedObjectsAsZip = () => downloadSelection(true);

  async function compressObjectToZip(object) {
    if (!object || !hasCapability(object, "compress_archive")) return;
    setStatus(`Compressing ${object.name}...`);
    await providerApi("compress_archive", asShown(object));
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
    const result = await providerApi("extract_archive", asShown(object));
    await showAfterReload([`Extracted ${object.name}.`, result?.note].filter(Boolean).join(" "));
  }

  const usable = (capability) => (object) => object && !isBlockedObject(object) && !inTrash(object) && hasCapability(object, capability);
  const storable = (capability) => (object) => usable(capability)(object) && !isWebSpaceUri(object.uri);

  function compressibleSelectedObjects() {
    const objects = selectedObjects();
    if (objects.length < 2 || !objects.every(storable("compress_archive"))) return [];
    const parent = parentUri(objects[0].uri);
    return objects.every((object) => parentUri(object.uri) === parent) ? objects : [];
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

  // The gateway gives a shared file only to a request with this Home's token, never to a link.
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
      const query = buildCreatorHandoffQuery(object);
      if (!query) {
        setStatus(`Protection for ${object.name} failed.`);
        return;
      }
      const opened = await whileAwaited(`Opening Creator for ${object.name}...`, () => openTarget("creator", query));
      if (opened === null) return;
      if (!opened) {
        setStatus(
          `Could not open Creator for ${object.name}. Open Creator from Home and protect this file there.`,
          "err",
        );
        return;
      }
      setStatus(`Creator opened for ${object.name}. Finish protect and list in Creator.`);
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

  async function unpublishObject(object) {
    setStatus(`Stopping sharing ${object.name}...`);
    const result = await providerApi("unpublish", asShown(object));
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
      await providerApi("publish", asShown(object));
    } catch (error) {
      setStatus(publishFailureText(error, object.name));
      return;
    }
    await showAfterReload(`Shared ${object.name} with your contacts.`);
  }

  // Reloading writes its own status, so this comes after it, a function as things stand then.
  async function showAfterReload(status) {
    try {
      await loadCurrentFolder();
    } finally {
      setStatus(status.call ? status() : status);
    }
  }

  // One question for the whole selection. It names what is left out as well.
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
        await providerApi("publish", asShown(object));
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

  // When the clipboard refuses, the link shows as text that can be selected.
  async function copyPublishedLink(object) {
    const link = publishedLink(object);
    if (!object?.published || !link) return;
    try {
      await writeResourceUri(link);
    } catch {
      await showPublishedLink({ name: object.name, link });
      setStatus("Copying didn't work. Select the link to copy it.");
      return;
    }
    setStatus(`Copied the link to ${object.name}.`);
  }

  // For a shared file whose last repair could not pin it.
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
    const status = await whileAwaited(`Checking availability for ${object.name}...`, async () => {
      const status = await providerApi("status", { uri: object.uri });
      const security = status?.published?.content_security;
      const identity = status?.object?.metadata?.protected_content;
      const mintId = security?.custody_redundancy ? security.mint_id :
        identity?.acquisition === "minted" ? identity.mint_id : null;
      if (mintId) {
        try {
          const answer = await providerApi("publish_progress", { uri: object.uri, custody_mint_id: mintId });
          status.custody_redundancy = answer?.custody_redundancy;
        } catch { /* Availability remains readable when the custody holders cannot answer. */ }
        if (!status.custody_redundancy && security?.custody_redundancy) {
          status.custody_redundancy = { ...security.custody_redundancy, catch_up: "unknown" };
        }
      }
      return status;
    });
    if (!status) return;
    showObjectStatus(status);
    setStatus(`Availability ready for ${object.name}.`);
  }

  async function checkMyAccess(object) {
    const principalId = principalIdFromHomeToken(state.homeToken);
    if (!principalId) {
      setStatus("A signed Home principal is required to check recipient access.");
      return;
    }
    const access = await whileAwaited(`Checking access for ${object.name}...`, () => providerApi("shared_access", {
      uri: object.uri,
      recipient: principalId,
    }));
    if (!access) return;
    showSharedAccessReceipt(access);
    setStatus(`Access check ready for ${object.name}.`);
  }

  async function trashObject(object) {
    const result = await providerApi("trash", asShown(object));
    await loadRoots?.();
    await showAfterReload(movedText(`Moved ${object.name} to Trash.`, [result]));
  }

  // An item whose old place Home does not know goes to Documents.
  function placedInDocuments(object, result) {
    return !object.metadata?.trash && baseName(parentUri(result?.object?.uri)) === "Documents";
  }

  async function restoreObject(object) {
    const name = object.name || baseName(object.uri);
    const result = await providerApi("restore", asShown(object));
    await loadRoots?.();
    const said = placedInDocuments(object, result) ? `Restored ${name} to Documents.` : `Restored ${name}.`;
    await showAfterReload(movedText(said, [result], "Restored"));
  }

  function agreesToDelete(objects, names, place = "") {
    const parts = objects.some((object) => isAPart(object) && kindOf(object) === "folder") ? " Home could not tell whether a folder here is whole. To keep its files, restore it instead." : "";
    return confirmDestructive({
      title: "Delete permanently?",
      messageHtml: objects.every(inTrash)
        ? `${names} will be removed from Trash and cannot be restored.${parts}`
        : `${names} will be permanently removed${place}. This cannot be restored.${parts}`,
      confirmLabel: "Delete Permanently",
      targetUris: objects.map((object) => object.uri),
    });
  }

  async function deleteObject(object) {
    if (!await agreesToDelete([object], outsideNameHtml(object.name), " from this location")) return;
    await providerApi("delete_permanently", asShown(object));
    await loadRoots?.();
    await showAfterReload(`Deleted ${object.name}.`);
  }

  async function runBatchAction(label, objects, action) {
    const list = objects.filter(Boolean);
    if (!list.length) return;
    setStatus(`${label} ${itemsText(list.length)}...`);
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
    const message = movedText(`${label} ${itemsText(list.length)}.`, results, label === "Restored" ? label : "Moved");
    await showAfterReload(label === "Stopped sharing" ? withCopyResult(message, note) : message);
  }

  async function unpublishSelectedObjects() {
    const objects = selectedObjects().filter((object) => !isDirectory(object) && !inTrash(object) && object.published && hasCapability(object, "unpublish"));
    await runBatchAction("Stopped sharing", objects, (object) => providerApi("unpublish", asShown(object)));
  }

  async function trashSelectedObjects() {
    const objects = selectedObjects().filter((object) => !inTrash(object) && hasCapability(object, "trash"));
    await runBatchAction("Moved to Trash", objects, (object) => providerApi("trash", asShown(object)));
    await loadRoots?.();
  }

  function setClipboard(op, objects) {
    const items = objects
      .filter(usable(op))
      .map(({ uri, name, revision }) => ({ uri, name, revision }));
    state.clipboard = { op, items };
    setStatus(`${op === "move" ? "Cut" : "Copied"} ${itemsText(items.length)}.`);
  }

  // A folder does not go into itself, and what is cut is not there already.
  function canGoTo(uri, targetParentUri, op) {
    return targetParentUri !== uri && !targetParentUri.startsWith(uri + "/")
      && !(op === "move" && parentUri(uri) === targetParentUri);
  }

  const takesItems = (uri) => !!uri && !isWebSpaceUri(uri) && !isTrashRootUri(uri) && !isTrashUri(uri);

  function canPasteInto(targetParentUri) {
    const { items, op } = state.clipboard;
    return takesItems(targetParentUri) && /^(copy|move)$/.test(op) && items.some(({ uri }) => canGoTo(uri, targetParentUri, op));
  }

  function transferText(op, count, results) {
    const items = `${itemsText(count)}.`;
    return op === "move" ? movedText(`Moved ${items}`, results) : copiedText(`Copied ${items}`, results);
  }

  async function pasteClipboardTo(targetParentUri) {
    if (!canPasteInto(targetParentUri)) return;
    // What was moved leaves the clipboard at once, and the rest waits there.
    const clipboard = state.clipboard;
    const { op } = clipboard;
    const items = clipboard.items.filter(({ uri }) => canGoTo(uri, targetParentUri, op));
    const leave = (item) => { clipboard.items = clipboard.items.filter((other) => other !== item); };
    const results = [];
    const changed = [];
    const stayed = [];
    const unread = [];
    for (const item of items) {
      try {
        results.push(await providerApi(op, { ...asShown(item), target_parent_uri: targetParentUri }));
        if (op === "move") leave(item);
      } catch (error) {
        if (error?.code !== "stale_revision") throw error;
        const now = (await providerApi("stat", { uri: item.uri }).catch(() => null))?.object?.revision;
        if (!now) {
          // Nobody knows if it changed, so it waits.
          unread.push(item);
          continue;
        }
        if (now === item.revision) {
          // It is as it was chosen. Something came to its new place while Home put it there.
          stayed.push(item);
          continue;
        }
        // Another item has this place now. It is not the one that was chosen.
        changed.push(item);
        leave(item);
      }
    }
    const [done, again] = op === "move" ? ["moved", "Cut"] : ["copied", "Copy"];
    const named = (some) => some.length === 1 ? some[0].name : `${some.length} items`;
    await showAfterReload(() => {
      // Only what still waits on the clipboard can be pasted again.
      const here = clipboard === state.clipboard, next = `${here ? "Paste" : again} again to continue.`;
      const waits = clipboard.items.filter((item) => !items.includes(item)).length;
      // Another Paste has moved the rest meanwhile, and says so itself.
      const [kept, unsure] = [stayed, unread].map((some) => some.filter((item) => clipboard.items.includes(item)));
      return [results.length ? transferText(op, results.length, results) : "",
        changed.length ? `${named(changed)} changed meanwhile, so not ${done}. ${again} again to continue.` : "",
        kept.length ? `The new place of ${named(kept)} changed meanwhile, so not ${done}. ${next}` : "",
        unsure.length ? `Library could not look at ${named(unsure)} again, so not ${done}. ${next}` : "",
        here && waits ? `${itemsText(waits)} cannot go here and can be pasted elsewhere.` : ""].filter(Boolean).join(" ");
    });
  }

  async function transferSelectedObjectsTo(targetParentUri, op) {
    if (!takesItems(targetParentUri)) return;
    const objects = selectedObjects().filter(usable(op));
    const results = [];
    for (const object of objects) {
      if (!canGoTo(object.uri, targetParentUri, op)) continue;
      results.push(await providerApi(op, { ...asShown(object), target_parent_uri: targetParentUri }));
    }
    if (results.length) {
      await showAfterReload(transferText(op, results.length, results));
    }
  }

  const moveSelectedObjectsTo = (uri) => transferSelectedObjectsTo(uri, "move");
  const copySelectedObjectsTo = (uri) => transferSelectedObjectsTo(uri, "copy");

  async function createTextDocument() {
    if (!isReadOnly()) startCreateObject("file");
  }

  async function restoreSelectedObjects() {
    const objects = selectedObjects().filter(inTrash);
    let placed = 0;
    const results = [];
    await runBatchAction("Restored", objects, async (object) => {
      const result = await providerApi("restore", asShown(object));
      placed += Number(placedInDocuments(object, result));
      results.push(result);
      return result;
    });
    await loadRoots?.();
    if (placed) setStatus(movedText(`Restored ${itemsText(objects.length)}, ${placed} of them to Documents.`, results, "Restored"));
  }

  async function deleteSelectedObjects() {
    const objects = selectedObjects().filter((object) => inTrash(object) || hasCapability(object, "delete_permanently"));
    if (!objects.length || !await agreesToDelete(objects, describeObjectsHtml(objects))) return;
    await runBatchAction("Deleted", objects, (object) => providerApi("delete_permanently", asShown(object)));
    await loadRoots?.();
  }

  // The yes is for what the question named. Home refuses when Trash holds
  // something else by then, and Library asks again.
  async function emptyTrash() {
    const uri = state.roots.find((root) => root.id === "trash")?.uri;
    if (!uri) throw new Error("Library could not look into Trash. Open Library again.");
    let title = "Empty Trash?";
    for (;;) {
      let looked;
      const confirmed = await confirmDestructive({ title, message: "Looking into Trash...", confirmLabel: "Empty Trash", look: () => looked = (async () => {
        // The state comes before the list: what arrives between them is refused.
        const { object } = await providerApi("stat", { uri }), { objects: all } = await providerApi("list", { uri });
        const parts = all.filter(isAPart), goes = all.filter((item) => !isAPart(item)), stays = whyTheyStay(parts);
        return { all, object, parts, messageHtml: goes.length && `${describeObjectsHtml(goes)} will be permanently deleted. This cannot be restored.${stays && ` ${stays}`}` };
      })() });
      if (confirmed === false) return;
      const { all, object, parts, messageHtml } = await looked;
      // An open Trash shows what it holds.
      if (!messageHtml) return showAfterReload(() => whyTheyStay(parts, true) || (state.currentUri?.startsWith(uri) ? "" : "Trash is empty."));
      try {
        const result = await providerApi("empty_trash", { if_revision: object.revision, stays: parts.map((part) => part.name) });
        const count = Number(result?.deleted_count || 0);
        await loadRoots?.();
        const left = whyTheyStay((result?.kept || []).map((name) => all.find((item) => item.name === name) || { name }), true);
        const emptied = count || !left ? `Emptied Trash${count ? ` (${itemsText(count)})` : ""}.` : "";
        await showAfterReload([emptied, left].filter(Boolean).join(" "));
        return;
      } catch (error) {
        if (error?.code !== "stale_revision") throw error;
        title = "Trash changed meanwhile. Empty it?";
      }
    }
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
    documentsOf,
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
    showArchiveSupport,
    showStatusObject,
    trashObject,
    trashSelectedObjects,
    unpublishDocument,
    unpublishObject,
    unpublishSelectedObjects,
    uploadFiles,
  };
}

// Empty Trash leaves these: a file or link whose note Home cannot read, and a folder whose
// note does not say that its move ended. That one may be a part or whole.
const isAPart = (object) => !!object.metadata?.part;
const kindOf = ({ kind }) => ["file", "link"].includes(kind) ? kind : "folder";

// Only the state that the person saw.
const asShown = ({ uri, revision }) => ({ uri, if_revision: revision });

function whyTheyStay(objects, left = false) {
  return ["folder", "file", "link"].map((what) => {
    const some = objects.filter((object) => kindOf(object) === what), count = some.length;
    if (!count) return "";
    const one = count === 1, them = one ? "it" : "them";
    const who = left ? one ? `${some[0].name}: Empty Trash left this ${what}` : `Empty Trash left ${count} ${what}s`
      : one ? `A ${what} stays` : `${count} ${what}s stay`;
    return what !== "folder" ? `${who}, because Home could not read its note about ${them}. Restore ${them}, or delete ${them} alone.`
      : `${who}, because Home could not tell whether ${one ? "it is" : "they are"} whole. Restore ${them}.`;
  }).filter(Boolean).join(" ");
}

function describeObjectsHtml(objects, limit = 3) {
  const count = itemsText(objects.length);
  const names = objects.slice(0, limit).map((object) => outsideNameHtml(object.name || object.uri));
  const more = objects.length - names.length;
  return `${count} (${names.join(", ")}${more ? ` and ${more} more` : ""})`;
}
