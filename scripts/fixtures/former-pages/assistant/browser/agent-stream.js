/* Agent message stream + turn rendering.
   Bound from agent-harness.js.
   Live: the typed model contract (offers_list / runs_create / runs_events)
   with Stop = runs_cancel. A turn runs on it or it does not run.
   UI ≠ authority (Principle 16) — chat carries no tool or grant power.
   Wave 1: edit/resubmit, per-msg delete, markdown, stream status, Stop persist. */

import "./words.js";
import {
  noteLiveTurnUsage,
  splitThinkTaggedContent,
  shownTitle,
} from "./agent-state.js";
import {
  getLiveInferenceState,
  probeLiveInference,
  compileLiveContext,
  streamChatViaContract,
  abortLiveChatStream,
  detachLiveChatStream,
  selectedLiveOffer,
  keepingModel,
  modelKeepWord,
  modelUnknownWord,
  KEEPING_MODEL_STATUS,
  KEEP_FAILED_STATUS,
  CHECKING_MODELS_STATUS,
  MODELS_UNREAD_STATUS,
  MODEL_ACTIVATING_STATUS,
  MODEL_NOT_READY_STATUS,
  liveDownloadingModel,
  unresolvedModelTurn,
} from "./agent-live.js";
import { stampMessageNode, contentHash, cutText, newTurnId, createTurnManifest, turnStorePut, turnStorePatch, turnStoreGet, TurnState, cheapTurnSnapshot, resolveReasoningPolicy } from "./agent-context.js";
import { makeTypedPart, setAgentComposerProcessing, UNREADABLE_FILE } from "./agent-shelf.js?v=download-progress-20261112";
import { renderHarnessPage } from "./agent-configure.js";
import { postToHome, openAiProviderSettingsFromAgent, openInboxFromAgent, openModelsFromAgent } from "./harness-host.js";
import {
  createProgressController,
  isStep,
  snapshotProgress,
  ProgressPhase,
  progressGlyph,
  PROGRESS_REVEAL_DELAY_MS,
  MEANINGFUL_ANSWER_THRESHOLD,
  THOUGHT_LABEL,
} from "./agent-progress.js";
import { createStreamQos } from "./agent-stream-qos.js";

/** @type {null | object} */
let ctx = null;
/** @type {null | Record<string, Function>} */
let host = null;
/* A turn owns its visibility listener and streaming marker. */
let streamFollowCleanup = null;

/* A reader within this distance of the end is at the end. */
export const READER_AT_END_PX = 8;
let transcriptFollow = null;
export function pinTranscriptToEnd(scroller) {
  if (!scroller) return 0;
  scroller.scrollTo({ top: scroller.scrollHeight, behavior: "instant" });
  transcriptFollow?.didPin(scroller);
  return scroller.scrollTop;
}

export function followTranscriptToEnd(scroller) {
  if (transcriptFollow?.atEnd) return pinTranscriptToEnd(scroller);
  return scroller?.scrollTop || 0;
}

export function jumpTranscriptToEnd(scroller) {
  transcriptFollow?.reset();
  return pinTranscriptToEnd(scroller);
}

function observeTranscript(scroller, content) {
  if (!scroller || !content || transcriptFollow) return;
  let atEnd = true;
  let readerPending = false;
  let lastScrollTop = scroller.scrollTop;
  let lastScrollMax = scroller.scrollHeight - scroller.clientHeight;
  let readerStartTop = 0;
  let readerMoved = false;
  let readerWasFollowing = false;
  let dragging = false;
  let touching = false;
  const heldKeys = new Set();
  let settleTimer = 0;
  let touchY = 0;
  const showFollow = () => {
    scroller.classList.toggle("is-follow-bottom", atEnd && scroller.classList.contains("is-live-streaming"));
    updateJumpToLatestVisibility();
  };
  const nearEnd = () => scroller.scrollHeight - scroller.clientHeight - scroller.scrollTop <= READER_AT_END_PX;
  // Reader input owns follow until release and 150 ms without movement.
  // Key animations can emit scrollend while they are still near the end.
  const waitForReader = () => {
    window.clearTimeout(settleTimer);
    if (!readerPending) return;
    const top = scroller.scrollTop;
    settleTimer = window.setTimeout(() => {
      if (dragging || touching || heldKeys.size || !readerPending) return;
      readerMoved ||= scroller.scrollTop !== readerStartTop;
      if (scroller.scrollTop !== top) { waitForReader(); return; }
      readerPending = false;
      lastScrollMax = scroller.scrollHeight - scroller.clientHeight;
      // A stationary press can span reply growth. Restore its follow and pin;
      // a reader who was already away keeps that position.
      atEnd = readerMoved ? nearEnd() : readerWasFollowing || nearEnd();
      if (!readerMoved && atEnd) pinTranscriptToEnd(scroller);
      showFollow();
    }, 150);
  };
  const readerInput = () => {
    if (!readerPending) {
      readerStartTop = scroller.scrollTop;
      // Compositor scrolling can precede delivery of the wheel event.
      readerMoved = readerStartTop !== lastScrollTop;
      readerWasFollowing = atEnd;
    }
    readerPending = true;
    atEnd = false;
    waitForReader();
    showFollow();
  };
  const pinFollowing = () => {
    if (atEnd) pinTranscriptToEnd(scroller);
    showFollow();
  };
  transcriptFollow = {
    get atEnd() { return atEnd; },
    didPin(target) {
      if (target !== scroller) return;
      lastScrollTop = scroller.scrollTop;
      lastScrollMax = scroller.scrollHeight - scroller.clientHeight;
    },
    leaveEnd() { atEnd = false; showFollow(); },
    reset() { atEnd = true; readerPending = false; window.clearTimeout(settleTimer); pinFollowing(); },
  };
  scroller.addEventListener("wheel", event => {
    if (event.deltaY && !event.ctrlKey) readerInput();
  }, { passive: true });
  scroller.addEventListener("touchstart", event => {
    touchY = event.touches[0].clientY;
    touching = true;
    readerInput();
  }, { passive: true });
  scroller.addEventListener("touchmove", event => {
    const y = event.touches[0].clientY;
    if (y !== touchY) readerInput();
    touchY = y;
  }, { passive: true });
  scroller.addEventListener("pointerdown", () => {
    dragging = true;
    readerInput();
  });
  const releasePointer = () => {
    if (!dragging) return;
    dragging = false;
    waitForReader();
  };
  document.addEventListener("pointerup", releasePointer);
  document.addEventListener("pointercancel", releasePointer);
  const releaseTouch = event => {
    if (event.touches.length) return;
    touching = false;
    waitForReader();
  };
  document.addEventListener("touchend", releaseTouch, { passive: true });
  document.addEventListener("touchcancel", releaseTouch, { passive: true });
  document.addEventListener("keydown", event => {
    if (event.defaultPrevented || event.target.closest?.("input, textarea, select, [contenteditable]")) return;
    if (event.target !== document.body && !scroller.contains(event.target)) return;
    if (["PageUp", "Home", "ArrowUp", "PageDown", "End", "ArrowDown", " "].includes(event.key)) {
      heldKeys.add(event.key);
      readerInput();
    }
  });
  document.addEventListener("keyup", event => {
    if (heldKeys.delete(event.key)) waitForReader();
  });
  document.addEventListener("keydown", event => {
    if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "f") readerInput();
  });
  scroller.addEventListener("scroll", () => {
    // Momentum can continue after a quiet gap closed the input gesture.
    // A smaller range can clamp the scroll before ResizeObserver pins it.
    // A queued pin event can also arrive after content grows or the viewport
    // shrinks. Only upward movement belongs to the reader in that case.
    const max = scroller.scrollHeight - scroller.clientHeight;
    if (!readerPending && atEnd && !nearEnd() && max >= lastScrollMax && scroller.scrollTop < lastScrollTop) {
      readerInput();
      readerMoved = true;
    }
    // A key animation can stall past the quiet gap and close the gesture away
    // from the end. Its later downward movement reopens the gesture, so landing
    // at the end resumes follow. A smaller range only clamps scrollTop lower,
    // so a stopped reader is not pulled back into follow.
    if (!readerPending && !atEnd && scroller.scrollTop > lastScrollTop) readerInput();
    if (readerPending) readerMoved ||= scroller.scrollTop !== readerStartTop;
    lastScrollTop = scroller.scrollTop;
    lastScrollMax = max;
    waitForReader();
    showFollow();
  }, { passive: true });
  scroller.addEventListener("scrollend", waitForReader);
  const resize = new ResizeObserver(pinFollowing);
  resize.observe(scroller);
  resize.observe(content);
  pinFollowing();
}

/** Canonical live-turn buffers. The DOM is never the source of truth. */
const liveTurnCanonical = {
  generation: 0,
  sessionId: null,
  answer: "",
  reasoning: "",
  seq: 0,
  appliedSeq: -1,
  phase: "idle",
};

const STREAM_BUDGET_MS = 8;
const STREAM_TRACE_LIMIT = 48;
/** One-shot markdown+KaTeX above this freezes Brave. Stream freeze slices stay ~800. */
const RICH_MARKDOWN_MAX_CHARS = 8_000;
const LONG_TASK_TRACE_LIMIT = 24;

function streamPrefersReducedMotion() {
  return window.matchMedia?.("(prefers-reduced-motion: reduce)")?.matches === true;
}

function streamTabHidden() {
  return document.visibilityState === "hidden";
}

/** A page behind another one draws no frame, and goes on all the same. */
function withNextFrame(step) {
  if (streamTabHidden()) window.setTimeout(step);
  else window.requestAnimationFrame(step);
}

export function getLiveTurnCanonical() {
  const answer =
    typeof liveTurnCanonical.getAnswer === "function"
      ? liveTurnCanonical.getAnswer()
      : liveTurnCanonical.answer;
  const reasoning =
    typeof liveTurnCanonical.getReasoning === "function"
      ? liveTurnCanonical.getReasoning()
      : liveTurnCanonical.reasoning;
  return { ...liveTurnCanonical, answer, reasoning };
}

export function bindAgentStream(nextCtx, nextHost = {}) {
  ctx = nextCtx;
  host = nextHost;
}

/** True while this page writes an answer into its chat, and in the moment between
    that and the next question, which waits already. */
export function answerInProgress() {
  if (!ctx || ctx.turnBusy) return Boolean(ctx);
  const turn = ctx.sessions.find((s) => s.id === ctx.activeSessionId)?.lastTurn;
  return ctx.active && ctx.followUpQueue.length > 0 && !unresolvedModelTurn(turn) && turn?.error !== "approval_required";
}

export function clearStreamTimer() {
  if (ctx.streamTimer) {
    window.clearInterval(ctx.streamTimer);
    window.cancelAnimationFrame(ctx.streamTimer);
    ctx.streamTimer = 0;
  }
}

export function titleFromPrompt(prompt) {
  let cleaned = String(prompt || "")
    .replace(/```[\s\S]*?```/g, " ")
    .replace(/`([^`]+)`/g, "$1")
    .replace(/!\[[^\]]*\]\([^)]+\)/g, " ")
    .replace(/\[([^\]]+)\]\([^)]+\)/g, "$1")
    .replace(/[*_>#]+/g, " ")
    .replace(/\s+/g, " ")
    .trim();
  if (!cleaned) {
    return "New chat";
  }
  const sentence = cleaned.split(/(?<=[.!?])\s+/)[0] || cleaned;
  cleaned = sentence.length > 8 && sentence.length <= 64 ? sentence : cleaned;
  return cleaned.length > 42 ? `${cutText(cleaned, 41)}…` : cleaned;
}

export function escapeHtml(text) {
  return String(text)
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;")
    .replaceAll('"', "&quot;");
}

/* TeX arriving from escapeHtml'd text has entities; KaTeX wants real chars. */
function unescapeForMath(tex) {
  return String(tex)
    .replaceAll("&lt;", "<")
    .replaceAll("&gt;", ">")
    .replaceAll("&quot;", '"')
    .replaceAll("&amp;", "&");
}

/* Typeset via vendored KaTeX; on any parse error degrade to the raw TeX in a
   muted code pill — honest fallback, never broken HTML.

   Memoized: streaming re-paints the growing answer often; without a cache each
   unique formula is re-typeset every paint (the expensive part of the freeze). */
const MATH_CACHE_LIMIT = 400;
const mathCache = new Map();

/* KaTeX is half of all bytes of this page, and most answers hold no formula, so
   the first formula fetches it. A formula that waits for it shows its own text,
   and is typeset in its place when KaTeX is there.
   Vendored, self-hosted (no CDN — Principle: capsules are self-contained). */
let renderMathToString = null;
let mathOnItsWay = null;
const waitingMath = new Map();
export function fetchMath() {
  mathOnItsWay ||= import("./math.js").then((math) => math.loadMath()).then((render) => {
    renderMathToString = render;
    for (const node of globalThis.document?.querySelectorAll("[data-math-waiting]") ?? []) {
      const { tex, displayMode } = waitingMath.get(node.dataset.mathWaiting);
      node.outerHTML = renderMath(tex, displayMode);
    }
    waitingMath.clear();
  }).catch((error) => {
    mathOnItsWay = null; // the next formula tries again
    console.warn("agent-stream: formulas stay plain text", error);
  });
  return mathOnItsWay;
}

function renderMath(tex, displayMode, sourceKind) {
  if (sourceKind === "reasoning") {
    throw new Error("Reasoning entered KaTeX path");
  }
  if (!renderMathToString) {
    const number = String(waitingMath.size);
    waitingMath.set(number, { tex, displayMode });
    void fetchMath();
    return `<code class="agent-md-math-raw" data-math-waiting="${number}">${escapeHtml(unescapeForMath(tex))}</code>`;
  }
  const key = `${displayMode ? "D" : "I"}:${tex}`;
  const hit = mathCache.get(key);
  if (hit !== undefined) {
    return hit;
  }
  let out;
  try {
    out =
      `<span class="agent-md-math${displayMode ? " agent-md-math-display" : ""}">` +
      renderMathToString(unescapeForMath(tex), { displayMode, throwOnError: true }) +
      `</span>`;
  } catch {
    out = `<code class="agent-md-math-raw">${escapeHtml(tex)}</code>`;
  }
  if (mathCache.size >= MATH_CACHE_LIMIT) {
    mathCache.delete(mathCache.keys().next().value);
  }
  mathCache.set(key, out);
  return out;
}

/** GFM-safe markdown subset — escape first, then format.
 *  Tables, lists, links, headings, fences, inline code/bold/italic.
 *  UI must never treat model HTML as authority (Principle 16).
 *  `streaming: true` virtually closes an open fence so mid-reply code blocks
 *  paint as code instead of raw ``` until the model finishes the fence. */
const MD_COPY_ICON =
  '<svg class="agent-md-copy-icon" viewBox="0 0 16 16" width="15" height="15" aria-hidden="true" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><rect x="5.5" y="5.5" width="8" height="8" rx="1.5"/><path d="M10.5 3.5v-.8A1.7 1.7 0 0 0 8.8 1H3.7A1.7 1.7 0 0 0 2 2.7v5.1a1.7 1.7 0 0 0 1.7 1.7h.8"/></svg>' +
  '<svg class="agent-md-copy-check" viewBox="0 0 16 16" width="15" height="15" aria-hidden="true" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M3.5 8.5 6.5 11.5 12.5 4.5"/></svg>';

export function renderMarkdown(text, { streaming = false, stream, kind } = {}) {
  if (stream === "thinking" || kind === "reasoning") {
    throw new Error("Raw reasoning must never enter Markdown renderer");
  }
  let source = String(text ?? "");
  if (streaming) {
    const fenceMarks = source.split("```").length - 1;
    if (fenceMarks % 2 === 1) {
      source += "\n```";
    }
  }
  const parts = source.split(/```([\s\S]*?)```/g);
  let html = "";
  for (let i = 0; i < parts.length; i += 1) {
    if (i % 2 === 1) {
      const fence = parts[i];
      const nl = fence.indexOf("\n");
      const lang = nl === -1 ? "" : fence.slice(0, nl).trim();
      const code = nl === -1 ? fence : fence.slice(nl + 1);
      const raw = code.replace(/\n$/, "");
      const safe = escapeHtml(raw);
      const label = lang ? escapeHtml(lang) : "";
      html +=
        `<div class="agent-md-code" data-md-source="${escapeHtml(raw)}"><div class="agent-md-code-head"><span class="agent-md-code-lang">${label}</span><span class="agent-md-code-actions"><button type="button" class="agent-md-open" data-open-artifact="1" data-lang="${label || "code"}">${say("assistant.open")}</button><button type="button" class="agent-md-copy" data-copy="1" aria-label="${say("assistant.copy_code")}" title="${say("assistant.copy")}">${MD_COPY_ICON}</button></span></div><pre><code>${safe}</code></pre></div>`;
      continue;
    }
    html += renderMarkdownBlocks(parts[i]);
  }
  return html;
}

/** Keep raw markdown on the node so Stop/Copy don't lose markers after HTML paint. */
function paintAgentMessageBody(body, text, { streaming = false } = {}) {
  if (!body) {
    return;
  }
  const raw = String(text ?? "");
  if (body.dataset.mdSource === raw && (streaming || body.dataset.mdPainted === "1")) {
    return;
  }
  body.dataset.mdSource = raw;
  if (streaming || raw.length > RICH_MARKDOWN_MAX_CHARS) {
    body.textContent = raw;
    delete body.dataset.mdPainted;
    return;
  }
  const tmpl = document.createElement("template");
  tmpl.innerHTML = renderMarkdown(raw, { streaming: false });
  body.replaceChildren(tmpl.content);
  body.dataset.mdPainted = "1";
}

function thinkingBodyRaw(body) {
  return String(body?.dataset?.mdSource || body?.textContent || "");
}

function paintTurnUsageMeta(row, turn) {
  if (!row || !turn) {
    return;
  }
  let meta = row.querySelector(".agent-msg-meta");
  if (!meta) {
    meta = document.createElement("div");
    meta.className = "agent-msg-meta";
    row.append(meta);
  }
  const latency = turn.latencyMs
    ? turn.latencyMs >= 1000
      ? `${(turn.latencyMs / 1000).toFixed(1)}s`
      : `${turn.latencyMs}ms`
    : "";
  const tokens = turn.tokens ? say("assistant.tokens_tok", { tokens: turn.tokens }) : "";
  const source =
    turn.source === "estimated" || turn.omitted
      ? "est."
      : "live";
  meta.textContent = [latency, tokens, source].filter(Boolean).join(" · ");
}

function formatInlineMarkdown(escaped) {
  return escaped
    .replaceAll(/\\\((.+?)\\\)/g, (_, tex) => renderMath(tex, false))
    .replaceAll(/\\\[(.+?)\\\]/g, (_, tex) => renderMath(tex, true))
    .replaceAll(/\$\$([^$]+?)\$\$/g, (_, tex) => renderMath(tex, true))
    /* Pandoc-style $...$: no space inside the delimiters, close not followed
       by a digit — keeps "costs $5 and $10" as plain text. */
    .replaceAll(/\$([^\s$](?:[^$\n]*[^\s$])?)\$(?!\d)/g, (_, tex) => renderMath(tex, false))
    .replaceAll(/\[([^\]]+)\]\((https?:\/\/[^)\s]+)\)/g, (_, label, href) => {
      return `<button type="button" class="agent-md-a" data-open-browser-url="${href}">${label}</button>`;
    })
    .replaceAll(/\*\*(.+?)\*\*/g, "<strong>$1</strong>")
    .replaceAll(/\*([^*\n]+)\*/g, "<em>$1</em>")
    .replaceAll(/`([^`]+)`/g, '<code class="agent-md-inline">$1</code>');
}

const MD_LIST_ITEM = /^(\s*)([-*+]|\d+\.)\s+(.*)$/;

function startsMarkdownBlock(line) {
  const trimmed = line.trim();
  return (
    line.includes("|") ||
    /^(#{1,3})\s+/.test(trimmed) ||
    /^>\s?/.test(trimmed) ||
    /^\s*(\\\[|\$\$)/.test(line)
  );
}

/* One list starting at lines[start]. Items continue across blank lines while
   the next marker has the same kind and indent; non-list text directly under
   an item (or indented after a blank) joins that item; deeper markers form a
   nested list inside the current item. An ordered list says how many digits
   its widest number has, so its gutter fits "10." as well as "9.". Returns
   the html and the next line. */
/* Marks, a quote's bar and columns stand on the side where the text begins. */
function sideOf(text) {
  return /^[^\p{L}]*[\p{sc=Hebrew}\p{sc=Arabic}\p{sc=Syriac}\p{sc=Thaana}\p{sc=Nko}]/u.test(text) ? ' dir="rtl"' : "";
}

function renderMarkdownList(lines, start) {
  const first = MD_LIST_ITEM.exec(lines[start]);
  const indent = first[1].length;
  const ordered = /\d/.test(first[2]);
  const tag = ordered ? "ol" : "ul";
  const number = ordered ? Number.parseInt(first[2], 10) : 1;
  let html = "";
  let items = 0;
  let j = start;
  for (;;) {
    const marker = MD_LIST_ITEM.exec(lines[j]);
    let parts = [marker[3]];
    let body = "";
    const flushText = () => {
      const text = parts.join("\n").trim();
      if (text) {
        body += formatInlineMarkdown(escapeHtml(text)).replaceAll("\n", "<br>");
      }
      parts = [];
    };
    let nextItem = false;
    j += 1;
    while (j < lines.length) {
      const line = lines[j];
      if (!line.trim()) {
        let k = j + 1;
        while (k < lines.length && !lines[k].trim()) {
          k += 1;
        }
        if (k >= lines.length) {
          break;
        }
        const after = MD_LIST_ITEM.exec(lines[k]);
        const afterIndent = /^\s*/.exec(lines[k])[0].length;
        if (after && afterIndent === indent && /\d/.test(after[2]) === ordered) {
          j = k;
          nextItem = true;
          break;
        }
        if (after ? afterIndent > indent : afterIndent > indent && !startsMarkdownBlock(lines[k])) {
          if (!after) {
            parts.push("");
          }
          j = k;
          continue;
        }
        break;
      }
      const item = MD_LIST_ITEM.exec(line);
      if (item) {
        const itemIndent = item[1].length;
        if (itemIndent > indent) {
          flushText();
          const sub = renderMarkdownList(lines, j);
          body += sub.html;
          j = sub.next;
          continue;
        }
        nextItem = itemIndent === indent && /\d/.test(item[2]) === ordered;
        break;
      }
      if (startsMarkdownBlock(line)) {
        break;
      }
      parts.push(line.trim());
      j += 1;
    }
    flushText();
    html += `<li>${body}</li>`;
    items += 1;
    if (!nextItem) {
      break;
    }
  }
  const digits = ordered ? Math.min(String(number + items - 1).length, 4) : 1;
  const attrs = `${sideOf(first[3])}${number !== 1 ? ` start="${number}"` : ""}${digits > 1 ? ` data-marker-digits="${digits}"` : ""}`;
  return { html: `<${tag} class="agent-md-list"${attrs}>${html}</${tag}>`, next: j };
}

function renderMarkdownBlocks(raw) {
  const lines = String(raw).replace(/\r\n/g, "\n").split("\n");
  let html = "";
  let i = 0;
  const flushParagraph = (buf) => {
    const trimmed = buf.join("\n").trim();
    if (!trimmed) {
      return;
    }
    html += `<p class="agent-md-p">${formatInlineMarkdown(escapeHtml(trimmed)).replaceAll("\n", "<br>")}</p>`;
  };
  while (i < lines.length) {
    const line = lines[i];
    if (!line.trim()) {
      i += 1;
      continue;
    }
    /* Table: header | --- | rows */
    if (
      line.includes("|") &&
      i + 1 < lines.length &&
      /^\s*\|?[\s:|-]+\|?\s*$/.test(lines[i + 1])
    ) {
      const rows = [];
      while (i < lines.length && lines[i].includes("|")) {
        rows.push(lines[i]);
        i += 1;
        if (rows.length === 1 && i < lines.length && /^\s*\|?[\s:|-]+\|?\s*$/.test(lines[i])) {
          i += 1; /* skip separator */
        } else if (rows.length > 1 && (!lines[i] || !lines[i].includes("|"))) {
          break;
        }
      }
      if (rows.length) {
        const cells = (row) =>
          row
            .trim()
            .replace(/^\|/, "")
            .replace(/\|$/, "")
            .split("|")
            .map((c) => formatInlineMarkdown(escapeHtml(c.trim())));
        const head = cells(rows[0]);
        html += `<div class="agent-md-table-wrap"><table class="agent-md-table"${sideOf(rows[0])}><thead><tr>${head
          .map((c) => `<th>${c}</th>`)
          .join("")}</tr></thead><tbody>`;
        for (const row of rows.slice(1)) {
          html += `<tr>${cells(row)
            .map((c) => `<td>${c}</td>`)
            .join("")}</tr>`;
        }
        html += `</tbody></table></div>`;
        continue;
      }
    }
    /* Display math block: \[ ... \] or $$ ... $$ starting at line start,
       single- or multi-line. Trailing text after the closer, or no closer yet
       (streaming), falls through to normal paragraph handling — the inline
       pass still catches it, or the next delta completes the block. */
    const mathOpen = /^\s*(\\\[|\$\$)/.exec(line);
    if (mathOpen) {
      const open = mathOpen[1];
      const close = open === "\\[" ? "\\]" : "$$";
      const trimmedLine = line.trim();
      const first = trimmedLine.slice(trimmedLine.indexOf(open) + open.length);
      let tex = null;
      let next = i + 1;
      const inlineAt = first.lastIndexOf(close);
      if (inlineAt !== -1 && !first.slice(inlineAt + close.length).trim()) {
        tex = first.slice(0, inlineAt);
      } else if (inlineAt === -1) {
        const buf = [first];
        let j = i + 1;
        while (j < lines.length) {
          const at = lines[j].indexOf(close);
          if (at !== -1) {
            if (!lines[j].slice(at + close.length).trim()) {
              buf.push(lines[j].slice(0, at));
              tex = buf.join("\n");
              next = j + 1;
            }
            break;
          }
          buf.push(lines[j]);
          j += 1;
        }
      }
      if (tex !== null) {
        if (tex.trim()) {
          html += `<div class="agent-md-math-block">${renderMath(tex, true)}</div>`;
        }
        i = next;
        continue;
      }
    }
    const heading = /^(#{1,3})\s+(.+)$/.exec(line.trim());
    if (heading) {
      const level = heading[1].length;
      html += `<h${level} class="agent-md-h agent-md-h${level}">${formatInlineMarkdown(
        escapeHtml(heading[2]),
      )}</h${level}>`;
      i += 1;
      continue;
    }
    if (MD_LIST_ITEM.test(line)) {
      const list = renderMarkdownList(lines, i);
      html += list.html;
      i = list.next;
      continue;
    }
    if (/^>\s?/.test(line.trim())) {
      const quote = [];
      while (i < lines.length && /^>\s?/.test(lines[i].trim())) {
        quote.push(lines[i].replace(/^\s*>\s?/, ""));
        i += 1;
      }
      html += `<blockquote class="agent-md-quote"${sideOf(quote.join("\n"))}>${formatInlineMarkdown(
        escapeHtml(quote.join("\n")),
      ).replaceAll("\n", "<br>")}</blockquote>`;
      continue;
    }
    /* The current line matched no other block, so it opens the paragraph;
       taking it unconditionally guarantees progress (a stray "|" or an
       unclosed "$$" line would otherwise stall this loop forever). */
    const para = [line];
    i += 1;
    while (
      i < lines.length &&
      lines[i].trim() &&
      !lines[i].includes("|") &&
      !/^(#{1,3})\s+/.test(lines[i].trim()) &&
      !/^\s*([-*+]|\d+\.)\s+/.test(lines[i]) &&
      !/^>\s?/.test(lines[i].trim()) &&
      !/^\s*(\\\[|\$\$)/.test(lines[i])
    ) {
      para.push(lines[i]);
      i += 1;
    }
    flushParagraph(para);
  }
  return html;
}

// One sentence for a www refusal, before sending and mid-reply alike.
export const CARRIER_WWW_UNAVAILABLE_MESSAGE =
  say("assistant.this_home_does_not_allow_web_access_for_this");

// An online model that used up what its owner allows in a day.
export const HOSTED_DAILY_LIMIT_MESSAGE =
  say("assistant.this_online_model_has_sent_all_the_requests");

const HOME_LOCKED_STATUS = say("assistant.this_answer_ended_because_home_was_locked");
const LOOKING_AGAIN_STATUS = say("assistant.home_does_not_answer_at_the_moment_trying");

const waitingStatus = (ahead) => ahead > 1
  ? say("assistant.ahead_questions_are_before_yours", { ahead })
  : say("assistant.another_answer_is_running_yours_starts_when");
const LINE_FULL_STATUS = say("assistant.too_many_questions_wait_for_this_model");

export function formatStreamError(err) {
  const code = err?.code || "";
  if (code === "home_locked") {
    // The page cannot read here whether the answer has ended already.
    return say("assistant.home_is_locked_and_is_ending_this_answer");
  }
  if (code === "approval_required") {
    return say("assistant.approval_pending_your_prompt_is_saved_here");
  }
  if (code === "approval_denied") {
    return say("assistant.this_hosted_connection_was_denied_in_inbox");
  }
  if (code === "hosted_run_admin_only") {
    return say("assistant.hosted_ai_on_this_home_is_for_admins_local");
  }
  if (code === "message_too_long") {
    return say("assistant.this_message_is_too_long_for_this_model_2");
  }
  if (code === "carrier_www_unavailable") {
    return CARRIER_WWW_UNAVAILABLE_MESSAGE;
  }
  if (code === "hosted_daily_limit") {
    return HOSTED_DAILY_LIMIT_MESSAGE;
  }
  if (code === "hosted_access_ended_during_reply") {
    return say("assistant.hosted_access_ended_during_this_reply_approve");
  }
  if (code === "aborted") {
    return say("assistant.run_status_unavailable");
  }
  if (code === "run_not_found") {
    return say("assistant.run_record_is_unavailable_home_keeps_an");
  }
  if (code === "run_acceptance_unknown") {
    return say("assistant.run_acceptance_is_unknown_start_a_new_chat");
  }
  if (["model_invocation_refused", "remote_model_invocation_refused"].includes(code)
      && err?.reason === "request_expired" && err?.preDispatchRefusal === true) {
    return say("assistant.this_request_is_no_longer_valid_check_the");
  }
  if (["model_invocation_refused", "remote_model_invocation_refused"].includes(code)
      && err?.reason === "authority_timeout" && err?.preDispatchRefusal === true) {
    return say("assistant.the_home_could_not_check_model_access_in_time");
  }
  if (code === "remote_model_invocation_refused" && err?.preDispatchRefusal === true) {
    return say("assistant.request_refused_this_attempt_stopped_before");
  }
  if (code === "missing-home-launch-token") {
    return say("assistant.assistant_is_not_connected_to_home_close");
  }
  if (code === "upstream_http") {
    const status = err?.status ? ` (${err.status})` : "";
    return say("assistant.the_model_did_not_answer_status_try_again_or", { status });
  }
  if (code === "no_body") {
    return say("assistant.the_model_sent_no_answer_try_again_or_choose");
  }
  if (String(err?.name || "") === "TimeoutError" || /timeout/i.test(String(err?.message || ""))) {
    return say("assistant.the_model_took_too_long_try_again_or_choose");
  }
  if (code === "no_model_offers") {
    return NO_MODEL_OFFER_STATUS;
  }
  if (code === "model_busy") {
    return say("assistant.model_is_busy");
  }
  if (code === "selection_unavailable") {
    return say("assistant.model_run_failed_message", { message: String(err?.message || say("assistant.model_offer_is_not_available")).slice(0, 160) });
  }
  return err?.message
    ? say("assistant.model_run_failed_message", { message: String(err.message).slice(0, 160) })
    : say("assistant.model_run_failed");
}

export const OUTPUT_UNRETAINED_STATUS =
  say("assistant.the_run_completed_this_runtime_did_not_keep");

export function setStreamStatus(label, { tone = "idle" } = {}) {
  const el = document.querySelector("[data-agent-stream-status]");
  if (!el) {
    return;
  }
  const text = say.again(String(label || "").trim());
  el.hidden = !text;
  el.dataset.tone = tone;
  el.textContent = text;
}

function showRunSettlement(turn, detail = turn?.error === "run_not_found"
  ? formatStreamError({ code: "run_not_found" })
  : say("assistant.run_status_unavailable_check_status_or_start")) {
  if (turn?.attachmentAllowed === false) {
    setStreamStatus(say("assistant.history_copy_the_original_run_id_is_preserved"));
    return;
  }
  if (turn?.actorCapsule && turn.actorCapsule !== "assistant") {
    setStreamStatus(say("assistant.outcome_unknown_this_run_belongs_to_the"));
    return;
  }
  if (!unresolvedModelTurn(turn)) {
    setStreamStatus(say("assistant.outcome_unknown"));
    return;
  }
  if (!turn.providerRunId) {
    setStreamStatus(formatStreamError({ code: "run_acceptance_unknown" }), { tone: "error" });
    return;
  }
  setStreamStatus(detail, { tone: "error" });
  const el = document.querySelector("[data-agent-stream-status]");
  if (!el) return;
  const sessionId = ctx.activeSessionId;
  const generation = ctx.streamGeneration;
  const button = document.createElement("button");
  button.type = "button";
  button.textContent = say("assistant.check_status");
  button.addEventListener("click", () => {
    if (generation !== ctx.streamGeneration || sessionId !== ctx.activeSessionId) return;
    button.disabled = true;
    void startLiveTurnForPrompt("", { resumeTurn: turn });
  });
  if (turn.error === "run_not_found") {
    /* Only the person ends a turn whose answer Home no longer has. */
    const go = document.createElement("button");
    go.type = "button";
    go.textContent = say("assistant.continue_this_chat");
    go.addEventListener("click", () => {
      if (generation !== ctx.streamGeneration || sessionId !== ctx.activeSessionId) return;
      const session = ctx.sessions.find((item) => item.id === sessionId);
      session.lastTurn = cheapTurnSnapshot({ ...turn, completedAt: Date.now() });
      keepReplaced(session);
      host.persistAgentWorkspaceSoon?.();
      setStreamStatus("");
      drainFollowUpQueue();
    });
    el.append(" ", go);
  }
  el.append(" ", button);
}

function approvalPromptHash(message) {
  return contentHash(JSON.stringify([
    String(message?.text || ""),
    String(message?.modelText || ""),
    Array.isArray(message?.parts) ? message.parts : null,
  ]));
}

function showApprovalReview(turn) {
  setStreamStatus(formatStreamError({ code: "approval_required" }), { tone: "review" });
  const el = document.querySelector("[data-agent-stream-status]");
  if (!el) return;
  const sessionId = ctx.activeSessionId;
  const review = document.createElement("button");
  review.type = "button";
  review.textContent = say("assistant.review_in_inbox");
  review.addEventListener("click", () => {
    if (sessionId === ctx.activeSessionId) openInboxFromAgent();
  });
  const resume = document.createElement("button");
  resume.type = "button";
  resume.textContent = say("assistant.continue_request");
  const note = document.createElement("span");
  resume.addEventListener("click", () => {
    if (sessionId !== ctx.activeSessionId || ctx.turnBusy) return;
    const session = ctx.sessions.find((item) => item.id === sessionId);
    const lastUser = askedMessage(session);
    if (!turn?.approvalOfferId || session?.lastTurn?.turnId !== turn.turnId
        || selectedLiveOffer()?.offerId !== turn.approvalOfferId
        || !lastUser || approvalPromptHash(lastUser) !== turn.approvalPromptHash) {
      note.textContent = say("assistant.select_the_original_connection_and_saved");
      return;
    }
    resume.disabled = true;
    startTurnForPrompt("");
  });
  el.append(" ", review, " ", resume, " ", note);
}

function showRunFailure(turn, detail) {
  if (turn?.error === "approval_required") {
    showApprovalReview(turn);
    return;
  }
  setStreamStatus(detail || formatStreamError({
    code: String(turn?.error || "run_failed"),
  }), { tone: "error" });
}

function showOutputUnretained(turn) {
  if (turn?.outputRetained !== false) {
    return;
  }
  setStreamStatus(OUTPUT_UNRETAINED_STATUS);
}

export function ensureJumpToLatest() {
  let btn = document.querySelector("[data-agent-jump-latest]");
  if (btn) {
    return btn;
  }
  const viewport = host.streamViewportEl?.() || document.querySelector(".agent-harness-stream-viewport");
  if (!viewport) {
    return null;
  }
  btn = document.createElement("button");
  btn.type = "button";
  btn.className = "agent-jump-latest";
  btn.dataset.agentJumpLatest = "1";
  btn.hidden = true;
  btn.textContent = say("assistant.jump_to_latest");
  viewport.append(btn);
  observeTranscript(host.streamScrollEl?.(), host.streamEl?.());
  return btn;
}

export function updateJumpToLatestVisibility() {
  const scroller = host.streamScrollEl?.();
  const btn = ensureJumpToLatest();
  if (!scroller || !btn) {
    return;
  }
  const distance = scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight;
  btn.hidden = transcriptFollow?.atEnd || distance <= READER_AT_END_PX;
}

function commitAgentReply(session, answer, thinking = "", { partial = false, quiet = false, progress = null, run = null, turn = null } = {}) {
  if (!session) {
    return;
  }
  const text = String(answer || "").trim();
  if (!text) {
    return;
  }
  while (session.messages.at(-1)?.replaced) session.messages.pop();
  const last = session.messages[session.messages.length - 1];
  const payload = thinking
    ? { role: "agent", text, thinking, ...(partial ? { partial: true } : {}) }
    : { role: "agent", text, ...(partial ? { partial: true } : {}) };
  if (progress) {
    payload.progress = progress;
  }
  if (run && typeof run === "object") {
    payload.run = {
      requestedEffort: String(run.requested || run.requestedEffort || ""),
      effectiveEffort: String(run.effective || run.effectiveEffort || ""),
      degraded: Boolean(run.degraded),
      contextHash: run.contextHash ? String(run.contextHash).slice(0, 16) : undefined,
    };
  }
  if (turn && typeof turn === "object") {
    payload.turn = cheapTurnSnapshot(turn);
  }
  if (last?.role === "agent" && (last.partial || last.text === text)) {
    last.text = text;
    last.contentHash = contentHash(text);
    if (thinking) {
      last.thinking = thinking;
    } else {
      delete last.thinking;
    }
    if (progress) {
      last.progress = progress;
    }
    if (payload.run) {
      last.run = payload.run;
    }
    if (payload.turn) {
      last.turn = payload.turn;
    }
    if (partial) {
      last.partial = true;
    } else {
      delete last.partial;
    }
  } else {
    session.messages.push(stampMessageNode(payload, { session }));
  }
  session.updatedAt = Date.now();
  if (!quiet) {
    host.renderSessions?.();
  }
  try {
    host.persistAgentWorkspaceSoon?.();
  } catch {
    /* optional */
  }
}

export function setTitle(title) {
  const el = host.titleEl();
  if (el) {
    el.textContent = shownTitle(title);
  }
}

export function finishThinkingBlock(details, startedAt) {
  if (!details) {
    return;
  }
  details.classList.remove("is-streaming");
  details.classList.add("is-complete");
  if (details.dataset.block === "progress") {
    details.classList.add("is-secondary");
    return;
  }
  const ms = Math.max(400, Date.now() - (startedAt || Date.now()));
  const sec = (ms / 1000).toFixed(ms >= 10000 ? 0 : 1);
  const label = details.querySelector(".agent-thinking-label");
  if (label) {
    label.textContent = say("assistant.thought_for_sec_s", { sec });
  }
  /* Stay collapsed by default; if the user expanded mid-stream, fold after a beat. */
  if (details.open && ctx.reasoningVisible) {
    const collapse = () => {
      if (details.isConnected && ctx.reasoningVisible) {
        details.open = false;
      }
    };
    if (host.prefersReducedMotion()) {
      collapse();
    } else {
      window.setTimeout(collapse, 900);
    }
  }
}

export function renderFollowUpQueue() {
  const root = document.querySelector("[data-agent-queue]");
  if (!root) {
    return;
  }
  root.replaceChildren();
  root.hidden = ctx.followUpQueue.length === 0;
  if (!ctx.followUpQueue.length) {
    requestAnimationFrame(() => host.syncComposerGeometry?.());
    return;
  }
  for (const item of ctx.followUpQueue) {
    const row = document.createElement("div");
    row.className = "agent-queue-item";
    row.dataset.queueId = item.id;
    const text = document.createElement("span");
    text.className = "agent-queue-item-text";
    text.textContent = item.displayText || item.parts?.[0]?.name || item.text;
    text.title = text.textContent;
    const remove = document.createElement("button");
    remove.type = "button";
    remove.className = "agent-queue-item-remove";
    remove.dataset.queueId = item.id;
    remove.setAttribute("aria-label", say("assistant.remove_from_queue"));
    remove.title = say("assistant.remove_from_queue");
    remove.innerHTML = `<span aria-hidden="true">×</span>`;
    row.append(text, remove);
    root.append(row);
  }
  /* Dock grew — remeasure stream clearance under the taller Shelf. */
  requestAnimationFrame(() => host.syncComposerGeometry?.());
}

export function enqueueFollowUp(text, opts = {}) {
  ctx.followUpQueue.push({
    id: `q-${Date.now()}-${ctx.followUpQueue.length}`,
    text,
    displayText: opts.displayText || "",
    parts: Array.isArray(opts.parts) ? opts.parts : undefined,
  });
  renderFollowUpQueue();
}

/** The draft with the waiting messages in front, all in the order in which they
    were written: the field holds only what stands behind the last text or file.
    Only this page sends what waits, and only in the chat it shows. What is saved,
    and what a chat keeps when the person leaves it, is a draft that the person sends. */
export function draftWithWaiting(draft, waiting) {
  if (!waiting.length) return draft;
  const parts = [...waiting.flatMap((item) => (item.parts?.length ? item.parts : [{ ...makeTypedPart(item.text), id: item.id }])), ...draft.parts];
  const typed = parts.splice(parts.findLastIndex((part) => part.kind !== "text") + 1);
  return {
    ...draft,
    text: [...typed.map((part) => part.text), draft.text].filter((text) => String(text || "").trim()).join("\n\n"),
    parts,
  };
}

export function drainFollowUpQueue() {
  const session = ctx.sessions.find((item) => item.id === ctx.activeSessionId);
  if (!ctx.followUpQueue.length || !ctx.active || session?.lastTurn?.error === "approval_required") {
    return;
  }
  if (!modelReady()) {
    host.waitingToDraft?.();
    return;
  }
  const next = ctx.followUpQueue.shift();
  renderFollowUpQueue();
  if (!next?.text) {
    return;
  }
  const target = session || host.ensureSessionForPrompt(next.text);
  const displayText = String(next.displayText || "").trim();
  target.messages.push(stampMessageNode({
    role: "user",
    text: displayText || (Array.isArray(next.parts) && next.parts.length ? "" : next.text),
    modelText: next.text,
    ...(Array.isArray(next.parts) && next.parts.length ? { parts: next.parts } : {}),
  }, { session: target }));
  host.renderSessions();
  appendMessage("user", displayText, { msgIndex: target.messages.length - 1, parts: next.parts, modelText: next.text });
  startTurnForPrompt(next.text);
}

/** Where the messages of a chat go with this model. While Home does not know
 * the model, it says nothing about that. */
function messagesGoTo(offer) {
  if (!offer) return "";
  return offer.routeKind === "local" ? say("assistant.private_on_this_home") : say("assistant.your_messages_go_to_destination", { destination: offer.selectionFacts.destination });
}

/** Without a model the hero names the one step that unlocks chat. Only a
 * successful read that found no usable model may say so: an unprobed or failed
 * read, or a chosen model that is unavailable beside others, keeps the usual
 * hero and the model menu path. */
function paintEmptyModelHint(empty) {
  const { endpointState, onlineOnly } = getLiveInferenceState();
  const noModel = endpointState === "no-model-offers" && !liveDownloadingModel() && !modelUnknownWord();
  empty.querySelector(".agent-harness-empty-sub").textContent = !noModel ? messagesGoTo(selectedLiveOffer())
    : onlineOnly ? ONLINE_MODEL_STATUS : NO_MODEL_STATUS;
  let get = empty.querySelector("[data-agent-get-model]");
  if (noModel && !get) {
    get = document.createElement("button");
    get.type = "button";
    get.className = "agent-harness-empty-action";
    get.dataset.agentGetModel = "";
    get.textContent = say("assistant.get_a_model");
    get.addEventListener("click", () => getLiveInferenceState().onlineOnly ? openAiProviderSettingsFromAgent() : openModelsFromAgent());
    empty.append(get);
  } else if (!noModel) {
    get?.remove();
  }
}

/** The harness calls this when the model list or the choice changes. A word
    about the model follows it; with a model it goes, and what waited stands ready. */
export function refreshEmptyModelHint() {
  const word = document.querySelector("[data-agent-stream-status]")?.textContent;
  if (MODEL_WORDS.includes(word) && !(word === KEEP_FAILED_STATUS && modelKeepWord() === word)) sayModelWord();
  const empty = document.querySelector(".agent-harness-empty");
  if (empty) paintEmptyModelHint(empty);
}

export function showEmptyState() {
  const column = host.streamEl();
  const viewport = host.streamViewportEl();
  if (!column || !viewport) {
    return;
  }
  column.replaceChildren();
  host.clearEmptyState();
  const name = host.signedInFirstName();
  const greeting = name
    ? say("assistant.whats_on_your_mind_name", { name })
    : say("assistant.whats_on_your_mind");
  const empty = document.createElement("div");
  empty.className = "agent-harness-empty";
  empty.setAttribute("role", "status");
  for (const [className, text] of [["agent-harness-empty-greeting", greeting], ["agent-harness-empty-sub", ""]]) {
    const line = document.createElement("p");
    line.className = className;
    line.textContent = text;
    empty.append(line);
  }
  paintEmptyModelHint(empty);
  /* Viewport — not the dock-width column — so the hero sits in true room center. */
  viewport.append(empty);
}

function clearVisibleTranscript() {
  repliesToFormat?.disconnect();
  repliesToFormat = null;
  streamFollowCleanup?.();
  transcriptFollow?.reset();
  host.clearEmptyState?.();
  const column = host.streamEl?.();
  const scroll = host.streamScrollEl?.();
  if (column) {
    column.replaceChildren();
  }
  /* Turns must never leave sibling nodes beside the column — those
     survive column.replaceChildren() and make New chat look like a no-op. */
  if (scroll && scroll !== column) {
    for (const node of [...scroll.children]) {
      if (node === column || node.id === "agent-harness-stream-column") {
        continue;
      }
      node.remove();
    }
  }
}

/* To know where the end is, the browser lays out all messages. While a saved
   conversation is drawn, that is done once, after its last message. */
let drawingConversation = false;

function showEndOfTranscript() {
  if (drawingConversation) return;
  host.scrollStreamToEnd();
  updateJumpToLatestVisibility();
}

/* In a long conversation the replies far above its end keep their plain text
   until the reader comes near them. */
const REPLIES_FORMATTED_AT_ONCE = 100;
const NEAR_THE_READER = "1500px 0px";
let repliesToFormat = null;

function formatWhenNear(row) {
  repliesToFormat ||= new IntersectionObserver((seen, observer) => {
    for (const { isIntersecting, target } of seen) {
      if (!isIntersecting) continue;
      observer.unobserve(target);
      const body = target.querySelector(".agent-msg-body");
      paintAgentMessageBody(body, body.dataset.mdSource);
    }
  }, { root: host.streamScrollEl(), rootMargin: NEAR_THE_READER });
  repliesToFormat.observe(row);
}

function drawMessage(msg, index, { newest = true, plain = false } = {}) {
  if (msg.role === "grant") {
    // Historical grant records are visible records, with authority retained
    // by Runtime. Rendering them does not recreate an approval action.
    appendMessage("grant", msg.text || JSON.stringify(msg, null, 2), {msgIndex: index});
  } else {
    const { progress = null, thinking = "" } = msg.role === "agent" ? msg : {};
    const steps = (progress?.milestones || []).filter(isStep);
    const stopped = progress?.phase === ProgressPhase.STOPPED;
    if (steps.length || stopped || thinking) {
      // The page hides this block while the person does not show reasoning.
      paintProgressView(appendProgressBlock(), {
        revealed: true,
        secondary: true,
        phase: "done",
        currentText: ((steps.length || stopped) && progress.label) || THOUGHT_LABEL,
        current: null,
        milestones: steps,
      }, { reasoning: thinking || "", reasoningVisible: true });
    }
    appendMessage(msg.role, msg.text || msg.modelText || "", {
      msgIndex: index,
      parts: msg.parts,
      modelText: msg.modelText,
      modelGot: msg.modelGot,
      newest,
      plain,
    });
  }
}

/* Regenerate marks what the new reply replaces (`replaced`) and keeps it until
   that reply has text. The model never gets a marked message. */
export function keepReplaced(session) {
  for (const message of session?.messages || []) delete message.replaced;
}

/** The last message to answer. */
function askedMessage(session) {
  return (session?.messages || []).filter((message) => message.role === "user" && !message.replaced).at(-1);
}

const EDITED_IS_GONE_STATUS = say("assistant.the_message_you_were_editing_was_removed_in");
// Without its id nobody can say what became of the message.
const EDIT_IN_FIELD_STATUS = say("assistant.your_edit_is_in_the_message_field");

/** Without a new text the old messages stand again. While a text can still
    come, for an open run or an approval, they keep their mark. */
function showReplacedAgain(session) {
  const marked = (session?.messages || []).filter((message) => message.replaced);
  if (!marked.length) return;
  if (!unresolvedModelTurn(session.lastTurn) && session.lastTurn?.error !== "approval_required") {
    keepReplaced(session);
    host.persistAgentWorkspaceSoon?.();
  }
  for (const message of marked) {
    const index = session.messages.indexOf(message);
    if (!host.streamEl()?.querySelector(`.agent-msg[data-msg-index="${index}"]`)) drawMessage(message, index);
  }
}

export function renderActiveSession({ hideReplaced = false } = {}) {
  const session = ctx.sessions.find((s) => s.id === ctx.activeSessionId);
  const stream = host.streamEl();
  if (!stream) {
    return;
  }
  const typing = document.activeElement?.closest?.(".agent-msg-edit-input");
  if (!session) {
    setTitle("New chat");
    clearVisibleTranscript();
    showEmptyState();
    return;
  }
  setTitle(session.title);
  clearVisibleTranscript();
  returnLostEdits(session);
  if (!session.messages.length) {
    showEmptyState();
    return;
  }
  host.clearEmptyState();
  const { messages } = session;
  const drawn = (msg) => !hideReplaced || !msg.replaced;
  const newestReply = messages.findLastIndex((msg) => msg.role === "agent" && drawn(msg));
  drawingConversation = true;
  try {
    messages.forEach((msg, index) => {
      if (!drawn(msg)) return;
      drawMessage(msg, index, {
        newest: index === newestReply,
        plain: index < messages.length - REPLIES_FORMATTED_AT_ONCE,
      });
    });
  } finally {
    drawingConversation = false;
  }
  showEndOfTranscript();
  if (!hideReplaced) showReplacedAgain(session);
  messages.forEach((msg, index) => {
    const key = session.edits && editKey(session, msg);
    if (key && Object.hasOwn(session.edits, key)) openMessageEditor(index, typing?.dataset.editKey === key ? typing : null);
  });
  host.syncTruthStrip?.();
  setStreamStatus("");
  if (!ctx.turnBusy && unresolvedModelTurn(session.lastTurn)) {
    void startLiveTurnForPrompt("", { resumeTurn: session.lastTurn });
  } else if (session.lastTurn?.state === TurnState.SETTLEMENT_UNKNOWN) {
    showRunSettlement(session.lastTurn);
  } else if (session.lastTurn?.state === TurnState.FAILED) {
    showRunFailure(session.lastTurn);
  } else if (session.lastTurn?.outputRetained === false) {
    showOutputUnretained(session.lastTurn);
  }
}

/** A chat that a join has put beside another one of the same name is a copy, and
    no run writes into a copy. But when the other one has nothing of this page's
    question, its answer belongs to the copy and to nothing else. */
export function keepOwnTurns() {
  for (const session of ctx.sessions) {
    const id = session.lastTurn?.turnId;
    const turn = session.recoveryIdentity && turnStoreGet(id);
    const taken = ctx.sessions.some((other) => other.lastTurn?.turnId === id && other.lastTurn?.attachmentAllowed !== false);
    if (turn && !taken) session.lastTurn = cheapTurnSnapshot(turn);
  }
}

/** What the person has open in the chat that is drawn: the corrections, and the
    message a reader has at the top. Asked before the records change. */
export function openPlace() {
  const session = ctx.sessions.find((s) => s.id === ctx.activeSessionId);
  const place = { chat: session?.id, messages: [...(session?.messages || [])], edits: { ...session?.edits }, first: -1, above: 0 };
  const scroller = host.streamScrollEl?.();
  if (scroller && transcriptFollow && (host.streamEl()?.querySelector("[data-edit-form]") || !transcriptFollow.atEnd)) {
    const edge = scroller.getBoundingClientRect().top;
    const row = [...scroller.querySelectorAll(".agent-msg[data-msg-index]")].find((item) => item.getBoundingClientRect().bottom > edge);
    if (row) {
      place.first = Number(row.dataset.msgIndex);
      place.above = row.getBoundingClientRect().top - edge;
    }
  }
  return place;
}

/** Draws the open chat again after its record has changed under it. The open
    corrections and the place of a reader stay, in their own chat and at their own
    message. Words whose message is gone, or not known, go into the field. */
export function redrawActiveSession({ chat, messages, edits, first, above } = openPlace()) {
  renderActiveSession();
  const session = ctx.sessions.find((s) => s.id === ctx.activeSessionId);
  // A join can keep this chat as a copy, beside the one of the other window.
  const same = Boolean(chat) && [session?.id, session?.recoveryIdentity?.id].includes(chat);
  const at = (key) => session.messages.findIndex((message) => editKey(session, message) === key);
  const now = (index) => at(editKey({ messages }, messages[index]));
  const gone = Object.keys(edits).filter((key) => edits[key].trim() && !(same && at(key) >= 0));
  // The chat itself is gone, and its corrections with it. Their words begin a new one.
  if (!same && !ctx.sessions.some(({ id }) => id === chat)) gone.forEach((key, nth) => host.wordsToDraft(edits[key], nth === 0));
  // The window that took the message away may have put them somewhere else.
  if (gone.some((key) => host.fieldHolds(edits[key]))) {
    setStreamStatus(gone.some((key) => key.startsWith(OLDER_MESSAGE)) ? EDIT_IN_FIELD_STATUS : EDITED_IS_GONE_STATUS);
  }
  if (!same || first < 0) return;
  // Without the message itself, the next one that is still there.
  const top = messages.findIndex((_, index) => index >= first && now(index) >= 0);
  if (top < 0) return;
  const scroller = host.streamScrollEl();
  const showPlace = () => {
    const row = scroller.querySelector(`.agent-msg[data-msg-index="${now(top)}"]`);
    if (row) scroller.scrollTop += row.getBoundingClientRect().top - scroller.getBoundingClientRect().top - (top === first ? above : 0);
  };
  transcriptFollow.leaveEnd();
  showPlace();
  // The rows around it have their real height only when they are drawn.
  const generation = ctx.streamGeneration;
  window.requestAnimationFrame(() => {
    if (ctx.activeSessionId === session.id && ctx.streamGeneration === generation) showPlace();
  });
}

export function appendProgressBlock() {
  const stream = host.streamEl();
  if (!stream) {
    return null;
  }
  host.clearEmptyState();
  const details = document.createElement("details");
  details.className = "agent-thinking agent-progress is-streaming";
  details.dataset.block = "progress";
  details.hidden = true;
  const summary = document.createElement("summary");
  summary.className = "agent-thinking-summary agent-progress-summary";
  summary.addEventListener("click", (event) => {
    if (details.dataset.disclosure !== "true") event.preventDefault();
  });
  const chevron = document.createElement("span");
  chevron.className = "agent-thinking-chevron";
  chevron.setAttribute("aria-hidden", "true");
  const label = document.createElement("span");
  label.className = "agent-thinking-label agent-progress-label";
  summary.append(chevron, label);
  const wrap = document.createElement("div");
  wrap.className = "agent-thinking-body-wrap agent-progress-trace";
  const list = document.createElement("ol");
  list.className = "agent-progress-milestones";
  const raw = document.createElement("div");
  raw.className = "agent-thinking-body agent-progress-raw";
  raw.hidden = true;
  wrap.append(list, raw);
  details.append(summary, wrap);
  stream.append(details);
  return details;
}

function progressGlyphSvg(kind) {
  const common =
    'viewBox="0 0 16 16" width="12" height="12" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"';
  if (kind === "search") {
    return `<svg ${common}><circle cx="7" cy="7" r="4.5"/><path d="m10.5 10.5 3 3"/></svg>`;
  }
  if (kind === "read") {
    return `<svg ${common}><path d="M3.5 3.5h6.5v10H5a1.5 1.5 0 0 1-1.5-1.5V3.5Z"/><path d="M10 3.5h2.5V12A1.5 1.5 0 0 1 11 13.5"/><path d="M6 6.5h2.5M6 9h2.5"/></svg>`;
  }
  if (kind === "code") {
    return `<svg ${common}><path d="m5 5-3 3 3 3M11 5l3 3-3 3"/></svg>`;
  }
  if (kind === "verify") {
    return `<svg ${common}><path d="M3.5 8.5 6.5 11.5 12.5 4.5"/></svg>`;
  }
  if (kind === "finding") {
    return `<svg ${common}><path d="M3 8h10M9.5 4.5 13 8l-3.5 3.5"/></svg>`;
  }
  if (kind === "error") {
    return `<svg ${common}><circle cx="8" cy="8" r="5.5"/><path d="M8 5.5v3M8 10.8h.01"/></svg>`;
  }
  return `<svg ${common}><circle cx="8" cy="8" r="2.2"/></svg>`;
}

function appendProgressItem(list, { className, glyph, text }) {
  const li = document.createElement("li");
  li.className = className;
  li.dataset.glyph = glyph;
  const icon = document.createElement("span");
  icon.className = "agent-progress-glyph";
  icon.setAttribute("aria-hidden", "true");
  icon.innerHTML = progressGlyphSvg(glyph);
  const label = document.createElement("span");
  label.textContent = text;
  li.append(icon, label);
  list.append(li);
}

export function paintProgressView(el, progress, { reasoning = "", reasoningVisible = false } = {}) {
  if (!el || !progress) {
    return;
  }
  const show = Boolean(progress.revealed && (progress.currentText || progress.milestones?.length));
  el.hidden = !show;
  const live =
    progress.phase !== ProgressPhase.DONE &&
    progress.phase !== ProgressPhase.ERROR &&
    progress.phase !== ProgressPhase.STOPPED;
  el.classList.toggle("is-streaming", live);
  el.classList.toggle("is-complete", !live);
  el.classList.toggle("is-secondary", Boolean(progress.secondary));
  el.classList.toggle("is-error", progress.phase === ProgressPhase.ERROR);
  const label = el.querySelector(".agent-progress-label");
  const nextLabel = progress.currentText || "";
  if (label && label.textContent !== nextLabel) {
    label.textContent = nextLabel;
  }
  // The summary owns the current activity; the disclosure owns distinct history.
  const milestones = (progress.milestones || []).filter(
    (milestone) => milestone.text?.trim() && milestone.text.trim() !== nextLabel.trim(),
  );
  const showRaw = Boolean(reasoningVisible && reasoning.trim());
  const hasDisclosure = milestones.length > 0 || showRaw;
  el.dataset.disclosure = String(hasDisclosure);
  if (!hasDisclosure) el.open = false;
  const summary = el.querySelector("summary");
  if (summary) {
    summary.tabIndex = hasDisclosure ? 0 : -1;
    if (hasDisclosure) {
      summary.removeAttribute("aria-disabled");
      summary.title = showRaw ? say("assistant.show_activity_and_reasoning") : say("assistant.show_completed_activity");
    } else {
      summary.setAttribute("aria-disabled", "true");
      summary.removeAttribute("title");
    }
  }
  const list = el.querySelector(".agent-progress-milestones");
  if (list) {
    const keys = JSON.stringify(milestones);
    if (list.dataset.keys !== keys) {
      list.dataset.keys = keys;
      list.replaceChildren();
      for (const m of milestones) {
        appendProgressItem(list, {
          className: m.kind === "finding" ? "is-finding" : "is-done",
          glyph: progressGlyph(m.phase, m.kind),
          text: m.text,
        });
      }
    }
    list.hidden = milestones.length === 0;
  }
  const raw = el.querySelector(".agent-progress-raw");
  if (raw) {
    raw.hidden = !showRaw;
    if (showRaw) {
      // Actual model reasoning stays plain text, including during streaming.
      if (raw.dataset.mdSource !== reasoning) {
        raw.dataset.mdSource = reasoning;
        raw.textContent = reasoning;
      }
    }
  }
}

function paintUserMessageBody(body, text, { parts = null, modelText = "" } = {}) {
  body.replaceChildren();
  body.dataset.mdSource = String(modelText || text || "");
  const chips = Array.isArray(parts)
    ? parts.filter((p) => p && p.kind && p.kind !== "text")
    : [];
  if (chips.length) {
    const row = document.createElement("div");
    row.className = "agent-msg-parts";
    for (const part of chips) {
      const chip = document.createElement("span");
      chip.className = `agent-msg-part-chip${part.kind === "pasted_text" ? " is-paste" : ""}`;
      const name = document.createElement("span");
      name.className = "agent-msg-part-name";
      name.textContent = part.title || part.name || say("assistant.attachment");
      const meta = document.createElement("span");
      meta.className = "agent-msg-part-meta";
      meta.textContent =
        part.kind === "pasted_text"
          ? part.subtitle || say("assistant.pasted_text")
          : part.kind === "image"
            ? say("assistant.image")
            : part.uri
              ? say("assistant.desktop")
              : part.text || !part.size
                ? say("assistant.file")
                : UNREADABLE_FILE;
      chip.append(name, meta);
      row.append(chip);
    }
    body.append(row);
  }
  const prose = String(text || modelText || "").trim();
  if (prose) {
    const block = document.createElement("div");
    block.className = "agent-msg-user-text";
    block.textContent = prose;
    body.append(block);
  }
}

/** Under a question with which the model got only a part of a long text: of an
    earlier one, or of the one in this message. */
function paintModelGot(row, got) {
  row?.querySelectorAll(".agent-msg-got").forEach((note) => note.remove());
  for (const [who, part] of [[say("assistant.from_your_earlier_long_texts_the_model"), got?.earlier], [say("assistant.the_model"), got]]) {
    if (!row || !part?.of) continue;
    const note = document.createElement("div");
    note.className = "agent-msg-stopped agent-msg-got";
    note.textContent = say("assistant.who_got_sent_of_of_characters", { who, sent: Number(part.sent).toLocaleString(), of: Number(part.of).toLocaleString() });
    row.append(note);
  }
}

const MSG_ACTION_ICONS = {
  copy: `<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><rect x="5.5" y="5.5" width="8" height="8" rx="1.5"/><path d="M10.5 3.5v-.8A1.7 1.7 0 0 0 8.8 1H3.7A1.7 1.7 0 0 0 2 2.7v5.1a1.7 1.7 0 0 0 1.7 1.7h.8"/></svg>`,
  edit: `<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M11.5 2.5a1.7 1.7 0 0 1 2 2L5 13l-2.6.6L3 11l8.5-8.5Z"/></svg>`,
  regen: `<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M13.5 6.5A5.5 5.5 0 1 0 14 9.5"/><path d="M13.5 2.5v4h-4"/></svg>`,
  trash: `<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M2.5 4h11M6.5 2h3M4 4l.6 8.6A1.6 1.6 0 0 0 6.2 14h3.6a1.6 1.6 0 0 0 1.6-1.4L12 4"/></svg>`,
};

function makeMsgAction(svg, label, extra = "") {
  const btn = document.createElement("button");
  btn.type = "button";
  btn.className = `agent-msg-action${extra ? ` ${extra}` : ""}`;
  btn.innerHTML = svg;
  btn.title = label;
  btn.setAttribute("aria-label", label);
  return btn;
}

function makeDeleteAction() {
  const del = makeMsgAction(MSG_ACTION_ICONS.trash, say("assistant.delete"), "is-danger");
  del.dataset.deleteMessage = "1";
  del.disabled = Boolean(ctx.turnBusy);
  return del;
}

/* A reply that has just finished streaming gets what a redrawn one has: the
   index of the message it was saved as, Regenerate enabled and Delete. Call
   after commitAgentReply stored it as the session's last message. */
function settleStreamedReply(row, session) {
  if (!row?.isConnected) {
    return;
  }
  const regen = row.querySelector("[data-regenerate]");
  if (regen) {
    regen.disabled = false;
  }
  const index = (session?.messages?.length ?? 0) - 1;
  if (session?.messages?.[index]?.role !== "agent") {
    return;
  }
  /* A resumed partial, or what this reply replaces, was drawn before this row;
     the message now holds this row's text, so a stale row would answer to an
     index that is another message or none. */
  for (const stale of host.streamEl()?.querySelectorAll(".agent-msg[data-msg-index]") || []) {
    if (stale !== row && Number(stale.dataset.msgIndex) >= index) stale.remove();
  }
  row.dataset.msgIndex = String(index);
  const actions = row.querySelector(".agent-msg-actions");
  if (actions && !actions.querySelector("[data-delete-message]")) {
    const del = makeDeleteAction();
    del.disabled = false;
    actions.append(del);
  }
}

/** What a message's Copy writes: a reply's Markdown source (while it streams,
    the source received so far), or the text a sent message shows (what the
    person typed; attachment chips are not text). A reply whose source was never
    recorded copies what it shows. */
export function messageCopyText(row) {
  const body = row?.querySelector(":scope > .agent-msg-body");
  if (!body) {
    return "";
  }
  if (row.dataset.role === "agent") {
    const live = getLiveTurnCanonical();
    if (row.classList.contains("is-streaming") && row.dataset.streamGeneration === String(live.generation)) {
      return String(live.answer || "");
    }
    return String(body.dataset.mdSource || body.textContent || "");
  }
  return body.querySelector(".agent-msg-user-text")?.textContent || "";
}

function discardAgentRow(row) {
  if (!row) {
    return;
  }
  const parent = row.parentElement;
  const wasNewest = row.classList.contains("is-newest-reply");
  row.remove();
  if (!wasNewest || !parent) {
    return;
  }
  [...parent.querySelectorAll(".agent-msg-agent")].at(-1)?.classList.add("is-newest-reply");
}

export function appendMessage(
  role,
  text,
  {
    streaming = false, msgIndex = null, parts = null, modelText = "", modelGot = null, newest = true, plain = false,
  } = {},
) {
  const stream = host.streamEl();
  if (!stream) {
    return null;
  }
  host.clearEmptyState();

  const row = document.createElement("div");
  row.className = `agent-msg agent-msg-${role}${streaming ? " is-streaming" : ""}`;
  row.dataset.role = role;
  if (role === "agent" && newest) {
    for (const prior of stream.querySelectorAll(".agent-msg-agent.is-newest-reply")) {
      if (transcriptFollow?.atEnd) prior.classList.remove("is-newest-reply");
    }
    row.classList.add("is-newest-reply");
  }
  if (msgIndex != null) {
    row.dataset.msgIndex = String(msgIndex);
  }

  if (!["user", "agent"].includes(role)) {
    const label = document.createElement("small");
    label.textContent = String(role); row.append(label);
  }
  const body = document.createElement("div");
  body.className = "agent-msg-body";
  if (role === "agent" && plain) {
    body.dataset.mdSource = String(text ?? "");
    body.textContent = body.dataset.mdSource;
    formatWhenNear(row);
  } else if (role === "agent") {
    paintAgentMessageBody(body, text, { streaming });
  } else {
    paintUserMessageBody(body, text, { parts, modelText });
  }

  const actions = document.createElement("div");
  actions.className = "agent-msg-actions";
  const copyBtn = makeMsgAction(MSG_ACTION_ICONS.copy, say("assistant.copy"));
  copyBtn.dataset.copyMessage = "1";
  actions.append(copyBtn);
  if (role === "user" && !streaming) {
    const edit = makeMsgAction(MSG_ACTION_ICONS.edit, say("assistant.edit_and_resubmit"));
    edit.dataset.editMessage = "1";
    edit.disabled = Boolean(ctx.turnBusy);
    actions.append(edit);
  }
  if (role === "agent") {
    const regen = makeMsgAction(MSG_ACTION_ICONS.regen, say("assistant.regenerate_reply"));
    regen.dataset.regenerate = "1";
    regen.disabled = streaming || Boolean(ctx.turnBusy);
    actions.append(regen);
  }
  if (!streaming) {
    actions.append(makeDeleteAction());
  }

  if (!streaming) {
    row.classList.add("agent-msg-enter");
  }
  row.append(body, actions);
  paintModelGot(row, modelGot);
  stream.append(row);
  showEndOfTranscript();
  return row;
}

/* UTF-8 safe base64 (btoa alone chokes on non-Latin-1). The chat-attachment
   path carries bytes as a dataUrl. */
function utf8ToBase64(text) {
  const bytes = new TextEncoder().encode(String(text ?? ""));
  let binary = "";
  for (let i = 0; i < bytes.length; i += 1) {
    binary += String.fromCharCode(bytes[i]);
  }
  return btoa(binary);
}

/* Open a code/text block from a reply in Home's viewer rail (Documents, via
   the chat-attachment path): content the agent already gave the user, opened
   in the panel — no Library write. */
export function openCodeArtifact(code, lang = "") {
  const body = String(code ?? "");
  if (!body.trim()) {
    return;
  }
  const language = String(lang || "code").trim() || "code";
  const title = say("assistant.language_snippet", { language });
  const mimeType = "text/plain";
  postToHome({
    type: "home-agent:open-viewer",
    request: {
      target: "documents",
      title,
      kind: "code",
      query: { view: "read" },
      deliver: {
        type: "documents:open-chat-attachment",
        attachmentId: `code-${Date.now()}`,
        fileName: `snippet.${language === "code" ? "txt" : language.replace(/[^a-z0-9]/gi, "") || "txt"}`,
        mimeType,
        dataUrl: `data:${mimeType};base64,${utf8ToBase64(body)}`,
      },
    },
  });
}

export function beginDeleteMessage(msgIndex) {
  return askInRow(msgIndex, say("assistant.delete_this_message"), say("assistant.delete"), "deleteConfirm");
}

/* The row itself asks: the Runtime serves app documents without allow-modals,
   so window.confirm() is ignored and returns false. */
function askInRow(msgIndex, text, label, confirmKey) {
  const row = host.streamEl()?.querySelector(`.agent-msg[data-msg-index="${Number(msgIndex)}"]`);
  const actions = row?.querySelector(".agent-msg-actions");
  if (!row || !actions || ctx.turnBusy || row.querySelector("[data-delete-confirm-bar]")) {
    return false;
  }
  actions.hidden = true;
  const bar = document.createElement("div");
  bar.className = "agent-msg-edit-bar agent-msg-delete-confirm";
  bar.dataset.deleteConfirmBar = "1";
  bar.setAttribute("role", "group");
  bar.setAttribute("aria-label", text);
  const question = document.createElement("span");
  question.textContent = text;
  const cancel = document.createElement("button");
  cancel.type = "button";
  cancel.className = "agent-msg-edit-cancel";
  cancel.dataset.deleteCancel = "1";
  cancel.textContent = say("assistant.cancel");
  const confirm = document.createElement("button");
  confirm.type = "button";
  confirm.className = "agent-msg-edit-send";
  confirm.dataset[confirmKey] = "1";
  confirm.textContent = label;
  bar.append(question, cancel, confirm);
  row.append(bar);
  cancel.focus({ preventScroll: true });
  return true;
}

/** Close any open question in a row; true when one was open. */
export function cancelDeleteMessage() {
  const bars = host.streamEl()?.querySelectorAll("[data-delete-confirm-bar]") || [];
  for (const bar of bars) {
    const actions = bar.closest(".agent-msg")?.querySelector(".agent-msg-actions");
    if (actions) actions.hidden = false;
    bar.remove();
  }
  return bars.length > 0;
}

export function deleteMessageAt(msgIndex) {
  const session = ctx.sessions.find((s) => s.id === ctx.activeSessionId);
  if (!session || ctx.turnBusy) {
    return false;
  }
  const index = Number(msgIndex);
  if (!Number.isInteger(index) || index < 0 || index >= session.messages.length) {
    return false;
  }
  session.messages.splice(index, 1);
  session.updatedAt = Date.now();
  host.renderSessions?.();
  renderActiveSession();
  try {
    host.persistAgentWorkspaceSoon?.();
  } catch {
    /* optional */
  }
  return true;
}

/* A correction is kept with its chat, by the message it is for, until it is
   sent or cancelled. So it stays when the messages are drawn again. */
function keepEdit(key, text) {
  const session = ctx.sessions.find((s) => s.id === ctx.activeSessionId);
  if (!session) return;
  const { [key]: _, ...others } = session.edits || {};
  session.edits = text === null ? others : { ...others, [key]: text };
  host.persistAgentWorkspaceSoon?.();
}

const messageWords = (message) => String(message?.modelText || message?.text || "");
const OLDER_MESSAGE = "older:";
/** The name under which the correction of a message is kept. Older chats have
    messages without an id. Their words say which one it is, and among equal ones
    their order. With one of those gone, nothing says it. */
function editKey(session, message) {
  if (!message || message.id) return message?.id;
  const equal = session.messages.filter((other) => !other.id && other.role === message.role && messageWords(other) === messageWords(message));
  return `${OLDER_MESSAGE}${equal.indexOf(message) + 1}/${equal.length}:${contentHash(messageWords(message))}`;
}

/** Corrections whose message is gone return to the field. */
function returnLostEdits(session) {
  const known = new Set(session.messages.map((message) => editKey(session, message)));
  const lost = Object.entries(session.edits || {}).filter(([key]) => !known.has(key));
  for (const [key, text] of lost) {
    keepEdit(key, null);
    if (text.trim()) host.wordsToDraft?.(text, false);
  }
}

export function beginEditUserMessage(msgIndex) {
  return !ctx.turnBusy && openMessageEditor(msgIndex);
}

/** `typing` is the field of this correction as it stood before a redraw. */
function openMessageEditor(msgIndex, typing = undefined) {
  const session = ctx.sessions.find((s) => s.id === ctx.activeSessionId);
  if (!session) {
    return false;
  }
  const index = Number(msgIndex);
  const msg = session.messages[index];
  if (!msg || msg.role !== "user") {
    return false;
  }
  const row = host.streamEl()?.querySelector(`.agent-msg-user[data-msg-index="${index}"]`);
  if (!row || row.querySelector("[data-edit-form]")) {
    return false;
  }
  const body = row.querySelector(".agent-msg-body");
  const actions = row.querySelector(".agent-msg-actions");
  if (!body) {
    return false;
  }
  if (actions) {
    actions.hidden = true;
  }
  const form = document.createElement("form");
  form.className = "agent-msg-edit-form";
  form.dataset.editForm = "1";
  const ta = document.createElement("textarea");
  ta.className = "agent-msg-edit-input";
  const key = editKey(session, msg);
  ta.dataset.editKey = key;
  ta.value = session.edits?.[key] ?? messageWords(msg);
  ta.addEventListener("input", () => keepEdit(key, ta.value));
  ta.rows = Math.min(8, Math.max(2, ta.value.split("\n").length + 1));
  const bar = document.createElement("div");
  bar.className = "agent-msg-edit-bar";
  const cancel = document.createElement("button");
  cancel.type = "button";
  cancel.className = "agent-msg-edit-cancel";
  cancel.dataset.editCancel = "1";
  cancel.textContent = say("assistant.cancel");
  const save = document.createElement("button");
  save.type = "submit";
  save.className = "agent-msg-edit-send";
  save.textContent = submitWords(session, index);
  bar.append(cancel, save);
  form.append(ta, bar);
  body.replaceWith(form);
  if (typing === null) return true;
  ta.focus();
  ta.setSelectionRange(typing?.selectionStart ?? ta.value.length, typing?.selectionEnd ?? ta.value.length);
  return true;
}

/** How many messages go when the question at this index is asked anew. Only
    the reply that names this question as its own is not counted. */
function laterThan({ messages }, index) {
  const [asked, reply] = messages.slice(index, index + 2);
  return messages.length - index - 1 - (reply?.role === "agent" && reply.parentId && reply.parentId === asked.id ? 1 : 0);
}

function submitWords(session, index) {
  const later = laterThan(session, index);
  return later ? say("assistant.save_submit_removes_later_messages", { laterMessages: laterMessages(later) }) : say("assistant.save_submit");
}

const laterMessages = (count) => say("assistant.count_later_messages", { count });

export function cancelEditUserMessage(msgIndex) {
  const session = ctx.sessions.find((s) => s.id === ctx.activeSessionId);
  if (session) keepEdit(editKey(session, session.messages[Number(msgIndex)]), null);
  // Only editors in which nothing is kept close. Other corrections and an answer that grows stay.
  for (const form of host.streamEl()?.querySelectorAll("[data-edit-form]") || []) {
    const row = form.closest(".agent-msg");
    const msg = session?.messages[Number(row.dataset.msgIndex)];
    if (!msg || Object.hasOwn(session.edits || {}, editKey(session, msg))) continue;
    const body = document.createElement("div");
    body.className = "agent-msg-body";
    paintUserMessageBody(body, msg.text || msg.modelText || "", msg);
    form.replaceWith(body);
    row.querySelector(".agent-msg-actions").hidden = false;
  }
  return true;
}

export function submitEditUserMessage(msgIndex, nextText) {
  const session = ctx.sessions.find((s) => s.id === ctx.activeSessionId);
  const text = String(nextText || "").trim();
  if (!session || !text || ctx.turnBusy) {
    return false;
  }
  const index = Number(msgIndex);
  const msg = session.messages[index];
  // Until this can be sent, the chat and the open editor stay as they are.
  if (!msg || msg.role !== "user" || !canSubmitNewTurn() || !modelReady()) {
    return false;
  }
  // Messages that came since the button said how many go: it says so first.
  const save = host.streamEl()?.querySelector(`.agent-msg-user[data-msg-index="${index}"] .agent-msg-edit-send`);
  const words = submitWords(session, index);
  if (save && save.textContent !== words) {
    save.textContent = words;
    return false;
  }
  keepEdit(editKey(session, msg), null);
  keepReplaced(session);
  session.messages = session.messages.slice(0, index);
  session.messages.push(
    stampMessageNode({ role: "user", text, modelText: text }, { session }),
  );
  if (session.title === "New chat" || index === 0) {
    session.title = titleFromPrompt(text);
  }
  session.updatedAt = Date.now();
  host.renderSessions?.();
  renderActiveSession();
  try {
    host.persistAgentWorkspaceSoon?.();
  } catch {
    /* optional */
  }
  startTurnForPrompt(text);
  return true;
}

/** Write the reply at this index anew. The messages after it go as well, which
    the row says first. A row without an index is the last one. */
export function regenerateAgentTurn(msgIndex, { confirmed = false } = {}) {
  const session = ctx.sessions.find((s) => s.id === ctx.activeSessionId);
  if (!session || ctx.turnBusy) {
    return false;
  }
  const reply = msgIndex === undefined ? session.messages.findLastIndex((message) => message.role === "agent") : Number(msgIndex);
  const asked = session.messages.findLastIndex((message, index) => (msgIndex === undefined || index < reply) && message.role === "user");
  if (asked < 0) setStreamStatus(say("assistant.the_question_of_this_reply_is_gone_ask_it"));
  if (asked < 0 || !canSubmitNewTurn() || !modelReady()) {
    return false;
  }
  // Its question can be deleted; then it is one of the messages that go.
  const all = session.messages.length - asked - 1;
  const own = reply === asked + 1 && laterThan(session, asked) < all;
  const later = own ? all - 1 : all;
  if (later > 0 && !confirmed) {
    askInRow(reply, own ? say("assistant.regenerate_this_reply_this_removes_later", { laterMessages: laterMessages(later) })
      : say("assistant.this_reply_may_belong_to_another_question", { laterMessages: laterMessages(later) }), say("assistant.regenerate"), "regenerateConfirm");
    return false;
  }
  const prompt = session.messages[asked].modelText || session.messages[asked].text;
  keepReplaced(session);
  for (const message of session.messages.slice(asked + 1)) message.replaced = true;
  session.updatedAt = Date.now();
  host.renderSessions?.();
  renderActiveSession({ hideReplaced: true });
  try {
    host.persistAgentWorkspaceSoon?.();
  } catch {
    /* optional */
  }
  startTurnForPrompt(prompt);
  if (!ctx.turnBusy) showReplacedAgain(session);
  return true;
}

/** Request cancellation; keep the stream attached until Runtime settles it. */
export function abortAgentStreamNow() {
  if (!ctx?.turnBusy) streamFollowCleanup?.();
  return abortLiveChatStream();
}

export function stopAgentStream({ keepPartial = true, drainQueue = false, cancelRun = true } = {}) {
  /* cancelRun=false = navigation detach: leave the server-side run alive, just stop
     consuming its events. Explicit Stop (default) still fires runs_cancel. */
  if (cancelRun) {
    if (!ctx.turnBusy) streamFollowCleanup?.();
    return abortLiveChatStream();
  }
  streamFollowCleanup?.();
  const canon = getLiveTurnCanonical();
  /* Only an answer that still grows is kept here, in the chat that asked for
     it. A finished answer is in its chat already. */
  const detachedSession = ctx.turnBusy ? ctx.sessions.find((s) => s.id === canon.sessionId) : null;
  detachLiveChatStream();
  clearStreamTimer();
  ctx.streamGeneration += 1;
  const detachedGeneration = ctx.streamGeneration;
  ctx.turnBusy = false;
  setAgentComposerProcessing(false);
  host.setComposerGeometrySuspended?.(false);
  setStreamStatus("");
  const thinking = host.streamEl()?.querySelector(".agent-thinking.is-streaming");
  const streaming = host.streamEl()?.querySelector(".agent-msg-agent.is-streaming");
  const thinkingText = String(
    canon.reasoning ||
      thinking?.dataset.mdSource ||
      thinkingBodyRaw(thinking?.querySelector(".agent-thinking-body")) ||
      "",
  ).trim();
  const raw = String(
    canon.answer || streaming?.querySelector(".agent-msg-body")?.dataset.mdSource || "",
  ).trim();
  /* The words are kept at once: a page that is hidden draws no next frame. */
  if (keepPartial && (raw || thinkingText)) {
    commitAgentReply(detachedSession, raw || thinkingText, thinkingText, {
      partial: true, turn: detachedSession?.lastTurn,
    });
  }
  const reconcile = () => {
    if (ctx.streamGeneration !== detachedGeneration) return;
    if (thinking) {
      finishThinkingBlock(thinking, Number(thinking.dataset.startedAt) || Date.now());
      if (thinking.dataset.block === "progress") {
        const label = thinking.querySelector(".agent-progress-label");
        if (label) {
          label.textContent = say("assistant.run_detached");
        }
      }
    }
    if (!streaming) {
      return;
    }
    streaming.classList.remove("is-streaming");
    streaming.dataset.streamPhase = "presentation_done";
    if (!keepPartial) {
      discardAgentRow(streaming);
      thinking?.remove();
      return;
    }
    const body = streaming.querySelector(".agent-msg-body");
    if (body && raw) {
      body.dataset.mdSource = raw;
      const regen = streaming.querySelector("[data-regenerate]");
      if (regen) {
        regen.disabled = false;
      }
      if (!streaming.querySelector(".agent-msg-stopped")) {
        const note = document.createElement("div");
        note.className = "agent-msg-stopped";
        note.innerHTML =
          `<span>${say("assistant.run_detached_2")}</span>`;
        streaming.append(note);
      }
      return;
    }
    streaming.remove();
    if (!thinkingText) {
      thinking?.remove();
    }
  };
  window.requestAnimationFrame(reconcile);
  if (drainQueue) {
    window.requestAnimationFrame(() => drainFollowUpQueue());
  }
}

export const NO_MODEL_STATUS = say("assistant.get_a_model_to_start_models_run_on_this_home");
// On a Home whose release offers no models that run on it.
export const ONLINE_MODEL_STATUS = say("assistant.get_a_model_to_start_online_models_work_with");
export const ONLINE_MODEL_OFFER_STATUS = say("assistant.no_model_yet_open_system_models_to_add_an");
export const NO_MODEL_OFFER_STATUS =
  say("assistant.no_model_on_this_home_yet_open_marketplace");
export const CHOOSE_MODEL_STATUS = say("assistant.choose_a_model_to_send_this");
/** A Stop that the engine could not confirm. */
export const STOP_UNCONFIRMED_STATUS = say("assistant.stopped_here_home_could_not_confirm_that_the");
export const STOPPED_HERE_STATUS = say("assistant.stopped_here_the_online_model_may_still");
// Of a turn saved before turns kept where their model runs.
export const STOPPED_SOMEWHERE_STATUS = say("assistant.stopped_here_the_model_may_still_finish_its");

export function canSubmitNewTurn() {
  const turn = ctx.sessions.find((s) => s.id === ctx.activeSessionId)?.lastTurn;
  if (!unresolvedModelTurn(turn)) return true;
  showRunSettlement(turn);
  return false;
}

const MODEL_WORDS = [NO_MODEL_OFFER_STATUS, ONLINE_MODEL_OFFER_STATUS, CHOOSE_MODEL_STATUS, KEEPING_MODEL_STATUS, KEEP_FAILED_STATUS,
  CHECKING_MODELS_STATUS, MODEL_ACTIVATING_STATUS, MODELS_UNREAD_STATUS, MODEL_NOT_READY_STATUS];

/** Says above the field why no message can go now, or takes such a word away. */
function sayModelWord() {
  const { live, endpointState, onlineOnly } = getLiveInferenceState();
  const word = live ? "" : modelUnknownWord() || (endpointState !== "no-model-offers" ? CHOOSE_MODEL_STATUS
    : onlineOnly ? ONLINE_MODEL_OFFER_STATUS : NO_MODEL_OFFER_STATUS);
  setStreamStatus(word, { tone: ["", KEEPING_MODEL_STATUS, CHECKING_MODELS_STATUS, MODEL_ACTIVATING_STATUS].includes(word) ? "idle" : "error" });
}

/** Whoever closed the menu before Home answered reads it above the field,
    unless a word about something else stands there. */
export function sayKeepFailed() {
  const word = document.querySelector("[data-agent-stream-status]")?.textContent;
  if (!word || MODEL_WORDS.includes(word)) setStreamStatus(KEEP_FAILED_STATUS, { tone: "error" });
}

/** Asked before anything is taken from the person. */
function modelReady() {
  if (getLiveInferenceState().live) return true;
  sayModelWord();
  if (!keepingModel()) void probeLiveInference({ force: true });
  return false;
}

/** One decision point (one canonical path): a turn runs on the typed model
 *  contract or it does not run. Nothing here invents a reply. */
export function startTurnForPrompt(userText) {
  const session = ctx.sessions.find((s) => s.id === ctx.activeSessionId);
  if (unresolvedModelTurn(session?.lastTurn)) {
    if (!ctx.turnBusy) void startLiveTurnForPrompt("", { resumeTurn: session.lastTurn });
    return;
  }
  if (modelReady()) void startLiveTurnForPrompt(userText);
}

/** Live-turn renderer: tokens buffer independently of DOM.
 *  Per-flush work is bounded by new material + a small tail, never by the
 *  accumulated answer. Immutable frozen blocks (markdown once per closed
 *  slice) + one mutable tail (appendData). Think stays out of layout until
 *  opened after the turn. MODEL_DONE markdowns remaining tail only — never
 *  re-parses committed frozen blocks. */

const STREAM_HOLD_OPENERS = /(\*\*|`|\[|!\[|\$\$|\$)\s*$/;
const MAX_TAIL_CHARS = 1200;
const MAX_TAIL_OPEN_STRUCTURE = 24_000;
const TARGET_FROZEN_BLOCK = 800;
const MIN_FROZEN_BLOCK = 400;
const MARKDOWN_FREEZE_BUDGET_MS = 8;

function fenceOpen(text) {
  return (String(text).split("```").length - 1) % 2 === 1;
}

function displayMathOpen(text) {
  return (String(text).split("$$").length - 1) % 2 === 1;
}

function lastOpenFenceIndex(text) {
  const source = String(text);
  if (!fenceOpen(source)) {
    return -1;
  }
  return source.lastIndexOf("```");
}

function maxTailChars(text) {
  return fenceOpen(text) || displayMathOpen(text) ? MAX_TAIL_OPEN_STRUCTURE : MAX_TAIL_CHARS;
}

function cutIsBlockBoundary(text, cut) {
  if (cut <= 0 || cut > text.length) {
    return false;
  }
  return text[cut - 1] === "\n";
}

function streamHoldIncomplete(text) {
  return String(text).replace(STREAM_HOLD_OPENERS, "");
}

function chooseSemanticCut(text, target = TARGET_FROZEN_BLOCK) {
  const source = String(text || "");
  if (source.length <= target) {
    return 0;
  }
  const fenceAt = lastOpenFenceIndex(source);
  if (fenceAt >= 0) {
    return fenceAt >= MIN_FROZEN_BLOCK ? fenceAt : 0;
  }
  if (displayMathOpen(source)) {
    const mathAt = source.lastIndexOf("$$");
    return mathAt >= MIN_FROZEN_BLOCK ? mathAt : 0;
  }
  const windowEnd = Math.min(source.length, target + 400);
  const window = source.slice(0, windowEnd);
  const para = window.lastIndexOf("\n\n", target);
  if (para >= MIN_FROZEN_BLOCK) {
    return para + 2;
  }
  const nl = window.lastIndexOf("\n", target);
  if (nl >= MIN_FROZEN_BLOCK) {
    return nl + 1;
  }
  return target;
}

function streamChooseFlushDelay(charsPerSecond) {
  if (charsPerSecond < 100) {
    return 25;
  }
  if (charsPerSecond < 500) {
    return 50;
  }
  if (charsPerSecond < 1500) {
    return 75;
  }
  return 100;
}

function streamShouldFlush(buffer, elapsedMs) {
  if (elapsedMs > 100) {
    return true;
  }
  if (
    buffer.endsWith(". ") ||
    buffer.endsWith("? ") ||
    buffer.endsWith("! ") ||
    buffer.endsWith(", ") ||
    buffer.endsWith("\n")
  ) {
    return true;
  }
  return buffer.length > 120;
}

function streamPercentile(values, p) {
  if (!values.length) {
    return 0;
  }
  const sorted = [...values].sort((a, b) => a - b);
  const idx = Math.min(sorted.length - 1, Math.max(0, Math.ceil((p / 100) * sorted.length) - 1));
  return sorted[idx];
}

function streamPearson(xs, ys) {
  const n = Math.min(xs.length, ys.length);
  if (n < 8) {
    return null;
  }
  let sx = 0;
  let sy = 0;
  let sxx = 0;
  let syy = 0;
  let sxy = 0;
  for (let i = 0; i < n; i += 1) {
    const x = xs[i];
    const y = ys[i];
    sx += x;
    sy += y;
    sxx += x * x;
    syy += y * y;
    sxy += x * y;
  }
  const num = n * sxy - sx * sy;
  const den = Math.sqrt((n * sxx - sx * sx) * (n * syy - sy * sy));
  if (!(den > 1e-9)) {
    return 0;
  }
  return num / den;
}

function streamSlopePerChar(xs, ys) {
  const n = Math.min(xs.length, ys.length);
  if (n < 8) {
    return null;
  }
  let sx = 0;
  let sy = 0;
  let sxx = 0;
  let sxy = 0;
  for (let i = 0; i < n; i += 1) {
    sx += xs[i];
    sy += ys[i];
    sxx += xs[i] * xs[i];
    sxy += xs[i] * ys[i];
  }
  const den = n * sxx - sx * sx;
  if (!(Math.abs(den) > 1e-9)) {
    return 0;
  }
  return (n * sxy - sx * sy) / den;
}

function streamBucketP95(traces) {
  const edges = [0, 10000, 25000, 50000, 100000, Infinity];
  const labels = ["p95_0_10k", "p95_10_25k", "p95_25_50k", "p95_50_100k", "p95_100k_plus"];
  const out = {};
  for (let i = 0; i < labels.length; i += 1) {
    const lo = edges[i];
    const hi = edges[i + 1];
    const durs = traces
      .filter((row) => row.answerLen >= lo && row.answerLen < hi)
      .map((row) => row.dur);
    out[labels[i]] = durs.length ? Number(streamPercentile(durs, 95).toFixed(2)) : "n/a";
  }
  return out;
}

function scheduleIdleWork(fn) {
  if (typeof requestIdleCallback === "function") {
    requestIdleCallback(() => fn(), { timeout: 4000 });
    return;
  }
  window.setTimeout(fn, 32);
}

/** Live turn: contract runs_events → scheduled DOM. Stop requests cancellation. */
async function startLiveTurnForPrompt(userText, { resumeTurn = null } = {}) {
  if (resumeTurn && (resumeTurn.attachmentAllowed === false || resumeTurn.actorCapsule && resumeTurn.actorCapsule !== "assistant" || !resumeTurn.providerRunId)) {
    showRunSettlement(resumeTurn);
    return;
  }
  streamFollowCleanup?.();
  detachLiveChatStream();
  clearStreamTimer();
  // An open question in a row did not count the messages of this turn.
  cancelDeleteMessage();
  const generation = (ctx.streamGeneration += 1);
  ctx.turnBusy = true;
  setAgentComposerProcessing(true);
  host.setComposerGeometrySuspended?.(true);
  setStreamStatus("");
  ensureJumpToLatest();

  let session = ctx.sessions.find((s) => s.id === ctx.activeSessionId);
  let liveTurn = null;
  let stopped = false;
  const t0 = Date.now();
  const timings = {
    t0,
    t1: 0,
    t2: 0,
    t3: 0,
    t4: 0,
    t5: 0,
    t6: 0,
  };
  const state = {
    pendingAnswer: "",
    pendingReasoning: "",
    frozenLen: 0,
    frozenBlocks: 0,
    complete: false,
    renderQueued: false,
    seq: 0,
    appliedSeq: -1,
    phase: "generating",
    quality: "plain",
    lastFlushMs: 0,
  };
  const answerChunks = [];
  const reasoningChunks = [];
  let answerLen = 0;
  let reasoningLen = 0;
  let tail = "";
  let cachedAnswer = null;
  let cachedReasoning = null;
  /* An answer that goes on is read from its beginning again. The words that its
     chat has already stand there, and stay, until more than those have come. */
  const begun = resumeTurn && session?.messages.at(-1);
  const kept = begun?.role === "agent" && begun.partial && !begun.replaced ? String(begun.text || "") : "";
  const getAnswer = () => {
    if (cachedAnswer == null) cachedAnswer = answerChunks.join("");
    return cachedAnswer.trim().length < kept.length ? kept : cachedAnswer;
  };
  let catchingUp = Boolean(kept);
  const getReasoning = () => {
    if (cachedReasoning != null) {
      return cachedReasoning;
    }
    cachedReasoning = reasoningChunks.join("");
    return cachedReasoning;
  };
  liveTurnCanonical.generation = generation;
  liveTurnCanonical.sessionId = session?.id;
  liveTurnCanonical.answer = "";
  liveTurnCanonical.reasoning = "";
  liveTurnCanonical.getAnswer = getAnswer;
  liveTurnCanonical.getReasoning = getReasoning;
  liveTurnCanonical.seq = 0;
  liveTurnCanonical.appliedSeq = -1;
  liveTurnCanonical.phase = "generating";
  const perf = {
    chunks: 0,
    renders: 0,
    renderTime: 0,
    skipped: 0,
    traces: [],
    longTasks: [],
    slowFrames: 0,
    tailInvariantViolations: 0,
    freezeMs: 0,
    appendMs: 0,
    followMs: 0,
    progressMs: 0,
    markdownMs: 0,
    markdownFreezes: 0,
    markdownDegraded: 0,
  };
  let renderTimer = 0;
  let renderAbort = null;
  let lastFlushAt = 0;
  let sawFirstToken = false;
  let answerNotifiedAt = 0;
  let hiddenBuffered = false;
  let progressEl = null;
  let revealTimer = 0;
  let longTaskObserver = null;
  let frameWatch = 0;
  let streamingFlush = false;
  let finalizing = false;
  let progressFlushTimer = 0;
  let heartbeatTimer = 0;
  let lastHeartbeat = performance.now();
  const qos = createStreamQos();
  heartbeatTimer = window.setInterval(() => {
    const now = performance.now();
    const lag = now - lastHeartbeat - 250;
    qos.metrics.maxEventLoopLagMs = Math.max(qos.metrics.maxEventLoopLagMs, lag);
    lastHeartbeat = now;
  }, 250);
  try {
    longTaskObserver = new PerformanceObserver((list) => {
      for (const entry of list.getEntries()) {
        if (perf.longTasks.length >= LONG_TASK_TRACE_LIMIT) {
          perf.longTasks.shift();
        }
        perf.longTasks.push({
          duration: Number(entry.duration.toFixed(1)),
          startTime: Number(entry.startTime.toFixed(0)),
        });
      }
    });
    longTaskObserver.observe({ type: "longtask", buffered: true });
  } catch {
    longTaskObserver = null;
  }
  const materializeCanonical = () => {
    const answer = getAnswer();
    const reasoning = getReasoning();
    liveTurnCanonical.answer = answer;
    liveTurnCanonical.reasoning = reasoning;
    delete liveTurnCanonical.getAnswer;
    delete liveTurnCanonical.getReasoning;
    return { answer, reasoning };
  };
  const progress = createProgressController({
    generationId: generation,
    onChange: (next) => {
      if (generation !== ctx.streamGeneration) {
        return;
      }
      if (!progressEl && next.revealed) {
        progressEl = appendProgressBlock();
        if (kept && progressEl) answerRow?.before(progressEl);
      }
      paintProgressView(progressEl, next, {
        reasoning: ctx.reasoningVisible ? getReasoning() : "",
        reasoningVisible: ctx.reasoningVisible,
      });
      /* The status line appears and grows below the newest message: a
         following reader keeps it in view above the composer. */
      followAfterFlush();
    },
  });
  revealTimer = window.setTimeout(() => {
    if (generation !== ctx.streamGeneration) {
      return;
    }
    if (answerLen >= MEANINGFUL_ANSWER_THRESHOLD) {
      return;
    }
    progress.dispatch({ type: "REVEAL" });
  }, PROGRESS_REVEAL_DELAY_MS);
  let answerRow = null;
  let answerBody = null;
  let frozenEl = null;
  let tailEl = null;
  let tailNode = null;
  let paintedTail = "";

  const setPhase = (phase) => {
    state.phase = phase;
    liveTurnCanonical.phase = phase;
    if (answerRow) {
      answerRow.dataset.streamPhase = phase;
    }
  };

  const syncCanonical = () => {
    liveTurnCanonical.seq = state.seq;
    liveTurnCanonical.appliedSeq = state.appliedSeq;
  };

  const adaptQuality = () => {
    /* Live tokens stay plain. Markdown/KaTeX on freeze slices is what pegs
       Brave on table replies (recursive JIT, 100% CPU, caret never moves). */
    if (!state.complete) {
      state.quality = "plain";
      return;
    }
    const avg = perf.renders ? perf.renderTime / perf.renders : 0;
    const last = state.lastFlushMs;
    let next = state.quality;
    if (avg > 20 || last > 16) {
      next = "plain";
    } else if (avg > 12 || last > STREAM_BUDGET_MS) {
      next = "simple";
    } else if (avg < 6 && last < 4 && next !== "rich" && !streamPrefersReducedMotion()) {
      next = next === "plain" ? "simple" : "rich";
    }
    if (next !== state.quality) {
      state.quality = next;
      answerRow?.classList.toggle("agent-stream-degraded", next !== "rich");
    }
  };

  const selectionInStream = () => {
    const sel = window.getSelection?.();
    if (!sel || sel.isCollapsed || !sel.rangeCount) {
      return false;
    }
    const node = sel.anchorNode;
    return Boolean(node && (answerRow?.contains(node) || progressEl?.contains(node)));
  };

  const followAfterFlush = () => followTranscriptToEnd(host.streamScrollEl?.());
  const scroller = host.streamScrollEl?.();
  const onVisibility = () => {
    if (!streamTabHidden() && hiddenBuffered && generation === ctx.streamGeneration) {
      hiddenBuffered = false;
      flushStreamingUI(true);
    }
  };
  scroller?.classList.add("is-live-streaming");
  transcriptFollow?.reset();
  document.addEventListener("visibilitychange", onVisibility);
  const releaseFollow = () => {
    document.removeEventListener("visibilitychange", onVisibility);
    if (streamFollowCleanup === releaseFollow) streamFollowCleanup = null;
    if (generation === ctx.streamGeneration) {
      scroller?.classList.remove("is-live-streaming", "is-follow-bottom");
      followAfterFlush();
    }
  };
  streamFollowCleanup = releaseFollow;

  if (kept) {
    answerRow = host.streamEl()?.querySelector(`.agent-msg-agent[data-msg-index="${session.messages.length - 1}"]`) || null;
    answerBody = answerRow?.querySelector(".agent-msg-body") || null;
    answerRow?.querySelector(".agent-msg-stopped")?.remove();
  }

  const ensureAnswerShell = () => {
    if (tailEl || catchingUp) {
      return;
    }
    answerRow ||= appendMessage("agent", "", { streaming: true });
    answerBody = answerRow?.querySelector(".agent-msg-body") || null;
    if (!answerBody) {
      return;
    }
    answerRow.classList.add("is-streaming");
    answerRow.dataset.streamPhase = state.phase;
    answerRow.dataset.streamGeneration = String(generation);
    answerBody.textContent = "";
    delete answerBody.dataset.mdPainted;
    frozenEl = document.createElement("div");
    frozenEl.className = "agent-stream-frozen";
    tailEl = document.createElement("span");
    tailEl.className = "agent-stream-tail";
    tailNode = document.createTextNode("");
    tailEl.append(tailNode);
    answerBody.append(frozenEl, tailEl);
  };

  const freezeSlice = (text, { markdown = false } = {}) => {
    if (!text || !frozenEl) {
      return;
    }
    const wrap = document.createElement("div");
    wrap.className = "agent-stream-frozen-block";
    const useMarkdown =
      markdown &&
      state.complete &&
      state.quality !== "plain" &&
      text.length <= RICH_MARKDOWN_MAX_CHARS &&
      !fenceOpen(text) &&
      !displayMathOpen(text);
    if (useMarkdown) {
      const t0 = performance.now();
      try {
        const html = renderMarkdown(text, { streaming: false });
        const ms = performance.now() - t0;
        perf.markdownMs += ms;
        perf.markdownFreezes += 1;
        if (ms > MARKDOWN_FREEZE_BUDGET_MS) {
          wrap.textContent = text;
          perf.markdownDegraded += 1;
        } else {
          const tmpl = document.createElement("template");
          tmpl.innerHTML = html;
          wrap.replaceChildren(tmpl.content);
          wrap.dataset.mdPainted = "1";
        }
      } catch {
        wrap.textContent = text;
        perf.markdownDegraded += 1;
      }
    } else {
      wrap.textContent = text;
    }
    frozenEl.append(wrap);
    state.frozenBlocks += 1;
  };

  const enforceTailBound = () => {
    let guard = 0;
    while (tail.length > maxTailChars(tail) && guard < 32) {
      guard += 1;
      let cut = chooseSemanticCut(tail, TARGET_FROZEN_BLOCK);
      if (cut < MIN_FROZEN_BLOCK) {
        cut = Math.min(TARGET_FROZEN_BLOCK, tail.length);
      }
      const slice = tail.slice(0, cut);
      const markdown =
        state.quality !== "plain" &&
        cutIsBlockBoundary(tail, cut) &&
        !fenceOpen(slice) &&
        !displayMathOpen(slice);
      freezeSlice(slice, { markdown });
      tail = tail.slice(cut);
      state.frozenLen += cut;
      paintedTail = "";
      if (tailNode) {
        tailNode.data = "";
      }
    }
  };

  const setTailDisplay = (next) => {
    if (!tailNode) {
      return;
    }
    if (next.startsWith(paintedTail)) {
      const extra = next.slice(paintedTail.length);
      if (extra) {
        tailNode.appendData(extra);
        paintedTail = next;
      }
      return;
    }
    tailNode.data = next;
    paintedTail = next;
  };

  const flushStreamingUI = (force = false) => {
    if (streamingFlush) {
      /* Never drain QoS with no-op handlers, and never recurse. */
      if (!state.renderQueued && (state.pendingAnswer || qos.queues.answer.length)) {
        scheduleRender();
      }
      return;
    }
    streamingFlush = true;
    try {
    if (generation !== ctx.streamGeneration) {
      return;
    }
    if (!force && state.seq <= state.appliedSeq) {
      return;
    }
    if (!force && streamTabHidden()) {
      hiddenBuffered = true;
      return;
    }
    const pending = state.pendingAnswer;
    const elapsed = Date.now() - lastFlushAt;
    if (!force && pending && !streamShouldFlush(pending, elapsed) && elapsed < 100) {
      scheduleRender();
      return;
    }
    if (!force && selectionInStream()) {
      perf.skipped += 1;
      return;
    }
    const started = performance.now();
    const quality = state.quality;
    let progressMs = 0;
    let freezeMs = 0;
    let appendMs = 0;
    let markdownBefore = perf.markdownMs;
    const qosFlush = qos.flushPresentation({
      applyAnswer: () => {},
      applyProgress: (item) => {
        if (item?.key === "thinking") {
          progress.dispatch({
            type: "PHASE_CHANGED",
            phase: ProgressPhase.ANALYZING,
            source: "system",
          });
          progress.dispatch({ type: "REVEAL" });
        } else if (item?.key === "answering" && !answerNotifiedAt && answerLen) {
          answerNotifiedAt = answerLen;
          progress.dispatch({
            type: "ANSWER_STARTED",
            chars: answerLen,
          });
        }
      },
    });
    if (qosFlush.reschedule && (state.pendingAnswer || qos.queues.answer.length) && !state.renderQueued) {
      scheduleRender();
    }
    if (state.pendingAnswer || force) {
      ensureAnswerShell();
      if (tailEl) {
        const f0 = performance.now();
        enforceTailBound();
        freezeMs = performance.now() - f0;
        if (tail.length > maxTailChars(tail) + 400) {
          perf.tailInvariantViolations += 1;
          console.error("STREAM TAIL INVARIANT VIOLATED", {
            tailChars: tail.length,
            answerChars: answerLen,
            fenceOpen: fenceOpen(tail),
          });
        }
        const a0 = performance.now();
        setTailDisplay(streamHoldIncomplete(tail));
        appendMs = performance.now() - a0;
      }
      state.pendingAnswer = "";
      if (!timings.t4 && answerLen) {
        timings.t4 = Date.now();
      }
      followAfterFlush();
    }
    state.appliedSeq = state.seq;
    syncCanonical();
    lastFlushAt = Date.now();
    const dur = performance.now() - started;
    state.lastFlushMs = dur;
    perf.renders += 1;
    perf.renderTime += dur;
    perf.freezeMs += freezeMs;
    perf.appendMs += appendMs;
    perf.progressMs += progressMs;
    if (perf.traces.length >= STREAM_TRACE_LIMIT) {
      perf.traces.shift();
    }
    perf.traces.push({
      t: lastFlushAt - t0,
      seq: state.seq,
      dur: Number(dur.toFixed(2)),
      freezeMs: Number(freezeMs.toFixed(2)),
      appendMs: Number(appendMs.toFixed(2)),
      progressMs: Number(progressMs.toFixed(2)),
      markdownMs: Number((perf.markdownMs - markdownBefore).toFixed(2)),
      quality,
      answerLen,
      tailLen: tail.length,
      frozenBlocks: state.frozenBlocks,
      hidden: streamTabHidden(),
      follow: transcriptFollow?.atEnd ?? true,
    });
    adaptQuality();
    } finally {
      streamingFlush = false;
    }
  };

  const scheduleRender = () => {
    if (state.renderQueued) {
      return;
    }
    state.renderQueued = true;
    const elapsed = Date.now() - t0;
    const chars = answerLen + reasoningLen;
    const cps = elapsed > 0 ? (chars / elapsed) * 1000 : 0;
    let delay = streamChooseFlushDelay(cps);
    if (state.quality === "simple") {
      delay = Math.max(delay, 80);
    }
    if (state.lastFlushMs > STREAM_BUDGET_MS) {
      delay = Math.max(delay, 120);
    }
    if (streamTabHidden()) {
      delay = Math.max(delay, 800);
    }
    const run = () => {
      state.renderQueued = false;
      renderTimer = 0;
      flushStreamingUI(false);
    };
    /* Never scheduler.postTask(background): Brave starves it behind rAF/layout,
       renderQueued stays true, tokens never paint, caret sits empty. */
    renderTimer = window.setTimeout(run, delay);
  };

  try {
    const lastUser = askedMessage(session);
    const turnId = resumeTurn?.turnId || newTurnId();
    const reasoning = resolveReasoningPolicy(ctx.reasoningEffort || "medium");
    let turn = turnStorePut(
      resumeTurn || createTurnManifest({
        turnId,
        inputParts: Array.isArray(lastUser?.parts) ? lastUser.parts : [],
        reasoning,
        startedAt: timings.t0,
      }),
    );
    const persistTurn = (next) => {
      const first = !liveTurn;
      turn = next || turn;
      liveTurn = turn;
      /* A save that joins another window's chats replaces the records, and can
         give this chat another id. The chat of a turn is the one that has it. */
      if (!first) session = ctx.sessions.find((s) => (turn.turnId
        ? s.lastTurn?.turnId === turn.turnId && s.lastTurn.attachmentAllowed !== false : s.id === session?.id));
      if (session) {
        session.lastTurn = cheapTurnSnapshot(turn);
      }
      try {
        host.persistAgentWorkspaceSoon?.();
      } catch {
        /* optional */
      }
    };
    persistTurn(turn);
    let compiled;
    try {
      if (resumeTurn) {
        compiled = { messages: [], manifest: null };
      } else {
        turnStorePatch(turnId, { state: TurnState.COMPILING_CONTEXT });
        persistTurn(turnStoreGet(turnId) || turn);
        compiled = compileLiveContext({
          session,
          systemPrompt: ctx.systemPrompt,
          notes: ctx.agentNotes,
          maxTokens: ctx.maxTokens,
          debug: host.debug === true,
        });
        if (lastUser) {
          lastUser.modelGot = compiled.manifest.modelGot;
          paintModelGot(host.streamEl()?.querySelector(
            `.agent-msg-user[data-msg-index="${session.messages.indexOf(lastUser)}"]`), lastUser.modelGot);
        }
        persistTurn(
          turnStorePatch(turnId, {
            state: TurnState.READY,
            contextManifestId: compiled.manifest.id,
            semanticContextHash: compiled.manifest.semanticContextHash,
            providerPayloadHash: compiled.manifest.providerPayloadHash,
            estimatedInputTokens: compiled.manifest.estimatedInputTokens,
            transcriptChars: compiled.manifest.transcriptChars,
          }),
        );
      }
    } catch (err) {
      persistTurn(
        turnStorePatch(turnId, {
          state: TurnState.FAILED,
          error: String(err?.code || err?.message || "context").slice(0, 120),
          completedAt: Date.now(),
        }),
      );
      throw err;
    }
    let waitingShown = false;
    const showWaiting = (waiting, ahead, refused = false) => {
      if (generation !== ctx.streamGeneration || (!waiting && !waitingShown)) return;
      waitingShown = waiting;
      setStreamStatus(!waiting ? "" : refused ? LINE_FULL_STATUS : waitingStatus(ahead));
    };
    const result = await streamChatViaContract(compiled.messages, {
      maxTokens: ctx.maxTokens,
      requestedEffort: ctx.reasoningEffort || "medium",
      contextManifest: compiled.manifest,
      turnManifest: turn,
      inputParts: Array.isArray(lastUser?.parts) ? lastUser.parts : [],
      onState: (next) => {
        persistTurn(next);
        if (generation !== ctx.streamGeneration) return;
        if (next.state === TurnState.CANCEL_PENDING) {
          waitingShown = false;
          setStreamStatus(say("assistant.cancel_requested_waiting_for_runtime"));
        }
        if (next.state === TurnState.SETTLEMENT_UNKNOWN) showRunSettlement(next);
        if (next.state === TurnState.FAILED) showRunFailure(next);
      },
      onWaiting: showWaiting,
      onStop: () => { stopped = true; },
      onMissed: (missed) => {
        if (generation === ctx.streamGeneration) setStreamStatus(missed ? LOOKING_AGAIN_STATUS : "");
      },
      onNamedLate: () => {
        // Whoever has the chat open again reads the answer now.
        if (ctx.active && !ctx.turnBusy && session && session.id === ctx.activeSessionId) redrawActiveSession();
      },
      onAccepted: ({ run_id } = {}) => {
          showWaiting(false);
          persistTurn(turnStoreGet(turnId));
          if (!timings.t1) {
            timings.t1 = Date.now();
          }
          progress.dispatch({
            type: "PHASE_CHANGED",
            phase: ProgressPhase.PLANNING,
            source: "system",
          });
        },
        onDelta: (payload) => {
          if (generation !== ctx.streamGeneration) {
            return;
          }
          const nextSeq = Number.isFinite(payload.seq) ? payload.seq : state.seq + 1;
          if (nextSeq <= state.seq) {
            return;
          }
          state.seq = nextSeq;
          perf.chunks += 1;
          if (!timings.t2) {
            timings.t2 = Date.now();
          }
          const reasoningDelta = payload.reasoningDelta
            || (payload.reasoning && payload.reasoning.length > reasoningLen
              ? payload.reasoning.slice(reasoningLen)
              : "");
          const contentDelta = payload.contentDelta
            || (payload.content && payload.content.length > answerLen
              ? payload.content.slice(answerLen)
              : "");
          if (!reasoningDelta && !contentDelta) {
            return;
          }
          if (reasoningDelta) {
            cachedReasoning = null;
            reasoningChunks.push(reasoningDelta);
            reasoningLen += reasoningDelta.length;
            qos.ingestEvent({ type: "thinking.delta", delta: reasoningDelta });
            if (!progressFlushTimer) {
              progressFlushTimer = window.setTimeout(() => {
                progressFlushTimer = 0;
                qos.flushPresentation({
                  applyAnswer: () => {},
                  applyProgress: (item) => {
                    if (item?.key !== "thinking") {
                      return;
                    }
                    progress.dispatch({
                      type: "PHASE_CHANGED",
                      phase: ProgressPhase.ANALYZING,
                      source: "system",
                    });
                    progress.dispatch({ type: "REVEAL" });
                  },
                });
                // A reasoning delta need not change the current progress phase.
                paintProgressView(progressEl, progress.getState(), {
                  reasoning: ctx.reasoningVisible ? getReasoning() : "",
                  reasoningVisible: ctx.reasoningVisible,
                });
              }, 0);
            }
          }
          if (contentDelta) {
            cachedAnswer = null;
            answerChunks.push(contentDelta);
            answerLen += contentDelta.length;
            tail += contentDelta;
            state.pendingAnswer += contentDelta;
            qos.ingestEvent({ type: "answer.delta", delta: contentDelta });
            if (catchingUp && answerLen > kept.length && getAnswer() !== kept) {
              catchingUp = false;
              flushStreamingUI(true);
            }
            if (/\S/.test(tail) && !tailEl) {
              ensureAnswerShell();
              setTailDisplay(streamHoldIncomplete(tail.length > 800 ? tail.slice(-800) : tail));
            }
            if (!answerNotifiedAt) {
              answerNotifiedAt = answerLen;
              progress.dispatch({
                type: "ANSWER_STARTED",
                chars: answerLen,
              });
            } else if (
              answerNotifiedAt < MEANINGFUL_ANSWER_THRESHOLD &&
              answerLen >= MEANINGFUL_ANSWER_THRESHOLD
            ) {
              answerNotifiedAt = answerLen;
              progress.dispatch({
                type: "ANSWER_STARTED",
                chars: answerLen,
              });
            }
          }
          syncCanonical();
          if (!sawFirstToken && (reasoningLen || answerLen)) {
            sawFirstToken = true;
            timings.t3 = Date.now();
          }
          if (contentDelta) {
            scheduleRender();
          }
        },
      },
    );
    timings.t5 = Date.now();
    if (generation !== ctx.streamGeneration) {
      return;
    }
    stopped ||= result.aborted;
    if (result.detached || result.settlementUnknown) {
      const partial = materializeCanonical();
      commitAgentReply(session, partial.answer, partial.reasoning, { partial: true, turn: result.turnManifest });
      answerRow?.classList.remove("is-streaming");
      paintAgentMessageBody(answerBody, String(partial.answer || "").trim());
      settleStreamedReply(answerRow, session);
      if (stopped && result.settlementUnknown) {
        /* Local engines cannot confirm a stop; the turn keeps its unknown state. A
           model elsewhere may go on, and that can cost something. */
        progress.dispatch({ type: "GENERATION_STOPPED" });
        const { onThisHome } = result.turnManifest;
        setStreamStatus(onThisHome == null ? STOPPED_SOMEWHERE_STATUS : onThisHome ? STOP_UNCONFIRMED_STATUS : STOPPED_HERE_STATUS);
        return;
      }
      progress.dispatch({ type: "GENERATION_ERROR", text: say("assistant.settlement_unknown") });
      showRunSettlement(result.turnManifest);
      return;
    }
    if (result.outputUnretained) {
      const partial = materializeCanonical();
      syncCanonical();
      state.renderQueued = false;
      renderAbort?.abort();
      renderAbort = null;
      if (renderTimer) {
        window.clearTimeout(renderTimer);
        renderTimer = 0;
      }
      setPhase("finalizing");
      qos.ingestEvent({ type: "completed" });
      flushStreamingUI(true);
      const answer = String(partial.answer || "").trim();
      const reasoning = String(partial.reasoning || "").trim();
      commitAgentReply(session, answer, reasoning, { turn: result.turnManifest });
      answerRow?.classList.remove("is-streaming");
      paintAgentMessageBody(answerBody, answer);
      if (!answer) {
        progressEl?.remove();
        discardAgentRow(answerRow);
      }
      settleStreamedReply(answerRow, session);
      if (session && result.turnManifest) {
        liveTurn = result.turnManifest;
        session.lastTurn = cheapTurnSnapshot(liveTurn);
        try {
          host.persistAgentWorkspaceSoon?.();
        } catch {
          /* optional */
        }
      }
      showOutputUnretained(result.turnManifest);
      return;
    }
    /* Unlock before joining the canonical string. */
    ctx.turnBusy = false;
    setAgentComposerProcessing(false);
    host.setComposerGeometrySuspended?.(false);
    setStreamStatus("");
    state.complete = true;
    setPhase("model_done");
    const joined = materializeCanonical();
    syncCanonical();
    state.renderQueued = false;
    renderAbort?.abort();
    renderAbort = null;
    if (renderTimer) {
      window.clearTimeout(renderTimer);
      renderTimer = 0;
    }
    setPhase("finalizing");
    qos.ingestEvent({ type: "completed" });
    flushStreamingUI(true);

    let answer = String(joined.answer || "").trim();
    let thinking = String(joined.reasoning || "").trim();
    if (!answer && thinking) {
      /* Reasoning models often spend the budget thinking — surface it honestly.
         It is rendered like any reply, the same way a reopened chat shows it. */
      answer = thinking;
      thinking = "";
    }
    const split = splitThinkTaggedContent(answer);
    if (split.thinking && !thinking) {
      thinking = split.thinking;
      answer = split.answer || answer;
    }

    const superseded = generation !== ctx.streamGeneration;
    const stoppedEarly = result.aborted || superseded;
    if (superseded) {
      return;
    }

    progress.dispatch({
      type: stoppedEarly ? "GENERATION_STOPPED" : "GENERATION_DONE",
    });
    if (result.homeLocked) setStreamStatus(HOME_LOCKED_STATUS);
    paintProgressView(progressEl, progress.getState(), {
      reasoning: thinking,
      reasoningVisible: ctx.reasoningVisible,
    });
    const progressSnap = snapshotProgress(progress.getState());
    if (progressEl && !stoppedEarly && !progressSnap?.milestones?.length && !thinking) {
      progressEl.remove();
      progressEl = null;
    }

    if (!answer) {
      progressEl?.remove();
      discardAgentRow(answerRow);
      if (!stoppedEarly) {
        setStreamStatus(say("assistant.model_returned_an_empty_reply"), { tone: "error" });
        void probeLiveInference({ force: true });
      }
      setPhase("presentation_done");
      return;
    }

    if (!answerRow) {
      answerRow = appendMessage("agent", answer, { streaming: true });
      answerBody = answerRow?.querySelector(".agent-msg-body") || null;
    }
    answerRow?.classList.remove("is-streaming");
    if (answerBody) {
      answerBody.dataset.mdSource = answer;
    }
    const answerBodyRef = answerBody;
    const answerTextRef = answer;
    const finalize = () => {
      if (generation !== ctx.streamGeneration || !answerBodyRef?.isConnected) {
        releaseFollow();
        if (generation === ctx.streamGeneration && !stopped) drainFollowUpQueue();
        return;
      }
      /* Streaming painted plain text (live tokens never run Markdown, see
         adaptQuality). The finished reply, stopped early or not, now gets the
         render a reopened chat gives it: the whole text through the history
         painter, which keeps the same size cap. */
      try {
        paintAgentMessageBody(answerBodyRef, answerTextRef, { streaming: false });
        frozenEl = null;
        tailEl = null;
        tailNode = null;
      } catch {
        /* keep streamed prefix — canonical survives presentation failure */
      }
      followAfterFlush();
      updateJumpToLatestVisibility();
      timings.t6 = Date.now();
      setPhase("presentation_done");
      withNextFrame(() => {
        releaseFollow();
        if (generation === ctx.streamGeneration && !stopped) drainFollowUpQueue();
      });
      if (host.debug === true && perf.renders) {
        const ms = (a, b) => (a && b ? a - b : 0);
        const durs = perf.traces.map((row) => row.dur);
        const answerLens = perf.traces.map((row) => row.answerLen);
        const markdownLens = perf.traces.map((row) => row.markdownMs || 0);
        const corrAnswer = streamPearson(answerLens, durs);
        const corrMarkdown = streamPearson(answerLens, markdownLens);
        const corrTail = streamPearson(
          perf.traces.map((row) => row.tailLen),
          durs,
        );
        const slope = streamSlopePerChar(answerLens, durs);
        const slopeMarkdown = streamSlopePerChar(answerLens, markdownLens);
        const buckets = streamBucketP95(perf.traces);
        console.table({
          chunksReceived: perf.chunks,
          DOMRenders: perf.renders,
          skippedFlushes: perf.skipped,
          avgRenderMs: Number((perf.renderTime / perf.renders).toFixed(2)),
          p95RenderMs: Number(streamPercentile(durs, 95).toFixed(2)),
          maxRenderMs: Number(Math.max(0, ...durs).toFixed(2)),
          avgFreezeMs: Number((perf.freezeMs / perf.renders).toFixed(2)),
          avgAppendMs: Number((perf.appendMs / perf.renders).toFixed(2)),
          avgFollowMs: Number((perf.followMs / Math.max(1, perf.renders)).toFixed(2)),
          avgProgressMs: Number((perf.progressMs / perf.renders).toFixed(2)),
          markdownFreezes: perf.markdownFreezes,
          markdownDegraded: perf.markdownDegraded,
          avgMarkdownMs: perf.markdownFreezes
            ? Number((perf.markdownMs / perf.markdownFreezes).toFixed(2))
            : 0,
          longTasks: perf.longTasks.length,
          longTaskMaxMs: perf.longTasks.length
            ? Number(Math.max(...perf.longTasks.map((row) => row.duration)).toFixed(1))
            : 0,
          slowFrames: perf.slowFrames,
          tailInvariantViolations: perf.tailInvariantViolations,
          quality: state.quality,
          answerChars: answerLen,
          frozenChars: state.frozenLen,
          frozenBlocks: state.frozenBlocks,
          tailChars: tail.length,
          reasoningChars: reasoningLen,
          transcriptMsgs: host.streamEl?.()?.querySelectorAll(".agent-msg").length || 0,
          corrAnswerRender: corrAnswer == null ? "n/a" : Number(corrAnswer.toFixed(3)),
          corrAnswerMarkdown: corrMarkdown == null ? "n/a" : Number(corrMarkdown.toFixed(3)),
          corrTailRender: corrTail == null ? "n/a" : Number(corrTail.toFixed(3)),
          slopeRenderPer10kChars: slope == null ? "n/a" : Number((slope * 10000).toFixed(3)),
          slopeMarkdownPer10kChars:
            slopeMarkdown == null ? "n/a" : Number((slopeMarkdown * 10000).toFixed(3)),
          ...buckets,
          T1_accepted: ms(timings.t1, timings.t0),
          T2_started: ms(timings.t2, timings.t0),
          T3_firstToken: ms(timings.t3, timings.t0),
          T4_firstPaint: ms(timings.t4, timings.t0),
          T5_lastToken: ms(timings.t5, timings.t0),
          T6_uiComplete: ms(timings.t6, timings.t0),
          renderLag_T4minusT3: ms(timings.t4, timings.t3),
          finalizeLag_T6minusT5: ms(timings.t6, timings.t5),
        });
      }
    };
    finalizing = true;
    scheduleIdleWork(finalize);

    const turnUsage = noteLiveTurnUsage({
      usage: result.usage || null,
      latencyMs: result.latencyMs || 0,
      model: result.turnManifest.model || "live",
      content: answer,
      reasoning: thinking,
      source: "live",
      run: result.turnManifest?.providerRunId,
    });
    paintTurnUsageMeta(answerRow, turnUsage);
    try {
      host.renderHarnessPage?.();
    } catch {
      /* usage page refresh optional */
    }

    if (session) {
      commitAgentReply(session, answer, thinking, {
        partial: stoppedEarly,
        progress: progressSnap,
        run: result?.reasoning
          ? { ...result.reasoning, contextHash: result.contextHash }
          : null,
        turn: result?.turnManifest || liveTurn,
      });
      if (result?.turnManifest) {
        liveTurn = result.turnManifest;
        session.lastTurn = cheapTurnSnapshot(liveTurn);
      }
    }
    settleStreamedReply(answerRow, session);
    if (stoppedEarly && answerRow && !answerRow.querySelector(".agent-msg-stopped")) {
      const note = document.createElement("div");
      note.className = "agent-msg-stopped";
      note.innerHTML =
        `<span>${say("assistant.stopped")}</span><button type="button" class="agent-msg-retry" data-retry="1">${say("assistant.retry")}</button>`;
      answerRow.append(note);
    }
    host.syncTruthStrip?.();
    renderHarnessPage();
  } catch (err) {
    if (generation !== ctx.streamGeneration) {
      return;
    }
    stopped ||= err?.code === "home_locked";
    const partial = materializeCanonical();
    const partialAnswer = String(partial.answer || "").trim();
    const partialThinking = String(partial.reasoning || "").trim();
    const honest = formatStreamError(err);
    if (liveTurn?.turnId && !liveTurn.completedAt && ![TurnState.FAILED, TurnState.COMPLETED, TurnState.STOPPED].includes(liveTurn.state)) {
      const failed = turnStorePatch(liveTurn.turnId, {
        state: unresolvedModelTurn(liveTurn) ? TurnState.SETTLEMENT_UNKNOWN : TurnState.FAILED,
        error: String(err?.code || honest).slice(0, 120),
        completedAt: unresolvedModelTurn(liveTurn) ? null : Date.now(),
      });
      if (session) {
        session.lastTurn = cheapTurnSnapshot(failed || liveTurn);
        host.persistAgentWorkspaceSoon?.();
      }
    }
    progress.dispatch({ type: "GENERATION_ERROR", text: honest });
    if (err?.code === "approval_required") {
      const lastUser = askedMessage(session);
      if (liveTurn?.turnId && lastUser) {
        const pending = turnStorePatch(liveTurn.turnId, {
          approvalPromptHash: approvalPromptHash(lastUser),
        });
        if (session) {
          session.lastTurn = cheapTurnSnapshot(pending || liveTurn);
          host.persistAgentWorkspaceSoon?.();
        }
      }
      progressEl?.remove();
      discardAgentRow(answerRow);
      showApprovalReview(session?.lastTurn || liveTurn);
      return;
    }
    if (partialAnswer) {
      commitAgentReply(session, partialAnswer, partialThinking, { partial: true, quiet: true });
      settleStreamedReply(answerRow, session);
      answerRow?.classList.remove("is-streaming");
      paintAgentMessageBody(answerBody, partialAnswer, { streaming: false });
      if (answerRow && !answerRow.querySelector(".agent-msg-stopped")) {
        const note = document.createElement("div");
        note.className = "agent-msg-stopped";
        note.innerHTML = unresolvedModelTurn(liveTurn)
          ? `<span>${escapeHtml(honest)}</span>`
          : `<span>${escapeHtml(honest)}. Continue?</span><button type="button" class="agent-msg-retry" data-retry="1">${say("assistant.retry")}</button>`;
        answerRow.append(note);
      }
      if (unresolvedModelTurn(liveTurn)) showRunSettlement(liveTurn, honest);
      else setStreamStatus(honest, { tone: "error" });
      return;
    }
    if (unresolvedModelTurn(liveTurn)) showRunSettlement(liveTurn, honest);
    else setStreamStatus(honest, { tone: "error" });
    progressEl?.remove();
    discardAgentRow(answerRow);
    if (!liveTurn?.providerRunId && !unresolvedModelTurn(liveTurn)) void probeLiveInference({ force: true });
    return;
  } finally {
    longTaskObserver?.disconnect();
    if (heartbeatTimer) {
      window.clearInterval(heartbeatTimer);
      heartbeatTimer = 0;
    }
    if (progressFlushTimer) {
      window.clearTimeout(progressFlushTimer);
      progressFlushTimer = 0;
    }
    try {
      if (host.debug === true) {
        console.info("[home-stream-qos]", {
          ...qos.metrics,
          answerLen,
          reasoningLen,
          renders: perf.renders,
        });
      }
    } catch {
      /* telemetry optional */
    }
    if (frameWatch) {
      window.cancelAnimationFrame(frameWatch);
      frameWatch = 0;
    }
    releaseFollow();
    if (revealTimer) {
      window.clearTimeout(revealTimer);
    }
    progress.destroy();
    renderAbort?.abort();
    if (renderTimer) {
      window.clearTimeout(renderTimer);
    }
    host.setComposerGeometrySuspended?.(false);
    if (generation === ctx.streamGeneration) {
      ctx.turnBusy = false;
      setAgentComposerProcessing(false);
      showReplacedAgain(session);
      const status = document.querySelector("[data-agent-stream-status]")?.textContent || "";
      if (status === say("assistant.generating_2") || status === say("assistant.thinking") || status === say("assistant.connecting")) {
        setStreamStatus("");
      }
      /* Who stops an answer, or whose Home locks, sends nothing by that. */
      if (stopped) {
        if (ctx.followUpQueue.length) host.waitingToDraft?.();
      // The last step of a finished answer sends the next question itself.
      } else if (!finalizing && session?.lastTurn?.error !== "approval_required"
          && !unresolvedModelTurn(session?.lastTurn)) {
        withNextFrame(() => drainFollowUpQueue());
      }
    }
  }
}
