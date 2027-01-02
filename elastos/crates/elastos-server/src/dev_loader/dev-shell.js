import "./words.js";
import { startHomeFrame } from "/loader/home-frame.js";

const banner = document.getElementById("dev-verification");
const root = document.getElementById("dev-frame-root");

// With a session, only an answer of that same session counts. Another preview
// may have started at this address, also between two requests.
async function readJson(path, signal, session) {
  const response = await fetch(path, { signal, cache: "no-store" });
  if (!response.ok) throw response;
  if (session && response.headers.get("x-elastos-dev-token") !== session) throw { status: 403 };
  try {
    return await response.json();
  } catch (error) {
    throw Object.assign(error, { status: response.status || 200 });
  }
}

async function start() {
  const meta = await readJson("/api/dev/meta", AbortSignal.timeout(3000));
  if (meta.loader_verified !== true || meta.loader_sha256 !== banner.dataset.sha256) {
    banner.textContent = say("cli.loader_verification_failed_restart_the");
    return;
  }
  const { app_name, bundle_cid, signer_did, capsule_id, csrf_token } = meta;
  if (![app_name, bundle_cid, signer_did, capsule_id, csrf_token].every(
    value => typeof value === "string" && value.length > 0,
  )) {
    banner.textContent = say("cli.the_preview_session_is_incomplete_restart_the");
    return;
  }
  document.title = say("cli.app_name_preview", { app_name });
  const verified = [
    say("cli.app_name_a_preview_on_this_computer_only", { app_name }),
    say("cli.loader_verified"),
    say("cli.bundle_bundle_cid", { bundle_cid }),
    say("cli.signer_signer_did_4", { signer_did }),
    say("cli.sha_256_loader_sha256", { loader_sha256: meta.loader_sha256 }),
  ].join("\n");
  banner.textContent = verified;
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
  startHomeFrame(root, signal => readJson("/api/dev/frame", signal, csrf_token), 2000, {
    onAvailability(available, error) {
      const message = available ? verified : error?.status
        ? say("cli.could_not_read_the_preview_session_reload")
        : say("cli.preview_stopped") + "\n" + say("cli.restart_preview_in_the_app_folder");
      if (banner.textContent !== message) banner.textContent = message;
    },
    press: body => post("press", body),
    submit: body => sendInput("submit", body),
    change: body => sendInput("change", body),
  });
}

start().catch(() => {
  banner.textContent = say("cli.could_not_read_the_preview_session_reload");
});
