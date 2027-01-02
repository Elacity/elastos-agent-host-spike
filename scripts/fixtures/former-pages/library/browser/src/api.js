import "../words.js";
import { creatorHandoffQueryWithinHomeBounds } from "./actions.js?v=home-sixth-1";

export function createLibraryRuntime({ getHomeToken }) {
  const CHUNKED_UPLOAD_THRESHOLD_BYTES = 512 * 1024;
  const CHUNKED_UPLOAD_BYTES = 512 * 1024;
  const CHUNKED_UPLOAD_TRANSPORT = "http-chunk-session";
  const homeParentOrigin = new URLSearchParams(window.location.search).get("home_origin") || "";
  const pickerId = new URLSearchParams(window.location.search).get("pickerRequestId") || "";
  let pickerDelivery = null;
  // An answer that nobody can read is none, and neither is an empty one.
  const UNREAD = say("library.library_could_not_read_what_home_answered");

  const isAnswer = (answer) => !!answer && typeof answer === "object" && Object.keys(answer).length > 0;

  async function providerApi(op, payload, scheme = "object") {
    const response = await fetch(`/api/provider/${scheme}/${encodeURIComponent(op)}`, {
      method: "POST",
      headers: {
        "content-type": "application/json",
        "x-elastos-home-token": getHomeToken(),
      },
      body: JSON.stringify(payload || {}),
    });
    const envelope = await response.json().catch(() => null);
    if (!response.ok) {
      throw codedError(envelope?.message || envelope?.error || say.english("library.library_request_failed_status", { status: response.status }), envelope || {}, response.status);
    }
    if (!isAnswer(envelope)) throw codedError(UNREAD);
    if (envelope.status === "error") {
      throw codedError(envelope.message || say.english("library.runtime_object_provider_failed"), envelope, response.status);
    }
    return envelope.data || envelope;
  }

  // Documents keeps its own record of what an earlier release published.
  function documentsApi(op, payload) {
    return providerApi(op, payload, "documents");
  }

  // The provider's error code and reason travel with the error so Library can
  // say what went wrong in plain words before any generic message replaces it.
  function codedError(message, { code, reason } = {}, status = 0) {
    const error = new Error(message);
    error.refused = refusedBy(status);
    if (typeof code === "string" && code) error.code = code;
    if (typeof reason === "string" && reason) error.reason = reason;
    return error;
  }

  function uploadObject({ uri, file, mime, onProgress }) {
    if (file?.size > CHUNKED_UPLOAD_THRESHOLD_BYTES) {
      return uploadObjectChunked({ uri, file, mime, onProgress });
    }
    return uploadObjectRaw({ uri, file, mime, onProgress });
  }

  function uploadObjectRaw({ uri, file, mime, onProgress }) {
    return new Promise((resolve, reject) => {
      const url = new URL("/api/provider/object/upload", window.location.origin);
      url.searchParams.set("uri", uri);
      const xhr = new XMLHttpRequest();
      xhr.open("PUT", url.pathname + url.search);
      xhr.setRequestHeader("x-elastos-home-token", getHomeToken());
      xhr.setRequestHeader("content-type", mime || file?.type || "application/octet-stream");
      xhr.upload.onprogress = (event) => {
        if (event.lengthComputable && typeof onProgress === "function") {
          onProgress(event.loaded / Math.max(event.total, 1));
        }
      };
      xhr.onerror = () => reject(new Error(say.english("library.library_upload_failed_before_runtime_accepted")));
      xhr.onload = () => {
        const envelope = parseEnvelope(xhr.responseText);
        if (xhr.status < 200 || xhr.status >= 300) {
          reject(uploadFailure(xhr, envelope));
          return;
        }
        if (envelope.status === "error") {
          reject(uploadFailure(xhr, { message: say("library.runtime_object_provider_upload_failed"), ...envelope }));
          return;
        }
        resolve(envelope.data || envelope);
      };
      xhr.send(file);
    });
  }

  async function uploadObjectChunked({ uri, file, mime, onProgress }) {
    const contentType = mime || file?.type || "application/octet-stream";
    const start = await uploadJsonRequest("/api/provider/object/upload/start", {
      uri,
      mime: contentType,
      size_bytes: file.size,
      transport: CHUNKED_UPLOAD_TRANSPORT,
    });
    const uploadId = start.upload_id;
    let offset = 0;
    return sendTheRest().catch(failed);

    async function sendTheRest() {
      while (offset < file.size) {
        const end = Math.min(offset + CHUNKED_UPLOAD_BYTES, file.size);
        const chunk = file.slice(offset, end, contentType);
        await uploadChunkRequest({
          uploadId,
          offset,
          chunk,
          mime: contentType,
          onProgress: (loaded) => {
            if (typeof onProgress === "function") {
              onProgress((offset + loaded) / Math.max(file.size, 1));
            }
          },
        });
        offset = end;
        if (typeof onProgress === "function") {
          onProgress(offset / Math.max(file.size, 1));
        }
      }
      return await uploadJsonRequest(`/api/provider/object/upload/${encodeURIComponent(uploadId)}/finish`, null);
    }

    // Home keeps what has arrived when there is no room for the rest of it, or
    // for the whole file. So only that is asked again once there is.
    async function failed(error) {
      if (error?.code === "not_enough_space") {
        error.again = () => sendTheRest().catch(failed);
        error.giveUp = () => cancelUploadSession(uploadId);
      } else {
        await cancelUploadSession(uploadId);
      }
      throw error;
    }
  }

  async function uploadJsonRequest(path, payload) {
    const response = await fetch(path, {
      method: "POST",
      headers: {
        "content-type": "application/json",
        "x-elastos-home-token": getHomeToken(),
      },
      body: payload ? JSON.stringify(payload) : undefined,
    });
    const text = await response.text();
    const envelope = parseEnvelope(text);
    if (!response.ok || envelope.status === "error") {
      throw uploadFailure(responseLike(response, text), envelope);
    }
    return envelope.data || envelope;
  }

  function uploadChunkRequest({ uploadId, offset, chunk, mime, onProgress }) {
    return new Promise((resolve, reject) => {
      const xhr = new XMLHttpRequest();
      xhr.open("PUT", `/api/provider/object/upload/${encodeURIComponent(uploadId)}/chunk`);
      xhr.setRequestHeader("x-elastos-home-token", getHomeToken());
      xhr.setRequestHeader("x-elastos-upload-offset", String(offset));
      xhr.setRequestHeader("content-type", mime || "application/octet-stream");
      xhr.upload.onprogress = (event) => {
        if (event.lengthComputable && typeof onProgress === "function") {
          onProgress(event.loaded);
        }
      };
      xhr.onerror = () => reject(new Error(say.english("library.library_chunk_upload_failed_before_runtime")));
      xhr.onload = () => {
        const envelope = parseEnvelope(xhr.responseText || "");
        if (xhr.status < 200 || xhr.status >= 300 || envelope.status === "error") {
          reject(uploadFailure(xhr, envelope));
          return;
        }
        resolve(envelope.data || envelope);
      };
      xhr.send(chunk);
    });
  }

  async function cancelUploadSession(uploadId) {
    if (!uploadId) return;
    try {
      await fetch(`/api/provider/object/upload/${encodeURIComponent(uploadId)}`, {
        method: "DELETE",
        headers: {
          "x-elastos-home-token": getHomeToken(),
        },
      });
    } catch {
      // Best-effort cleanup; Runtime also expires stale provider-private sessions on new upload starts.
    }
  }

  function parseEnvelope(text) {
    try {
      const answer = JSON.parse(text);
      if (isAnswer(answer)) return answer;
    } catch {}
    return { status: "error", unread: true, message: text || "" };
  }

  function responseLike(response, text) {
    return {
      status: response.status,
      responseText: text,
    };
  }

  // `refused`: Home answered about this one file, so the next one can go. Without
  // an answer, or when Home takes nothing from this window, it is not set.
  function refusedBy(status) {
    return status < 500 && ![0, 401, 403, 408, 429].includes(status);
  }

  function uploadFailure(xhr, envelope) {
    const unread = envelope.unread && xhr.status < 300;
    const error = new Error(unread ? UNREAD : uploadFailureMessage(xhr, envelope));
    // A full disk is not about this one file: the next one meets it too.
    const full = envelope.code === "not_enough_space";
    error.refused = !full && !unread && refusedBy(xhr.status);
    if (full) error.code = envelope.code;
    return error;
  }

  function uploadFailureMessage(xhr, envelope) {
    const body = String(envelope.message || envelope.error || xhr.responseText || "");
    if (xhr.status === 413 || /request entity too large|nginx/i.test(body)) {
      return say("library.this_file_is_too_large_for_the_current_upload");
    }
    return body || say("library.library_upload_failed_status", { status: xhr.status });
  }

  async function downloadObjectRaw({ uri, uris, archive }) {
    const url = new URL("/api/provider/object/download/raw", window.location.origin);
    const list = Array.isArray(uris) ? uris : [uri];
    for (const item of list) {
      if (item) url.searchParams.append("uri", item);
    }
    if (archive) {
      url.searchParams.set("archive", archive);
    }
    const response = await fetch(url.pathname + url.search, {
      method: "GET",
      headers: {
        "x-elastos-home-token": getHomeToken(),
      },
    });
    if (!response.ok) {
      throw new Error((await response.text()) || say.english("library.library_download_failed_status", { status: response.status }));
    }
    const blob = await response.blob();
    return {
      blob,
      filename: filenameFromContentDisposition(response.headers.get("content-disposition")),
      requestId: response.headers.get("x-elastos-request-id") || "",
      receipt: transferReceiptFromHeader(response.headers.get("x-elastos-transfer-receipt")),
    };
  }

  function transferReceiptFromHeader(header) {
    try {
      return header ? JSON.parse(header) : null;
    } catch {
      return null;
    }
  }

  function filenameFromContentDisposition(header) {
    const whole = String(header || "").match(/filename\*=UTF-8''([^;\s]+)/i);
    try {
      if (whole) return decodeURIComponent(whole[1]);
    } catch {
      // The plain name below is still there.
    }
    const match = String(header || "").match(/filename="([^"]+)"/);
    return match ? match[1] : "";
  }

  function shellMessage(message) {
    if (homeParentOrigin && window.top && window.top !== window) {
      window.top.postMessage({ ...message, homeToken: getHomeToken() }, homeParentOrigin);
      return true;
    }
    return false;
  }

  function openTarget(target, query) {
    let payloadQuery = query && typeof query === "object" && !Array.isArray(query) ? query : {};
    if (target === "creator") {
      const bounded = creatorHandoffQueryWithinHomeBounds(payloadQuery);
      if (!bounded) {
        return false;
      }
      payloadQuery = bounded;
    }
    if (!homeParentOrigin || !window.top || window.top === window) {
      return false;
    }
    const requestId = crypto.randomUUID();
    const token = getHomeToken();
    return new Promise((resolve) => {
      const finish = (ok) => {
        window.clearTimeout(timer);
        window.removeEventListener("message", receive);
        window.removeEventListener("pagehide", cancel);
        resolve(!!ok);
      };
      const receive = (event) => {
        if (event.source !== window.top || event.origin !== homeParentOrigin) {
          return;
        }
        if (event.data?.type !== "home:open-target-result" || event.data.requestId !== requestId) {
          return;
        }
        finish(getHomeToken() === token && event.data.ok === true);
      };
      const cancel = () => finish(false);
      const timer = window.setTimeout(cancel, 35_000);
      window.addEventListener("message", receive);
      window.addEventListener("pagehide", cancel);
      if (!shellMessage({ type: "home:open-target", target, query: payloadQuery, requestId })) {
        cancel();
      }
    });
  }

  // Home asks in its own page before a copy of the file leaves it.
  function openOutside(name, blob) {
    return shellMessage({ type: "home:open-outside", name, blob });
  }
  // Home shows its own sheet: for one file, or without one the list of them.
  function shareFile(uri) {
    return shellMessage(uri ? { type: "home:share-file", uri } : { type: "home:shared-files" });
  }

  function deliverToTarget(target, payload) {
    if (!pickerId || pickerDelivery) return Promise.resolve(false);
    const requestId = crypto.randomUUID();
    const token = getHomeToken();
    return new Promise((resolve) => {
      const finish = (accepted) => {
        window.clearTimeout(timer);
        window.removeEventListener("message", receive);
        window.removeEventListener("pagehide", cancel);
        pickerDelivery = null;
        resolve(accepted);
      };
      const receive = (event) => {
        if (event.source !== window.top || event.origin !== homeParentOrigin ||
            event.data?.type !== "home:shell-response" || event.data.requestId !== requestId) return;
        finish(getHomeToken() === token && event.data.result?.accepted === true && !event.data.error);
      };
      const cancel = () => finish(false);
      const timer = window.setTimeout(cancel, 35_000);
      pickerDelivery = requestId;
      window.addEventListener("message", receive);
      window.addEventListener("pagehide", cancel);
      if (!shellMessage({ type: "home:deliver-to-target", target, payload: payload || {}, pickerId, requestId })) cancel();
    });
  }

  function closeSelf() {
    return shellMessage({ type: "home:close-self" });
  }

  return {
    documentsApi,
    providerApi,
    uploadObject,
    downloadObjectRaw,
    openTarget,
    openOutside,
    shareFile,
    deliverToTarget,
    closeSelf,
  };
}
