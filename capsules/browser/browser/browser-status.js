import "./words.js";
import { formatBytes } from "./byte-format.js?v=download-progress-20261112";
export const BROWSER_ONE_WINDOW_MESSAGE =
  say("browser.only_one_browser_window_can_be_open_at_a_time");
// What is still being closed stays visible, and does not turn another reason into a fault of Browser.
const stillClosing = () => say("browser.browser_is_still_closing_what_it_had_started");

export function requestedDisplayMode(paramsArg = params, debugMetricsArg = debugMetrics) {
  const value = paramsArg.get("display_mode") || paramsArg.get("display") || "webrtc_remote_display";
  if (["webrtc_remote_display", "native_surface"].includes(value)) {
    return value;
  }
  throw new Error(say.english("browser.unsupported_browser_display_mode"));
}

export function isMissingRuntimePageError(error) {
  const text = String(error?.message || "");
  return error?.status === 404 || /browser page not found|page not found/i.test(text);
}

export function isAuthoritySessionError(error) {
  const text = String(error?.message || "");
  return (
    error?.status === 401 ||
    /auth session not found|auth session is not active|home launch token auth session is not active|home launch token expired/i.test(text)
  );
}

function sanitizedErrorText(error) {
  const text = String(error?.message || say("browser.browser_request_failed"));
  return text
    .replace(/\u001b\[[0-9;?]*[ -/]*[@-~]/g, "")
    .replace(/[\r\n\t]+/g, " ")
    .replace(/\s{2,}/g, " ")
    .trim()
    .slice(0, 420);
}

export function runtimeOpenOutcome(error) {
  const outcome = error?.payload?.outcome;
  const effects = outcome?.effects;
  const indeterminateLaunch =
    outcome?.state === "cleanup_pending" &&
    outcome?.ownership === "launch_reconciliation_pending" &&
    effects?.page_acquired === null &&
    effects?.vm_acquired === null &&
    effects?.stream_acquired === true;
  if (
    outcome?.schema !== "elastos.browser.open-outcome/v1" ||
    ![
      "terminal_pre_effect_failure",
      "terminal_post_effect_cleanup",
      "cleanup_pending",
    ].includes(outcome.state) ||
    !effects ||
    (!indeterminateLaunch &&
      (typeof effects.page_acquired !== "boolean" ||
        typeof effects.vm_acquired !== "boolean" ||
        typeof effects.stream_acquired !== "boolean"))
  ) {
    return null;
  }
  return outcome;
}

/** Whether Browser itself works, and only the website did not open, also because it
 * never answered. For the first website of a window Runtime says so with a code of its own. */
export function websiteDidNotOpen(error) {
  return error?.payload?.code === "website_did_not_open" ||
    /\bnet::ERR_(?!PROXY_CONNECTION|INTERNET_DISCONNECTED|NETWORK_)|timed out waiting for browser CDP response Page\.navigate\b/.test(error?.message || "");
}

export function friendlyOpenError(error) {
  const outcome = runtimeOpenOutcome(error);
  if (websiteDidNotOpen(error) && outcome?.state !== "terminal_pre_effect_failure") {
    return outcome?.state === "cleanup_pending"
      ? `${say("browser.this_website_did_not_open_check_the_address")} ${stillClosing()}`
      : say("browser.this_website_did_not_open_check_the_address_or");
  }
  if (error?.payload?.code === "browser_exit_off") {
    return say("browser.browser_exit_is_off_open_inbox_and_turn_it");
  }
  if (error?.payload?.code === "browser_internet_grant_required") {
    return say("browser.browser_is_not_allowed_to_open_websites_open");
  }
  // Inbox shows a guest no request, so a guest reads whom to ask.
  if (error?.payload?.code === "browser_internet_owner_required") {
    return say("browser.ask_the_owner_of_this_home_to_allow_browser");
  }
  if (error?.payload?.code === "browser_update_finishing") {
    return say("browser.browser_opens_websites_again_when_the_update");
  }
  if (error?.payload?.code === "real_address_unavailable") {
    const why = say("browser.a_vpn_app_on_this_computer_hides_the_real");
    return outcome?.state === "cleanup_pending" ? `${why} ${stillClosing()}` : why;
  }
  const text = sanitizedErrorText(error);
  if (isAuthoritySessionError(error)) {
    return say("browser.browser_session_expired_reopening_from_home");
  }
  const refusal = error?.payload?.refusal;
  if (
    ["terminal_pre_effect_failure", "terminal_post_effect_cleanup"].includes(outcome?.state) &&
    outcome.effects.page_acquired === false && outcome.effects.vm_acquired === false &&
    // The way out for websites is made before the machine. After a cleanup it is closed again.
    (outcome.effects.stream_acquired === false || outcome.state === "terminal_post_effect_cleanup") &&
    refusal && Object.keys(refusal).length === 3 &&
    refusal.code === "insufficient_free_space" &&
    Number.isSafeInteger(refusal.required_bytes) && Number.isSafeInteger(refusal.available_bytes) &&
    refusal.available_bytes >= 0 && refusal.available_bytes < refusal.required_bytes
  ) {
    const required = formatBytes(refusal.required_bytes, Math.ceil);
    const available = formatBytes(refusal.available_bytes, Math.floor);
    return say("browser.browser_needs_required_free_on_the_computer", { required, available });
  }
  if (outcome?.state === "terminal_pre_effect_failure" && error?.payload?.stage === "viewer_compatibility") {
    return error.payload.code === "unsupported_viewer_display_mode"
      ? say("browser.this_browser_view_needs_a_streamed_display")
      : say("browser.this_browser_cannot_show_the_browser_session");
  }
  if (outcome && error?.payload?.stage === "engine_readiness" && error.payload.code === "browser_host_setup_required") {
    const why = sanitizedErrorText({ message: error.payload.message || text });
    if (outcome.state !== "cleanup_pending") return why;
    // This command prepares the Browser of this computer, which is still closing. Waiting comes first.
    if (!/elastos setup --browser/.test(why)) return `${why} ${stillClosing()}`;
  }
  if (outcome?.state === "terminal_pre_effect_failure" && error?.payload?.stage === "engine_readiness") {
    switch (error?.payload?.reason) {
      case "artifact_invalid":
        return say("browser.browser_engine_files_need_repair_prepare_them");
      case "host_unsupported":
        return say("browser.browser_virtualization_is_unavailable_on_the");
      case "readiness_unsupported":
        return say("browser.browser_engine_needs_an_update_to_report");
      case "control_unavailable":
        return say("browser.browser_engine_is_unavailable_restore_its");
      default:
        return say("browser.browser_engine_needs_preparation_part_of_what");
    }
  }
  if (outcome?.state === "terminal_pre_effect_failure" && error?.payload?.stage === "engine_compatibility") {
    switch (error?.payload?.code) {
      case "incompatible_engine_protocol":
        return say("browser.browser_engine_and_runtime_versions_are");
      case "incompatible_engine_capabilities":
        return say("browser.the_selected_browser_engine_does_not_support");
      case "no_compatible_engine":
        return say("browser.an_approved_browser_engine_with_the_required");
      case "engine_not_found":
      case "engine_unavailable":
        return say("browser.browser_engine_is_unavailable_choose_an");
    }
  }
  if (
    error?.payload?.code === "browser_capacity_unavailable" &&
    ["terminal_pre_effect_failure", "terminal_post_effect_cleanup"].includes(outcome?.state) &&
    outcome.effects.page_acquired === false &&
    outcome.effects.vm_acquired === false
  ) {
    return BROWSER_ONE_WINDOW_MESSAGE;
  }
  if (
    error?.payload?.code === "profile_recovery_required" &&
    ["terminal_pre_effect_failure", "terminal_post_effect_cleanup"].includes(outcome?.state) &&
    outcome.effects.page_acquired === false &&
    outcome.effects.vm_acquired === false
  ) {
    return say("browser.browser_profile_setup_was_interrupted_in");
  }
  if (outcome?.state === "terminal_pre_effect_failure") {
    if (error.status === 403) {
      return say("browser.this_page_was_blocked_by_your_connection");
    }
    if (/This Browser profile requires an approved transfer/i.test(text)) {
      return text;
    }
    if (/Runtime viewer ingress capacity unavailable/i.test(text)) {
      return text;
    }
    return say("browser.browser_engine_failed_to_start_cleanly_no");
  }
  if (outcome?.state === "terminal_post_effect_cleanup") {
    return say("browser.browser_could_not_open_the_page_and_closed");
  }
  if (outcome?.state === "cleanup_pending") {
    if (outcome.ownership === "launch_reconciliation_pending") {
      return say("browser.browser_engine_returned_no_safe_launch_result");
    }
    if (
      outcome.effects.page_acquired === true ||
      outcome.effects.vm_acquired === true
    ) {
      return say("browser.browser_engine_failed_to_start_cleanly_2");
    }
    return say("browser.browser_engine_failed_to_start_cleanly_3");
  }
  if (error.status === 403) {
    return say("browser.this_page_was_blocked_by_your_connection");
  }
  if (error.status === 503) {
    return say("browser.browser_is_temporarily_unavailable_refresh");
  }
  if (Number(error?.status) >= 400) {
    return say("browser.browser_could_not_complete_the_request");
  }
  if (/\b(schema|projection|provider|adapter|capability|affordance|runtime-owned|launch token|hostcall|request failed|failed to fetch|unauthorized|forbidden|[45]\d\d)\b|engine_[a-z_]+/i.test(text)) {
    return say("browser.browser_could_not_complete_the_request");
  }
  return text;
}

export async function collectWebrtcStats(peerConnection) {
  if (!peerConnection || typeof peerConnection.getStats !== "function") {
    return null;
  }
  const report = await peerConnection.getStats();
  const reportItems = [...report.values()];
  const reportById = new Map(
    reportItems
      .filter((item) => typeof item?.id === "string")
      .map((item) => [item.id, item]),
  );
  const stats = {};
  for (const item of reportItems) {
    const mediaKind = item.kind || item.mediaType;
    const isInboundVideo =
      item.type === "inbound-rtp" &&
      (mediaKind === "video" || "framesDecoded" in item || "framesPerSecond" in item);
    const isInboundAudio =
      item.type === "inbound-rtp" &&
      !isInboundVideo &&
      (
        mediaKind === "audio" ||
        "audioLevel" in item ||
        "totalAudioEnergy" in item ||
        "bytesReceived" in item
      );
    if (isInboundVideo) {
      stats.video_frames_decoded = Number(item.framesDecoded || 0);
      stats.video_frames_dropped = Number(item.framesDropped || 0);
      stats.video_fps = Number(item.framesPerSecond || 0);
      stats.video_bytes_received = Number(item.bytesReceived || 0);
      stats.video_packets_received = Number(item.packetsReceived || 0);
      stats.video_packets_lost = Number(item.packetsLost || 0);
      stats.video_jitter_ms = Number(item.jitter || 0) * 1000;
    } else if (isInboundAudio) {
      stats.audio_bytes_received = Number(item.bytesReceived || 0);
      stats.audio_packets_received = Number(item.packetsReceived || 0);
      stats.audio_packets_lost = Number(item.packetsLost || 0);
      stats.audio_jitter_ms = Number(item.jitter || 0) * 1000;
    } else if (item.type === "candidate-pair" && item.state === "succeeded" && item.nominated) {
      const localCandidate = reportById.get(item.localCandidateId);
      const remoteCandidate = reportById.get(item.remoteCandidateId);
      stats.rtt_ms = Number(item.currentRoundTripTime || 0) * 1000;
      stats.available_incoming_bitrate = Number(item.availableIncomingBitrate || 0);
      stats.selected_local_candidate_type =
        String(localCandidate?.candidateType || "unknown");
      stats.selected_remote_candidate_type =
        String(remoteCandidate?.candidateType || "unknown");
      stats.selected_protocol = String(
        localCandidate?.protocol || remoteCandidate?.protocol || "unknown",
      );
    }
  }
  return stats;
}

export function browserMetricsText(status, {
  latestWebrtcStats,
  remoteAudioExpected,
  remoteAudioUnlocked,
  remoteVideo,
}) {
  const frameAge =
    Number.isFinite(Number(status.last_frame_age_ms))
      ? `${Math.round(Number(status.last_frame_age_ms))}ms`
      : "n/a";
  const decode =
    Number.isFinite(Number(status.last_frame_decode_ms))
      ? `${Math.round(Number(status.last_frame_decode_ms))}ms`
      : "n/a";
  const size =
    Number(status.last_frame_width) && Number(status.last_frame_height)
      ? `${status.last_frame_width}x${status.last_frame_height}`
      : "n/a";
  const videoFps =
    Number.isFinite(Number(latestWebrtcStats?.video_fps))
      ? `${Math.round(Number(latestWebrtcStats.video_fps))}fps`
      : "n/a";
  const videoBytes =
    Number.isFinite(Number(latestWebrtcStats?.video_bytes_received))
      ? formatBytes(latestWebrtcStats.video_bytes_received)
      : "n/a";
  const audioBytes =
    Number.isFinite(Number(latestWebrtcStats?.audio_bytes_received))
      ? formatBytes(latestWebrtcStats.audio_bytes_received)
      : "n/a";
  const audioState = remoteAudioExpected ? (remoteAudioUnlocked ? "on" : "muted") : "n/a";
  const rtt =
    Number.isFinite(Number(latestWebrtcStats?.rtt_ms))
      ? `${Math.round(Number(latestWebrtcStats.rtt_ms))}ms`
      : "n/a";
  const decodedFrames = Number(remoteVideo.webkitDecodedFrameCount || 0);
  const droppedFrames = Number(remoteVideo.webkitDroppedFrameCount || 0);
  return [
    say("browser.backend_display_backend", { display_backend: status.display_backend || "n/a" }),
    say("browser.frames_frame_count", { frame_count: Number(status.frame_count || 0) }),
    say("browser.drop_dropped_frames", { dropped_frames: Number(status.dropped_frames || 0) }),
    say("browser.age_frame_age", { frameAge }),
    say("browser.decode_decode", { decode }),
    say("browser.size_size", { size }),
    say("browser.ice_ice_connection_state", { ice_connection_state: status.ice_connection_state || "n/a" }),
    say("browser.rtc_webrtc_connection_state", { webrtc_connection_state: status.webrtc_connection_state || "n/a" }),
    say("browser.fps_video_fps", { videoFps }),
    say("browser.rx_video_bytes", { videoBytes }),
    say("browser.audio_audio_state", { audioState }),
    say("browser.arx_audio_bytes", { audioBytes }),
    say("browser.rtt_rtt", { rtt }),
    say("browser.decoded_decoded_frames", { decodedFrames }),
    say("browser.vdrop_dropped_frames", { droppedFrames }),
  ].join(" | ");
}

const CHAIN_NAMES = { "eip155:1": "Ethereum", "eip155:10": "Optimism", "eip155:56": say("browser.bnb_smart_chain"), "eip155:137": "Polygon", "eip155:42161": "Arbitrum", "eip155:43114": "Avalanche" };

/** What Browser says when a site asks Wallet for something that is not there, or
 * "" when there is nothing to say. The site's name is what Chromium recorded. */
export function walletNoticeText(notice) {
  if (notice?.schema !== "elastos.browser.wallet-notice/v1" || typeof notice.site !== "string" || !notice.site) return "";
  if (notice.about === "address") {
    return say("browser.site_asks_for_a_wallet_address_sites_can_use", { site: notice.site });
  }
  if (notice.about !== "chain" || !/^eip155:\d+$/.test(notice.chain)) return "";
  const chain = CHAIN_NAMES[notice.chain] || say("browser.chain_chain", { chain: notice.chain.slice(7) });
  return say("browser.site_wants_to_use_chain_wallet_does_not_have", { site: notice.site, chain });
}

/** Says each notice once. A site that leaves takes its notice along. */
export function createWalletNotice(show) {
  let said = "", text = "";
  return (notice) => {
    const next = walletNoticeText(notice);
    if (next && notice.id !== said) {
      said = notice.id;
      text = next;
      show(text);
    } else if (!next && text) {
      const gone = text;
      text = "";
      show("", gone);
    }
  };
}
