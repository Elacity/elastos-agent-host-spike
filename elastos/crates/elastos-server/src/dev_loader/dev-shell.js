import { startHomeFrame } from "/loader/home-frame.js";

const banner = document.getElementById("dev-verification");
const root = document.getElementById("dev-frame-root");

async function readJson(path, signal) {
  const response = await fetch(path, { signal, cache: "no-store" });
  if (!response.ok) throw response;
  return response.json();
}

async function start() {
  const meta = await readJson("/api/dev/meta", AbortSignal.timeout(3000));
  if (meta.loader_verified !== true || meta.loader_sha256 !== banner.dataset.sha256) {
    banner.textContent = "Loader verification failed. Restart the preview.";
    return;
  }
  const { app_name, bundle_cid, signer_did, capsule_id, csrf_token } = meta;
  if (![app_name, bundle_cid, signer_did, capsule_id, csrf_token].every(
    value => typeof value === "string" && value.length > 0,
  )) {
    banner.textContent = "The preview session is incomplete. Restart the preview.";
    return;
  }
  document.title = app_name + " (preview)";
  banner.textContent = [
    app_name + ", a preview on this computer only",
    "Loader verified",
    "Bundle " + bundle_cid,
    "Signer " + signer_did,
    "SHA-256 " + meta.loader_sha256,
  ].join("\n");
  root.dataset.app = capsule_id;

  const post = (kind, body) => fetch("/api/dev/frame/" + kind, {
    method: "POST",
    headers: { "content-type": "application/json", "x-elastos-dev-token": csrf_token },
    body: JSON.stringify(body),
    signal: AbortSignal.timeout(3000),
  });
  // Press reads the response itself. Other controls keep their draft or
  // restore their value when the callback rejects.
  const sendInput = async (kind, body) => {
    const response = await post(kind, body);
    if (!response.ok) throw response;
  };
  startHomeFrame(root, signal => readJson("/api/dev/frame", signal), 2000, {
    press: body => post("press", body),
    submit: body => sendInput("submit", body),
    change: body => sendInput("change", body),
  });
}

start().catch(() => {
  banner.textContent = "Could not read the preview session. Reload this page.";
});
