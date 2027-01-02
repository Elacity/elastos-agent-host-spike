// Self-tests of the shared fixture. Home's question and connector run in wallet-home-proof.test.mjs.
import assert from 'node:assert/strict';
import test from 'node:test';
import { answerWallet, openConnection, proofOf } from './lib/wallet-home-answers.mjs';

function fixture(kind) {
  const evm = kind === 'metamask';
  const address = evm ? '0x' + '1'.repeat(40) : 'bc1q' + 'a'.repeat(38);
  const connector_id = `wallet-${kind}`;
  const state = { linked: false, receipts: [] };
  const open = token => openConnection(state, token, connector_id);
  const token = open('fixture-token');
  const say = (path, connector_token, fields) => answerWallet(state, '/api/apps/home/wallet-connector/' + path, {
    schema: 'elastos.home.wallet-connector.effect.request/v1', connector_id, connector_token, ...fields,
  });
  const link = evm ? 'evm/link/' : 'bitcoin/link/';
  return {
    state, address, connector_id, open, token,
    challenge: connection => say(link + 'challenge', connection, { address, ...(evm ? { chain_id: 1 } : { network: 'bitcoin' }) }).challenge,
    verify: (connection, fields) => say(link + 'verify', connection, { ...(evm ? {} : { signature_type: 'bip322_simple' }), ...fields }),
    sign: (words, signer = address) => proofOf(kind, signer, words),
    approval: (step, fields) => say('approvals/approval-1/' + step, token, fields),
  };
}

for (const kind of ['metamask', 'unisat']) {
  test(`wallet fixture refuses an empty proof for ${kind}`, { timeout: 30000 }, () => {
    const { state, token, challenge, verify } = fixture(kind);
    const { message } = challenge(token);
    for (const empty of [{}, { message }, { message, signature: '' }]) {
      assert.throws(() => verify(token, empty), { status: 400 });
    }
    assert.deepEqual([state.linked, state.receipts.length], [false, 0]);
  });

  test(`wallet fixture accepts the proof of ${kind} once for its own question and connection`, { timeout: 30000 }, () => {
    const { state, address, token, open, challenge, verify, sign } = fixture(kind);
    const other = open('token-b');
    const { message } = challenge(token);
    const second = challenge(other);
    const proof = { message, signature: sign(message) };
    for (const unknown of ['', 'other-connection']) {
      assert.throws(() => challenge(unknown), { status: 403 });
      assert.throws(() => verify(unknown, proof), { status: 403 });
    }
    assert.throws(() => verify(other, proof), { status: 400 });
    assert.throws(() => verify(other, { ...proof, message: second.message }), { status: 400 });
    assert.throws(() => verify(token, { message, signature: sign(second.message) }), { status: 400 });
    assert.throws(() => verify(token, { message, signature: sign(message, 'another address') }), { status: 400 });
    assert.deepEqual([state.linked, state.receipts.length], [false, 0]);
    assert.equal(verify(token, proof).status, 'linked');
    assert.throws(() => verify(token, proof), { status: 400 });
    assert.deepEqual([state.linked, state.linkedAddress, state.receipts.length], [true, address, 1]);
  });

  test(`wallet fixture completes a request of ${kind} once with its own result`, { timeout: 30000 }, () => {
    const { state, connector_id, address: signer, sign, approval } = fixture(kind);
    const message = 'Isolated app request';
    state.requests = [{ request_id: 'approval-1', status: 'pending', confirmed: true, connector_id,
      intent: kind === 'metamask' ? 'browser_personal_sign' : 'bitcoin_bip322_proof', address: signer, message }];
    const payload_hash = '0x' + 'ab'.repeat(32);
    const signed = { payload_hash, signer, signature: sign(message) };
    const complete = fields => approval('complete', fields);
    assert.throws(() => complete(signed), { status: 409 });
    assert.equal(approval('handoff').handoff.message, message);
    assert.throws(() => approval('handoff'), { status: 409 });
    for (const wrong of [{ payload_hash, signer }, { ...signed, signature: sign('Something else') },
      { ...signed, signer: 'another address' }, { ...signed, payload_hash: '0x' + 'cd'.repeat(32) },
      { ...signed, not_asked: true }, { ...signed, declined: true }]) {
      assert.throws(() => complete(wrong), { status: 400 });
    }
    assert.equal(state.receipts.length, 0);
    assert.equal(complete(signed).status, 'completed');
    assert.throws(() => complete(signed), { status: 409 });
    assert.throws(() => complete({ payload_hash, signer, declined: true }), { status: 409 });
    assert.deepEqual([state.receipts.length, state.declines?.length ?? 0], [1, 0]);
  });
}
