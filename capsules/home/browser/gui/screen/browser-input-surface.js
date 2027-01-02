import "./words.js";
const WHEEL_FLUSH_MS = 80;
const MOUSE_DRAG_THRESHOLD_PX = 4;

export function plainTextFromClipboardEvent(event) {
  const clipboardData = event?.clipboardData;
  if (!clipboardData || typeof clipboardData.getData !== "function") {
    return "";
  }
  const types = Array.from(clipboardData.types || []);
  if (!types.includes("text/plain")) {
    return "";
  }
  const text = clipboardData.getData("text/plain");
  return typeof text === "string" ? text : "";
}

// A word that is being composed stands in the hidden field until it is
// finished. Emptying the field would end the word, so it keeps its text then.
const composingFields = new WeakSet();

export function focusKeyboardField(field) {
  field.focus({ preventScroll: true });
  if (typeof field.value === "string" && !composingFields.has(field)) {
    field.value = "";
    field.setSelectionRange?.(0, 0);
  }
}

export function bindBrowserInputSurface({
  copyRemoteClipboardToHost,
  friendlyOpenError,
  getCurrentPage,
  getInputOwner,
  sameInputOwner,
  getCurrentView,
  inputBlocked = () => false,
  keyboardCapture,
  leavePage = () => {},
  pasteHostClipboardIntoRemote,
  readHostClipboardText,
  remoteVideo,
  renderPanel,
  releaseDragButton,
  sendBrowserInput,
  showStatus,
  streamsPointerDrag = () => false,
  unlockRemoteAudioFromGesture,
  // Beside other apps in one document: which element's keys are the page's,
  // who takes what a phone's keyboard writes, and when all this ends.
  keyScope = null,
  takesText = false,
  signal = undefined,
  requestAnimationFrameFn = globalThis.requestAnimationFrame?.bind(globalThis),
  cancelAnimationFrameFn = globalThis.cancelAnimationFrame?.bind(globalThis),
  // On a Mac, Option writes characters: "@" is Option+L on a German keyboard.
  optionWritesText = /^(Mac|iP)/.test(globalThis.navigator?.platform || ""),
}) {
  let wheelTimer = 0;
  let wheelDelta = { x: 0, y: 0 };
  let touchPanState = null;
  let mouseDragState = null;
  let suppressSyntheticClickUntil = 0;
  let afterDeadKey = false;
  const hostModifierState = {
    control: false,
    meta: false,
  };

  function focusKeyboardCapture() {
    const target = keyboardCapture || renderPanel;
    // Somebody else takes what is written there, so nothing in it is cleared.
    if (takesText) target.focus({ preventScroll: true });
    else focusKeyboardField(target);
  }

  // The character that a key press writes, or "" for a shortcut.
  function writtenCharacter(event) {
    if (typeof event.key !== "string" || [...event.key].length !== 1 || event.metaKey) {
      return "";
    }
    if (optionWritesText) return event.ctrlKey ? "" : event.key;
    if ((!event.ctrlKey && !event.altKey) || event.getModifierState?.("AltGraph")) {
      return event.key;
    }
    // Windows can report AltGr as Control with Alt. A shortcut has a letter or a digit.
    return event.ctrlKey && event.altKey && !/^[a-z0-9 ]$/i.test(event.key) ? event.key : "";
  }

  function sendText(text, event) {
    // Keep the ordered text request for older engines. Only a physical key
    // can add a press. Option and AltGr produce text on the host.
    const input = { type: "paste_text", text };
    if (event?.code && event.code.length <= 16 && !event.altKey && !event.ctrlKey &&
        !event.getModifierState?.("AltGraph") && text.length === 1 && !/\p{Extended_Pictographic}/u.test(text)) {
      input.press = { code: event.code, shift: Boolean(event.shiftKey), repeat: Boolean(event.repeat) };
    }
    sendBrowserInput(input, { history: "replace" }).catch((error) => {
      showStatus(friendlyOpenError(error), { sticky: true });
    });
  }

  function isAddressInputTarget(target) {
    return Boolean(
      target &&
        (target.closest?.("#browser-form") ||
          target.closest?.("#browser-settings-panel") ||
          target.closest?.("#browser-page-question") ||
          target.id === "browser-settings" ||
          target.id === "browser-exit" ||
          target.classList?.contains("browser-exit-select") ||
          target.id === "browser-url" ||
          target.classList?.contains("browser-address")),
    );
  }

  function updateHostModifierState(event, pressed) {
    if (event.key === "Control" || event.code === "ControlLeft" || event.code === "ControlRight") {
      hostModifierState.control = pressed;
    }
    if (event.key === "Meta" || event.code === "MetaLeft" || event.code === "MetaRight") {
      hostModifierState.meta = pressed;
    }
  }

  function isPasteChord(event) {
    if (event.altKey) {
      return false;
    }
    const modifier =
      event.ctrlKey ||
      event.metaKey ||
      event.getModifierState?.("Control") ||
      event.getModifierState?.("Meta") ||
      hostModifierState.control ||
      hostModifierState.meta;
    return Boolean(
      modifier && (event.key?.toLowerCase?.() === "v" || event.code === "KeyV"),
    );
  }

  function pasteFromHostClipboard() {
    readHostClipboardText()
      .then((text) => pasteHostClipboardIntoRemote(text))
      .catch(() => {
        showStatus(say("browser.clipboard_paste_was_cancelled_or_unavailable"), {
          sticky: true,
        });
      });
  }

  function handlePasteChord(event) {
    if (!getCurrentPage() || isAddressInputTarget(event.target) || !isPasteChord(event)) {
      return false;
    }
    // The browser's own paste follows, with the text in its event.
    if (!readHostClipboardText) return false;
    unlockRemoteAudioFromGesture();
    event.preventDefault();
    event.stopPropagation();
    pasteFromHostClipboard();
    return true;
  }

  function browserPointFromEvent(event, clampToMedia = false) {
    if (inputBlocked()) return null;
    const target = remoteVideo;
    if (!target || target.hidden) {
      return null;
    }
    const rect = target.getBoundingClientRect();
    const view = getCurrentView() || {};
    const width = Number(target.videoWidth || view.width || rect.width);
    const height = Number(target.videoHeight || view.height || rect.height);
    const contentRect = browserMediaContentRect(target, width, height);
    if (!contentRect) {
      return null;
    }
    const x = ((event.clientX - contentRect.left) / contentRect.width) * width;
    const y = ((event.clientY - contentRect.top) / contentRect.height) * height;
    if (!clampToMedia && (x < 0 || y < 0 || x > width || y > height)) {
      return null;
    }
    return {
      x: Math.max(0, Math.min(width - 1, Math.floor(x))),
      y: Math.max(0, Math.min(height - 1, Math.floor(y))),
    };
  }

  function browserMediaContentRect(target, mediaWidth, mediaHeight) {
    const rect = target.getBoundingClientRect();
    if (rect.width <= 0 || rect.height <= 0) {
      return null;
    }
    const objectFit =
      target.ownerDocument?.defaultView?.getComputedStyle?.(target)?.objectFit ||
      "";
    if (objectFit === "fill") {
      return {
        left: rect.left,
        top: rect.top,
        width: rect.width,
        height: rect.height,
      };
    }
    if (
      !Number.isFinite(mediaWidth) ||
      !Number.isFinite(mediaHeight) ||
      mediaWidth <= 0 ||
      mediaHeight <= 0
    ) {
      return {
        left: rect.left,
        top: rect.top,
        width: rect.width,
        height: rect.height,
      };
    }
    const elementRatio = rect.width / rect.height;
    const mediaRatio = mediaWidth / mediaHeight;
    if (Math.abs(elementRatio - mediaRatio) < 0.001) {
      return {
        left: rect.left,
        top: rect.top,
        width: rect.width,
        height: rect.height,
      };
    }
    if (elementRatio > mediaRatio) {
      const height = rect.height;
      const width = height * mediaRatio;
      return {
        left: rect.left + (rect.width - width) / 2,
        top: rect.top,
        width,
        height,
      };
    }
    const width = rect.width;
    const height = width / mediaRatio;
    return {
      left: rect.left,
      top: rect.top + (rect.height - height) / 2,
      width,
      height,
    };
  }

  function sendClickFromEvent(event) {
    unlockRemoteAudioFromGesture();
    const point = browserPointFromEvent(event);
    if (!point) {
      return;
    }
    event.preventDefault();
    focusKeyboardCapture();
    sendBrowserInput(
      { type: "click", x: point.x, y: point.y },
      { history: "push" },
    ).catch((error) => {
      showStatus(friendlyOpenError(error), { sticky: true });
    });
  }

  function isMediaClickTarget(target) {
    return Boolean(
      target &&
        remoteVideo &&
        (target === remoteVideo || remoteVideo.contains?.(target)),
    );
  }

  function queueWheelInput(point, deltaX, deltaY) {
    if (inputBlocked()) return;
    wheelDelta.x += deltaX;
    wheelDelta.y += deltaY;
    window.clearTimeout(wheelTimer);
    wheelTimer = window.setTimeout(() => {
      const delta = wheelDelta;
      wheelDelta = { x: 0, y: 0 };
      if (inputBlocked()) return;
      sendBrowserInput(
        {
          type: "wheel",
          x: point?.x,
          y: point?.y,
          delta_x: delta.x,
          delta_y: delta.y,
        },
        { history: "replace" },
      ).catch((error) =>
        showStatus(friendlyOpenError(error), { sticky: true }),
      );
    }, WHEEL_FLUSH_MS);
  }

  remoteVideo.addEventListener("click", (event) => {
    if (performance.now() < suppressSyntheticClickUntil) {
      event.preventDefault();
      return;
    }
    event.stopPropagation();
    sendClickFromEvent(event);
  });

  renderPanel.addEventListener("click", (event) => {
    if (performance.now() < suppressSyntheticClickUntil) {
      event.preventDefault();
      return;
    }
    if (isMediaClickTarget(event.target)) {
      return;
    }
    sendClickFromEvent(event);
  });

  renderPanel.addEventListener("pointerdown", unlockRemoteAudioFromGesture, {
    passive: true,
  });
  renderPanel.addEventListener(
    "pointerdown",
    (event) => {
      if (event.pointerType !== "touch" && event.pointerType !== "pen") {
        return;
      }
      if (!getCurrentPage()) {
        return;
      }
      event.preventDefault();
      focusKeyboardCapture();
      touchPanState = {
        pointerId: event.pointerId,
        x: event.clientX,
        y: event.clientY,
        moved: false,
      };
      renderPanel.setPointerCapture?.(event.pointerId);
    },
    { passive: false },
  );

  renderPanel.addEventListener(
    "pointermove",
    (event) => {
      if (
        !touchPanState ||
        event.pointerId !== touchPanState.pointerId ||
        !getCurrentPage()
      ) {
        return;
      }
      event.preventDefault();
      const dx = touchPanState.x - event.clientX;
      const dy = touchPanState.y - event.clientY;
      if (Math.abs(dx) < 1 && Math.abs(dy) < 1) {
        return;
      }
      touchPanState.x = event.clientX;
      touchPanState.y = event.clientY;
      touchPanState.moved = true;
      queueWheelInput(browserPointFromEvent(event), dx, dy);
    },
    { passive: false },
  );

  renderPanel.addEventListener(
    "pointerup",
    (event) => {
      if (!touchPanState || event.pointerId !== touchPanState.pointerId) {
        return;
      }
      event.preventDefault();
      renderPanel.releasePointerCapture?.(event.pointerId);
      const moved = touchPanState.moved;
      touchPanState = null;
      suppressSyntheticClickUntil = performance.now() + 700;
      if (!moved) {
        sendClickFromEvent(event);
      }
    },
    { passive: false },
  );

  renderPanel.addEventListener("pointercancel", (event) => {
    if (touchPanState?.pointerId === event.pointerId) {
      touchPanState = null;
    }
  });

  function sendMouseMove(state, point) {
    sendBrowserInput(
      { type: "mouse", x: point.x, y: point.y, buttons: 1 },
      // The release goes straight to the channel; moves of an ended drag
      // still waiting in the queue must not press the button again.
      { history: "replace", isStale: () => state.ended },
    ).catch((error) => {
      showStatus(friendlyOpenError(error), { sticky: true });
    });
  }

  // A drag belongs to the page it started on. Once that page is replaced the
  // drag ends; nothing more is sent for it to the replacement.
  function dragOwnerChanged(state) {
    return !sameInputOwner(getInputOwner(), state.owner);
  }

  function flushMouseDragMove() {
    if (!mouseDragState) {
      return;
    }
    mouseDragState.frame = 0;
    if (dragOwnerChanged(mouseDragState)) {
      finishMouseDrag(null);
      return;
    }
    const point = mouseDragState.pendingPoint;
    mouseDragState.pendingPoint = null;
    // A move held by the frame fence is dropped; the release still follows.
    if (point && !inputBlocked()) {
      mouseDragState.lastPoint = point;
      sendMouseMove(mouseDragState, point);
    }
  }

  function finishMouseDrag(event) {
    const state = mouseDragState;
    mouseDragState = null;
    if (!state?.dragging) {
      // A drag refused by the frame fence pressed nothing; its click is not a press either.
      if (state?.refused) suppressSyntheticClickUntil = performance.now() + 700;
      return false;
    }
    state.ended = true;
    if (state.frame) {
      cancelAnimationFrameFn?.(state.frame);
    }
    if (renderPanel.hasPointerCapture?.(state.pointerId)) {
      renderPanel.releasePointerCapture?.(state.pointerId);
    }
    const point =
      (event && browserPointFromEvent(event, true)) ||
      state.pendingPoint ||
      state.lastPoint;
    try {
      releaseDragButton({ type: "mouse", x: point.x, y: point.y, buttons: 0 }, state.owner);
    } catch (error) {
      showStatus(friendlyOpenError(error), { sticky: true });
    }
    suppressSyntheticClickUntil = performance.now() + 700;
    return true;
  }

  // A mouse press without movement stays the Runtime click (its completion
  // orders following text). Movement past the threshold becomes a held-button
  // drag over the Selkies datachannel, so the guest can select text.
  renderPanel.addEventListener("pointerdown", (event) => {
    if (event.pointerType === "mouse") {
      // A drag suppresses only its own trailing click, not the next press.
      suppressSyntheticClickUntil = 0;
    }
    if (
      event.pointerType !== "mouse" ||
      event.button !== 0 ||
      !getCurrentPage() ||
      !streamsPointerDrag()
    ) {
      return;
    }
    const start = browserPointFromEvent(event);
    if (!start) {
      return;
    }
    mouseDragState = {
      pointerId: event.pointerId,
      owner: getInputOwner(),
      clientX: event.clientX,
      clientY: event.clientY,
      start,
      lastPoint: start,
      pendingPoint: null,
      dragging: false,
      refused: false,
      ended: false,
      frame: 0,
    };
  });

  renderPanel.addEventListener("pointermove", (event) => {
    const state = mouseDragState;
    if (!state || state.refused || event.pointerId !== state.pointerId) {
      return;
    }
    if (dragOwnerChanged(state)) {
      finishMouseDrag(null);
      return;
    }
    if (!state.dragging) {
      const dx = event.clientX - state.clientX;
      const dy = event.clientY - state.clientY;
      if (Math.hypot(dx, dy) < MOUSE_DRAG_THRESHOLD_PX) {
        return;
      }
      // The press was mapped before the frame fence closed: the guest
      // geometry may have changed, so the drag never presses the button.
      if (inputBlocked()) {
        state.refused = true;
        return;
      }
      state.dragging = true;
      unlockRemoteAudioFromGesture();
      focusKeyboardCapture();
      renderPanel.setPointerCapture?.(event.pointerId);
      sendMouseMove(state, state.start);
    }
    event.preventDefault();
    // Leaving the video still extends the selection to its edge.
    const point = browserPointFromEvent(event, true);
    if (!point) {
      return;
    }
    state.pendingPoint = point;
    if (!state.frame) {
      state.frame = requestAnimationFrameFn
        ? requestAnimationFrameFn(flushMouseDragMove)
        : (flushMouseDragMove(), 0);
    }
  });

  renderPanel.addEventListener("pointerup", (event) => {
    if (mouseDragState?.pointerId !== event.pointerId) {
      return;
    }
    if (finishMouseDrag(event)) {
      event.preventDefault();
    }
  });

  for (const type of ["pointercancel", "lostpointercapture"]) {
    renderPanel.addEventListener(type, (event) => {
      if (mouseDragState?.pointerId === event.pointerId) {
        finishMouseDrag(null);
      }
    });
  }
  // Another window of the same page has the keyboard now, so this one hears
  // nothing more of the mouse: the button goes up over there too.
  renderPanel.addEventListener("focusout", (event) => {
    if (mouseDragState?.dragging && !renderPanel.contains(event.relatedTarget)) finishMouseDrag(null);
  });
  // Losing the window or tab mid-drag must still release the guest button.
  window.addEventListener("blur", () => finishMouseDrag(null), { signal });
  window.addEventListener("pagehide", () => finishMouseDrag(null), { signal });
  document.addEventListener("visibilitychange", () => {
    if (document.visibilityState === "hidden") {
      finishMouseDrag(null);
    }
  }, { signal });

  renderPanel.addEventListener(
    "wheel",
    (event) => {
      if (!getCurrentPage()) {
        return;
      }
      unlockRemoteAudioFromGesture();
      event.preventDefault();
      focusKeyboardCapture();
      const point = browserPointFromEvent(event);
      queueWheelInput(point, event.deltaX, event.deltaY);
    },
    { passive: false },
  );

  renderPanel.addEventListener("keydown", (event) => {
    // The page never gets this key, so the keyboard can always leave it.
    if (event.key === "F6") {
      event.preventDefault();
      leavePage();
      return;
    }
    if (!getCurrentPage()) {
      return;
    }
    unlockRemoteAudioFromGesture();
    updateHostModifierState(event, true);
    // This key belongs to a word that is being composed. The field gets it.
    if (event.isComposing || event.keyCode === 229) {
      return;
    }
    if (handlePasteChord(event)) {
      return;
    }
    if (
      (event.ctrlKey || event.metaKey) &&
      !event.altKey &&
      event.key.toLowerCase() === "c"
    ) {
      event.preventDefault();
      copyRemoteClipboardToHost().catch((error) => {
        showStatus(friendlyOpenError(error), { sticky: true });
      });
      return;
    }
    if (
      (event.ctrlKey || event.metaKey) &&
      !event.altKey &&
      event.key.toLowerCase() === "a"
    ) {
      event.preventDefault();
      sendBrowserInput(
        { type: "key_combo", keysyms: [65507, 97] },
        { history: "replace" },
      ).catch((error) => {
        showStatus(friendlyOpenError(error), { sticky: true });
      });
      return;
    }
    const character = writtenCharacter(event);
    // An accent key writes nothing by itself. The field joins it to the next key.
    if (event.key === "Dead" || (afterDeadKey && character && keyboardCapture)) {
      afterDeadKey = event.key === "Dead";
      return;
    }
    if (character) {
      event.preventDefault();
      sendText(character, event);
      return;
    }
    if (event.ctrlKey || event.metaKey || event.altKey) {
      return;
    }
    if (![
      "Enter", "Backspace", "Delete", "Escape", "Tab", "ArrowUp", "ArrowDown",
      "ArrowLeft", "ArrowRight", "Home", "End", "PageUp", "PageDown",
    ].includes(event.key)) {
      return;
    }
    event.preventDefault();
    sendBrowserInput(
      event.key === "Tab" && event.shiftKey
        ? { type: "key_combo", keysyms: [65505, 65289] }
        : { type: "key", key: event.key },
      { history: event.key === "Enter" ? "push" : "replace" },
    ).catch((error) => {
      showStatus(friendlyOpenError(error), { sticky: true });
    });
  });

  renderPanel.addEventListener("paste", (event) => {
    const text = plainTextFromClipboardEvent(event);
    if (!getCurrentPage() || !text) {
      return;
    }
    unlockRemoteAudioFromGesture();
    event.preventDefault();
    pasteHostClipboardIntoRemote(text).catch((error) => {
      showStatus(friendlyOpenError(error), { sticky: true });
    });
  });

  if (!takesText) {
    keyboardCapture?.addEventListener("compositionstart", () => {
      composingFields.add(keyboardCapture);
    });
    keyboardCapture?.addEventListener("compositionend", (event) => {
      composingFields.delete(keyboardCapture);
      afterDeadKey = false;
      keyboardCapture.value = "";
      if (event.data && getCurrentPage()) sendText(event.data);
    });
    // Text that no key press sent: an accented letter, or one from a picker.
    keyboardCapture?.addEventListener("input", (event) => {
      if (composingFields.has(keyboardCapture)) return;
      const text = keyboardCapture.value;
      keyboardCapture.value = "";
      // The end of a composed word has sent this text already.
      if (/Composition/.test(event.inputType || "")) return;
      if (text && getCurrentPage()) sendText(text);
    });
  }

  (keyScope || document).addEventListener(
    "keydown",
    (event) => {
      updateHostModifierState(event, true);
      handlePasteChord(event);
    },
    { capture: true, signal },
  );
  (keyScope || document).addEventListener(
    "keyup",
    (event) => updateHostModifierState(event, false),
    { capture: true, signal },
  );
  window.addEventListener("blur", () => {
    hostModifierState.control = false;
    hostModifierState.meta = false;
  }, { signal });

  renderPanel.addEventListener("copy", (event) => {
    if (!getCurrentPage()) {
      return;
    }
    unlockRemoteAudioFromGesture();
    event.preventDefault();
    copyRemoteClipboardToHost().catch((error) => {
      showStatus(friendlyOpenError(error), { sticky: true });
    });
  });
}
