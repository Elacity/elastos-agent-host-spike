    (function () {
      const launchParams = new URLSearchParams(window.location.search);
      let homeToken = new URLSearchParams(window.location.hash.replace(/^#/, "")).get("home_token") || "";
      const homeParentOrigin = launchParams.get("home_origin") || "";
      const participantToggle = document.getElementById("participant-toggle");
      const roomAccessToggle = document.getElementById("room-access-toggle");
      const composerForm = document.getElementById("composer-form");
      const composerField = composerForm?.querySelector(".composer-field") || null;
      const messageInput = document.getElementById("message-input");
      const sendButton = document.getElementById("send-button");
      const communityStatus = document.getElementById("community-status");
      const messageList = document.getElementById("message-list");
      const conversationSelector = document.getElementById("conversation-selector");
      const newestMessage = document.getElementById("newest-message");
      let drawnConversation = "";
      let drawnMessages = null;
      let homeReadySent = false;
      let lastMenuManifest = "";

      // Runtime supplies the state; this bridge only renders its controls.
      globalThis.elastosChatRenderCommunity = (state, sharedSelected, baseSendEnabled, detail) => {
        const labels = {
          not_joined: "Community not joined",
          left: "Left Community",
          reconnecting: "Reconnecting to Community…",
          starting: "Connecting to Community…",
          waiting_for_peers: "Community is waiting for another Home.",
          live: "Community live",
        };
        if (communityStatus) {
          communityStatus.dataset.state = state;
          // Only a Home without a way to other people gives a reason here. chat-view.js offers no invite then.
          communityStatus.dataset.alone = String(state === "not_joined" && Boolean(detail));
          communityStatus.textContent = ((state === "not_joined" || state === "reconnecting" || state === "starting" || state === "waiting_for_peers") && detail) || labels[state];
          communityStatus.hidden = state === "live";
        }
        if (sharedSelected) {
          const disabled = !baseSendEnabled || state !== "live";
          if (messageInput) messageInput.disabled = disabled;
          if (sendButton) sendButton.disabled = disabled;
        }
      };

      function canUseAccessSettings() {
        return !!roomAccessToggle && !roomAccessToggle.hidden && !roomAccessToggle.disabled;
      }

      function currentMenuManifest() {
        const viewItems = [
          { label: "People", cmd: "view-people" },
        ];
        if (canUseAccessSettings()) {
          viewItems.push({ label: "Access Settings", cmd: "view-access-settings" });
        }
        return {
          type: "home:menu-manifest",
          homeToken,
          menus: [
            {
              title: "File",
              items: [
                { label: "Close Window", cmd: "__close-window" },
              ],
            },
            {
              title: "View",
              items: viewItems,
            },
          ],
        };
      }

      function announceHomeChrome() {
        if (!homeToken || !homeParentOrigin || window.top === window) {
          return;
        }
        if (!homeReadySent) {
          window.top.postMessage({ type: "home:app-ready", homeToken }, homeParentOrigin);
          homeReadySent = true;
        }
        const manifest = currentMenuManifest();
        const nextMenuManifest = JSON.stringify(manifest);
        if (nextMenuManifest === lastMenuManifest) {
          return;
        }
        lastMenuManifest = nextMenuManifest;
        window.top.postMessage(manifest, homeParentOrigin);
      }

      // The list is drawn anew at every update, so this line of its own is read
      // out instead: once for a message of somebody else that has arrived, and
      // never for what a conversation held when it was opened.
      function sayNewestMessage() {
        const conversation = conversationSelector
          ?.querySelector('[data-conversation-choice][aria-current="true"]')?.dataset.conversationChoice || "";
        const messages = [...messageList.querySelectorAll(".message")];
        const id = (message) => message.dataset.directMessageId || message.dataset.seq;
        const before = conversation === drawnConversation ? drawnMessages : null;
        drawnConversation = conversation;
        // Until Chat knows what a conversation holds, the list stands without
        // even "No messages yet."
        drawnMessages = messageList.childElementCount ? new Set(messages.map(id)) : before;
        if (!before) {
          return;
        }
        const firstKnown = messages.findIndex((message) => before.has(id(message)));
        const message = messages.slice(Math.max(firstKnown, 0))
          .filter((entry) => !before.has(id(entry)) && !entry.classList.contains("self-message")).pop();
        if (!message) {
          return;
        }
        const body = message.querySelector(".message-body");
        const text = (body?.querySelector(".attachment-name, .link-title") || body)?.textContent || "";
        // Home's own notes name the person in their text.
        newestMessage.textContent = message.classList.contains("system-message")
          ? text
          : `${message.querySelector(".message-meta span")?.textContent}: ${text}`;
      }

      function syncComposerPresentation() {
        if (!messageInput || !composerField) {
          return;
        }
        const lineHeight = Number.parseFloat(globalThis.getComputedStyle(messageInput).lineHeight) || 0;
        messageInput.style.height = "auto";
        const nextHeight = Math.min(messageInput.scrollHeight || 0, 132);
        if (nextHeight > 0) {
          messageInput.style.height = `${nextHeight}px`;
        }
        composerField.dataset.multiline = (
          messageInput.value.includes("\n") || nextHeight > lineHeight * 2
        ) ? "true" : "false";
      }

      function isTrustedHomeMenuEvent(event) {
        return event.origin === "null" && event.source === window.parent;
      }

      // Home asks an already open Chat window to show a conversation, for
      // example People's Message, instead of opening another window.
      function openRequestedConversation(message) {
        const query = message.query;
        if (Object.keys(message).sort().join(",") !== "homeToken,query,type"
          || !homeToken || message.homeToken !== homeToken
          || !query || typeof query !== "object" || Array.isArray(query)
          || Object.keys(query).join(",") !== "conversation_id"
          || typeof query.conversation_id !== "string" || !query.conversation_id
          || query.conversation_id.length > 512) {
          return;
        }
        window.dispatchEvent(new CustomEvent("elastos-chat-open-conversation", {
          detail: query.conversation_id,
        }));
      }

      function clickExistingControl(id) {
        const node = document.getElementById(id);
        if (node instanceof HTMLElement) {
          node.click();
        }
      }

      // Chat calls this after it sets the composer text itself (clearing a
      // sent message, restoring a draft, inserting an emoji); those writes
      // raise no input event.
      globalThis.elastosChatSyncComposer = syncComposerPresentation;

      announceHomeChrome();
      syncComposerPresentation();

      window.addEventListener("elastos-chat-authority-renewed", () => {
        homeToken = globalThis.elastosChatHomeToken();
        homeReadySent = false;
        lastMenuManifest = "";
        announceHomeChrome();
      });

      if (messageInput) {
        messageInput.addEventListener("input", syncComposerPresentation);
      }

      // Until the shell names the form factor, the device screen stands in for
      // it: this window's own width is the app window, not the device. Same
      // 640 px phone class as the Home shell.
      function isPhone() {
        const named = document.documentElement.dataset.elFormFactor;
        if (named) {
          return named === "phone";
        }
        const screen = window.screen || {};
        const coarse = Boolean(window.matchMedia?.("(pointer: coarse)")?.matches
          || window.matchMedia?.("(hover: none)")?.matches);
        return screen.width <= 640 || (coarse && screen.height <= 640);
      }

      if (messageInput && composerForm) {
        messageInput.addEventListener("keydown", (event) => {
          // 229: Safari reports an IME's confirming Enter without isComposing.
          if (event.key !== "Enter" || event.shiftKey || event.altKey || event.ctrlKey || event.metaKey
            || event.isComposing || event.keyCode === 229) {
            return;
          }
          // A phone keyboard's Return adds a line; Send sends.
          if (isPhone()) {
            return;
          }
          event.preventDefault();
          const sendButton = document.getElementById("send-button");
          if (sendButton instanceof HTMLButtonElement && !sendButton.disabled) {
            composerForm.requestSubmit(sendButton);
          }
        });
      }

      if (roomAccessToggle) {
        new MutationObserver(() => {
          announceHomeChrome();
        }).observe(roomAccessToggle, {
          attributes: true,
          attributeFilter: ["hidden", "disabled"],
        });
      }

      if (messageList && newestMessage) {
        new MutationObserver(sayNewestMessage).observe(messageList, { childList: true });
      }

      window.addEventListener("message", (event) => {
        if (!isTrustedHomeMenuEvent(event)) {
          return;
        }
        const message = event.data;
        if (message?.type === "elastos.chat.navigate/v1") {
          openRequestedConversation(message);
          return;
        }
        if (message?.type !== "elastos:menu-command" || typeof message.cmd !== "string") {
          return;
        }
        if (message.cmd === "view-people") {
          clickExistingControl("participant-toggle");
          return;
        }
        if (message.cmd === "view-access-settings" && canUseAccessSettings()) {
          clickExistingControl("room-access-toggle");
        }
      });
    })();
