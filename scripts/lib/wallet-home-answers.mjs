// What Home answers its own page about a wallet of this browser. The one place for
// every test of that way: in a page, in a server of a test, and without a browser.
// It refuses what gateway_home_wallet_connector.rs and the wallet provider refuse:
//  - only a connection that Home opened is heard, and only for its own wallet;
//  - a challenge asks about one address. Its proof is made of its words by that
//    address, and counts once. Here it also belongs to the one connection that asked,
//    because Home's page never has a reason to hand it on;
//  - a request is handed over once. It ends with the wallet's result or its no,
//    for exactly what was handed over, and only while it waits for that.
const REQUEST = 'elastos.home.wallet-connector.effect.request/v1';
const RESULT = 'elastos.home.wallet-connector.effect.result/v1';
const PLACE = '/api/apps/home/wallet-connector/';
const LINKS = { evm: 'wallet-metamask', bitcoin: 'wallet-unisat' };
// Home refuses a request with a field that it does not know.
const FIELDS = {
  'evm/challenge': ['address', 'chain_id'], 'evm/verify': ['message', 'signature'],
  'bitcoin/challenge': ['address', 'network'], 'bitcoin/verify': ['message', 'signature', 'signature_type', 'public_key'],
  'approvals/check': [], 'approvals/handoff': [],
  'approvals/complete': ['declined', 'not_asked', 'payload_hash', 'signature', 'signature_type', 'public_key', 'signer', 'transaction_hash'],
};
export const PAYLOAD_HASH = `0x${'ab'.repeat(32)}`;

/** What the wallet of this address makes of these words. Other words or another
 *  address give another proof. Pages get its source, so it needs nothing else. */
export function proofOf(kind, address, words) {
  let text = '';
  for (let part = 0; text.length < 130; part += 1) {
    let hash = 0x811c9dc5 ^ part;
    for (const letter of `${part}\n${address.toLowerCase()}\n${words}`) {
      hash = Math.imul(hash ^ letter.codePointAt(0), 0x01000193) >>> 0;
    }
    text += hash.toString(16).padStart(8, '0');
  }
  return kind === 'metamask' ? `0x${text.slice(0, 130)}` : `fixture-signature-${text.slice(0, 40)}`;
}

function refuse(status, words) {
  throw Object.assign(new Error(`request failed: ${status} ${words}`), { status });
}

function need(right, words, status = 400) {
  if (!right) refuse(status, words);
}

/** Home opens a connection for one question. Its name goes to Home's page only. */
export function openConnection(state, token, connector) {
  (state.connections ||= {})[token] = connector;
  return token;
}

/** The answer to one request of Home's page, or a refusal with its `status`.
 *  `state` is what Home keeps: `connections`, `challenges`, `requests`, and what a
 *  test reads: `linked`, `linkedAddress`, `receipts`, `declines`. */
export function answerWallet(state, path, body) {
  const [place, id, step, ...rest] = path.startsWith(PLACE) ? path.slice(PLACE.length).split('/') : [];
  const fields = FIELDS[`${place}/${step}`];
  need(fields && rest.length === 0 && (place === 'approvals' || id === 'link'), 'Home has no such place.', 404);
  const { schema, connector_id, connector_token, ...said } = body;
  need(Object.keys(said).every((field) => fields.includes(field)), 'Home does not know this field.', 422);
  need(schema === REQUEST, 'Home does not know this request.', 403);
  need(typeof connector_token === 'string' && connector_token
    && Object.hasOwn(state.connections ?? {}, connector_token)
    && state.connections[connector_token] === connector_id, 'Home did not open this connection.', 403);
  const kind = connector_id.replace('wallet-', '');
  const answer = (action, more) => ({ schema: RESULT, action, connector_id, ...more });
  state.receipts ||= [];

  if (Object.hasOwn(LINKS, place)) {
    need(LINKS[place] === connector_id, 'This is the place of another wallet.', 403);
    if (step === 'challenge') {
      need(typeof body.address === 'string' && body.address, 'The address is missing.');
      need(place === 'evm' ? body.chain_id > 0 : body.network === 'bitcoin', 'The chain is missing.');
      const number = (state.challenges ||= []).length + 1;
      const message = `Isolated account proof ${number}\n${body.address}`;
      state.challenges.push({ message, address: body.address, connection: connector_token, used: false });
      return answer(`${place}_link_challenge`, { challenge: {
        schema: place === 'evm' ? 'elastos.auth.challenge/v1' : 'elastos.wallet.bitcoin_challenge/v1',
        challenge_id: `fixture-challenge-${number}`, message,
        expires_at: Math.floor(Date.now() / 1000) + 300, resources: [],
        ...(place === 'evm' ? {} : { network: 'bitcoin', address: body.address, proof_type: 'bip322_simple' }),
      } });
    }
    const asked = state.challenges?.find((one) => one.message === body.message);
    need(asked && !asked.used && asked.connection === connector_token, 'Home did not ask this connection for that.');
    need(place === 'evm' || body.signature_type === 'bip322_simple', 'This is not a proof of this address.');
    need(body.signature === proofOf(kind, asked.address, asked.message), 'This is not a proof of this address.');
    asked.used = true;
    state.linked = true;
    state.linkedAddress = asked.address;
    state.receipts.push(body);
    return answer(`${place}_link_complete`, { status: 'linked' });
  }

  const request_id = decodeURIComponent(id);
  const request = state.requests?.find((one) => one.request_id === request_id);
  need(request && request.connector_id === connector_id, 'wallet approval request not found', 409);
  const payment = request.intent === 'transaction_intent';
  if (step === 'check') {
    need(request.status === 'pending', 'wallet approval request is not pending', 409);
    return { intent: request.intent, confirmed: request.confirmed !== false };
  }
  if (step === 'handoff') {
    need(request.confirmed !== false, 'Conflict Confirm in Home first', 409);
    need(request.status === 'pending', 'wallet approval request is not pending', 409);
    request.status = 'approved';
    return answer('approval_handoff', { request_id, evm_chains: request.evm_chains ?? [], handoff: {
      schema: 'elastos.wallet.webconnect_handoff/v1', request_id, intent: request.intent,
      payload_hash: PAYLOAD_HASH, signer: request.address,
      ...(payment ? { status: 'awaiting_wallet_transaction', transaction: request.transaction }
        : { status: 'awaiting_wallet_signature', message: request.message,
          signature_type: kind === 'metamask' ? 'personal_sign' : 'bip322_simple' }),
    } });
  }
  need(request.status === 'approved', 'wallet approval request must be approved before completion', 409);
  need(body.payload_hash === PAYLOAD_HASH, 'wallet approval payload hash mismatch');
  need(String(body.signer).toLowerCase() === request.address.toLowerCase(), 'wallet signature signer mismatch');
  need(body.declined === true || !body.not_asked, 'a wallet that was not asked has no result');
  if (body.declined) {
    need(!body.signature && !body.signature_type && !body.public_key && !body.transaction_hash,
      'declined wallet response cannot contain a signed result');
    request.status = 'rejected';
    (state.declines ||= []).push(body);
    return answer('approval_complete', { request_id, status: 'rejected' });
  }
  if (payment) {
    need(!body.signature, 'external transaction completion must not include signature');
    need(/^0x[0-9a-f]{64}$/i.test(body.transaction_hash ?? ''), 'external transaction completion requires transaction_hash');
  } else {
    need(body.signature === proofOf(kind, request.address, request.message), 'wallet signature does not match the request');
  }
  state.receipts.push(body);
  state.requests = state.requests.filter((one) => one !== request);
  return answer('approval_complete', { request_id, status: 'completed' });
}
