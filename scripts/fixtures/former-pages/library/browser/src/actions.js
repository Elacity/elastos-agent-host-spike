import "../words.js";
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
  sharedWith,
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
  openOutside = () => false,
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
  const UPLOAD_LIMIT = { bytes: 100 * 1024 * 1024, text: say("library.larger_than_100_mb") };
  const SPACE_LIMIT = { bytes: 8 * 1024 * 1024, text: say("library.larger_than_8_mb_the_limit_of_a_space") };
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
      setStatus(say("library.this_item_is_unavailable_because_it_is_not"));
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
      if (viewer?.id === "archive-manager") return false;
      return Boolean(viewer && (await openWithViewer(object, viewer.id)));
    });
    if (opened !== false) return opened;
    if (isProtected) {
      setStatus(say("library.protected_content_is_unavailable"));
      return;
    }
    if (canPreviewObject(object)) return previewObject(object);
    if (hasCapability(object, "download")) {
      const yes = await offerDownload(object);
      return stays(yes && downloadObject(object).then(() => setStatus(say("library.downloaded_name", { name: object.name }))));
    }
    setStatus(say("library.no_installed_app_can_open_this_item"));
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
      setStatus(say("library.opening_name_in_archive", { name: object.name || "archive" }));
      return;
    }
    showProperties(object);
  }

  // The second way to open a file: a program of the person's own device.
  async function openInAnotherProgram(object) {
    setStatus(say("library.loading_name", { name: object.name || "file" }));
    const raw = await downloadObjectRaw({ uri: object.uri });
    if (openOutside(object.name || raw.filename || say("library.file"), raw.blob)) {
      setStatus("");
      return;
    }
    await downloadObject(object);
  }

  // Chat's Community posts a Library file by its address and revision, so it
  // gets no bytes for a file over the Chat limit; a local room still sends the
  // bytes it is given. Browser always gets the file's bytes.
  async function attachObject(object) {
    const targetLabel = state.returnTarget === "browser" ? say("library.browser") : say("library.chat_room");
    setStatus(say("library.preparing_attachment"));
    try {
      const chat = state.returnTarget === "chat-room";
      const raw = chat && Number(object.size || 0) > CHAT_ATTACHMENT_MAX_BYTES
        ? null
        : await downloadObjectRaw({ uri: object.uri });
      const payload = {
        type: chat ? "chat-room:attach-library-item" : "browser:file-picker-selection",
        fileName: object.name || raw?.filename || say("library.library_item"),
        mimeType: object.mime || raw?.blob?.type || "application/octet-stream",
        sizeBytes: raw?.blob?.size ?? Number(object.size || 0),
        title: object.name || "",
        objectUri: object.uri,
      };
      if (raw) payload.blob = raw.blob;
      if (chat) payload.revision = String(object.revision || "");
      if (await deliverToTarget(state.returnTarget, payload)) {
        setStatus(say("library.attached_to_target_label", { targetLabel }));
        closeSelf();
        return;
      }
      setStatus(say("library.target_label_did_not_confirm_this_item_check", { targetLabel }));
    } catch (error) {
      setStatus(homeErrorText(error, say("library.could_not_attach_this_library_item")));
    }
  }

  // The disk was full. What Home has of the file waits with it for the person,
  // who makes room and goes on, or ends it. True to go on.
  function askToSaveAgain(upload) {
    setStatus(say("library.name_waits_for_free_space", { name: upload.name }));
    return new Promise((resolve) => {
      setUploadProgress(upload.id, {
        status: say("library.not_saved_yet_there_is_not_enough_free_space"),
        async makeRoom() {
          if (!await openTarget("system", { settings: "storage" })) setStatus(say("library.open_storage"));
        },
        answer(again) {
          setStatus(say("library.saving_name", { name: upload.name }));
          setUploadProgress(upload.id, { status: say("library.saving"), answer: null });
          resolve(again);
        },
      });
    });
  }

  function isReadOnly(uri = state.currentUri) {
    if (!currentFolderReadOnly(uri)) return false;
    setStatus(isTrashUri(uri) || isTrashRootUri(uri)
      ? say("library.files_cannot_be_put_into_trash")
      : say("library.this_space_is_read_only"));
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
  // `there` are the files of the folder, for a caller who knows them.
  async function uploadFiles(files, folderUri = "", folders = new Set(), { there: known = null } = {}) {
    const all = Array.from(files || []);
    if (!all.length) return;
    const destinationUri = folderUri || state.currentUri;
    const limit = isWebSpaceUri(destinationUri) ? SPACE_LIMIT : UPLOAD_LIMIT;
    const refusal = (file) => {
      if (folders.has(file)) return say("library.folders_cannot_be_uploaded");
      return Number(file.size) > limit.bytes ? limit.text : "";
    };
    const list = all.filter((file) => !refusal(file));
    const reasons = all.map(refusal).filter(Boolean);
    if (isReadOnly(destinationUri)) return;
    const listed = async () => (await providerApi("list", { uri: destinationUri })).objects || [];
    // What another upload brings has its name already, unless Home refused it.
    const onTheWay = () => [...activeUploads].filter((upload) => upload.folder === destinationUri);
    let there = (known || (folderUri ? await listed() : state.objects || [])).concat(onTheWay());
    const sameName = (object, name) => nameKey(object.name) === nameKey(name);
    const inTheWay = there.filter((object) => list.some((file) => sameName(object, file.name)));
    const answer = inTheWay.length ? await askSameName(inTheWay, documentsOf(destinationUri, inTheWay)
      .then((documents) => { markPublishedDocuments(inTheWay, documents); return true; }).catch(() => false)) : "both";
    if (!answer) {
      setStatus(say("library.nothing_was_uploaded"));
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
      status: refusal(file) ? say("library.not_uploaded_refusal", { refusal: refusal(file) }) : say("library.queued"),
      ...(refusal(file) ? {} : { stage: "queued" }),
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
        let stopped = say("library.upload_not_confirmed");
        let whereNow = oldFiles.length ? say("library.the_old_file_is_still_there") : say("library.check_the_destination_before_retrying");
        try {
          setStatus(say("library.uploading_name", { name: upload.name }));
          setUploadProgress(upload.id, { status: say("library.preparing"), progress: 0 });
          let send = () => uploadObject({
            uri: firstUri,
            file,
            mime: file.type || "application/octet-stream",
            onProgress: (fraction) => {
              const part = Math.max(0, Math.min(1, fraction)), status = part < 1 ? say("library.uploading") : say("library.saving");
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
          if (!madeUri || !revision?.replace?.(/[\s\x85]/g, "") || (oldFiles.length && madeUri !== firstUri)) throw new Error(say.english("library.library_could_not_read_what_home_answered"));
          setUploadProgress(upload.id, { status: say("library.saving"), progress: 100, completed_bytes: file.size });
          for (const object of oldFiles) {
            stopped = say("library.replace_did_not_finish");
            whereNow = say("library.the_new_file_is_there_as_first_name_look_for", { firstName });
            await providerApi("trash", asShown(object));
          }
          if (firstName !== upload.name) {
            whereNow = say("library.the_new_file_is_there_as_first_name_the_old", { firstName });
            // Only what was uploaded here gets the old name.
            await providerApi("rename", { uri: firstUri, name: upload.name, if_revision: revision }).catch((error) => {
              if (error?.code === "stale_revision") whereNow = say("library.first_name_is_not_what_you_uploaded_any_more", { firstName });
              throw error;
            });
          }
          setUploadProgress(upload.id, { status: say("library.complete"), progress: 100, confirmed: true });
        } catch (error) {
          const reason = error?.refused ? homeErrorText(error).replace(/\.?$/, ".") : "";
          if (error?.code === "not_enough_space") {
            stopped = say("library.not_uploaded");
            whereNow = `${homeErrorText(error)}${oldFiles.length ? ` ${whereNow}` : ""}`;
          }
          setUploadProgress(upload.id, { status: [stopped, reason, whereNow].filter(Boolean).join(" ") });
          if (reason) {
            upload.folder = false;
            reasons.push(reason);
            continue;
          }
          for (const pending of uploads.slice(index + 1, list.length)) {
            setUploadProgress(pending.id, { status: say("library.not_started") });
          }
          throw error;
        }
      }
      const done = uploads.filter((upload) => upload.confirmed).length;
      const completedStatus = done === all.length
        ? say("library.uploaded_done_files", { done })
        : (all.length === 1 ? say("library.uploaded_done_of_count_file_value", { done, count: all.length, value: reasons.length === 1 ? ` ${reasons[0]}` : "" }) : say("library.uploaded_done_of_count_files_value", { done, count: all.length, value: reasons.length === 1 ? ` ${reasons[0]}` : "" }));
      try {
        await loadCurrentFolder();
        setStatus(completedStatus);
      } catch {
        setStatus(say("library.completed_status_refresh_library_to_see_the", { completedStatus }));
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
    setStatus(say("library.downloaded_name_as_zip", { name: object.name }));
  }

  async function downloadSelection(zip) {
    const objects = selectedObjects().filter(storable("download"));
    if (objects.length < 2) return;
    const count = objects.length;
    const data = await downloadObjectRaw({ uris: objects.map((object) => object.uri), ...(zip && { archive: "zip" }) });
    saveDownloadBlob(data.blob, data.filename || (zip ? say("library.library_selection_zip") : say("library.library_selection_tar_gz")));
    setStatus(zip ? say("library.downloaded_count_selected_items_as_zip", { count }) : say("library.downloaded_count_selected_items", { count }));
  }
  const downloadSelectedObjects = () => downloadSelection();
  const downloadSelectedObjectsAsZip = () => downloadSelection(true);

  async function compressObjectToZip(object) {
    if (!object || !hasCapability(object, "compress_archive")) return;
    setStatus(say("library.compressing_name", { name: object.name }));
    await providerApi("compress_archive", asShown(object));
    await showAfterReload(say("library.compressed_name_to_zip", { name: object.name }));
  }

  async function compressSelectedObjectsToZip() {
    const objects = compressibleSelectedObjects();
    if (objects.length < 2) return;
    setStatus(say("library.compressing_count_selected_items", { count: objects.length }));
    await providerApi("compress_archive", { uris: objects.map((object) => object.uri) });
    await showAfterReload(say("library.compressed_count_selected_items_to_zip", { count: objects.length }));
  }

  async function extractArchiveObject(object) {
    setStatus(say("library.extracting_name", { name: object.name }));
    const result = await providerApi("extract_archive", asShown(object));
    await showAfterReload([say("library.extracted_name", { name: object.name }), result?.note].filter(Boolean).join(" "));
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
    if (!response.ok) throw new Error(say.english("library.could_not_read_the_shared_file_open_the_link"));
    saveDownloadBlob(await response.blob(), name || cid);
  }

  async function protectAndListObject(object) {
    if (!isRuntimeCustodyProtectable(object)) return;
    const operationKey = String(object.uri || "");
    const existing = protectAndListInFlight.get(operationKey);
    if (existing) {
      setStatus(say("library.protection_for_name_is_already_in_progress", { name: object.name }));
      return existing;
    }
    const operation = (async () => {
      const decision = await showProtectAndListDialog(object);
      if (!decision) return;
      const query = buildCreatorHandoffQuery(object);
      if (!query) {
        setStatus(say("library.protection_for_name_failed", { name: object.name }));
        return;
      }
      const opened = await whileAwaited(say("library.opening_creator_for_name", { name: object.name }), () => openTarget("creator", query));
      if (opened === null) return;
      if (!opened) {
        setStatus(
          say("library.could_not_open_creator_for_name_open_creator", { name: object.name }),
          "err",
        );
        return;
      }
      setStatus(say("library.creator_opened_for_name_finish_protect_and", { name: object.name }));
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
    setStatus(say("library.stopping_sharing_name", { name: object.name }));
    const result = await providerApi("unpublish", asShown(object));
    await showAfterReload(withCopyResult(say("library.stopped_sharing_name", { name: object.name }), result?.availability?.note, [object]));
  }

  // Takes back what an earlier release of Documents published of this file.
  async function unpublishDocument(object) {
    setStatus(say("library.unpublishing_name", { name: object.name }));
    await documentsApi("unpublish", { doc_did: object.published_document });
    await showAfterReload(withCopyResult(say("library.unpublished_name", { name: object.name }), "", [object]));
  }

  // A file that was shared with single people too stays with them.
  function withCopyResult(message, note, objects) {
    const people = [...new Set(objects.flatMap(sharedWith))].join(", ");
    return [message, note, people && say("library.still_shared_with_people", { people }), say("library.copies_others_downloaded_stay_with_them")].filter(Boolean).join(" ");
  }

  async function publishObject(object) {
    if (!canPublishObject(object)) return;
    if (!await confirmPublish({ files: [object], excluded: [] })) return;
    setStatus(say("library.sharing_name", { name: object.name }));
    try {
      await providerApi("publish", asShown(object));
    } catch (error) {
      setStatus(publishFailureText(error, object.name));
      return;
    }
    await showAfterReload(say("library.shared_name_with_your_contacts", { name: object.name }));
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
      setStatus(say("library.select_files_to_share_folders_cant_be_shared"));
      return;
    }
    const excluded = selection.filter((object) => !files.includes(object));
    if (!await confirmPublish({ files, excluded })) return;
    const failed = [];
    for (const object of files) {
      setStatus(say("library.sharing_name", { name: object.name }));
      try {
        await providerApi("publish", asShown(object));
      } catch (error) {
        failed.push({ object, text: publishFailureText(error, object.name) });
      }
    }
    clearSelection(false);
    const published = files.length - failed.length;
    const count = (value) => say("library.value_files", { value });
    if (!failed.length) {
      await showAfterReload(say("library.shared_count_with_your_contacts", { count: count(published) }));
      return;
    }
    const details = failed.map(({ object, text }) => `${object.name}: ${text}`).join(" ");
    await showAfterReload(say("library.shared_published_of_count_details", { published, count: count(files.length), details }));
  }

  // When the clipboard refuses, the link shows as text that can be selected.
  async function copyPublishedLink(object) {
    const link = publishedLink(object);
    if (!object?.published || !link) return;
    try {
      await writeResourceUri(link);
    } catch {
      await showPublishedLink({ name: object.name, link });
      setStatus(say("library.copying_didnt_work_select_the_link_to_copy_it"));
      return;
    }
    setStatus(say("library.copied_the_link_to_name", { name: object.name }));
  }

  // For a shared file whose last repair could not pin it.
  async function shareAgain(object) {
    setStatus(say("library.sharing_name_again", { name: object.name }));
    let repaired;
    try {
      repaired = await providerApi("repair", { uri: object.uri });
    } catch (error) {
      setStatus(libraryErrorText(error) || say("library.name_couldnt_be_shared_again_try_again_later", { name: object.name }));
      return;
    }
    // Repair answers with the availability it reached; repair_needed means it failed.
    const availability = repaired?.availability;
    const failed = (typeof availability === "string" ? availability : availability?.status) === "repair_needed";
    await showAfterReload(failed
      ? say("library.name_couldnt_be_shared_again_try_again_later", { name: object.name })
      : say("library.name_is_shared_again", { name: object.name }));
  }

  async function repairObject(object) {
    setStatus(say("library.repairing_availability_for_name", { name: object.name }));
    await providerApi("repair", { uri: object.uri });
    await showAfterReload(say("library.repaired_availability_for_name", { name: object.name }));
  }

  async function showStatusObject(object) {
    const status = await whileAwaited(say("library.checking_availability_for_name", { name: object.name }), async () => {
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
    setStatus(say("library.availability_ready_for_name", { name: object.name }));
  }

  async function checkMyAccess(object) {
    const principalId = principalIdFromHomeToken(state.homeToken);
    if (!principalId) {
      setStatus(say("library.a_signed_home_principal_is_required_to_check"));
      return;
    }
    const access = await whileAwaited(say("library.checking_access_for_name", { name: object.name }), () => providerApi("shared_access", {
      uri: object.uri,
      recipient: principalId,
    }));
    if (!access) return;
    showSharedAccessReceipt(access);
    setStatus(say("library.access_check_ready_for_name", { name: object.name }));
  }

  async function trashObject(object) {
    const result = await providerApi("trash", asShown(object));
    await loadRoots?.();
    await showAfterReload(movedText(say("library.moved_name_to_trash", { name: object.name }), [result]));
  }

  // An item whose old place Home does not know goes to Documents.
  function placedInDocuments(object, result) {
    return !object.metadata?.trash && baseName(parentUri(result?.object?.uri)) === "Documents";
  }

  async function restoreObject(object) {
    const name = object.name || baseName(object.uri);
    const result = await providerApi("restore", asShown(object));
    await loadRoots?.();
    const restored = placedInDocuments(object, result) ? say("library.restored_name_to_documents", { name }) : say("library.restored_name", { name });
    await showAfterReload(movedText(restored, [result], say("library.restored")));
  }

  function agreesToDelete(objects, names, here = false) {
    const parts = objects.some((object) => isAPart(object) && kindOf(object) === "folder") ? say("library.home_could_not_tell_whether_a_folder_here_is") : "";
    const goes = objects.every(inTrash) ? say("library.objects_html_will_be_removed_from_trash_and", { objectsHtml: names })
      : here ? say("library.outside_name_html_will_be_permanently_removed", { outsideNameHtml: names })
        : say("library.objects_html_will_be_permanently_removed_this", { objectsHtml: names });
    return confirmDestructive({
      title: say("library.delete_permanently"),
      messageHtml: [goes, parts].filter(Boolean).join(" "),
      confirmLabel: say("library.delete_permanently_2"),
      targetUris: objects.map((object) => object.uri),
    });
  }

  async function deleteObject(object) {
    if (!await agreesToDelete([object], outsideNameHtml(object.name), true)) return;
    await providerApi("delete_permanently", asShown(object));
    await loadRoots?.();
    await showAfterReload(say("library.deleted_name", { name: object.name }));
  }

  async function runBatchAction(label, objects, action) {
    const list = objects.filter(Boolean);
    if (!list.length) return;
    setStatus(say("library.label_count_items", { count: list.length, label }));
    let note;
    let confirmed = true;
    let older = false;
    const results = [];
    for (const object of list) {
      const result = await action(object);
      results.push(result);
      const next = result?.availability?.note || "";
      const olderNow = next === say.english("library.an_older_copy_of_this_file_stays_on_this");
      older ||= olderNow;
      confirmed &&= olderNow || next === say.english("library.home_deleted_the_stored_copy") || next === say.english("library.home_kept_the_stored_copy_because_another");
      if (note === undefined) note = next;
      else if (note !== next || olderNow) note = !confirmed
        ? say("library.home_could_not_confirm_deletion_for_every")
        : older
          ? say("library.an_older_copy_of_at_least_one_of_these_files")
          : say("library.home_deleted_some_stored_copies_and_kept");
    }
    clearSelection(false);
    const message = movedText(say("library.label_count_items_2", { count: list.length, label }), results, label === say("library.restored") ? label : say("library.moved"));
    await showAfterReload(label === say("library.stopped_sharing") ? withCopyResult(message, note, list) : message);
  }

  async function unpublishSelectedObjects() {
    const objects = selectedObjects().filter((object) => !isDirectory(object) && !inTrash(object) && object.published && hasCapability(object, "unpublish"));
    await runBatchAction(say("library.stopped_sharing"), objects, (object) => providerApi("unpublish", asShown(object)));
  }

  async function trashSelectedObjects() {
    const objects = selectedObjects().filter((object) => !inTrash(object) && hasCapability(object, "trash"));
    await runBatchAction(say("library.moved_to_trash"), objects, (object) => providerApi("trash", asShown(object)));
    await loadRoots?.();
  }

  function setClipboard(op, objects) {
    const items = objects
      .filter(usable(op))
      .map(({ uri, name, revision }) => ({ uri, name, revision }));
    state.clipboard = { op, items };
    setStatus((op === "move" ? say("library.cut_count_items", { count: items.length }) : say("library.copied_count_items", { count: items.length })));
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
    const items = say("library.count_items", { count });
    return op === "move" ? movedText(say("library.moved_items", { items }), results) : copiedText(say("library.copied_items", { items }), results);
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
    const [done, again] = op === "move" ? [say("library.not_done_moved"), say("library.cut")] : [say("library.not_done_copied"), say("library.copy")];
    const named = (some) => some.length === 1 ? some[0].name : say("library.count_items_3", { count: some.length });
    await showAfterReload(() => {
      // Only what still waits on the clipboard can be pasted again.
      const here = clipboard === state.clipboard, next = here ? say("library.paste") : again;
      const waits = clipboard.items.filter((item) => !items.includes(item)).length;
      // Another Paste has moved the rest meanwhile, and says so itself.
      const [kept, unsure] = [stayed, unread].map((some) => some.filter((item) => clipboard.items.includes(item)));
      return [results.length ? transferText(op, results.length, results) : "",
        changed.length ? say("library.named_changed_meanwhile_so_not_done_again", { named: named(changed), done, again }) : "",
        kept.length ? say("library.the_new_place_of_named_changed_meanwhile_so", { named: named(kept), done, again: next }) : "",
        unsure.length ? say("library.library_could_not_look_at_named_again_so_not", { named: named(unsure), done, again: next }) : "",
        here && waits ? say("library.waits_items_cannot_go_here_and_can_be_pasted", { waits }) : ""].filter(Boolean).join(" ");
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
    await runBatchAction(say("library.restored"), objects, async (object) => {
      const result = await providerApi("restore", asShown(object));
      placed += Number(placedInDocuments(object, result));
      results.push(result);
      return result;
    });
    await loadRoots?.();
    if (placed) setStatus(movedText(say("library.restored_count_items_placed_of_them_to", { count: objects.length, placed }), results, say("library.restored")));
  }

  async function deleteSelectedObjects() {
    const objects = selectedObjects().filter((object) => inTrash(object) || hasCapability(object, "delete_permanently"));
    if (!objects.length || !await agreesToDelete(objects, describeObjectsHtml(objects))) return;
    await runBatchAction(say("library.deleted"), objects, (object) => providerApi("delete_permanently", asShown(object)));
    await loadRoots?.();
  }

  // The yes is for what the question named. Home refuses when Trash holds
  // something else by then, and Library asks again.
  async function emptyTrash() {
    const uri = state.roots.find((root) => root.id === "trash")?.uri;
    if (!uri) throw new Error(say("library.library_could_not_look_into_trash_open"));
    let title = say("library.empty_trash");
    for (;;) {
      let looked;
      const confirmed = await confirmDestructive({ title, message: say("library.looking_into_trash"), confirmLabel: say("library.empty_trash_2"), look: () => looked = (async () => {
        // The state comes before the list: what arrives between them is refused.
        const { object } = await providerApi("stat", { uri }), { objects: all } = await providerApi("list", { uri });
        const parts = all.filter(isAPart), goes = all.filter((item) => !isAPart(item));
        return { all, object, parts, messageHtml: goes.length && [say("library.objects_html_will_be_permanently_deleted_this", { objectsHtml: describeObjectsHtml(goes) }), whyTheyStay(parts)].filter(Boolean).join(" ") };
      })() });
      if (confirmed === false) return;
      const { all, object, parts, messageHtml } = await looked;
      // An open Trash shows what it holds.
      if (!messageHtml) return showAfterReload(() => whyTheyStay(parts, true) || (state.currentUri?.startsWith(uri) ? "" : say("library.trash_is_empty_2")));
      try {
        const result = await providerApi("empty_trash", { if_revision: object.revision, stays: parts.map((part) => part.name) });
        const count = Number(result?.deleted_count || 0);
        await loadRoots?.();
        const left = whyTheyStay((result?.kept || []).map((name) => all.find((item) => item.name === name) || { name }), true);
        const emptied = count ? say("library.emptied_trash_count_items", { count }) : left ? "" : say("library.emptied_trash");
        await showAfterReload([emptied, left].filter(Boolean).join(" "));
        return;
      } catch (error) {
        if (error?.code !== "stale_revision") throw error;
        title = say("library.trash_changed_meanwhile_empty_it");
      }
    }
  }

  async function copyText(value, _label, purpose = "resource.uri") {
    if (purpose === "resource.identifier") {
      await writeResourceIdentifier(value);
    } else if (purpose === "resource.uri") {
      await writeResourceUri(value);
    } else {
      throw new Error(say.english("library.library_clipboard_purpose_is_denied"));
    }
    // The button names what was copied; the line says that it worked.
    setStatus(say("library.copied"));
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
    openInAnotherProgram,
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
  return [
    ["folder", "library.empty_trash_left_folders_because_home_could", "library.folders_stay_because_home_could_not_tell"],
    ["file", "library.empty_trash_left_files_because_home_could", "library.files_stay_because_home_could_not_read"],
    ["link", "library.empty_trash_left_links_because_home_could", "library.links_stay_because_home_could_not_read"],
  ].map(([what, leftOver, stays]) => {
    const some = objects.filter((object) => kindOf(object) === what);
    return some.length ? say(left ? leftOver : stays, { count: some.length, name: some[0].name }) : "";
  }).filter(Boolean).join(" ");
}

function describeObjectsHtml(objects, limit = 3) {
  const count = say("library.count_items_2", { count: objects.length });
  const names = objects.slice(0, limit).map((object) => outsideNameHtml(object.name || object.uri));
  const more = objects.length - names.length;
  return `${count} (${names.join(", ")}${more ? ` ${say("library.and_more_more", { more })}` : ""})`;
}
