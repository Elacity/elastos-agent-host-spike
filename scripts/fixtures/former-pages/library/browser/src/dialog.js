import "../words.js";
import {
  contentCid,
  escapeHtml,
  outsideNameHtml,
  formatBytes,
  formatTime,
  hasCapability,
  inTrash,
  isBlockedObject,
  isDirectory,
  isLink,
  isProtectedContent,
  isSharingBroken,
  sharedWith,
  isTaken,
  isWebSpaceUri,
  parentUri,
  pathCrumbs,
  protectionLabel,
  PUBLISH_CONFIRM_BODY,
  publishedCid,
  visibilityContract,
  viewerOptions,
} from "./model.js?v=home-sixth-1";

export function custodyDeliveryLabel(observation) {
  if (observation?.acknowledged !== 2 || observation.total !== 3 ||
      observation.observed_at !== "mint" || observation.state !== "reduced") return "";
  const observed = say("library.2_of_3_homes_confirmed_at_mint");
  switch (observation.catch_up) {
    case "delivered": return say("library.observed_the_third_home_confirmed_its_share", { observed });
    case "pending": return say("library.observed_delivery_to_the_third_home_is", { observed });
    case "recovery_reported": return say("library.observed_one_custody_home_reports_an_expired", { observed });
    case "recovery_required": return say("library.observed_contact_the_pool_operator_to_recover", { observed });
    default: return say("library.observed_the_latest_delivery_status_is", { observed });
  }
}

export function createLibraryDialog({
  allVisible,
  copyText,
  dialog,
  hideMenu,
  objectByUri,
  onBeforeClose,
  roots,
}) {
  let pendingDialogResolve = null;
  // Item URIs a decision dialog acts on; it never confirms once any is hidden (#441).
  let decisionTargetUris = [];
  // Where the keyboard was when a question opened.
  let askedFrom = null;
  const propertyCopyResetTimers = new WeakMap();

  // General leaves out a row that has nothing to say.
  function showProperties(object) {
    const link = isLink(object);
    const file = !isDirectory(object) && !link;
    const trashed = inTrash(object);
    const blocked = isBlockedObject(object);
    const generalRows = [[say("library.name"), object.name]];
    if (pathCrumbs(roots(), object.uri).length > 1) {
      generalRows.push([say("library.location"), placePath(parentUri(object.uri))]);
    }
    generalRows.push([say("library.type"), link ? say("library.link") : file ? object.mime || say("library.file") : say("library.folder")]);
    if (file) {
      const viewers = viewerOptions(object).map((viewer) => viewer.label || viewer.id);
      generalRows.push([say("library.opens_with"), viewers.join(", ") || say("library.no_installed_app")]);
      generalRows.push([say("library.size"), formatBytes(object.size)]);
    }
    if (object.modified_at) generalRows.push([say("library.modified"), formatTime(object.modified_at)]);
    if (object.created_at) generalRows.push([say("library.created"), formatTime(object.created_at)]);
    if (file && !trashed && !blocked && !isWebSpaceUri(object.uri)) {
      generalRows.push([say("library.sharing"), sharingValue(object)]);
    }
    if (isWebSpaceUri(object.uri)) {
      generalRows.push([say("library.seen_by"), say("library.everybody_on_this_home_what_is_in_a_space_is")]);
    }
    if (object.metadata?.readonly === true || object.metadata?.access_policy === "read-only") {
      generalRows.push([say("library.access"), badgeValue(say("library.read_only"), "readonly")]);
    }
    const archive = archiveSummary(object);
    if (archive) generalRows.push([say("library.archive"), archive]);
    const originalUri = object.metadata?.trash?.original_uri;
    if (trashed && originalUri) generalRows.push([say("library.original_location"), placePath(parentUri(originalUri))]);
    if (blocked) generalRows.push([say("library.problem"), protectionLabel(object)]);

    const detailRows = [[say("library.object_uri"), copyableValue(object.uri, say("library.object_uri_2"))]];
    const localContentId = contentCid(object);
    if (file && localContentId) {
      detailRows.push([say("library.content_id"), copyableValue(localContentId, say("library.content_id_2"), "resource.identifier")]);
    }
    const source = String(object.metadata?.target_uri || "");
    // A Space's own target is shown only when it is not another localhost://
    // address and not an elastos:// link a recipient cannot open yet.
    if (isWebSpaceUri(object.uri) && source && !source.startsWith("localhost://") && !source.startsWith("elastos://")) {
      detailRows.push([say("library.source"), source]);
    }
    dialog.innerHTML = `
      <div class="dialog-card properties-card window-item-properties">
        <div class="properties-window-title">
          <span>${say("library.name_properties", { name: escapeHtml(object.name || say("library.object")) })}</span>
          <button type="button" aria-label="${say("library.close_properties")}" data-dialog-close>&times;</button>
        </div>
        <div class="item-props-body">
          ${propertiesTable(generalRows.filter(([, value]) => value))}
          <details class="item-props-details">
            <summary>${say("library.details")}</summary>
            ${propertiesTable(detailRows)}
          </details>
        </div>
        <div class="properties-window-actions">
          <button class="btn btn-primary" type="button" data-dialog-close>${say("library.close")}</button>
        </div>
      </div>
    `;
    dialog.classList.remove("hidden");
  }

  // "Documents / Projects", or empty when no place holds it: never a raw URI.
  function placePath(uri) {
    return pathCrumbs(roots(), uri).map((crumb) => crumb.label).join(" / ");
  }

  function sharingValue(object) {
    if (object.published && isProtectedContent(object)) {
      return badgeValue(say("library.published"), "public", hasCapability(object, "unpublish") ? say("library.unpublish_from_the_item_menu") : "");
    }
    if (isSharingBroken(object)) {
      return badgeValue(say("library.not_shared_right_now"), "private");
    }
    if (object.published) {
      return badgeValue(say("library.shared_with_your_contacts"), "public");
    }
    if (object.published_document) {
      return badgeValue(say("library.published"), "public", say("library.unpublish_from_the_item_menu"));
    }

    if (sharedWith(object).length) {
      return badgeValue(say("library.shared_with_shared_with", { sharedWith: sharedWith(object).join(", ") }), "public");
    }
    return badgeValue(
      say("library.private"),
      "private",
      visibilityContract(object).placement === "public_folder" ? say("library.items_here_stay_private") : "",
    );
  }

  function archiveSummary(object) {
    const support = object.metadata?.archive_support;
    if (support?.status === "extractable" && hasCapability(object, "extract_archive")) return say("library.can_be_extracted");
    if (support?.status === "policy_gated_unsupported_archive_family") {
      return say("library.library_cant_extract_family_archives_yet", { family: support.family || "these" });
    }
    return "";
  }

  function propertiesTable(rows) {
    return `
      <table class="item-props-tbl">
        <tbody>
          ${rows.map(([label, value]) => propertiesRow(label, value)).join("")}
        </tbody>
      </table>
    `;
  }

  function propertiesRow(label, value) {
    const rendered = propertiesValue(value);
    return `
      <tr>
        <td class="item-prop-label">${escapeHtml(label)}</td>
        <td class="item-prop-val" title="${escapeHtml(rendered.title)}">${rendered.html}</td>
      </tr>
    `;
  }

  function propertiesValue(value) {
    if (value && typeof value === "object" && value.kind === "copyable") {
      const text = String(value.value);
      return {
        title: text,
        html: `
          <span class="props-copy-value">
            <code class="props-copy-text">${escapeHtml(text)}</code>
            <button class="props-copy-btn el-copy-btn" type="button" data-prop-copy="${escapeHtml(text)}" data-copy-label="${escapeHtml(value.label)}" data-copy-purpose="${escapeHtml(value.purpose)}" title="${say("library.copy_label", { label: escapeHtml(value.label) })}">
              ${copyIconSvg()}
            </button>
          </span>
        `,
      };
    }
    if (value && typeof value === "object" && value.kind === "badge") {
      const text = String(value.value);
      const hint = value.hint ? `<span class="item-prop-hint">${escapeHtml(value.hint)}</span>` : "";
      return {
        title: value.hint ? `${text}. ${value.hint}` : text,
        html: `<span class="item-prop-badge item-prop-badge-${escapeHtml(value.tone)}">${escapeHtml(text)}</span>${hint}`,
      };
    }
    const text = String(value);
    return { title: text, html: escapeHtml(text) };
  }

  function copyableValue(value, label, purpose = "resource.uri") {
    return { kind: "copyable", value, label, purpose };
  }

  function badgeValue(value, tone, hint = "") {
    return { kind: "badge", value, tone, hint };
  }

  function copyIconSvg() {
    return [
      '<svg class="el-copy-icon" aria-hidden="true" width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="9" y="9" width="13" height="13" rx="2" ry="2"></rect><path d="M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1"></path></svg>',
      '<svg class="el-copy-check" aria-hidden="true" width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round" hidden><path d="M3.25 8.25l3 3 6.5-6.5"></path></svg>',
    ].join("");
  }

  function setPropertyCopyFeedback(button, label, copied) {
    const pendingReset = propertyCopyResetTimers.get(button);
    if (pendingReset) {
      clearTimeout(pendingReset);
      propertyCopyResetTimers.delete(button);
    }
    const copyIcon = button.querySelector(".el-copy-icon");
    const checkIcon = button.querySelector(".el-copy-check");
    if (!copied) {
      button.classList.remove("copied");
      delete button.dataset.copied;
      button.removeAttribute("aria-label");
      if (copyIcon) copyIcon.hidden = false;
      if (checkIcon) checkIcon.hidden = true;
      return;
    }
    button.classList.add("copied");
    button.dataset.copied = "true";
    button.setAttribute("aria-label", say("library.copied_label_2", { label }));
    if (copyIcon) copyIcon.hidden = true;
    if (checkIcon) checkIcon.hidden = false;
    const timer = setTimeout(() => {
      propertyCopyResetTimers.delete(button);
      setPropertyCopyFeedback(button, label, false);
    }, 1400);
    propertyCopyResetTimers.set(button, timer);
  }

  function smartWebIdentity(object = {}, record = null) {
    const metadata = object.metadata || {};
    const publicContentId = record?.cid || publishedCid(object);
    const resolver = metadata.resolver || metadata.provider || "";
    const kind = publicContentId
      ? say("library.published_content_object")
      : contentCid(object)
        ? say("library.local_content_object")
      : resolver
        ? say("library.mounted_space_object")
        : say("library.local_library_object");
    return {
      kind,
      contentUri: publicContentId ? `elastos://${publicContentId}` : "-",
      objectId: metadata.object_id || object.uri || "-",
    };
  }

  function safeAvailabilitySummary(availability) {
    if (!availability || typeof availability === "string") {
      const status = availability || "local-only";
      return {
        status,
        replicas: "-",
        liveProof: "no",
        quota: "-",
        repair: status === "repair_needed" ? "needed" : "-",
        storageMarket: "-",
        details: {
          schema: "elastos.library.availability-summary/v1",
          status,
          proof: "not_provided",
        },
      };
    }
    const peerSelection = availability.peer_selection || {};
    const quota = availability.quota || {};
    const repair = availability.repair_worker || {};
    const accounting = availability.accounting || null;
    const abuseControls = availability.abuse_controls || null;
    const storageMarket = availability.storage_market || {};
    const remoteReplicas = Number(peerSelection.remote_replicas ?? countRemotePeerRows(peerSelection));
    const liveProof = peerSelection.live_multi_peer_proof === true;
    const quotaStatus = quota.status || (quota.enforced ? "enforced" : "not_enforced");
    const repairStatus = repair.status || (availability.status === "repair_needed" ? "needed" : "-");
    return {
      status: availability.status || "unknown",
      replicas: Number.isFinite(Number(availability.replicas)) ? String(availability.replicas) : "-",
      liveProof: liveProof ? "yes" : "no",
      quota: quotaStatus || "-",
      repair: repairStatus,
      storageMarket: storageMarket.status || storageMarket.settlement || "-",
      details: {
        schema: "elastos.library.availability-summary/v1",
        status: availability.status || "unknown",
        provider: availability.provider || "-",
        policy: availability.policy || "-",
        replicas: availability.replicas ?? null,
        peer_selection: {
          mode: peerSelection.mode || "-",
          strategy: peerSelection.strategy || "-",
          live_multi_peer_proof: liveProof,
          remote_replicas: remoteReplicas,
          truncated: peerSelection.replicas_truncated ?? peerSelection.recent_remote_replicas_truncated ?? false,
        },
        quota: {
          status: quota.status || null,
          enforced: quota.enforced === true,
          used_replicas: quota.used_replicas ?? null,
          effective_max_replicas: quota.effective_max_replicas ?? null,
        },
        repair_worker: {
          status: repair.status || null,
          scheduled: repair.scheduled === true,
        },
        storage_market: {
          mode: storageMarket.mode || null,
          status: storageMarket.status || null,
          settlement: storageMarket.settlement || null,
          quota_enforced: storageMarket.quota_enforced === true,
        },
        accounting: accounting ? {
          content_bytes: accounting.content_bytes ?? null,
          replica_bytes_estimate: accounting.replica_bytes_estimate ?? null,
          storage_quota_status: accounting.storage_quota?.status || accounting.storage_quota_status || null,
        } : null,
        abuse_controls: abuseControls ? {
          policy: abuseControls.policy || null,
          enforced: abuseControls.enforced === true,
          attempted_operations: abuseControls.attempted_operations ?? null,
          failed_operations: abuseControls.failed_operations ?? null,
          throttled: abuseControls.throttled === true,
        } : null,
      },
    };
  }

  function countRemotePeerRows(peerSelection) {
    const replicas = Array.isArray(peerSelection?.replicas) ? peerSelection.replicas : [];
    return replicas.filter((replica) => replica?.role === "remote").length;
  }

  function safePublishReceiptSummary(receipt) {
    if (!receipt) return { status: "not_available" };
    const payload = receipt.payload || receipt;
    return {
      schema: payload.schema || "elastos.content.availability.receipt/v1",
      status: payload.status || null,
      provider: payload.provider || null,
      policy: payload.policy || null,
      replicas: payload.replicas ?? null,
      checked_at: payload.checked_at ?? null,
      signer_did: receipt.signer_did || payload.signer_did || null,
      verified: receipt.verified === true || payload.verified === true,
    };
  }

  function safeRemoteAccessSummary(payload = {}, object = {}) {
    const metadata = object.metadata || payload.metadata || {};
    const grants = Array.isArray(payload.grants)
      ? payload.grants
      : Array.isArray(payload.share_grants)
        ? payload.share_grants
        : [];
    const firstGrantKeyRelease = grants.find((grant) => grant?.key_release)?.key_release || null;
    const keyRelease = payload.key_release
      || firstGrantKeyRelease
      || metadata.key_release
      || null;
    const remoteEnforcement = payload.remote_enforcement
      || payload.access?.open?.remote_enforcement
      || payload.open?.remote_enforcement
      || metadata.remote_enforcement
      || null;
    const policy = payload.policy
      || payload.share_policy
      || metadata.share_policy
      || (object.shared ? "shared" : "not_shared");
    const keyReleaseRequired = keyRelease?.required === true || remoteEnforcement?.key_release_required === true;
    const recipientProofRequired = remoteEnforcement?.recipient_proof_required === true || policy === "recipient_scoped";
    const keyReleaseStatus = keyRelease?.status
      || remoteEnforcement?.key_release_status
      || (keyReleaseRequired ? "required" : "not_required");
    const openStatus = remoteEnforcement?.status
      || (recipientProofRequired
        ? "recipient_proof_enforced_by_runtime"
        : policy === "public_link"
          ? "public_link_ready"
          : "not_shared");
    const status = policy === "recipient_scoped"
      ? say("library.recipient_scoped")
      : policy === "public_link"
        ? say("library.public_link")
        : object.shared
          ? "shared"
          : say("library.not_shared");
    return {
      status,
      openStatus,
      keyRelease: keyReleaseStatus,
      details: {
        schema: "elastos.library.remote-access-summary/v1",
        policy,
        provider_gate: remoteEnforcement?.provider_gate || "object-provider shared_access",
        recipient_proof_required: recipientProofRequired,
        key_release_required: keyReleaseRequired,
        key_release_status: keyReleaseStatus,
        open_status: openStatus,
        next: remoteEnforcement?.next || keyRelease?.next || null,
      },
    };
  }

  function showObjectStatus(payload) {
    const object = payload?.object || {};
    const record = payload?.published || null;
    const availability = record?.availability || object.availability || "local-only";
    const identity = smartWebIdentity(object, record);
    const availabilitySummary = safeAvailabilitySummary(availability);
    const receipt = record?.receipt || null;
    const shareGrants = Array.isArray(record?.share_grants) ? record.share_grants : [];
    const firstGrantKeyRelease = shareGrants.find((grant) => grant?.key_release)?.key_release || null;
    const contentSecurity = record?.content_security || null;
    const custody = custodyDeliveryLabel(payload?.custody_redundancy || contentSecurity?.custody_redundancy);
    const remoteAccess = safeRemoteAccessSummary({
      policy: record?.share_policy,
      grants: shareGrants,
      key_release: firstGrantKeyRelease,
      remote_enforcement: record?.remote_enforcement,
      content_security: contentSecurity,
    }, object);
    dialog.innerHTML = `
      <div class="dialog-card dialog-card-wide">
        <div>
          <p class="eyebrow">${say("library.availability")}</p>
          <h2>${escapeHtml(object.name || say("library.item_status"))}</h2>
          <p class="subtitle">${say("library.availability_and_sharing")}</p>
        </div>
        <div class="details">
          ${custody ? `<div><strong>${say("library.custody")}</strong><br>${escapeHtml(custody)}</div>` : ""}
          <div><strong>${say("library.stored")}</strong><br>${object.published ? say("library.published") : say("library.on_this_home")}</div>
          <div><strong>${say("library.shared")}</strong><br>${object.shared ? say("library.yes") : say("library.no")}</div>
        </div>
        <details class="details-json">
          <summary>${say("library.technical_details")}</summary>
          <div class="details">
          <div><strong>${say("library.smartweb_object")}</strong><br>${escapeHtml(identity.kind)}</div>
          <div><strong>${say("library.content_uri")}</strong><br>${escapeHtml(identity.contentUri)}</div>
          <div><strong>${say("library.availability")}</strong><br>${escapeHtml(availabilitySummary.status)}</div>
          <div><strong>${say("library.live_proof")}</strong><br>${escapeHtml(availabilitySummary.liveProof)}</div>
          <div><strong>${say("library.replicas")}</strong><br>${escapeHtml(availabilitySummary.replicas)}</div>
          <div><strong>${say("library.quota")}</strong><br>${escapeHtml(availabilitySummary.quota)}</div>
          <div><strong>${say("library.repair")}</strong><br>${escapeHtml(availabilitySummary.repair)}</div>
          <div><strong>${say("library.storage_market")}</strong><br>${escapeHtml(availabilitySummary.storageMarket)}</div>
          <div><strong>${say("library.published")}</strong><br>${object.published ? "yes" : "no"}</div>
          <div><strong>${say("library.shared")}</strong><br>${object.shared ? "yes" : "no"}</div>
          <div><strong>${say("library.object_id")}</strong><br>${escapeHtml(identity.objectId)}</div>
          <div><strong>${say("library.published_at")}</strong><br>${escapeHtml(formatTime(record?.published_at))}</div>
          <div><strong>${say("library.unpublished_at")}</strong><br>${escapeHtml(formatTime(record?.unpublished_at))}</div>
          <div><strong>${say("library.shared_at")}</strong><br>${escapeHtml(formatTime(record?.shared_at))}</div>
          <div><strong>${say("library.share_policy")}</strong><br>${escapeHtml(record?.share_policy || say("library.not_shared"))}</div>
          <div><strong>${say("library.share_grants")}</strong><br>${escapeHtml(String(shareGrants.length))}</div>
          <div><strong>${say("library.remote_open")}</strong><br>${escapeHtml(remoteAccess.openStatus)}</div>
          <div><strong>${say("library.payload")}</strong><br>${escapeHtml(contentSecurity?.published_payload || "-")}</div>
          <div><strong>${say("library.key_release")}</strong><br>${escapeHtml(remoteAccess.keyRelease || contentSecurity?.status || say("library.not_required"))}</div>
          <div><strong>${say("library.revision")}</strong><br>${escapeHtml(object.revision || "-")}</div>
          </div>
          <div class="details-json">
          <strong>${say("library.remote_access_policy")}</strong>
          <pre>${escapeHtml(JSON.stringify(remoteAccess.details, null, 2))}</pre>
          </div>
          <div class="details-json">
          <strong>${say("library.availability_summary")}</strong>
          <pre>${escapeHtml(JSON.stringify(availabilitySummary.details, null, 2))}</pre>
          </div>
          <div class="details-json">
          <strong>${say("library.share_grants_key_release")}</strong>
          <pre>${escapeHtml(JSON.stringify({
            policy: record?.share_policy || null,
            grants: shareGrants,
            content_security: contentSecurity,
          }, null, 2))}</pre>
          </div>
          <div class="details-json">
          <strong>${say("library.publish_receipt_summary")}</strong>
          <pre>${escapeHtml(JSON.stringify(safePublishReceiptSummary(receipt), null, 2))}</pre>
          </div>
        </details>
        <div class="button-row">
          <button class="btn" type="button" data-dialog-action="properties">${say("library.properties")}</button>
          <button class="btn btn-primary" type="button" data-dialog-close>${say("library.close")}</button>
        </div>
      </div>
    `;
    dialog.dataset.previewUri = object.uri || "";
    dialog.classList.remove("hidden");
  }

  function showSharedAccessReceipt(payload) {
    const object = payload?.object || {};
    const access = payload?.access || {};
    const decision = access.decision || {};
    const open = access.open || {};
    const keyRelease = access.key_release || open.key_release || null;
    const remoteAccess = safeRemoteAccessSummary({
      access,
      key_release: keyRelease,
      policy: decision.policy || open.policy,
    }, object);
    dialog.innerHTML = `
      <div class="dialog-card dialog-card-wide">
        <div>
          <p class="eyebrow">${say("library.access_check")}</p>
          <h2>${escapeHtml(object.name || say("library.shared_item"))}</h2>
          <p class="subtitle">${say("library.access_was_checked_for_this_account")}</p>
        </div>
        <div class="details">
          <div><strong>${say("library.decision")}</strong><br>${escapeHtml(decision.allowed === false ? "denied" : "allowed")}</div>
          <div><strong>${say("library.policy")}</strong><br>${escapeHtml(decision.policy || open.policy || "-")}</div>
          <div><strong>${say("library.recipient")}</strong><br>${escapeHtml(decision.recipient || open.recipient || "-")}</div>
          <div><strong>${say("library.reason")}</strong><br>${escapeHtml(decision.reason || "-")}</div>
          <div><strong>${say("library.content_uri")}</strong><br>${escapeHtml(payload?.uri || (payload?.cid ? `elastos://${payload.cid}` : "-"))}</div>
          <div><strong>${say("library.open_status")}</strong><br>${escapeHtml(open.status || remoteAccess.openStatus || "-")}</div>
          <div><strong>${say("library.key_release")}</strong><br>${escapeHtml(remoteAccess.keyRelease || keyRelease?.status || say("library.not_required"))}</div>
          <div><strong>${say("library.payload")}</strong><br>${escapeHtml(open.published_payload || "-")}</div>
        </div>
        <details class="details-json">
          <summary>${say("library.technical_details")}</summary>
          <pre>${escapeHtml(JSON.stringify({
            open,
            remote_access: remoteAccess.details,
            receipt: access,
          }, null, 2))}</pre>
        </details>
        <div class="button-row">
          <button class="btn" type="button" data-dialog-action="properties">${say("library.properties")}</button>
          <button class="btn btn-primary" type="button" data-dialog-close>${say("library.close")}</button>
        </div>
      </div>
    `;
    dialog.dataset.previewUri = object.uri || "";
    dialog.classList.remove("hidden");
  }

  function showProtectAndListDialog(object) {
    hideMenu();
    hideDialog();
    decisionTargetUris = [object.uri];
    return new Promise((resolve) => {
      pendingDialogResolve = resolve;
      dialog.innerHTML = `
        <div class="dialog-card" role="dialog" aria-modal="true" aria-labelledby="protect-and-list-title">
          <form data-protect-and-list-form aria-describedby="protect-and-list-summary protect-and-list-hint">
            <div>
              <p class="eyebrow">${say("library.protect_and_list_2")}</p>
              <h2 id="protect-and-list-title" data-protect-and-list-object>${outsideNameHtml(object.name || say("library.file"))}</h2>
              <p class="subtitle">${say("library.creator_protects_this_file_and_lists_it_for")}</p>
            </div>
            <p class="dialog-hint protect-and-list-summary" id="protect-and-list-summary" data-protect-and-list-summary></p>
            <p class="dialog-hint" id="protect-and-list-hint">${say("library.you_set_the_channel_price_and_copies_in")}</p>
            <div class="button-row">
              <button class="btn" type="button" data-dialog-close>${say("library.cancel")}</button>
              <button class="btn btn-primary" type="submit">${say("library.open_creator")}</button>
            </div>
          </form>
        </div>
      `;
      dialog.classList.remove("hidden");
      const form = dialog.querySelector("[data-protect-and-list-form]");
      updateProtectAndListSummary(form);
      form?.querySelector('button[type="submit"]')?.focus();
    });
  }

  function updateProtectAndListSummary(form) {
    if (!form) return;
    const objectName = form.querySelector("[data-protect-and-list-object]")?.textContent || say("library.this_file");
    const summary = form.querySelector("[data-protect-and-list-summary]");
    if (!summary) return;
    elastosSheet.fill(summary, [`${say("library.open_creator_for")} `, { name: objectName }, ". Save your Recovery Kit to back up your identity, keys, and creator recovery records. Keep copies of your files backed up separately."]);
  }

  const confirmDestructive = (question) =>
    confirmDecision({ eyebrow: say("library.confirm"), confirmClass: "btn-danger", targetUris: [], ...question });

  // `there` are the items whose names new files would take. The answer is
  // "replace", "both" or, for Cancel, "". `checked` becomes false when Library could
  // not learn which of them are shared. Only Replace waits for it.
  async function askSameName(there, checked = true) {
    const names = [...new Set(there.map((object) => object.name))];
    const count = names.length;
    const canGo = there.every((object) => !isDirectory(object) && hasCapability(object, "trash"));
    const words = (known) => {
      // Home keeps a shared file out of Trash until its sharing is stopped.
      const shared = there.some((object) => object.published || object.published_document);
      const other = known && !shared && canGo;
      return { other, messageHtml: [
        other ? say("library.replace_moves_the_old_files_to_trash", { count }) : "",
        shared ? say("library.a_shared_file_cannot_be_replaced_stop_sharing")
          : known ? "" : say("library.library_could_not_check_whether_something"),
        say("library.keep_both_gives_the_new_files_another_name", { count }),
      ].filter(Boolean).join(" ") };
    };
    const { other, messageHtml } = words(true);
    const answer = await confirmDecision({
      eyebrow: say("library.upload"),
      titleHtml: say("library.count_of_these_names_are_already_there", { count, outsideNameHtml: outsideNameHtml(names[0]) }),
      messageHtml,
      look: other && checked !== true && (async () => words(await checked)),
      lines: count !== 1 ? [{ html: compactNames(names.map(outsideNameHtml)), attribute: "data-same-names" }] : [],
      otherLabel: other ? say("library.replace") : "",
      confirmLabel: say("library.keep_both"),
      confirmClass: "btn-primary",
      targetUris: [],
    });
    return answer === "other" ? "replace" : answer ? "both" : "";
  }

  // A file no installed app opens is offered as a download, never as text.
  function offerDownload(object) {
    return confirmDecision({
      eyebrow: say("library.open"),
      title: object.name || say("library.file"),
      titleHtml: outsideNameHtml(object.name || say("library.file")),
      message: say("library.no_app_in_home_opens_this_kind_of_file"),
      confirmLabel: say("library.download"),
      confirmClass: "btn-primary",
      targetUris: [object.uri],
    });
  }

  function confirmPublish({ files, excluded = [] }) {
    const names = files.map((object) => object.name || object.uri);
    const lines = [];
    if (files.length > 1) lines.push({ html: names.map((name) => outsideNameHtml(name)).join(", "), attribute: "data-publish-files" });
    if (excluded.length) {
      lines.push({
        html: say("library.not_included_excluded", { excluded: excluded.map((object) => `${outsideNameHtml(object.name || object.uri)} (${escapeHtml(publishExclusionReason(object))})`).join(", ") }),
        attribute: "data-publish-excluded",
      });
    }
    return confirmDecision({
      title: say("library.share_count_files_with_your_contacts", { count: files.length, names: names[0] }),
      titleHtml: files.length === 1 ? say("library.share_outside_name_html_with_your_contacts", { outsideNameHtml: outsideNameHtml(names[0]) }) : "",
      message: PUBLISH_CONFIRM_BODY,
      lines,
      confirmLabel: say("library.share"),
      confirmClass: "btn-primary",
      targetUris: files.map((object) => object.uri),
    });
  }

  function publishExclusionReason(object) {
    if (isDirectory(object)) return say("library.folder_2");
    if (object.published) return say("library.already_shared");
    return say("library.cant_be_shared");
  }

  function compactNames(names, limit = 5) {
    const shown = names.slice(0, limit).join(", ");
    return names.length > limit ? say("library.shown_and_count_more", { shown, count: names.length - limit }) : shown;
  }

  // Shown when the clipboard refuses a published link: the link stays
  // selectable so it can be copied by hand.
  async function showPublishedLink({ name, link }) {
    while (isTaken(dialog)) await aMoment();
    hideMenu();
    dialog.innerHTML = `
      <div class="dialog-card" data-published-link>
        <div>
          <h2>${escapeHtml(name || say("library.shared_file"))}</h2>
          <p class="subtitle">${say("library.paste_this_in_a_chat_with_a_contact")}</p>
        </div>
        <label class="dialog-field">
          <span>${say("library.link")}</span>
          <input type="text" readonly value="${escapeHtml(link)}" data-published-link-text>
        </label>
        <div class="button-row">
          <button class="btn btn-primary" type="button" data-dialog-close>${say("library.close")}</button>
        </div>
      </div>
    `;
    dialog.classList.remove("hidden");
    const input = dialog.querySelector("[data-published-link-text]");
    input?.focus();
    input?.select();
  }

  // What comes late takes no question, no window and no half typed name away.
  const aMoment = () => new Promise((done) => setTimeout(done, 100));

  // The question stands at once. `look` brings what Home has to say, and the button that
  // needs it waits. Null when there is nothing to ask, or no answer.
  async function confirmDecision({
    eyebrow = "",
    title,
    titleHtml,
    message,
    messageHtml,
    look,
    lines = [],
    otherLabel = "",
    confirmLabel,
    confirmClass,
    targetUris,
  }) {
    while (isTaken(dialog)) await aMoment();
    hideMenu();
    decisionTargetUris = targetUris;
    return new Promise((resolve) => {
      pendingDialogResolve = resolve;
      dialog.innerHTML = `
        <div class="dialog-card" role="dialog" aria-modal="true" aria-labelledby="library-question" aria-describedby="library-question-text">
          <div>
            ${eyebrow ? `<p class="eyebrow">${escapeHtml(eyebrow)}</p>` : ""}
            <h2 id="library-question">${titleHtml || escapeHtml(elastosSheet.clean(title))}</h2>
            <p class="subtitle" id="library-question-text">${messageHtml ?? escapeHtml(elastosSheet.clean(message))}</p>
            ${lines.map(({ text, html, attribute }) => `<p class="subtitle" ${attribute}>${html ?? escapeHtml(elastosSheet.clean(text))}</p>`).join("")}
          </div>
          <div class="button-row">
            <button class="btn" type="button" data-dialog-close>${say("library.cancel")}</button>
            ${otherLabel ? `<button class="btn" type="button" data-dialog-other>${escapeHtml(otherLabel)}</button>` : ""}
            <button class="btn ${confirmClass}" type="button" data-dialog-confirm>${escapeHtml(confirmLabel)}</button>
          </div>
        </div>
      `;
      dialog.classList.remove("hidden");
      // The keyboard starts on Cancel and goes back to the list with the answer.
      askedFrom = dialog.ownerDocument.activeElement;
      dialog.querySelector("[data-dialog-close]").focus();
      if (!look) return;
      const words = dialog.querySelector("#library-question-text");
      const button = dialog.querySelector(otherLabel ? "[data-dialog-other]" : "[data-dialog-confirm]");
      words.ariaLive = "polite";
      button.disabled = true;
      look().catch(() => ({})).then(({ messageHtml, other = true }) => {
        if (!words.isConnected) return;
        if (!messageHtml) {
          resolveDialogDecision(null);
          hideDialog();
          return;
        }
        words.innerHTML = messageHtml;
        if (other) button.disabled = false;
        else button.remove();
      });
    });
  }

  function resolveDialogDecision(value) {
    if (!pendingDialogResolve) return;
    const resolve = pendingDialogResolve;
    const targetsVisible = allVisible(decisionTargetUris);
    pendingDialogResolve = null;
    decisionTargetUris = [];
    resolve(value && !targetsVisible ? false : value);
  }

  function hideDialog() {
    onBeforeClose();
    const back = askedFrom && dialog.contains(dialog.ownerDocument.activeElement) ? askedFrom : null;
    askedFrom = null;
    delete dialog.dataset.previewUri;
    dialog.classList.add("hidden");
    dialog.innerHTML = "";
    if (back?.isConnected) back.focus({ preventScroll: true });
    resolveDialogDecision(false);
  }

  function hideDialogIfTargetsHidden() {
    if (pendingDialogResolve && decisionTargetUris.length && !allVisible(decisionTargetUris)) hideDialog();
  }

  function bindDialogEvents() {
    dialog.addEventListener("input", (event) => {
      const form = event.target.closest("[data-protect-and-list-form]");
      if (form) updateProtectAndListSummary(form);
    });
    dialog.addEventListener("submit", (event) => {
      const protectForm = event.target.closest("[data-protect-and-list-form]");
      if (!protectForm) return;
      event.preventDefault();
      resolveDialogDecision({ confirmed: true });
      hideDialog();
    });

    dialog.addEventListener("click", (event) => {
      const other = event.target.closest("[data-dialog-other]");
      if (other || event.target.closest("[data-dialog-confirm]")) {
        resolveDialogDecision(other ? "other" : true);
        hideDialog();
        return;
      }
      const propertyCopy = event.target.closest("[data-prop-copy]");
      if (propertyCopy) {
        const value = propertyCopy.getAttribute("data-prop-copy") || "";
        const label = propertyCopy.getAttribute("data-copy-label") || "value";
        const purpose =
          propertyCopy.getAttribute("data-copy-purpose") || "resource.uri";
        if (value && copyText) {
          copyText(value, label, purpose)
            .then(() => {
              setPropertyCopyFeedback(propertyCopy, label, true);
            })
            .catch(() => {
              setPropertyCopyFeedback(propertyCopy, label, false);
            });
        }
        return;
      }
      if (event.target.closest('[data-dialog-action="properties"]')) {
        const object = objectByUri(dialog.dataset.previewUri);
        if (object) showProperties(object);
        return;
      }
      if (event.target === dialog || event.target.closest("[data-dialog-close]")) {
        hideDialog();
      }
    });
  }

  return {
    askSameName,
    bindDialogEvents,
    confirmDestructive,
    confirmPublish,
    hideDialog,
    hideDialogIfTargetsHidden,
    offerDownload,
    showProtectAndListDialog,
    showObjectStatus,
    showProperties,
    showPublishedLink,
    showSharedAccessReceipt,
  };
}
