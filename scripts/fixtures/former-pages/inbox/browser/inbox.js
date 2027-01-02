    const WALLET_REQUEST_UNAVAILABLE = say("inbox.this_request_is_unavailable_go_back_to_the");
    const INBOX_SAFETY_REFRESH_MS = 5 * 60 * 1000;
    // As long as Home's link question waits before it takes a press.
    const MOVED_CARD_WAIT_MS = 500;
    // After this Home may be asked again to note what was read.
    const READ_WAIT_MS = 20_000;
    const launchParams = new URLSearchParams(window.location.search);
    const homeParentOrigin = launchParams.get("home_origin") || "";
    const requestedNotificationId = launchParams.get("notification_id") || "";
    const presentation = ["rail", "question"].includes(launchParams.get("presentation"))
      ? launchParams.get("presentation") : "window";
    document.documentElement.dataset.inboxPresentation = presentation;
    // `question`: this page shows one request and nothing else. Home places it
    // where the request belongs, over the app or as a notice. The answer is
    // given here, so neither the desktop nor the app can give it.
    const asked = {
      kind: launchParams.get("question") || "",
      id: requestedNotificationId.trim(),
      site: siteName(launchParams.get("site")),
      drawn: "",
    };
    if (presentation === "question") document.documentElement.dataset.inboxQuestion = asked.kind;

    const state = {
      homeToken: new URLSearchParams(window.location.hash.replace(/^#/, "")).get("home_token") || "",
      entries: [],
      refreshInFlight: null,
      // Why Home refused, by the request it belongs to. It stays with its card.
      refusals: new Map(),
      filter: "all",
      requestedSelectionId: requestedNotificationId.trim(),
      selectedId: requestedNotificationId.trim(),
      walletconnectInternet: null,
      walletSession: false,
      readGeneration: 0,
      onScreen: true,
      walletAcknowledgement: null,
      focusWalletAcknowledgement: false,
      walletDecisions: new Set(),
      markingRead: new Set(),
    };

    const elements = {
      lockedShell: document.getElementById("locked-shell"),
      inboxShell: document.getElementById("inbox-shell"),
      statusText: document.getElementById("status-text"),
      pendingCount: document.getElementById("pending-count"),
      reviewCount: document.getElementById("review-count"),
      refresh: document.getElementById("refresh"),
      entryRows: document.getElementById("entry-rows"),
      entryDetail: document.getElementById("entry-detail"),
      entrySplit: document.getElementById("entry-split"),
      question: document.getElementById("question"),
      emptyState: document.getElementById("empty-state"),
      emptyTitle: document.getElementById("empty-title"),
      listTitle: document.getElementById("list-title"),
      filterButtons: [...document.querySelectorAll(".summary-card[data-filter]")],
    };

    configureInboxWindowSelection();
    announceHomeChrome();
    renewWithHome().catch((error) => console.warn("Home cannot renew Inbox's access", error));

    // Home renews this window's access before it ends. A question in another
    // window is asked anew instead.
    async function renewWithHome() {
      if (!state.homeToken || presentation === "question") return;
      const { createHomeNavigationClient } = await homeNavigationClient();
      createHomeNavigationClient({ homeToken: state.homeToken, homeOrigin: homeParentOrigin,
        target: "inbox", enabled: false, onHomeToken(token) { state.homeToken = token; } });
    }

    // A browser can keep a failed look at a module, so each next one has an address
    // of its own. While the window is open, the next look is a minute away at most.
    async function homeNavigationClient() {
      // This script is no module and comes from another origin than its own
      // page, so the browser takes a whole address only.
      const client = new URL("/apps/home/home-navigation-client.js", window.location.href);
      for (let tries = 0; ; tries += 1) {
        try { return await import(`${client}${tries ? `?try=${tries}` : ""}`); }
        catch (error) {
          console.warn("Home cannot renew this window's access yet", error);
          await new Promise((again) => setTimeout(again, Math.min(1000 * 2 ** tries, 60_000)));
        }
      }
    }

    function configureInboxWindowSelection() {
      if (presentation !== "window" || !state.homeToken || window.parent === window.top) return;
      const documentNonce = window.crypto.randomUUID();
      let active = true;
      let busy = false;
      let lastSequence = 0;
      window.addEventListener("pagehide", () => {
        active = false;
        window.parent.postMessage({ type: "home:app-unloading", homeToken: state.homeToken, documentNonce }, "*");
      }, { once: true });
      window.addEventListener("message", async (event) => {
        const data = event.data;
        const homeToken = state.homeToken;
        if (!active || event.source !== window.parent || event.origin !== "null"
          || !data || data.homeToken !== homeToken
          || typeof data.requestId !== "string" || !/^[a-zA-Z0-9-]{1,64}$/.test(data.requestId)) return;
        if (data.type === "elastos.inbox.window-ready.request/v1"
          && hasExactKeys(data, ["type", "homeToken", "requestId"])) {
          window.parent.postMessage({ type: "elastos.inbox.window-ready.result/v1",
            homeToken, documentNonce, requestId: data.requestId }, "*");
          return;
        }
        if (data.type !== "elastos:inbox-chrome-command" || data.cmd !== "select-notification"
          || !hasExactKeys(data, ["type", "cmd", "homeToken", "requestId", "documentNonce", "sequence", "expiresAt", "query"])
          || data.documentNonce !== documentNonce || !Number.isSafeInteger(data.sequence)
          || data.sequence <= lastSequence || !Number.isSafeInteger(data.expiresAt)
          || data.expiresAt <= Date.now() || data.expiresAt > Date.now() + 15000) return;
        lastSequence = data.sequence;
        const current = () => active && homeToken === state.homeToken && Date.now() < data.expiresAt;
        let ok = false;
        let failureCopy = say("inbox.finish_the_current_review_then_open_this");
        if (!busy && !elements.refresh.disabled && data.query && typeof data.query === "object"
          && !Array.isArray(data.query) && hasExactKeys(data.query, ["notification_id"])
          && typeof data.query.notification_id === "string" && /^[a-zA-Z0-9:._-]{1,256}$/.test(data.query.notification_id)) {
          busy = true;
          try {
            const payload = await api("/api/apps/inbox/summary");
            if (current() && !elements.refresh.disabled) {
              state.requestedSelectionId = data.query.notification_id;
              state.entries = inboxEntries(payload);
              state.walletSession = payload.wallet_session === true;
              state.selectedId = "";
              setFilter("all");
              ok = true;
            }
          } catch (_error) {
            failureCopy = say("inbox.could_not_open_this_request_refresh_inbox_and");
          } finally { busy = false; }
        }
        if (current() && !ok) setStatus(failureCopy);
        if (active) window.parent.postMessage({ type: "elastos.inbox.window.result/v1",
          homeToken, documentNonce, requestId: data.requestId, ok }, "*");
      });
      window.parent.postMessage({ type: "home:app-ready", homeToken: state.homeToken, documentNonce }, "*");
    }

    function showLocked() {
      elements.lockedShell.classList.remove("hidden");
      elements.inboxShell.classList.add("hidden");
    }

    function showInbox() {
      elements.lockedShell.classList.add("hidden");
      elements.inboxShell.classList.toggle("hidden", presentation === "question");
      // Cards with buttons are no list to choose from.
      if (presentation === "rail") elements.entryRows.setAttribute("role", "region");
    }

    function setStatus(text) {
      const message = String(text || "").trim();
      elements.statusText.textContent = message
        ? say.again(publicInboxText(message, say("inbox.inbox_action_could_not_be_completed")))
        : "";
    }

    function publicInboxText(value, fallback) {
      const text = String(value || "").trim();
      const installErrors = {
        "provider install store is full": say("inbox.this_home_has_reached_its_install_approval"),
        "provider install request is not pending": say("inbox.this_question_is_over"),
      };
      if (Object.hasOwn(installErrors, text)) return installErrors[text];
      // The publisher's own reason can contain any word. Show it as written.
      if (text.startsWith("Nothing ran.") || text.startsWith("Revoked by publisher: ")) {
        return text;
      }
      if (!text || /\b(runtime mirror|projection|schema|derived facts?|capsules?|providers?|capabilit(?:y|ies)|affordances?|authority boundary|provider boundary|gate preview|runtime-owned|launch token|hostcall|request failed|failed to fetch|unauthorized|forbidden|[45]\d\d)\b|engine_[a-z_]+/i.test(text)) {
        return fallback;
      }
      return text;
    }

    function isInstallOrUpdate(entry) {
      return entry.kind === "provider_install_request" || entry.kind === "app_update_request";
    }

    // Home's own words come after the name, so the last match ends the name.
    // A name that holds the same words must not end it early.
    function inboxOutsideName(entry) {
      if (isCustodyRequest(entry)) {
        return custodyStepUpRequest(entry)?.owner_name || "";
      }
      if (entry && entry.kind === "contact_request") {
        const title = String(entry.title || "");
        const cut = title.lastIndexOf(" wants to add you");
        if (cut > 0) {
          return title.slice(0, cut);
        }
      }
      if (entry && entry.kind === "provider_install_request") {
        const title = String(entry.title || "");
        if (title.startsWith("Install ")) {
          return title.slice(8);
        }
        if (title.startsWith("Update ")) {
          return title.slice(7);
        }
      }
      if (entry && entry.kind === "app_update_request") {
        const title = String(entry.title || "");
        const cut = title.lastIndexOf(" to ");
        if (title.startsWith("Update ") && cut > 7) {
          return title.slice(7, cut);
        }
      }
      if (entry && entry.kind === "app_update_available") {
        // The version stands between the name and Home's words, and has no space.
        const title = String(entry.title || "");
        const cut = title.lastIndexOf(" ", title.lastIndexOf(" is available") - 1);
        if (cut > 0) {
          return title.slice(0, cut);
        }
      }
      if (entry && entry.kind === "room_access_request") {
        const title = String(entry.title || "");
        const cut = title.lastIndexOf(" wants to join Chat");
        if (cut > 0) {
          return title.slice(0, cut);
        }
      }
      if (entry && (entry.kind === "service_access_request" || entry.kind === "service_access_grant")) {
        const title = String(entry.title || "");
        const requestCut = title.lastIndexOf(" requests your ");
        if (requestCut > 0) {
          return title.slice(0, requestCut);
        }
        const grantCut = title.lastIndexOf(" may use your ");
        if (grantCut > 0) {
          return title.slice(0, grantCut);
        }
      }
      if (entry && entry.kind === "wallet_approval_request") {
        const body = String(entry.body || "");
        const cut = body.lastIndexOf(" requests wallet approval");
        if (cut > 0) {
          return body.slice(0, cut);
        }
      }
      if (entry && entry.kind === "capability_request") {
        const body = String(entry.body || "");
        for (const marker of [" asks to ", " wants to ", " requests "]) {
          const cut = body.lastIndexOf(marker);
          if (cut > 0) {
            return body.slice(0, cut);
          }
        }
      }
      if (entry && entry.kind === "hosted_route_decision") {
        const title = String(entry.title || "");
        const suffix = " access request";
        if (title.endsWith(suffix) && title.length > suffix.length) {
          return title.slice(0, title.length - suffix.length);
        }
      }
      return "";
    }

    // Home's own words at the end of a card about an app's right (YES_LASTS).
    const YES_LASTS = ` ${say("inbox.this_lasts_until_you_take_it_back_in_system")}`;
    // Home's own words when the app had this right before (TAKEN_BACK).
    const TAKEN_BACK = ` ${say("inbox.this_right_was_taken_back_so_the_app_cannot")}`;

    // Home's own question about the files of version 2.0.2 (old_app_files.rs and YOURS).
    const OLD_FILES = ` ${say("inbox.asks_to_read_the_files_that_an_app")}`;

    function inboxOutsidePlaces(entry) {
      if (!entry || entry.kind !== "capability_request") {
        return [];
      }
      const text = String(entry.body || "");
      if (text.endsWith(OLD_FILES)) {
        return [];
      }
      const asks = text.endsWith(YES_LASTS) ? text.slice(0, -YES_LASTS.length) : text;
      const body = asks.endsWith(TAKEN_BACK) ? asks.slice(0, -TAKEN_BACK.length) : asks;
      // Home's words for an action (action_word in capability_summary.rs).
      const asked = / asks to (?:read|write|delete|message|run|administer|buy through|use(?: \([^)]*\))?) (.+)\.$/.exec(body);
      if (asked && asked[1]) {
        return [asked[1]];
      }
      const access = / requests \S+ access to (.+)\.$/.exec(body);
      if (access && access[1]) {
        return [access[1]];
      }
      return [];
    }

    function inboxOutsideNames(entry) {
      const names = [];
      const primary = inboxOutsideName(entry);
      if (primary) {
        names.push(primary);
      }
      for (const place of inboxOutsidePlaces(entry)) {
        if (place && !names.includes(place)) {
          names.push(place);
        }
      }
      return names;
    }

    function showOutsideText(node, text, name) {
      const names = (Array.isArray(name) ? name : [name]).filter(Boolean);
      const parts = [];
      let cursor = 0;
      if (names.length) {
        const marks = [];
        for (const item of names) {
          let from = 0;
          while (from < text.length) {
            const index = text.indexOf(item, from);
            if (index < 0) {
              break;
            }
            marks.push([index, index + item.length, item]);
            from = index + item.length;
          }
        }
        marks.sort((left, right) => left[0] - right[0] || right[1] - left[1]);
        for (const [start, stop, item] of marks) {
          if (start < cursor) continue;
          parts.push(text.slice(cursor, start), { name: item });
          cursor = stop;
        }
      }
      if (parts.length) elastosSheet.fill(node, [...parts, text.slice(cursor)]);
      else node.textContent = elastosSheet.clean(text);
    }

    function showOutsideTitle(node, entry, fallback) {
      showOutsideText(node, inboxEntryText(entry, "title", fallback), inboxOutsideNames(entry));
    }

    function inboxEntryText(entry, field, fallback) {
      if (isCustodyRequest(entry)) {
        const request = custodyStepUpRequest(entry);
        if (!request) return field === "title" ? say("inbox.custody_request") : fallback;
        if (field === "title") {
          return entry.kind === "custody_node_approving" || entry.kind === "custody_node_resumable"
            ? say("inbox.finish_approving_owner_name_s_custody_request", { owner_name: request.owner_name })
            : entry.kind === "custody_node_incomplete"
            ? say("inbox.approving_owner_name_s_custody_request_could", { owner_name: request.owner_name })
            : entry.kind === "custody_node_taken"
            ? say("inbox.owner_name_s_custody_request_can_no_longer_be", { owner_name: request.owner_name })
            : say("inbox.owner_name_asks_this_home_to_hold_custody", { owner_name: request.owner_name });
        }
        return say("inbox.term_days_days_run_by_run_by_in_location", { term_days: request.term_days, run_by: request.run_by, location: request.location });
      }
      const text = String(entry[field] || "").trim();
      if (entry.kind === "browser_internet_decision" && field === "body") {
        const date = new Date(entry.created_at * 1000).toLocaleString(elastosWords.locale(), {dateStyle: "medium", timeStyle: "short"});
        return say("inbox.text_on_date", { text: text.replace(/\.$/, ""), date });
      }
      // Names, versions and requested permissions can include technical words or
      // numbers like 404. Keep the original wording and render it as text.
      const namedRequest = isInstallOrUpdate(entry) || entry.kind === "contact_request"
        || entry.kind === "app_update_available" || entry.kind === "home_update_available"
        || entry.kind === "room_access_request"
        || entry.kind === "wallet_approval_request"
        || entry.kind === "service_access_request"
        || entry.kind === "service_access_grant"
        || entry.kind === "hosted_route_decision"
        || entry.kind === "carrier_www_refusal"
        || entry.kind === "web_access_notice"
        || entry.kind === "hosted_route_history"
        || entry.kind === "agent_plan"
        || entry.kind === "capability_request";
      return namedRequest ? text || fallback : publicInboxText(text, fallback);
    }

    function notifyHome() {
      if (homeParentOrigin && window.top && window.top !== window) {
        window.top.postMessage({
          type: "home:refresh-summary",
          homeToken: state.homeToken,
        }, homeParentOrigin);
      }
    }

    function notifyRailChrome() {
      if (presentation !== "rail" || window.parent === window) {
        return;
      }
      const unreadPending = state.entries.filter((entry) => entry && (!entry.read || entry.kind === "hosted_route_decision")).length;
      window.parent.postMessage({
        type: "inbox:pending-count",
        count: unreadPending,
      }, "*");
    }

    function runtimeEventIsRelevant(event) {
      const kind = String(event && event.kind || "");
      const scope = String(event && event.scope || "");
      return scope === "inbox" || scope === "wallet" || kind.startsWith("inbox.") || kind.startsWith("wallet.");
    }

    function onRuntimeEvents(event) {
      if (event.origin !== homeParentOrigin || event.source !== window.top) {
        return;
      }
      const message = event.data || {};
      if (message.type !== "elastos:runtime-events" || !Array.isArray(message.events)) {
        return;
      }
      if (message.events.some(runtimeEventIsRelevant)) {
        // A look that is under way may have been answered before this change.
        const earlier = state.refreshInFlight;
        (earlier ? earlier.catch(() => {}).then(requestInboxRefresh) : requestInboxRefresh()).catch(() => {});
      }
    }

    function announceHomeChrome() {
      if (!state.homeToken || !homeParentOrigin || window.top === window) {
        return;
      }
      window.top.postMessage({
        type: "home:app-ready",
        homeToken: state.homeToken,
      }, homeParentOrigin);
      window.top.postMessage({
        type: "home:menu-manifest",
        homeToken: state.homeToken,
        menus: [
          {
            title: say("inbox.file"),
            items: [
              { label: say("inbox.refresh"), cmd: "refresh" },
              { label: say("inbox.close_window"), cmd: "__close-window" },
            ],
          },
          {
            title: say("inbox.view"),
            items: [
              { label: say("inbox.all"), cmd: "filter-all" },
              { label: say("inbox.needs_review"), cmd: "filter-review" },
            ],
          },
        ],
      }, homeParentOrigin);
    }

    function isTrustedHomeParentEvent(event) {
      return event.origin === "null" && event.source === window.parent;
    }

    function handleMenuCommand(cmd) {
      switch (cmd) {
        case "refresh":
          triggerRefresh().catch(() => {});
          return;
        case "filter-all":
          setFilter("all");
          return;
        case "filter-review":
          setFilter("review");
          return;
        default:
      }
    }

    window.addEventListener("message", (event) => {
      if (!isTrustedHomeParentEvent(event)) {
        return;
      }
      const message = event.data || {};
      if (message.type === "elastos:inbox-chrome-command" && message.cmd === "refresh") {
        triggerRefresh().catch(() => {});
        return;
      }
      if (presentation === "question" && message.type === "elastos:inbox-question") {
        // Home gave this page the keyboard, or the person typed another address.
        if (message.focus === true) document.getElementById("question-title")?.focus();
        if (typeof message.site === "string" && siteName(message.site) !== asked.site) {
          asked.site = siteName(message.site);
          renderInbox();
        }
        return;
      }
      if (message.type === "elastos:menu-command" && typeof message.cmd === "string") {
        handleMenuCommand(message.cmd);
      }
      if (message.type === "elastos:shell-layout") {
        // Home says when this page is on the screen and when it is closed. What
        // came while it was on the screen is marked already.
        const visible = message.layout?.visible !== false;
        if (visible !== state.onScreen) {
          state.onScreen = visible;
          markVisibleRead();
        }
      }
    });

    async function api(path, options) {
      const request = Object.assign({ method: "GET" }, options || {});
      request.headers = Object.assign({}, request.headers || {}, {
        "x-elastos-home-token": state.homeToken,
      });
      if (request.body && !request.headers["content-type"]) {
        request.headers["content-type"] = "application/json";
      }
      const response = await fetch(path, request);
      if (!response.ok) {
        const text = await response.text();
        let conflict = false;
        try {
          const body = JSON.parse(text);
          conflict = response.status === 409 && body.schema === "elastos.home.wallet-connector.effect.error/v1"
            && body.code === "conflict" && Object.keys(body).length === 2;
        } catch (_) {}
        if (conflict) {
          const error = new Error(say.english("inbox.refresh_inbox_and_review_the_current_request"));
          error.status = 409;
          try { await loadInbox(); } catch (_) {}
          throw error;
        }
        const { code, detail } = refusal(text);
        const error = new Error(code
          ? refusalText(code, detail)
          : publicInboxText(text, say("inbox.inbox_could_not_complete_the_request")));
        error.status = response.status;
        error.code = code;
        throw error;
      }
      return response.json();
    }

    // A custody refusal answers {code, detail}; Inbox shows its own words for
    // the code and never the Runtime's detail, which may only pick the words.
    function refusal(text) {
      try {
        const body = JSON.parse(text);
        if (body && typeof body === "object" && typeof body.code === "string"
          && /^[a-z_]{1,32}$/.test(body.code)) {
          return { code: body.code, detail: typeof body.detail === "string" ? body.detail : "" };
        }
      } catch (_error) {
      }
      return { code: "", detail: "" };
    }

    function refusalText(code, detail) {
      switch (code) {
        case "changed":
          return say("inbox.this_request_changed_after_it_was_shown");
        case "expired":
          return say("inbox.this_question_is_over_its_owner_can_send_it");
        case "not_pending":
          return detail === "approving"
            ? say("inbox.this_request_is_being_approved_finish")
            : say("inbox.this_question_is_over");
        case "messages_not_enabled":
          return say("inbox.enable_custody_messages_in_custody_before");
        case "not_contact":
          return say("inbox.this_owner_is_no_longer_one_of_your_contacts");
        case "unknown_request":
          return say("inbox.this_question_is_over");
        case "already_serving":
          return say("inbox.this_home_already_serves_another_owner");
        case "not_offering":
          return say("inbox.this_home_is_not_offering_custody_turn_on");
        case "not_admin":
          return say("inbox.only_this_homes_admin_can_decide_custody");
        case "too_many_requests":
          return say("inbox.too_many_custody_requests_are_waiting_decide");
        case "provision_failed":
          return detail === "custody_state_incomplete"
            ? say("inbox.this_homes_custody_setup_did_not_finish_and")
            : say("inbox.this_home_could_not_be_set_up_as_a_custody");
        case "card_refused":
          return say("inbox.this_home_could_not_be_set_up_as_a_custody");
        case "no_address":
          return say("inbox.this_home_is_not_reachable_on_its_network_yet");
        case "messages_unavailable":
          return say("inbox.custody_messages_are_not_available_on_this");
        case "no_profile":
          return say("inbox.save_your_profile_before_deciding_custody");
        case "unavailable":
          return say("inbox.this_home_could_not_read_its_custody_setup");
        case "protected_content_off":
          return say("inbox.turn_on_protected_content_for_this_home");
        case "withdrawal_in_progress":
          return say("inbox.metadata_sharing_is_still_stopping_try_again");
        case "public_metadata_off":
          return say("inbox.metadata_sharing_is_not_offered_on_this_home");
        default:
          return say("inbox.inbox_action_could_not_be_completed");
      }
    }

    // A request whose approval began and did not finish stays, past its
    // expiry too: until it is approved again, or, when this Home's custody
    // state was left incomplete, until it is declined.
    // An approval that began and set nothing up yet can still be declined.
    const CUSTODY_REQUEST_KINDS = [
      "custody_node_request", "custody_node_approving", "custody_node_resumable",
      "custody_node_incomplete", "custody_node_taken",
    ];
    // Approving began and can no longer finish: setup stopped part way, or
    // this Home serves another owner now. Only Decline settles these.
    const CUSTODY_DECLINE_ONLY_KINDS = ["custody_node_incomplete", "custody_node_taken"];

    function isCustodyRequest(entry) {
      return Boolean(entry) && CUSTODY_REQUEST_KINDS.includes(entry.kind);
    }

    function custodyDeclineOnly(entry) {
      return CUSTODY_DECLINE_ONLY_KINDS.includes(entry.kind);
    }

    function custodyApprovalBegan(entry) {
      return entry.kind === "custody_node_approving" || entry.kind === "custody_node_resumable"
        || custodyDeclineOnly(entry);
    }

    const CUSTODY_REQUEST_FIELDS = [
      "request_id", "request_sha256", "owner_name", "owner_home",
      "term_days", "run_by", "location", "expires_at",
    ];

    // The exact request the admin's passkey approves, as the Runtime rebuilt
    // it from its own record. The card shows these fields and nothing else,
    // so an entry without a well-formed one offers no approval.
    function custodyStepUpRequest(entry) {
      const request = entry && entry.step_up_request;
      if (!request || typeof request !== "object" || Array.isArray(request)
        || !hasExactKeys(request, CUSTODY_REQUEST_FIELDS)
        || typeof request.request_id !== "string" || !/^[0-9a-f]{32}$/.test(request.request_id)
        || !Number.isSafeInteger(request.term_days) || request.term_days <= 0
        || !Number.isSafeInteger(request.expires_at) || request.expires_at <= 0
        || ["request_sha256", "owner_name", "owner_home", "run_by", "location"]
          .some((field) => typeof request[field] !== "string" || !request[field].trim())
        || entry.action_ref?.action_id !== (custodyDeclineOnly(entry)
          ? "custody-decline-request:" : "custody-approve-request:") + request.request_id) {
        return null;
      }
      return request;
    }

    function custodyExpiry(request) {
      return new Intl.DateTimeFormat(elastosWords.locale(), { dateStyle: "medium", timeStyle: "short" })
        .format(new Date(request.expires_at * 1000));
    }

    // OPEN-LOOP F1 (ADV-14), MEMBER-COPIES: approving is one consent to the
    // three duties of a pool node, so every card that offers Approve names them.
    const CUSTODY_NODE_DUTIES = say("inbox.this_home_will_hold_a_key_share_keep_a_copy");

    // An approval that began is past its request's expiry by design, so its
    // card does not show that date.
    function createCustodyFacts(request, entry) {
      const list = document.createElement("div");
      list.className = "entry-facts";
      const note = document.createElement("p");
      note.className = "entry-fact-note";
      note.textContent = entry.kind === "custody_node_incomplete"
        ? say("inbox.this_homes_custody_setup_did_not_finish_and")
        : entry.kind === "custody_node_taken"
        ? say("inbox.this_home_already_serves_another_owner")
        : CUSTODY_NODE_DUTIES;
      list.append(note);
      const fact = (label, value) => {
        const row = document.createElement("div");
        row.className = "entry-fact";
        const name = document.createElement("span");
        name.className = "entry-fact-label";
        name.textContent = label;
        const text = document.createElement("span");
        text.className = "entry-fact-value";
        showOutsideText(text, String(value ?? ""), String(value ?? ""));
        row.append(name, text);
        return row;
      };
      const details = document.createElement("details");
      details.className = "entry-fact-details";
      const summary = document.createElement("summary");
      summary.textContent = say("inbox.details");
      details.append(summary, fact(`${say("inbox.owners_home")} `, request.owner_home));
      list.append(
        fact(`${say("inbox.owner")} `, request.owner_name),
        fact(`${say("inbox.term")} `, say("inbox.days_days", { days: request.term_days })),
        fact(`${say("inbox.run_by")} `, request.run_by),
        fact(`${say("inbox.location")} `, request.location),
        ...(!custodyApprovalBegan(entry) ? [fact(`${say("inbox.expires")} `, custodyExpiry(request))] : []),
        details,
      );
      return list;
    }

    async function requestPasskeyStepUp(operation, request) {
      if (!state.homeToken || window.top === window || !homeParentOrigin) {
        throw new Error(say.english("inbox.open_inbox_from_home_to_verify_your_passkey"));
      }
      const requestId = window.crypto?.randomUUID?.()
        || `passkey-${Date.now()}-${Math.random().toString(16).slice(2)}`;
      return new Promise((resolve, reject) => {
        const timeout = window.setTimeout(() => {
          window.removeEventListener("message", onResult);
          reject(new Error(say.english("inbox.passkey_verification_timed_out")));
        }, 120_000);
        const onResult = (event) => {
          if (event.source !== window.top || event.origin !== homeParentOrigin) {
            return;
          }
          const result = event.data && typeof event.data === "object" ? event.data : null;
          if (
            result?.type !== "elastos.home.passkey-step-up.result/v1"
            || result.requestId !== requestId
          ) {
            return;
          }
          window.clearTimeout(timeout);
          window.removeEventListener("message", onResult);
          const stepUpToken = typeof result.stepUpToken === "string"
            ? result.stepUpToken.trim()
            : "";
          const expectedKeys = stepUpToken
            ? ["type", "requestId", "stepUpToken"]
            : ["type", "requestId", "error"];
          if (!hasExactKeys(result, expectedKeys)) {
            reject(new Error(say.english("inbox.passkey_verification_returned_an_invalid")));
            return;
          }
          if (stepUpToken) {
            resolve(stepUpToken);
            return;
          }
          const message = typeof result.error === "string" && result.error.trim()
            ? result.error.trim() : say("inbox.passkey_verification_failed");
          let conflict = false;
          if (["walletconnect.internet.grant", "walletconnect.internet.revoke"].includes(operation)
            && /^request failed: 409\b/.test(message)) {
            try {
              const body = JSON.parse(message.slice(message.indexOf("{")));
              conflict = Object.keys(body).length === 2
                && body.schema === "elastos.home.wallet-connector.effect.error/v1" && body.code === "conflict";
            } catch (_) {}
          }
          if (conflict) {
            const error = new Error(say.english("inbox.refresh_inbox_and_review_the_current_request"));
            error.status = 409;
            loadInbox().catch(() => {}).finally(() => reject(error));
            return;
          }
          reject(new Error(message));
        };
        window.addEventListener("message", onResult);
        window.top.postMessage({
          type: "elastos.home.passkey-step-up.request/v1",
          requestId,
          homeToken: state.homeToken,
          operation,
          request,
        }, homeParentOrigin);
      });
    }

    function hasExactKeys(value, expectedKeys) {
      const actual = Object.keys(value).sort();
      const expected = expectedKeys.slice().sort();
      return actual.length === expected.length
        && actual.every((key, index) => key === expected[index]);
    }

    async function inboxAction(actionId, fields = {}, signal) {
      // Home changes only the entry that stands here, not a newer one in its place.
      const id = /^notification-(?:read|dismiss):(.+)$/.exec(actionId)?.[1];
      const shown = id && state.entries.find((entry) => entry?.id === id);
      if (shown) fields = { ...fields, seen: shown.created_at };
      const positive = [
        "app-update-load:", "app-update-approve:", "app-update-deny:",
        "community-presence-always:", "community-presence-open:",
        "contact-accept-request:", "room-approve-request:",
        "capability-approve-request:", "service-approve-request:",
        "capability-always-request:", "capability-once-request:", "capability-person-request:",
        "model-egress-approve:", "hosted-http-approve:",
      ].some(prefix => actionId.startsWith(prefix))
        || actionId === "wallet-price-http-approve:coingecko"
        || actionId === "creator-channels-http-approve:onchain-graphql"
        || actionId === "marketplace-directory-http-approve:onchain-graphql";
      if (state.walletSession && positive) {
        const stepUpToken = await requestPasskeyStepUp("inbox.approve", { action_id: actionId });
        fields = { ...fields, step_up_token: stepUpToken };
      }
      return api("/api/apps/inbox/actions", {
        method: "POST",
        signal,
        body: JSON.stringify(Object.assign({ action_id: actionId }, fields)),
      });
    }

    async function loadInbox() {
      const generation = ++state.readGeneration;
      const payload = await api("/api/apps/inbox/summary");
      const entries = inboxEntries(payload);
      let permission = null;
      if (entries.some(e => e.kind === "walletconnect_internet_request" || e.kind === "walletconnect_internet_decision")) {
        try { permission = await api("/api/apps/wallet-walletconnect/internet"); } catch (_) {}
      }
      if (generation !== state.readGeneration) return;
      state.entries = entries;
      state.walletSession = payload.wallet_session === true;
      state.walletconnectInternet = permission;
      renderInbox();
      markVisibleRead();
      notifyHome();
    }

    function inboxEntries(payload) {
      const entries = Array.isArray(payload.notifications?.entries) ? payload.notifications.entries.slice() : [];
      const routes = Array.isArray(payload.hosted_routes) ? payload.hosted_routes : [];
      for (const route of routes) {
        if (!route || !/^[a-zA-Z0-9:-]{1,128}$/.test(route.id || "")
          || !["pending", "approved", "denied", "ended", "expired"].includes(route.status)) continue;
        const status = { pending: say("inbox.pending"), approved: say("inbox.approved"), denied: say("inbox.denied"), ended: say("inbox.ended"), expired: say("inbox.expired") }[route.status];
        const expires = route.connection && route.expires_at === 0
          ? say("inbox.until_end_or_configuration_change") : Number.isSafeInteger(route.expires_at)
          ? new Date(route.expires_at * 1000).toLocaleString(elastosWords.locale()) : say("inbox.unavailable");
        const actionId = route.status === "pending" ? `model-egress-approve:${route.id}`
          : route.status === "approved" ? `model-egress-end:${route.id}` : "";
        entries.push({
          id: `external-http-request:${route.id}`,
          kind: route.status === "pending" ? "hosted_route_decision" : "hosted_route_history",
          source_app: String(route.offer_id || "").startsWith("validation:") ? "system" : "assistant",
          title: route.connection ? say("inbox.provider_connection_status", { provider: route.provider || say("inbox.hosted_model"), status }) : say("inbox.provider_route_status", { provider: route.provider || say("inbox.hosted_model"), status }),
          body: route.connection
            ? say("inbox.provider_provider_approved_https_origin_2", { provider: route.provider || say("inbox.hosted_model"), origin: route.origin || "", recipient: route.recipient || "", payer: route.payer || "", expires })
            : say("inbox.provider_provider_route_method_origin_path", { provider: route.provider || say("inbox.hosted_model"), method: route.method || "", origin: route.origin || "", path: route.path || "", url_sha256: route.url_sha256 || "", recipient: route.recipient || "", payer: route.payer || "", purpose: route.purpose || "", expires }),
          severity: route.status === "pending" ? "attention" : "info",
          read: true,
          created_at: route.requested_at,
          action_ref: actionId ? { app: "inbox", action_id: actionId } : null,
        });
      }
      // What an app asks in its own window is answered there. Here it stands
      // only for a person who was sent to it, when that window cannot show it,
      // and stays until it is answered.
      const here = (entry) => presentation === "question" || !entry?.asked_in || entry.id === state.requestedSelectionId
        || state.entries.some((shown) => shown.id === entry.id);
      return entries.filter(entry => !state.walletDecisions.has(entry.id) && here(entry))
        .sort((a, b) => (b.created_at || 0) - (a.created_at || 0));
    }

    function requestInboxRefresh() {
      if (state.refreshInFlight) {
        return state.refreshInFlight;
      }
      state.refreshInFlight = loadInbox()
        .catch((error) => {
          setStatus(error.message || say("inbox.could_not_refresh_inbox"));
          throw error;
        })
        .finally(() => {
          state.refreshInFlight = null;
        });
      return state.refreshInFlight;
    }

    function filteredEntries() {
      if (state.filter === "review") {
        return state.entries.filter((entry) => entry && entry.severity === "attention");
      }
      return state.entries;
    }

    function setFilter(filter) {
      state.walletAcknowledgement = null;
      state.focusWalletAcknowledgement = false;
      state.filter = filter === "review" ? "review" : "all";
      for (const button of elements.filterButtons) {
        const active = button.dataset.filter === state.filter;
        button.classList.toggle("active", active);
        button.setAttribute("aria-pressed", active ? "true" : "false");
      }
      elements.listTitle.textContent = state.filter === "review" ? say("inbox.needs_review") : say("inbox.all");
      if (!filteredEntries().some((entry) => entryId(entry) === state.selectedId)) state.selectedId = "";
      renderInbox();
      markVisibleRead();
    }

    function pendingRequestEntries() {
      return state.entries.filter((entry) => entry && entry.kind !== "carrier_www_refusal" && entry.kind !== "home_update_available" && entry.kind !== "app_update_available" && entry.kind !== "walletconnect_internet_decision" && entry.kind !== "service_access_grant" && entry.kind !== "hosted_route_history" && entry.kind !== "browser_internet_decision");
    }

    function requestCards() {
      return new Map([...document.querySelectorAll(".entry-actions[data-entry-id]")].map((actions) =>
        [actions.dataset.entryId, { actions, asks: actions.dataset.asks, top: actions.getBoundingClientRect().top, waitsUntil: Number(actions.dataset.waitsUntil) || 0 }]));
    }

    // A press belongs to the request that the person read. Cards move when a
    // request arrives or ends, so the buttons of a card that appears, moves or
    // says something newer take no mouse or touch for a moment. A card drawn
    // again in its place does. The keyboard needs no wait: its focus never goes to a new card.
    function holdMovedCards(before) {
      for (const [id, { actions, asks, top }] of requestCards()) {
        const now = performance.now();
        const earlier = before.get(id);
        const waitsUntil = earlier?.top === top && earlier.asks === asks ? earlier.waitsUntil : now + MOVED_CARD_WAIT_MS;
        if (waitsUntil <= now) continue;
        actions.dataset.waitsUntil = String(waitsUntil);
        actions.style.pointerEvents = "none";
        window.setTimeout(() => { actions.style.pointerEvents = ""; }, waitsUntil - now);
      }
    }

    function renderInbox() {
      if (presentation === "question") return renderQuestion();
      const before = requestCards();
      const entries = filteredEntries();
      for (const id of state.refusals.keys()) {
        if (!state.entries.some((entry) => entryId(entry) === id)) state.refusals.delete(id);
      }
      const attentionCount = state.entries.filter((entry) => entry && entry.severity === "attention").length;
      const pendingCount = pendingRequestEntries().length;
      elements.pendingCount.textContent = String(pendingCount);
      // The list shows grants and route history too; the count is only pending requests.
      elements.filterButtons.find((button) => button.dataset.filter === "all")
        ?.setAttribute("aria-label", say("inbox.all_pending_count_pending_requests", { pendingCount }));
      elements.reviewCount.textContent = String(attentionCount);
      const requestedSelectionPresent = state.requestedSelectionId
        && entries.some((entry) => entryId(entry) === state.requestedSelectionId);
      const requestedSelectionMissing = state.requestedSelectionId
        && !requestedSelectionPresent;
      if (!entries.some((entry) => entry.id === state.selectedId)) {
        state.selectedId = requestedSelectionPresent
          ? state.requestedSelectionId
          : requestedSelectionMissing
          ? ""
          : state.walletAcknowledgement ? ""
          // When the open request ends, the person chooses the next one.
          : state.selectedId || (entries.length ? entryId(entries[0]) : "");
      }
      const focusedButton = document.hasFocus?.() ? askedBy(document.activeElement) : "";
      elements.entryRows.replaceChildren();
      if (presentation === "rail") {
        for (const [title, group] of railGroups(entries)) {
          const heading = document.createElement("h2");
          heading.className = "entry-group";
          heading.textContent = title;
          elements.entryRows.append(heading, ...group.map(createRailCard));
        }
        if (state.walletAcknowledgement) {
          elements.entryRows.appendChild(createRailCard(state.walletAcknowledgement));
          focusWalletAcknowledgement(elements.entryRows);
        }
        elements.entryDetail.replaceChildren();
      } else {
        for (const entry of entries) {
          elements.entryRows.appendChild(createRow(entry));
        }
        renderDetail(
          entries.find((entry) => entryId(entry) === state.selectedId) || state.walletAcknowledgement,
          requestedSelectionMissing,
        );
      }
      // Drawing took the focused button off the page. The keyboard goes on at the
      // same button of the same request, if it still asks the same.
      if (focusedButton) {
        [...document.querySelectorAll(".entry-action")].find((button) => askedBy(button) === focusedButton)?.focus({ preventScroll: true });
      }
      const empty = entries.length === 0 && !state.walletAcknowledgement;
      elements.emptyState.classList.toggle("hidden", !empty);
      elements.entrySplit.classList.toggle("hidden", empty);
      elements.emptyTitle.textContent =
        state.filter === "review" && state.entries.length !== 0
          ? say("inbox.no_requests_need_review")
          : presentation === "rail" ? say("inbox.nothing_needs_your_answer") : say("inbox.no_requests");
      setStatus(requestedSelectionMissing && state.requestedSelectionId.startsWith("wallet-approval-request:")
        ? WALLET_REQUEST_UNAVAILABLE : pendingCount === 0 ? "" : say("inbox.pending_count_pending", { pendingCount }));
      holdMovedCards(before);
      notifyRailChrome();
    }

    // What waits for an answer stands on top, under the number that Home's bell
    // shows too. What the person has settled already rests below.
    const SETTLED_KINDS = ["browser_internet_decision", "walletconnect_internet_decision",
      "service_access_grant", "hosted_route_history"];
    const FEW = ["", say("inbox.one"), say("inbox.two"), say("inbox.three"), say("inbox.four"), say("inbox.five"), say("inbox.six"), say("inbox.seven"), say("inbox.eight"), say("inbox.nine")];

    function railGroups(entries) {
      const part = (entry) => entry.severity === "attention" ? "asks"
        : SETTLED_KINDS.includes(entry.kind) ? say("inbox.done") : say("inbox.news");
      const of = (name) => entries.filter((entry) => part(entry) === name);
      const count = of("asks").length;
      const title = count === 0 ? say("inbox.nothing_needs_your_answer")
        : say("inbox.few_things_need_your_answer", { count, few: FEW[count] || count });
      const below = [say("inbox.news"), say("inbox.done")].map((name) => [name, of(name)]).filter(([, group]) => group.length);
      return entries.length ? [[title, of("asks")], ...below] : [];
    }

    // The words of each question. `name` in a line is a word from outside.
    const QUESTIONS = {
      community: {
        kind: "community_presence_request",
        prefix: "community-presence-always:",
        draw(entry, request) {
          const name = entry.request_binding?.name;
          return {
            face: "#",
            title: [say("inbox.say_hello_to_the_community")],
            lead: [say("inbox.one_room_open_to_everyone_with_a_home")],
            seen: [say("inbox.if_you_join_everyone_there_sees"), [
              ["person", typeof name === "string" && name ? say.parts("inbox.your_name_name", { name: { name } }) : [say("inbox.your_name_2")]],
              ["clock", [say("inbox.when_you_are_here")]],
              ["house", [say("inbox.the_address_of_your_home")]],
            ]],
            no: [say("inbox.just_look"), () => runAction("community-presence-later:" + request)],
            yes: [say("inbox.join"), () => runAction("community-presence-open:" + request)],
            details: entry.body,
          };
        },
      },
      browser: {
        kind: "browser_internet_request",
        prefix: "browser-internet-allow:",
        draw(entry, request) {
          return {
            icon: "/apps/browser/icons/icon-128.png",
            title: [say("inbox.let_browser_open_websites")],
            lead: [say("inbox.they_open_from_this_computer_like_in_any")],
            no: [say("inbox.not_now"), () => runAction("browser-internet-deny:" + request)],
            yes: [asked.site ? say("inbox.open_site", { site: asked.site }) : say("inbox.allow"), () => allowInternet("browser-internet-allow:" + request)],
            passkey: true,
            details: entry.body,
          };
        },
      },
      contact: {
        kind: "contact_request",
        prefix: "contact-accept-request:",
        draw(entry, request) {
          const name = inboxOutsideName(entry);
          return {
            face: [...elastosSheet.clean(name).trim()][0]?.toUpperCase() || "?",
            title: name ? [{ name }, " wants to add you"] : [inboxEntryText(entry, "title", say("inbox.request"))],
            lead: [inboxEntryText(entry, "body", say("inbox.this_request_needs_your_review"))],
            no: [say("inbox.not_now"), () => runAction("contact-decline-request:" + request)],
            yes: [addLabel(name), () => runAction("contact-accept-request:" + request)],
          };
        },
      },
    };

    // "Add Nora". A name that is long or empty stays out of the button.
    function addLabel(name) {
      const first = elastosSheet.clean(name).trim().split(/\s+/)[0] || "";
      return first && first.length <= 20 ? say("inbox.add_first", { first }) : say("inbox.add");
    }

    function siteName(value) {
      return typeof value === "string" && /^[a-z0-9.:[\]-]{1,60}$/i.test(value) ? value : "";
    }

    function tellHome(message) {
      window.parent.postMessage({ type: "inbox:question", homeToken: state.homeToken, ...message }, "*");
    }

    function renderQuestion() {
      const wanted = Object.hasOwn(QUESTIONS, asked.kind) ? QUESTIONS[asked.kind] : null;
      const entry = wanted && state.entries.find((item) => item && item.kind === wanted.kind
        && (!asked.id || entryId(item) === asked.id));
      const actionId = entry?.action_ref?.action_id;
      if (typeof actionId !== "string" || !actionId.startsWith(wanted.prefix)) {
        // Answered, here or elsewhere.
        elements.question.classList.add("hidden");
        tellHome({ state: "over" });
        return;
      }
      const key = `${actionId} ${asked.site}`;
      if (asked.drawn === key) return;
      asked.drawn = key;
      const before = requestCards();
      drawQuestion(entry, wanted.draw(entry, actionId.slice(wanted.prefix.length)));
      holdMovedCards(before);
      tellHome({ state: "shown", height: questionHeight() });
    }

    const QUESTION_SIGNS = {
      person: "M12 12a4 4 0 1 0 0-8 4 4 0 0 0 0 8ZM4.5 20a7.5 7.5 0 0 1 15 0",
      clock: "M12 20.5a8.5 8.5 0 1 0 0-17 8.5 8.5 0 0 0 0 17ZM12 7.5V12l3 2",
      house: "m3.5 11.5 8.5-7 8.5 7M6 10v9.5h12V10",
      finger: "M12 11v3a9 9 0 0 1-1.2 4.5M8.5 20a12 12 0 0 0 1-5v-3a2.5 2.5 0 0 1 5 0v2a14 14 0 0 1-.8 5M5.5 17.5A10 10 0 0 0 6 14v-2a6 6 0 0 1 12 0v2a17 17 0 0 1-.4 3.5M4.5 8.5A8.5 8.5 0 0 1 12 4a8.5 8.5 0 0 1 7 3.5",
    };

    function questionSign(name) {
      const sign = document.createElementNS("http://www.w3.org/2000/svg", "svg");
      sign.setAttribute("viewBox", "0 0 24 24");
      sign.setAttribute("aria-hidden", "true");
      const path = document.createElementNS("http://www.w3.org/2000/svg", "path");
      path.setAttribute("d", QUESTION_SIGNS[name]);
      sign.append(path);
      return sign;
    }

    function drawQuestion(entry, words) {
      const node = (tag, className, parts) => {
        const made = document.createElement(tag);
        if (className) made.className = className;
        if (parts) elastosSheet.fill(made, parts);
        return made;
      };
      const card = node("div", "question-card");
      const face = words.icon ? node("img", "question-icon") : node("span", "question-face", [words.face]);
      if (words.icon) { face.src = words.icon; face.alt = ""; }
      else face.setAttribute("aria-hidden", "true");
      const title = node("h1", "question-title", words.title);
      title.id = "question-title";
      title.tabIndex = -1;
      const lead = node("p", "question-lead", words.lead);
      lead.id = "question-lead";
      const copy = node("div", "question-copy");
      copy.append(title, lead);
      card.append(face, copy);
      if (words.seen) {
        const seen = node("div", "question-seen");
        const label = node("strong", "", [words.seen[0]]);
        const list = node("ul");
        for (const [sign, parts] of words.seen[1]) {
          const row = node("li");
          row.append(questionSign(sign), node("span", "", parts));
          list.append(row);
        }
        seen.append(label, list);
        card.append(seen);
      }
      const actions = node("div", "question-actions entry-actions");
      actions.dataset.ownKeyboard = "";
      actions.dataset.entryId = entryId(entry);
      const no = createButton(words.no[0], words.no[1]);
      const yes = createButton(words.yes[0], words.yes[1], "primary");
      if (words.passkey) yes.prepend(questionSign("finger"));
      actions.append(no, yes);
      card.append(actions);
      if (words.details) {
        const details = node("details", "question-details");
        details.append(node("summary", "", [say("inbox.all_details")]), node("p", "", [String(words.details)]));
        details.addEventListener("toggle", () => tellHome({ state: "shown", height: questionHeight() }));
        card.append(details);
      }
      elements.question.replaceChildren(card);
      // A name counts only while it is there: the question is empty before this.
      elements.question.setAttribute("aria-labelledby", title.id);
      elements.question.setAttribute("aria-describedby", lead.id);
      elements.question.classList.remove("hidden");
      placeRefusal(actions);
    }

    function questionHeight() {
      return Math.ceil(elements.question.firstElementChild?.getBoundingClientRect().height || 0);
    }

    function entryId(entry) {
      return entry && typeof entry.id === "string" ? entry.id : "";
    }

    function createRow(entry) {
      const row = document.createElement("button");
      row.type = "button";
      row.className = "entry-row";
      row.setAttribute("role", "option");
      row.setAttribute("aria-selected", entryId(entry) === state.selectedId ? "true" : "false");
      row.classList.toggle("active", entryId(entry) === state.selectedId);
      row.classList.toggle("entry-row-unread", !entry.read);

      const top = document.createElement("div");
      top.className = "entry-row-top";
      const title = document.createElement("span");
      title.className = "entry-row-title";
      showOutsideTitle(title, entry, say("inbox.request"));
      const time = document.createElement("span");
      time.className = "entry-row-time";
      time.textContent = entry.created_at ? formatInboxTime(entry.created_at, entry.kind) : "";
      top.append(title, time);

      const snippet = document.createElement("span");
      snippet.className = "entry-row-snippet";
      showOutsideText(
        snippet,
        inboxEntryText(entry, "body", say("inbox.this_request_needs_your_review")),
        inboxOutsideNames(entry),
      );

      row.append(top, snippet);
      row.addEventListener("click", () => {
        state.requestedSelectionId = "";
        state.walletAcknowledgement = null;
        state.focusWalletAcknowledgement = false;
        state.selectedId = entryId(entry);
        renderInbox();
      });
      return row;
    }

    function createRailCard(entry) {
      const card = document.createElement("article");
      card.className = "entry-rail-card";
      if (!entry.read) {
        card.classList.add("entry-row-unread");
      }

      const top = document.createElement("div");
      top.className = "entry-row-top";
      const title = document.createElement("span");
      title.className = "entry-row-title";
      showOutsideTitle(title, entry, say("inbox.request"));
      const time = document.createElement("span");
      time.className = "entry-row-time";
      time.textContent = entry.created_at ? formatInboxTime(entry.created_at, entry.kind) : "";
      top.append(title, time);

      const text = inboxEntryText(entry, "body", say("inbox.this_request_needs_your_review"));
      const plan = entry.kind === "agent_plan";
      // Whoever says yes here has read what they say yes to, as in the window.
      const custody = isCustodyRequest(entry) && custodyStepUpRequest(entry);
      const snippet = plan ? createPlanFacts(text)
        : custody ? createCustodyFacts(custody, entry)
        : document.createElement("span");
      if (!custody) snippet.classList.add("entry-row-snippet");
      if (!plan && !custody) showOutsideText(snippet, text, inboxOutsideNames(entry));

      const actions = document.createElement("div");
      actions.className = "entry-actions";
      actions.dataset.ownKeyboard = "";
      actions.dataset.entryId = entryId(entry);
      if (isInstallOrUpdate(entry)) {
        // The collapsed rail card exposes no approval action. Expand the complete
        // plain-text fact list first, including facts below the rail's line clamp.
        actions.appendChild(createButton(say("inbox.show_all"), () => {
          const facts = createFactList(inboxEntryText(entry, "body", say("inbox.this_request_needs_your_review")));
          facts.classList.add("entry-body");
          card.replaceChildren(top, facts, actions);
          actions.replaceChildren();
          fillEntryActions(actions, entry);
          placeRefusal(actions);
        }, "", false));
      } else {
        fillEntryActions(actions, entry);
      }

      card.append(top, snippet, actions);
      placeRefusal(actions);
      const site = walletRequestSite(entry);
      if (site) card.insertBefore(site, actions);
      return card;
    }

    // META-PUBLIC A4: one Runtime-built card per public metadata state. Agree
    // asks the Home's passkey over exactly the request the card shows; Stop
    // sharing asks to confirm and needs no passkey; Try again repeats Stop.
    const PUBLIC_METADATA_KINDS = [
      "public_metadata_consent", "public_metadata_sharing", "public_metadata_paused",
      "public_metadata_stopping", "public_metadata_unreadable",
    ];
    const PUBLIC_METADATA_ENABLE = "public-metadata-enable";
    const PUBLIC_METADATA_STOP = "public-metadata-stop";

    function publicMetadataStepUpRequest(entry) {
      const request = entry && entry.step_up_request;
      if (entry?.passkey_approval !== true
        || entry.action_ref?.action_id !== PUBLIC_METADATA_ENABLE
        || !request || typeof request !== "object" || Array.isArray(request)
        || !hasExactKeys(request, ["wording_version", "wording_sha256"])
        || !Number.isInteger(request.wording_version)
        || typeof request.wording_sha256 !== "string"
        || !/^[0-9a-f]{64}$/.test(request.wording_sha256)) {
        return null;
      }
      return request;
    }

    async function agreePublicMetadata(button, request) {
      setButtonsDisabled(true);
      button.disabled = true;
      setStatus(say("inbox.confirm_with_your_passkey_to_turn_on_metadata"));
      try {
        // The passkey signs exactly the object the card shows, and the
        // Runtime compares it with its own request before spending it.
        const stepUpToken = await requestPasskeyStepUp("creator.public_ipfs.enable", request);
        const outcome = await inboxAction(PUBLIC_METADATA_ENABLE, {
          step_up_token: stepUpToken,
          step_up_request: request,
        });
        await loadInbox();
        notifyHome();
        elements.statusText.textContent = typeof outcome?.message === "string" && outcome.message.trim()
          ? say.again(outcome.message.trim()) : say("inbox.metadata_sharing_is_on");
      } catch (error) {
        if (error && error.code) {
          await loadInbox().catch(() => {});
        }
        throw error;
      } finally {
        setButtonsDisabled(false);
      }
    }

    function confirmInboxSheet(dialog, yesValue) {
      if (dialog.open) return Promise.resolve(false);
      return new Promise(resolve => {
        dialog.returnValue = "cancel";
        dialog.addEventListener("close", () => resolve(dialog.returnValue === yesValue), {once:true});
        dialog.showModal();dialog.querySelector('[value="cancel"]').focus();
      });
    }

    function confirmPublicMetadataStop() {
      const dialog = document.querySelector("#public-metadata-confirm");
      return confirmInboxSheet(dialog, "stop");
    }

    function fillPublicMetadataActions(actions, entry) {
      const actionId = entry.action_ref && entry.action_ref.action_id;
      if (entry.kind === "public_metadata_consent") {
        const request = publicMetadataStepUpRequest(entry);
        if (request) {
          actions.appendChild(createButton(say("inbox.agree"), (button) => agreePublicMetadata(button, request), "primary"));
        }
        return;
      }
      if (actionId !== PUBLIC_METADATA_STOP) {
        return;
      }
      if (entry.kind === "public_metadata_stopping") {
        actions.appendChild(createActionButton(say("inbox.try_again"), PUBLIC_METADATA_STOP, "primary"));
        return;
      }
      actions.appendChild(createButton(say("inbox.stop_sharing"), async () => {
        if (!await confirmPublicMetadataStop()) return;
        await runAction(PUBLIC_METADATA_STOP);
        notifyHome();
      }, "danger"));
    }

    const sharedExitOffLabel = say("inbox.turn_off_browser_exit");
    const sharedExitOffAction = "browser-internet-turn-off:shared";
    const sharedExitRetryAction = "browser-internet-turn-off:shared-retry";

    function browserOffButton(actionId) {
      const sharedExit = actionId === sharedExitOffAction;
      const confirm = sharedExit ? null : document.querySelector('#browser-internet-confirm [value="off"]');
      const label = sharedExit ? sharedExitOffLabel : confirm.dataset.original || confirm.textContent;
      return createButton(label, async () => {
        if (!await confirmInternetOff("browser", sharedExit)) return;
        setButtonsDisabled(true);
        try {
          let stepUpToken;
          if (!sharedExit) {
            const current = await api("/api/apps/browser/internet");
            if (!current.stop_pending) stepUpToken = await requestPasskeyStepUp("browser.internet.revoke", current.request);
          }
          await inboxAction(actionId, {step_up_token:stepUpToken});
          await loadInbox();notifyHome();
        } finally { setButtonsDisabled(false); }
      }, "danger");
    }

    function confirmInternetOff(service = "browser", sharedExit = false) {
      const dialog = document.querySelector(`#${service}-internet-confirm`);
      if (service === "browser") {
        const question = dialog.querySelector("#browser-internet-question");
        const confirm = dialog.querySelector('[value="off"]');
        question.dataset.original ??= question.textContent;
        confirm.dataset.original ??= confirm.textContent;
        question.textContent = sharedExit
          ? say("inbox.turn_off_browser_exit_contacts_using_this")
          : question.dataset.original;
        confirm.textContent = sharedExit ? sharedExitOffLabel : confirm.dataset.original;
      }
      return confirmInboxSheet(dialog, "off");
    }

    async function allowInternet(actionId, service = "browser") {
      const walletconnect = service === "walletconnect";
      const path = walletconnect ? "/api/apps/wallet-walletconnect/internet" : "/api/apps/browser/internet";
      setButtonsDisabled(true);
      try {
        const current = actionId ? await api(path)
          : await api(path, {method:"POST",body:JSON.stringify({action:"request"})});
        const expected = `${service}-internet-allow:` + (walletconnect ? current.request?.id : current.request?.request_id);
        if (current.status !== "requested" || (actionId && actionId !== expected)) {
          await loadInbox();
          throw new Error(say.english("inbox.refresh_inbox_and_review_the_current_request"));
        }
        const stepUpToken = await requestPasskeyStepUp(`${service}.internet.grant`, current.request);
        await inboxAction(expected, {step_up_token:stepUpToken});
        if (!walletconnect) setStatus(say("inbox.browser_can_open_websites"));
        await loadInbox();notifyHome();
        window.top.postMessage(walletconnect
          ? {type:"home:open-target",homeToken:state.homeToken,target:"wallet-walletconnect",query:{}}
          : {type:"home:focus-browser",homeToken:state.homeToken,requestId:current.request.request_id},homeParentOrigin);
        closeAfterItsQuestion(`${service}-internet:permission`);
      } finally {setButtonsDisabled(false);}
    }

    // A window that an app opened for one question goes when that is answered.
    // When the person has looked at anything else in it, it is theirs and stays.
    function closeAfterItsQuestion(notification) {
      if (presentation !== "window" || requestedNotificationId !== notification || state.requestedSelectionId !== notification) return;
      window.top.postMessage({type:"home:close-self",homeToken:state.homeToken},homeParentOrigin);
    }

    function askedBy(button) {
      const asks = button?.closest?.(".entry-actions")?.dataset.asks;
      return asks ? asks + button.textContent : "";
    }

    function fillEntryActions(actions, entry) {
      actions.dataset.asks = JSON.stringify([entry.id, entry.title, entry.body, entry.action_ref, entry.created_at]);
      if (entry.localAcknowledgement) {
        const result = document.createElement("p");
        result.textContent = entry.localAcknowledgement;
        result.setAttribute("role", "status");
        result.setAttribute("tabindex", "-1");
        actions.appendChild(result);
        return;
      }
      const actionId = entry.action_ref && entry.action_ref.action_id;
      if (entry.kind === "app_update_request") {
        const cid = entry.request_binding?.cid;
        if (typeof cid !== "string" || !cid || actionId !== "app-update-approve:" + cid) {
          actions.textContent = say("inbox.the_update_details_do_not_match_the_request");
          return;
        }
        actions.appendChild(createActionButton(say("inbox.approve"), actionId, "primary"));
        actions.appendChild(createActionButton(say("inbox.deny"), "app-update-deny:" + cid, "danger"));
        return;
      }
      if (PUBLIC_METADATA_KINDS.includes(entry.kind)) {
        fillPublicMetadataActions(actions, entry);
        return;
      }
      if (entry.kind === "carrier_www_refusal") {
        actions.appendChild(createButton(say("inbox.open_system"), () => openSource("system", { settings: "models", focus: "www" })));
        return;
      }
      if (entry.kind === "web_access_notice") {
        actions.appendChild(createButton(say("inbox.open_wallet"), () => openSource("wallet")));
        actions.appendChild(createButton(say("inbox.open_marketplace"), () => openSource("marketplace")));
        actions.appendChild(createActionButton(say("inbox.dismiss"), "notification-dismiss:" + entry.id));
        return;
      }
      if (entry.kind === "app_update_available") {
        // While Home loads it, there is nothing to press.
        if (!actionId?.startsWith("app-update-load:")) return;
        actions.appendChild(createActionButton(say("inbox.not_now"), "notification-dismiss:" + entry.id));
        actions.appendChild(createActionButton(say("inbox.update"), actionId, "primary"));
        return;
      }
      if (entry.kind === "home_update_available") {
        actions.appendChild(createButton(say("inbox.open_this_home"), () => openSource("system", { settings: "about", focus: "update" })));
        actions.appendChild(createActionButton(say("inbox.dismiss"), "notification-dismiss:" + entry.id));
        return;
      }
      if (entry.kind === "walletconnect_internet_request" || entry.kind === "walletconnect_internet_decision") {
        const path = "/api/apps/wallet-walletconnect/internet";
        const turnOff = async () => {
          if (!await confirmInternetOff("walletconnect")) return;
          setButtonsDisabled(true);
          try {
            const current = await api(path);
            const stepUpToken = current.status === "revoked" ? undefined : await requestPasskeyStepUp("walletconnect.internet.revoke", current.request);
            await inboxAction(actionId, { step_up_token: stepUpToken });
            await loadInbox(); notifyHome();
          } catch (error) {
            if (error.status !== 409) {
              try { await loadInbox(); } catch (_) {}
            }
            throw error;
          } finally { setButtonsDisabled(false); }
        };
        if (entry.kind === "walletconnect_internet_request" && actionId?.startsWith("walletconnect-internet-allow:")) {
          const deny = createButton(say("inbox.dont_allow"), async () => {
            await runAction(deny.dataset.actionId);
            closeAfterItsQuestion("walletconnect-internet:permission");
          });
          deny.dataset.actionId = actionId.replace("-allow:", "-deny:");
          actions.appendChild(deny);
          actions.appendChild(createButton(say("inbox.allow"), () => allowInternet(actionId, "walletconnect"), "primary"));
        } else if (actionId?.startsWith("walletconnect-internet-turn-off:")) {
          const cleaning = state.walletconnectInternet?.status === "revoked";
          actions.appendChild(createButton(cleaning ? say("inbox.finish_disconnecting") : say("inbox.turn_off_internet_access"), turnOff, "danger"));
        } else if (entry.kind === "walletconnect_internet_decision") {
          actions.appendChild(createButton(say("inbox.allow"), () => allowInternet(null, "walletconnect"), "primary"));
        }
        return;
      }
      if (entry.kind === "browser_internet_decision") {
        const sharedExit = actionId === sharedExitOffAction;
        if (actionId === sharedExitRetryAction) {
          actions.appendChild(createButton(say("inbox.retry"), async () => {
            setButtonsDisabled(true);
            try {
              await inboxAction(actionId);
              await loadInbox();
              notifyHome();
            } finally {
              setButtonsDisabled(false);
            }
          }, "primary"));
          return;
        }
        if (actionId?.startsWith("browser-internet-turn-off:")) {
          actions.appendChild(browserOffButton(actionId));
        }
        if (sharedExit || actionId === "browser-internet-request") {
          actions.appendChild(createButton(sharedExit ? say("inbox.allow_local_browsing") : say("inbox.allow"), () => allowInternet(), "primary"));
        }
        return;
      }
      // A request Inbox decides itself has no other app to open. Nor has one
      // that waits for the owner of this Home.
      if (entry.kind !== "browser_internet_request" && entry.kind !== "contact_request"
        && !(entry.kind === "capability_request" && !actionId)
        && !(entry.kind === "wallet_approval_request" && actionId?.startsWith("wallet-review-request:"))
        && typeof entry.source_app === "string" && entry.source_app.trim() && entry.source_app.trim() !== "inbox") {
        // A direct-message notice opens its own conversation in Chat.
        const query = typeof actionId === "string" && actionId.startsWith("chat-open-direct:")
          ? { conversation_id: actionId.slice("chat-open-direct:".length) } : {};
        actions.appendChild(createButton(say("inbox.open"), () => openSource(entry.source_app, query)));
      }

      if (entry.kind === "provider_install_request" && actionId?.startsWith("provider-install-approve:")) {
        actions.appendChild(createButton(say("inbox.approve"), async () => {
          setButtonsDisabled(true);
          try {
            const stepUpToken = await requestPasskeyStepUp("provider.install.approve", entry.request_binding);
            await inboxAction(actionId, {step_up_token: stepUpToken});
            await loadInbox(); notifyHome();
          } finally { setButtonsDisabled(false); }
        }, "primary"));
        actions.appendChild(createActionButton(say("inbox.deny"), actionId.replace("provider-install-approve:", "provider-install-deny:"), "danger"));
      } else if (typeof actionId === "string" && actionId.startsWith("browser-internet-allow:")) {
        actions.appendChild(createActionButton(say("inbox.dont_allow"), actionId.replace("browser-internet-allow:", "browser-internet-deny:")));
        actions.appendChild(createButton(say("inbox.allow"), () => allowInternet(actionId), "primary"));
        if (entry.kind === "browser_internet_request" && entry.secondary_action_ref?.action_id === sharedExitOffAction) {
          actions.appendChild(browserOffButton(sharedExitOffAction));
        }
      } else if (typeof actionId === "string" && actionId.startsWith("room-approve-request:")) {
        actions.appendChild(createActionButton(say("inbox.approve"), actionId, "primary"));
        actions.appendChild(createActionButton(say("inbox.deny"), "room-deny-request:" + actionId.slice("room-approve-request:".length), "danger"));
      } else if (typeof actionId === "string" && actionId.startsWith("contact-accept-request:")) {
        actions.appendChild(createActionButton(say("inbox.not_now"), "contact-decline-request:" + actionId.slice("contact-accept-request:".length)));
        actions.appendChild(createActionButton(addLabel(inboxOutsideName(entry)), actionId, "primary"));
      } else if (typeof actionId === "string" && actionId.startsWith("service-approve-request:")) {
        actions.appendChild(createActionButton(say("inbox.approve"), actionId, "primary"));
        actions.appendChild(createActionButton(say("inbox.deny"), "service-deny-request:" + actionId.slice("service-approve-request:".length), "danger"));
      } else if (typeof actionId === "string" && actionId.startsWith("service-deny-request:")) {
        actions.appendChild(createActionButton(say("inbox.revoke_access"), actionId, "danger"));
      } else if (typeof actionId === "string" && actionId.startsWith("wallet-approve-request:")) {
        const requestId = actionId.slice("wallet-approve-request:".length);
        // Only Wallet shows what a request signs, so only Wallet approves it.
        actions.appendChild(createButton(say("inbox.review_in_wallet"), () => openSource("wallet", { wallet_request: requestId }), "primary"));
        actions.appendChild(createActionButton(say("inbox.reject"), "wallet-reject-request:" + actionId.slice("wallet-approve-request:".length), "danger"));
      } else if (typeof actionId === "string" && actionId.startsWith("wallet-review-request:")) {
        const requestId = actionId.slice("wallet-review-request:".length);
        actions.appendChild(createButton(say("inbox.review_in_wallet"), () => openSource("wallet", { wallet_request: requestId }), "primary"));
      } else if (typeof actionId === "string" && actionId.startsWith("custody-approve-request:")) {
        const requestId = actionId.slice("custody-approve-request:".length);
        if (entry.passkey_approval === true && custodyStepUpRequest(entry)) {
          actions.appendChild(createButton(say("inbox.approve"), (button) => approveCustodyRequest(button, entry), "primary"));
        }
        // Approving may already have set this Home up; it can only be finished.
        if (entry.kind !== "custody_node_approving") {
          actions.appendChild(createActionButton(say("inbox.decline"), "custody-decline-request:" + requestId, "danger"));
        }
      } else if (typeof actionId === "string" && actionId.startsWith("custody-decline-request:")
        && custodyDeclineOnly(entry)) {
        // Approving can no longer finish: only declining settles it.
        actions.appendChild(createActionButton(say("inbox.decline"), actionId, "danger"));
      } else if (lastingAnswers(entry).length) {
        // "Always" and "Only this time" weigh the same.
        for (const { action_id, label } of lastingAnswers(entry)) {
          actions.appendChild(createActionButton(label, action_id, action_id.startsWith("capability-deny-request:") ? "danger" : ""));
        }
      } else if (typeof actionId === "string" && actionId.startsWith("capability-approve-request:")) {
        actions.appendChild(createActionButton(say("inbox.dont_allow"), "capability-deny-request:" + actionId.slice("capability-approve-request:".length)));
        actions.appendChild(createActionButton(say("inbox.allow"), actionId, "primary"));
      } else if (typeof actionId === "string" && actionId.startsWith("agent-plan-approve-request:")) {
        const requestId = actionId.slice("agent-plan-approve-request:".length);
        const several = Array.isArray(entry.step_bindings) && entry.step_bindings.length > 1;
        if (several) {
          const allButton = createButton(say("inbox.approve_all_count_steps", { count: entry.step_bindings.length }),
            () => approveWholeAgentPlan(requestId, entry.step_bindings), "primary");
          allButton.dataset.actionId = "agent-plan-approve-all:" + requestId;
          actions.appendChild(allButton);
        }
        const approveButton = createButton(several ? say("inbox.approve_only_the_next_step") : say("inbox.approve"), () => approveAgentPlan(
          requestId,
          entry.request_binding,
        ), several ? undefined : "primary");
        approveButton.dataset.actionId = actionId;
        actions.appendChild(approveButton);
        actions.appendChild(createActionButton(say("inbox.deny"), "agent-plan-deny-request:" + requestId, "danger"));
      } else if (typeof actionId === "string" && actionId.startsWith("inspect-approve-request:")) {
        const requestId = actionId.slice("inspect-approve-request:".length);
        const approveButton = createButton(say("inbox.approve"), (button) => approveInspectRequest(button, requestId), "primary");
        approveButton.dataset.actionId = actionId;
        actions.appendChild(approveButton);
        actions.appendChild(createButton(say("inbox.deny"), () => denyInspectRequest(requestId), "danger"));
      } else if (typeof actionId === "string" && actionId.startsWith("model-egress-approve:")) {
        actions.appendChild(createActionButton(say("inbox.approve"), actionId, "primary"));
        actions.appendChild(createActionButton(say("inbox.deny"), "model-egress-deny:" + actionId.slice("model-egress-approve:".length), "danger"));
        actions.appendChild(createActionButton(say("inbox.end"), "model-egress-end:" + actionId.slice("model-egress-approve:".length), "danger"));
      } else if (typeof actionId === "string" && actionId.startsWith("model-egress-end:")) {
        actions.appendChild(createActionButton(say("inbox.end"), actionId, "danger"));
      } else if (typeof actionId === "string" && actionId.startsWith("hosted-http-approve:")) {
        actions.appendChild(createActionButton(say("inbox.approve"), actionId, "primary"));
        actions.appendChild(createActionButton(say("inbox.deny"), "hosted-http-deny:" + actionId.slice("hosted-http-approve:".length), "danger"));
      } else if (typeof actionId === "string" && actionId.startsWith("community-presence-always:")) {
        const request = actionId.slice("community-presence-always:".length);
        actions.appendChild(createActionButton(say("inbox.always_while_home_is_online"), actionId, "primary"));
        actions.appendChild(createActionButton(say("inbox.only_while_community_is_open"), "community-presence-open:" + request));
        actions.appendChild(createActionButton(say("inbox.later"), "community-presence-later:" + request));
        actions.appendChild(createActionButton(say("inbox.never"), "community-presence-never:" + request, "danger"));
      } else if (typeof actionId === "string" && actionId.includes("-http-approve:")) {
        // Every request to let this Home talk to an outside service is the
        // same decision, so it is matched by shape rather than by naming each
        // one: "<what>-http-approve:<source>" always pairs with
        // "<what>-http-deny:<source>". Naming them individually is why the
        // creator's channel-list request arrived with nothing to press.
        const denyId = actionId.replace("-http-approve:", "-http-deny:");
        actions.appendChild(createActionButton(say("inbox.approve"), actionId, "primary"));
        actions.appendChild(createActionButton(say("inbox.reject"), denyId, "danger"));
      }

      if (entry.kind !== "installed_apps_unreadable" && entry.kind !== "provider_install_request" && entry.kind !== "browser_internet_request" && entry.kind !== "wallet_approval_request" && entry.kind !== "capability_request" && entry.kind !== "inspect_action_request" && entry.kind !== "agent_plan" && entry.kind !== "external_http_request" && entry.kind !== "hosted_route_decision" && entry.kind !== "hosted_route_history" && entry.kind !== "contact_request" && entry.kind !== "service_access_request" && entry.kind !== "service_access_grant" && entry.kind !== "community_presence_request" && !isCustodyRequest(entry)) {
        actions.appendChild(createActionButton(say("inbox.dismiss"), "notification-dismiss:" + entry.id));
      }
    }

    function renderDetail(entry, requestedSelectionMissing = false) {
      elements.entryDetail.replaceChildren();
      if (!entry) {
        const placeholder = document.createElement("div");
        placeholder.className = "entry-detail-placeholder";
        placeholder.textContent = requestedSelectionMissing
          ? state.requestedSelectionId.startsWith("wallet-approval-request:")
            ? WALLET_REQUEST_UNAVAILABLE : say("inbox.that_request_is_no_longer_available_select")
          : say("inbox.select_a_request");
        elements.entryDetail.appendChild(placeholder);
        return;
      }

      const titleRow = document.createElement("div");
      titleRow.className = "entry-title-row";
      const title = document.createElement("div");
      title.className = "entry-title";
      showOutsideTitle(title, entry, say("inbox.request"));
      titleRow.appendChild(title);
      if (entry.severity === "attention") {
        const badge = document.createElement("span");
        badge.className = "entry-badge";
        badge.textContent = say("inbox.review");
        titleRow.appendChild(badge);
      }
      if (!entry.read) {
        const badge = document.createElement("span");
        badge.className = "entry-badge";
        badge.textContent = say("inbox.new");
        titleRow.appendChild(badge);
      }

      const time = document.createElement("time");
      time.className = "entry-time";
      if (entry.created_at) {
        time.dateTime = new Date(entry.created_at * 1000).toISOString();
        time.textContent = formatInboxTime(entry.created_at, entry.kind);
      }

      const bodyText = inboxEntryText(entry, "body", say("inbox.this_request_needs_your_review"));
      const custodyRequest = isCustodyRequest(entry) ? custodyStepUpRequest(entry) : null;
      const body = custodyRequest
        ? createCustodyFacts(custodyRequest, entry)
        : entry.kind === "agent_plan" ? createPlanFacts(bodyText)
        : isInstallOrUpdate(entry) || entry.kind === "hosted_route_decision" || entry.kind === "hosted_route_history"
        ? createFactList(bodyText) : document.createElement("p");
      body.classList.add("entry-body");
      if (body.tagName === "P") showOutsideText(body, bodyText, inboxOutsideNames(entry));

      const actions = document.createElement("div");
      actions.className = "entry-actions";
      actions.dataset.ownKeyboard = "";
      actions.dataset.entryId = entryId(entry);
      fillEntryActions(actions, entry);
      elements.entryDetail.append(titleRow, time, body, actions);
      placeRefusal(actions);
      const site = walletRequestSite(entry);
      if (site) elements.entryDetail.insertBefore(site, actions);
      if (entry.localAcknowledgement) {
        focusWalletAcknowledgement(actions);
      }
    }

    function focusWalletAcknowledgement(container) {
      if (!state.focusWalletAcknowledgement) return;
      state.focusWalletAcknowledgement = false;
      const result = container.querySelector('[role="status"]');
      result?.focus({ preventScroll: true });
      result?.scrollIntoView({ block: "nearest" });
    }

    function walletRequestSite(entry) {
      const origin = entry.requesting_origin;
      if (entry.kind !== "wallet_approval_request" || entry.source_app !== "browser" || typeof origin !== "string" || origin.length > 512
        || !/^https?:\/\/[!-~]+$/.test(origin) || /[\/?#@\\]/.test(origin.slice(origin.indexOf("//") + 2))) return null;
      try { if (new URL(origin).origin !== origin) return null; } catch (_) { return null; }
      const row = document.createElement("p");
      const label = document.createElement("small");
      label.textContent = say("inbox.site_in_browser");
      const value = document.createElement("span");
      value.textContent = origin;
      value.dir = "auto";
      value.style.cssText = "display:block;unicode-bidi:isolate;overflow-wrap:anywhere";
      row.append(label, value);
      return row;
    }

    // An agent's plan in plain words, and below it the exact step that a yes
    // allows. Without plain words the exact step is all there is, and it is open.
    const EXACT_PLAN = /^(Step \d+|Gate preview|Binding sha256): /;
    function createPlanFacts(text) {
      const lines = text.split("\n");
      const plain = lines.filter((line) => !EXACT_PLAN.test(line));
      if (!plain.length) return createFactList(text);
      const list = createFactList(plain.join("\n"));
      const exact = document.createElement("details");
      exact.className = "entry-fact-details";
      const summary = document.createElement("summary");
      summary.textContent = lines.filter((line) => /^Step \d+: /.test(line)).length > 1 ? say("inbox.exact_steps") : say("inbox.exact_step");
      exact.append(summary, createFactList(lines.filter((line) => EXACT_PLAN.test(line)).join("\n")));
      list.append(exact);
      return list;
    }

    function createFactList(text) {
      const list = document.createElement("div");
      list.className = "entry-facts";
      for (const line of text.split("\n")) {
        const fact = /^([A-Z][A-Za-z0-9 -]{0,32}): (.*)$/.exec(line);
        if (!fact) {
          const note = document.createElement("p");
          note.className = "entry-fact-note";
          showOutsideText(note, line, line);
          list.append(note);
          continue;
        }
        const row = document.createElement("div");
        row.className = "entry-fact";
        const label = document.createElement("span");
        label.className = "entry-fact-label";
        label.textContent = `${fact[1]}: `;
        const value = document.createElement("span");
        value.className = "entry-fact-value";
        showOutsideText(value, fact[2], fact[2]);
        row.append(label, value);
        list.append(row);
      }
      return list;
    }

    // `asks` is false for a button that only shows more of its card.
    function createButton(label, onClick, className, asks = true) {
      const button = document.createElement("button");
      button.type = "button";
      button.className = "entry-action" + (className ? " " + className : "");
      button.textContent = label;
      button.addEventListener("click", () => {
        if (asks) forgetRefusal(button);
        Promise.resolve(onClick(button)).catch((error) => {
          setStatus(error.message || say("inbox.action_failed"));
          showRefusal(button);
        });
      });
      return button;
    }

    // The side panel has no status line, and the window cuts a long one. So the
    // answer to a button also stands right under the buttons of its card. A
    // refresh draws the cards again, so the answer is kept by its request.
    function showRefusal(button) {
      const id = button.closest?.(".entry-actions")?.dataset.entryId;
      const text = elements.statusText.textContent;
      if (!id || !text) return;
      state.refusals.set(id, text);
      const actions = [...document.querySelectorAll(".entry-actions")].find((node) => node.dataset.entryId === id);
      if (actions) placeRefusal(actions)?.scrollIntoView({ block: "nearest" });
      if (presentation === "question") tellHome({ state: "shown", height: questionHeight() });
    }

    // A card keeps its id when its request is decided. So the answer to an
    // earlier press goes when somebody presses again.
    function forgetRefusal(button) {
      const actions = button.closest?.(".entry-actions");
      if (!actions) return;
      state.refusals.delete(actions.dataset.entryId);
      actions.parentElement?.querySelector(".entry-refusal")?.remove();
    }

    function placeRefusal(actions) {
      const text = state.refusals.get(actions.dataset.entryId);
      if (!text || !actions.parentElement) return null;
      actions.parentElement.querySelector(".entry-refusal")?.remove();
      const note = document.createElement("p");
      note.className = "entry-refusal";
      note.setAttribute("role", "alert");
      note.textContent = text;
      actions.after(note);
      return note;
    }

    function createActionButton(label, actionId, className) {
      const button = createButton(label, () => runAction(actionId), className);
      button.dataset.actionId = actionId;
      return button;
    }

    // Home offers these for one folder or file of the person, when the owner
    // chose that answers to apps last, and the contacts when an app asks whom the
    // person means. Any other card has its two buttons.
    function lastingAnswers(entry) {
      const answers = entry?.kind === "capability_request" && Array.isArray(entry.answers) ? entry.answers : [];
      const known = answers.filter((answer) => typeof answer?.label === "string"
        && /^capability-(?:(?:always|once|deny)-request:[0-9a-zA-Z-]+|person-request:[0-9a-zA-Z-]+:[0-9a-f]{32})$/.test(answer?.action_id || ""));
      return known.length === answers.length ? known : [];
    }

    async function runAction(actionId) {
      setButtonsDisabled(true);
      try {
        const outcome = await inboxAction(actionId);
        if (actionId.startsWith("wallet-reject-request:")) {
          const id = "wallet-approval-request:" + actionId.slice("wallet-reject-request:".length);
          const entry = state.entries.find(e => e.id === id);
          if (entry) {
            const message = outcome.message?.startsWith("Request dismissed.")
              ? say("inbox.request_dismissed_this_does_not_cancel_the") : say("inbox.request_rejected");
            state.walletAcknowledgement = { ...entry, read: true, severity: "info", action_ref: null, localAcknowledgement: message };
            state.walletDecisions.add(id);
            state.focusWalletAcknowledgement = true;
            state.entries = state.entries.filter(e => e.id !== id);
            state.selectedId = "";
            state.requestedSelectionId = "";
            renderInbox();
          }
        }
        await loadInbox();
        if (actionId.startsWith("wallet-reject-request:") && !state.walletAcknowledgement) {
          setStatus(outcome.message || say("inbox.request_rejected"));
        }
      } catch (error) {
        if (error && error.status === 503) {
          try {
            await loadInbox();
          } catch (_) {
          }
        }
        throw error;
      } finally {
        setButtonsDisabled(false);
      }
    }

    async function approveCustodyRequest(button, entry) {
      const request = custodyStepUpRequest(entry);
      if (!request) {
        return;
      }
      setButtonsDisabled(true);
      button.disabled = true;
      setStatus(say("inbox.confirm_with_your_passkey_to_approve_this"));
      try {
        // The passkey signs exactly the object the card shows, and the
        // Runtime compares it with its own record before spending it.
        const stepUpToken = await requestPasskeyStepUp("custody.node_request.approve", request);
        const outcome = await inboxAction("custody-approve-request:" + request.request_id, {
          step_up_token: stepUpToken,
          step_up_request: request,
        });
        await loadInbox();
        notifyHome();
        // Runtime's own copy; it names the owner, so it is shown as text.
        elements.statusText.textContent = typeof outcome?.message === "string" && outcome.message.trim()
          ? say.again(outcome.message.trim()) : say("inbox.custody_request_approved");
      } catch (error) {
        // A refused request shows as it now stands before the reason.
        if (error && error.code) {
          await loadInbox().catch(() => {});
        }
        throw error;
      } finally {
        setButtonsDisabled(false);
      }
    }

    async function approveInspectRequest(button, requestId) {
      if (!requestId) {
        return;
      }
      setButtonsDisabled(true);
      button.disabled = true;
      setStatus(say("inbox.confirm_with_your_passkey_to_approve_this_2"));
      try {
        const stepUpToken = await requestPasskeyStepUp("inspect.approve", {
          request_id: requestId,
        });
        const outcome = await inboxAction("inspect-approve-request:" + requestId, {
          step_up_token: stepUpToken,
        });
        requireInspectActionResult(outcome, requestId, "completed");
        setStatus(say("inbox.system_action_approved"));
        await loadInbox();
        notifyHome();
      } finally {
        setButtonsDisabled(false);
      }
    }

    async function denyInspectRequest(requestId) {
      if (!requestId) {
        return;
      }
      setButtonsDisabled(true);
      try {
        const outcome = await inboxAction("inspect-deny-request:" + requestId);
        requireInspectActionResult(outcome, requestId, "denied");
        setStatus(say("inbox.system_action_denied"));
        await loadInbox();
        notifyHome();
      } finally {
        setButtonsDisabled(false);
      }
    }

    function isPlanBinding(binding) {
      return Boolean(binding) && binding.schema === "elastos.esp.request-binding/v1"
        && typeof binding.request_id === "string" && Boolean(binding.request_id)
        && typeof binding.sha256 === "string" && binding.sha256.length === 64;
    }

    async function approveAgentPlan(requestId, binding) {
      if (!requestId || !isPlanBinding(binding) || binding.request_id !== requestId) {
        throw new Error(say.english("inbox.this_agent_plan_card_has_no_exact_binding_to"));
      }
      await sendPlanApproval("agent-plan-approve-request:" + requestId, binding, { request_id: requestId });
    }

    // One passkey for every step that this card shows, and for no other.
    async function approveWholeAgentPlan(requestId, bindings) {
      if (!requestId || !bindings.every(isPlanBinding) || bindings[0].request_id !== requestId) {
        throw new Error(say.english("inbox.this_agent_plan_card_has_no_exact_binding_to"));
      }
      await sendPlanApproval("agent-plan-approve-all:" + requestId, bindings, {
        request_id: requestId,
        steps: bindings.map((binding) => binding.request_id),
      });
    }

    async function sendPlanApproval(actionId, binding, passkeyRequest) {
      setButtonsDisabled(true);
      try {
        const stepUpToken = await requestPasskeyStepUp("agent_plan.approve", passkeyRequest);
        const outcome = await inboxAction(actionId, {
          request_binding: binding,
          step_up_token: stepUpToken,
        });
        await loadInbox();
        setStatus(outcome.message || say("inbox.agent_plan_approved"));
        notifyHome();
      } finally {
        setButtonsDisabled(false);
      }
    }

    function requireInspectActionResult(outcome, requestId, expectedStatus) {
      const result = outcome && outcome.result;
      const binding = result && result.request_binding;
      if (
        !result ||
        result.schema !== "elastos.inspect.action-result/v1" ||
        result.status !== expectedStatus ||
        result.request_id !== requestId ||
        !binding ||
        binding.schema !== "elastos.esp.request-binding/v1" ||
        binding.request_id !== requestId ||
        typeof binding.principal !== "string" || !binding.principal ||
        typeof binding.capsule !== "string" || !binding.capsule ||
        binding.interface !== null ||
        typeof binding.method !== "string" || !binding.method ||
        !Array.isArray(binding.resources) ||
        typeof binding.sha256 !== "string" || !binding.sha256 ||
        typeof binding.bytes !== "number"
      ) {
        throw new Error(say.english("inbox.runtime_did_not_return_the_exact_system"));
      }
      if (expectedStatus === "denied") {
        if (result.dispatch_result != null) {
          throw new Error(say.english("inbox.denied_system_action_returned_an_unexpected"));
        }
        return result;
      }
      const dispatch = result.dispatch_result;
      const provider = dispatch && dispatch.provider_response;
      const transfer = provider && provider._runtime_transfer;
      if (
        !dispatch ||
        dispatch.schema !== "elastos.inspect.dispatch-result/v1" ||
        !sameInspectRequestBinding(dispatch.request_binding, binding) ||
        dispatch.id !== binding.capsule ||
        dispatch.operation !== binding.method ||
        !provider || provider.status !== "ok" ||
        !transfer ||
        transfer.schema !== "elastos.provider.transfer/v1" ||
        transfer.source !== "inspect" ||
        transfer.target !== dispatch.target ||
        transfer.op !== binding.method ||
        transfer.status !== "completed"
      ) {
        throw new Error(say.english("inbox.runtime_returned_an_unrelated_system_action"));
      }
      return result;
    }

    function sameInspectRequestBinding(left, right) {
      return Boolean(
        left && right &&
        left.schema === right.schema &&
        left.request_id === right.request_id &&
        left.principal === right.principal &&
        left.capsule === right.capsule &&
        left.interface === right.interface &&
        left.method === right.method &&
        JSON.stringify(left.resources) === JSON.stringify(right.resources) &&
        left.sha256 === right.sha256 &&
        left.bytes === right.bytes &&
        left.truncated === right.truncated &&
        canonicalInboxJson(left.preview) === canonicalInboxJson(right.preview)
      );
    }

    function canonicalInboxJson(value) {
      if (Array.isArray(value)) {
        return "[" + value.map(canonicalInboxJson).join(",") + "]";
      }
      if (value && typeof value === "object") {
        return "{" + Object.keys(value).sort().map((key) =>
          JSON.stringify(key) + ":" + canonicalInboxJson(value[key])
        ).join(",") + "}";
      }
      return JSON.stringify(value);
    }

    function setButtonsDisabled(disabled) {
      for (const container of [elements.entryRows, elements.entryDetail, elements.question]) {
        for (const button of container.querySelectorAll("button")) {
          button.disabled = disabled;
        }
      }
      elements.refresh.disabled = disabled;
    }

    function openSource(sourceApp, query = {}) {
      const target = typeof sourceApp === "string" ? sourceApp.trim() : "";
      if (!target || !homeParentOrigin || !window.top || window.top === window) {
        return;
      }
      window.top.postMessage({
        type: "home:open-target",
        target,
        query,
        homeToken: state.homeToken,
      }, homeParentOrigin);
    }

    function markVisibleRead() {
      // One question alone shows none of the other messages.
      if (!state.onScreen || presentation === "question") return;
      // What the filter hides was not seen.
      const unread = filteredEntries()
        .filter((entry) => entry && entry.id && !entry.read && !state.markingRead.has(shownEntry(entry))
          && entry.kind !== "wallet_approval_request"
          && entry.kind !== "app_update_request"
          && entry.kind !== "browser_internet_request"
          && entry.kind !== "walletconnect_internet_request"
          && entry.kind !== "contact_request" && entry.kind !== "service_access_request"
          && !isCustodyRequest(entry));
      for (const shown of unread) {
        const key = shownEntry(shown);
        state.markingRead.add(key);
        inboxAction("notification-read:" + shown.id, {}, AbortSignal.timeout(READ_WAIT_MS)).then(() => {
          for (const entry of state.entries) if (shownEntry(entry) === key) entry.read = true;
          // Answers that come together are drawn once.
          clearTimeout(state.readDrawing);
          state.readDrawing = setTimeout(() => { renderInbox(); notifyHome(); }, 30);
        }, () => {}).finally(() => state.markingRead.delete(key));
      }
    }

    // A chat keeps one entry, and each new message gives it a later time.
    function shownEntry(entry) {
      return entry?.id + " " + entry?.created_at;
    }

    function formatInboxTime(createdAt, kind) {
      if (kind === "home_update_available") {
        return new Intl.DateTimeFormat(elastosWords.locale(), { year: "numeric", month: "short", day: "numeric", hour: "numeric", minute: "2-digit" })
          .format(new Date(Number(createdAt) * 1000));
      }
      const ageSeconds = Math.max(0, Math.floor(Date.now() / 1000) - Number(createdAt || 0));
      if (ageSeconds < 60) {
        return say("inbox.just_now");
      }
      if (ageSeconds < 3600) {
        return say("inbox.floor_m_ago", { floor: Math.floor(ageSeconds / 60) });
      }
      if (ageSeconds < 86400) {
        return say("inbox.floor_h_ago", { floor: Math.floor(ageSeconds / 3600) });
      }
      return new Intl.DateTimeFormat(elastosWords.locale(), {
        month: "short",
        day: "numeric",
        hour: "numeric",
        minute: "2-digit",
      }).format(new Date(Number(createdAt) * 1000));
    }

    elements.refresh.addEventListener("click", () => {
      triggerRefresh().catch(() => {});
    });

    for (const button of elements.filterButtons) {
      button.addEventListener("click", () => {
        setFilter(button.dataset.filter);
      });
    }

    elements.entryRows.addEventListener("keydown", (event) => {
      if (presentation === "rail" || !["ArrowDown", "ArrowUp", "Home", "End"].includes(event.key)) {
        return;
      }
      const entries = filteredEntries();
      if (!entries.length) {
        return;
      }
      const currentIndex = entries.findIndex((entry) => entryId(entry) === state.selectedId);
      const index = currentIndex >= 0 ? currentIndex : 0;
      let next = index;
      if (event.key === "ArrowDown") {
        next = Math.min(entries.length - 1, index + 1);
      } else if (event.key === "ArrowUp") {
        next = Math.max(0, index - 1);
      } else if (event.key === "Home") {
        next = 0;
      } else {
        next = entries.length - 1;
      }
      if (next === index) {
        return;
      }
      event.preventDefault();
      state.requestedSelectionId = "";
      state.selectedId = entryId(entries[next]);
      renderInbox();
      const rows = elements.entryRows.querySelectorAll(".entry-row");
      rows[next]?.focus();
    });

    function triggerRefresh() {
      setButtonsDisabled(true);
      return requestInboxRefresh()
        .catch((error) => setStatus(error.message || say("inbox.could_not_refresh")))
        .finally(() => setButtonsDisabled(false));
    }

    if (!state.homeToken) {
      showLocked();
    } else {
      showInbox();
      requestInboxRefresh().catch(() => {
        // Without an answer from Home there is nothing to show in its place.
        if (presentation === "question" && !asked.drawn) tellHome({ state: "failed" });
      });
      window.addEventListener("message", onRuntimeEvents);
      window.setInterval(() => {
        if (document.hidden) {
          return;
        }
        requestInboxRefresh().catch(() => {});
      }, INBOX_SAFETY_REFRESH_MS);
      document.addEventListener("visibilitychange", () => {
        if (document.hidden) {
          return;
        }
        requestInboxRefresh().catch(() => {});
      });
    }
