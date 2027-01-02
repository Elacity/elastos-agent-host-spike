import "./words.js";
import { readText } from "./wallet-format.js?v=wallet-20261225a";
import { SAFE_RUNTIME_WALLET_HTTP_ERRORS } from "./wallet-render.js?v=wallet-20261225a";

export function readQueryParam(name) {
  const value = new URLSearchParams(window.location.search).get(name);
  return typeof value === "string" ? value.trim() : "";
}

export function readLaunchToken() {
  const value = new URLSearchParams(window.location.hash.replace(/^#/, "")).get("home_token");
  return typeof value === "string" ? value.trim() : "";
}

export function readHomeOrigin() {
  return readQueryParam("home_origin");
}

/**
 * Whether Home answered a request, also with a refusal. Without its answer --
 * the connection broke, or something in between gave up -- nobody here knows
 * whether Home did what was asked.
 */
export function homeAnswered(error) {
  return Number.isInteger(error?.status) && ![502, 504].includes(error.status);
}

// Words that a person never reads here, also when Home's answer holds them.
const NOT_FOR_PEOPLE = /\b(?:[Ii]nternet|[Nn]etworks?|[Cc]arrier|DID|RPC)\b/;

/**
 * What Home says to the person, when its refusal is a whole sentence. A code,
 * a page or the bare words of a helper are none: the caller then says it in
 * its own words, as for every "request failed".
 */
function homeSentence(answer) {
  const text = answer.trim();
  if (NOT_FOR_PEOPLE.test(text)) return say("wallet.request_failed");
  return SAFE_RUNTIME_WALLET_HTTP_ERRORS.has(text) || /^[A-Z][^{}<>]*[.!?]$/.test(text) ? text : say("wallet.request_failed");
}

export function createWalletApi({ getHomeToken }) {
  const homeParentOrigin = readHomeOrigin();

  async function fetchJson(url, init) {
    const response = await fetch(url, init);
    if (!response.ok) {
      const detail = (await response.text().catch(() => "")).trim();
      throw Object.assign(new Error(homeSentence(detail)), { status: response.status, detail });
    }
    return response.json();
  }

  async function requestPasskeyStepUp(operation, request) {
    return requestHomePasskeyStepUp(getHomeToken(), homeParentOrigin, operation, request);
  }

  function shellHeaders(extra = {}) {
    return {
      ...extra,
      "x-elastos-home-token": getHomeToken(),
    };
  }

  function notifyHomeSummaryChanged() {
    const homeToken = getHomeToken();
    if (!homeToken || !homeParentOrigin || window.top === window) {
      return;
    }
    window.top.postMessage({
      type: "home:refresh-summary",
      homeToken,
    }, homeParentOrigin);
  }

  return {
    fetchJson,
    notifyHomeSummaryChanged,
    requestPasskeyStepUp,
    shellHeaders,
  };
}

function requestHomePasskeyStepUp(homeToken, parentOrigin, operation, request) {
  if (!homeToken || window.top === window || !parentOrigin) {
    return Promise.reject(new Error(say.english("wallet.open_wallet_from_home_to_verify_your_passkey")));
  }
  const requestId = window.crypto?.randomUUID?.()
    || `passkey-${Date.now()}-${Math.random().toString(16).slice(2)}`;
  return new Promise((resolve, reject) => {
    const timeout = window.setTimeout(() => {
      window.removeEventListener("message", onResult);
      reject(new Error(say.english("wallet.passkey_verification_timed_out")));
    }, 120_000);
    const onResult = (event) => {
      if (event.source !== window.top || event.origin !== parentOrigin) {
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
      const stepUpToken = readText(result.stepUpToken);
      const expectedKeys = stepUpToken
        ? ["type", "requestId", "stepUpToken"]
        : ["type", "requestId", "error"];
      if (!hasExactKeys(result, expectedKeys)) {
        reject(new Error(say.english("wallet.passkey_verification_returned_an_invalid")));
        return;
      }
      if (stepUpToken) {
        resolve(stepUpToken);
        return;
      }
      reject(new Error(readText(result.error) || say.english("wallet.passkey_verification_failed")));
    };
    window.addEventListener("message", onResult);
    window.top.postMessage({
      type: "elastos.home.passkey-step-up.request/v1",
      requestId,
      homeToken,
      operation,
      request,
    }, parentOrigin);
  });
}

function hasExactKeys(value, expectedKeys) {
  const actual = Object.keys(value).sort();
  const expected = [...expectedKeys].sort();
  return actual.length === expected.length
    && actual.every((key, index) => key === expected[index]);
}
