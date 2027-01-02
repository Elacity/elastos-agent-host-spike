import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";
import { windowPresentation, walletConnectView } from "../capsules/wallet-walletconnect/browser/walletconnect-window-state.mjs";

const source = readFileSync(new URL("../capsules/wallet-walletconnect/browser/wallet-walletconnect.js", import.meta.url), "utf8");
const effect = source.slice(source.indexOf("async function requestCapsuleWalletEffect("), source.indexOf("function showInternetRequest("));

for (const status of ["sent_after_dismissal", "completed"]) {
  test(`the phone window reports a ${status} payment receipt`, async () => {
    const activeRequest = { request_id: "payment", connector_id: "wallet-walletconnect", capsule_id: "browser",
      chain_namespace: "eip155:8453", address: "0x" + "12".repeat(20), intent: "transaction_intent", status: "approved" };
    const state = {
      activeRequest, frameHomeToken: "fixture", actionEpoch: 1, hostEffectInFlight: false,
      watchConnection() {}, draw() {}, refreshWalletState: async () => {},
      api: async () => ({ status: "granted" }),
      connector: { effect: async action => action.kind === "approve"
        ? { status, effect: "transaction" } : { permission: { status: "granted" } } },
    };
    await vm.runInNewContext(effect + '\nrequestCapsuleWalletEffect({kind:"approve"})', state);
    const receipt = unrecordedHash => walletConnectView(windowPresentation({
      unrecordedHash,
      activeRequest, outcome: state.outcome, permission: "granted", dispatchedRequestId: activeRequest.request_id,
    }, 1800000000));
    const view = receipt();
    assert.equal(view.status.map(part => part.text).join(""), status === "completed"
      ? "Transaction sent." : "Request dismissed. Your wallet reported this transaction as sent.");
    assert.equal(view.answered, true);
    assert.equal(view.actions.some(action => action.id === "send-request"), false);
    const hash = "0x" + "ab".repeat(32);
    const withHash = receipt(hash);
    assert.equal(withHash.transactionHash, hash);
    assert.deepEqual(withHash.status, view.status);
    assert.equal(withHash.actions.some(action => action.id === "send-request"), false);
  });
}
