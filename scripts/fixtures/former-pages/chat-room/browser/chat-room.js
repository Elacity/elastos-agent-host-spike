    import { createHomeNavigationClient } from "/apps/home/home-navigation-client.js";
    import {
      createHomeClipboardClient,
    } from "/apps/home/home-clipboard-client.js?v=home-20261227a";
    import init from "./chat_room_ui.js?v=chat-room-ui-20261230a";

    // chat_room_ui writes English; Home's words say it in the person's language.
    // What people wrote, and their names, stay.
    elastosWords.follow(document.body, "chat-ui", ".message-body:not(.system-body), .message-sender-link, "
      + ".participant-name, .participant-card-name, .conversation-choice-name, .browser-access-request-name, "
      + ".node-row-name, .link-title, .link-detail, .attachment-name, .message-link");

    const chatLaunchParams = new URLSearchParams(window.location.search);
    let chatHomeToken = new URLSearchParams(window.location.hash.replace(/^#/, "")).get("home_token") || "";
    if (chatHomeToken) {
      const homeNavigation = createHomeNavigationClient({ homeToken: chatHomeToken,
        homeOrigin: chatLaunchParams.get("home_origin") || "", target: "chat-room",
        onHomeToken(token) {
          homeClipboard.setHomeToken(token);
          chatHomeToken = token;
          window.dispatchEvent(new Event("elastos-chat-authority-renewed"));
        } });
      globalThis.elastosChatNavigation = (query) => {
        homeNavigation.setQuery(query);
      };
      const clipboardOptions = () => ({
        targetId: "chat-room",
        homeOrigin: chatLaunchParams.get("home_origin") || "",
        homeToken: chatHomeToken,
      });
      const homeClipboard = createHomeClipboardClient(clipboardOptions());
      homeClipboard.start();
      globalThis.elastosChatCopyInvite = (text) => homeClipboard.writeText(text, {
        purpose: "conversation.invite",
      });
      globalThis.elastosChatCopyProfileId = (text) => homeClipboard.writeText(text, {
        purpose: "profile.id",
      });
      globalThis.elastosChatHomeToken = () => chatHomeToken;
      globalThis.elastosChatReconnect = () => homeNavigation.renewAuthority();
      init({
        module_or_path: new URL("./chat_room_ui_bg.wasm?v=chat-room-ui-20261230a", import.meta.url),
      });
    }
