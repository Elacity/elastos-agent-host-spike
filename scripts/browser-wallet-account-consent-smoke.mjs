#!/usr/bin/env node
import assert from "node:assert/strict";
import {
  waitForWalletAccountAccess,
  walletRuntimeContextAllowsBinding,
  walletRuntimeGrantedAccount,
  walletRuntimeRecordAccountAccess,
  walletRuntimeRequestedAccount,
} from "./browser-selkies-control-service.mjs";

const now = Math.floor(Date.now() / 1000);
const accountId = "wallet:eip155:20:0x1111111111111111111111111111111111111111";
const address = "0x1111111111111111111111111111111111111111";
const runtime = {
  wallet: {
    principal_id: "person:local:browser-consent",
    session_id: "session:browser-consent",
    launch_id: "launch:browser-consent",
    default_account_id: accountId,
    default_chain_namespace: "eip155:20",
    accounts: [
      {
        account_id: accountId,
        chain_namespace: "eip155:20",
        address,
        proof_type: "managed_evm",
      },
      {
        account_id: accountId,
        chain_namespace: "eip155:8453",
        address,
        proof_type: "managed_evm",
      },
    ],
  },
  accountPermissions: new Map(),
  pendingAccountAccess: new Map(),
  revokedAccountAccess: new Set(),
};
const context = {
  executionContextId: 7,
  pageUrl: "https://dapp.example/connect",
  pageOrigin: "https://dapp.example",
  protocol: "https:",
  isDocument: true,
  isTopLevel: true,
};

assert.equal(walletRuntimeContextAllowsBinding(context), true);
assert.equal(walletRuntimeContextAllowsBinding({ ...context, isTopLevel: false }), false);
assert.equal(
  walletRuntimeGrantedAccount(runtime, context, "eip155:20", { required: false }),
  null,
  "eth_accounts must be empty before review",
);
assert.equal(
  walletRuntimeRequestedAccount(runtime, { chain_namespace: "eip155:8453" }).account_id,
  accountId,
);

const connectorAccountId = "wallet:eip155:20:0x3333333333333333333333333333333333333333";
const connectorRuntime = {
  wallet: {
    ...runtime.wallet,
    default_account_id: connectorAccountId,
    accounts: [
      {
        account_id: connectorAccountId,
        chain_namespace: "eip155:20",
        address: "0x3333333333333333333333333333333333333333",
        proof_type: "siwe",
        connector_id: "wallet-metamask",
      },
    ],
  },
};
assert.equal(
  walletRuntimeRequestedAccount(connectorRuntime, { chain_namespace: "eip155:20" })
    .connector_id,
  "wallet-metamask",
);

const bothRuntime = {
  wallet: {
    ...runtime.wallet,
    default_account_id: connectorAccountId,
    accounts: [
      {
        account_id: accountId,
        chain_namespace: "eip155:20",
        address,
        proof_type: "managed_evm",
      },
      {
        account_id: connectorAccountId,
        chain_namespace: "eip155:20",
        address: "0x3333333333333333333333333333333333333333",
        proof_type: "siwe",
        connector_id: "wallet-metamask",
      },
    ],
  },
};
assert.equal(
  walletRuntimeRequestedAccount(bothRuntime, { chain_namespace: "eip155:20" })
    .connector_id,
  "wallet-metamask",
  "selected connector wins when a managed account is also present",
);

runtime.pendingAccountAccess.set("wallet-approval:consent", {
  executionContextId: context.executionContextId,
  origin: context.pageOrigin,
  requestedChainNamespace: "eip155:20",
  chainNamespaces: ["eip155:20", "eip155:8453"],
  accountId,
  address,
});
walletRuntimeRecordAccountAccess(runtime, context, "wallet-approval:consent", {
  permission: "eth_accounts",
  principal_id: runtime.wallet.principal_id,
  session_id: runtime.wallet.session_id,
  launch_id: runtime.wallet.launch_id,
  origin: context.pageOrigin,
  requested_chain_namespace: "eip155:20",
  chain_namespaces: ["eip155:20", "eip155:8453"],
  account_id: accountId,
  address,
  grant_expires_at: now + 600,
});
assert.equal(walletRuntimeGrantedAccount(runtime, context, "eip155:20").address, address);
assert.equal(
  walletRuntimeGrantedAccount(runtime, { ...context, executionContextId: 8 }, "eip155:8453")
    .address,
  address,
  "same-origin reload keeps the reviewed grant",
);
// The clock went back by an hour after the site asked. The twelve hours count from
// when it asked, here as at Home, and one second more is too long all the same.
// A clock that was further ahead would make the grant last for that time too.
for (const [asked, more, fits] of [[now + 3600, 0, true], [now + 3600, 1, false], [now + 3660, 0, false], [now + 86400, 0, false], [undefined, 0, true], [undefined, 5, false]]) {
  const other = { ...runtime, accountPermissions: new Map(), pendingAccountAccess: new Map(), revokedAccountAccess: new Set() };
  other.pendingAccountAccess.set("wallet-approval:clock", { executionContextId: context.executionContextId, origin: context.pageOrigin,
    requestedChainNamespace: "eip155:20", chainNamespaces: ["eip155:20", "eip155:8453"], accountId, address });
  const record = () => walletRuntimeRecordAccountAccess(other, context, "wallet-approval:clock", {
    permission: "eth_accounts", principal_id: runtime.wallet.principal_id, session_id: runtime.wallet.session_id,
    launch_id: runtime.wallet.launch_id, origin: context.pageOrigin, requested_chain_namespace: "eip155:20",
    chain_namespaces: ["eip155:20", "eip155:8453"], account_id: accountId, address, asked_at: asked,
    grant_expires_at: (asked ?? Math.floor(Date.now() / 1000)) + 12 * 60 * 60 + more,
  });
  if (fits) record();
  else assert.throws(record, /did not match this Browser context/);
  assert.equal(walletRuntimeGrantedAccount(other, context, "eip155:20", { required: false })?.address, fits ? address : undefined);
}
assert.equal(
  walletRuntimeGrantedAccount(
    runtime,
    {
      ...context,
      executionContextId: 9,
      pageUrl: "https://other.example/",
      pageOrigin: "https://other.example",
    },
    "eip155:20",
    { required: false },
  ),
  null,
  "a different origin must not inherit the grant",
);

runtime.pendingAccountAccess.set("wallet-approval:tampered", {
  executionContextId: context.executionContextId,
  origin: context.pageOrigin,
  requestedChainNamespace: "eip155:20",
  chainNamespaces: ["eip155:20", "eip155:8453"],
  accountId,
  address,
});
assert.throws(
  () =>
    walletRuntimeRecordAccountAccess(runtime, context, "wallet-approval:tampered", {
      permission: "eth_accounts",
      principal_id: runtime.wallet.principal_id,
      session_id: runtime.wallet.session_id,
      launch_id: runtime.wallet.launch_id,
      origin: "https://attacker.example",
      requested_chain_namespace: "eip155:20",
      chain_namespaces: ["eip155:20", "eip155:8453"],
      account_id: accountId,
      address,
      grant_expires_at: now + 600,
    }),
  /did not match this Browser context/,
);

assert.deepEqual(
  await waitForWalletAccountAccess("wallet-approval:completed", now + 60, {
    getStatus: async () => ({ status: "completed", accounts: [address] }),
    now: () => now * 1000,
    wait: async () => {},
  }),
  [address],
);
await assert.rejects(
  waitForWalletAccountAccess("wallet-approval:rejected", now + 60, {
    getStatus: async () => ({ status: "rejected" }),
    now: () => now * 1000,
    wait: async () => {},
  }),
  (error) => error.code === 4001,
);

console.log("browser wallet account consent smoke: ok");
