import "./words-client.js";
import {walletConnectorKind} from './wallet-signin-options.mjs?v=wallet-signin-4';
// Home ends management before the requesting capsule stops waiting.
export const walletSigninRequestTimeoutMs=420000;
// `view` is the window of the asking page, or its part of Home's page.
export function requestWalletSigninChange({action,methodId='',token,origin},view=window) {
  if(view.top===view || !token || !origin)return Promise.reject(new Error(say.english("home.open_this_app_from_home_to_change_wallet_sign")));
  const requestId=crypto.randomUUID();
  return new Promise((resolve,reject)=>{
    const timeout=setTimeout(()=>{view.removeEventListener('message',receive);resolve({status:'unknown'});},walletSigninRequestTimeoutMs);
    const receive=event=>{
      if(event.source!==view.top||event.origin!==origin||event.data?.requestId!==requestId)return;
      if(event.data?.type!=='home:wallet-signin-result')return;
      clearTimeout(timeout);view.removeEventListener('message',receive);resolve(event.data.result);
    };
    view.addEventListener('message',receive);
    view.top.postMessage({type:'home:wallet-signin-request',requestId,homeToken:token,action,methodId},origin);
  });
}
function text(tag,value,className) {const el=document.createElement(tag);el.textContent=value;if(className)el.className=className;return el;}
export function walletSigninControls(method,{onAction,buttonClass=''}) {
  const controls=text('div','','signin-method-controls');
  const remove=text('button',say("home.remove_from_sign_in"),buttonClass);remove.type='button';remove.onclick=()=>onAction('remove',method.proof_binding_id);controls.append(remove);
  return controls;
}

export function watchWalletSigninMethods(refresh,origin,view=window) {
  const page=view.document||document;
  view.addEventListener('focus',()=>void refresh());
  page.addEventListener('visibilitychange',()=>{if(page.visibilityState==='visible')void refresh();});
  view.addEventListener('message',event=>{
    if(event.source!==view.top || event.origin!==origin)return;
    if(event.data?.type==='home:wallet-signin-changed') {
      const {requestId}=event.data;
      const keys=Object.keys(event.data).length;
      if(keys===1)void refresh();
      else if(keys===2 && typeof requestId==='string' && requestId.length>0 && requestId.length<=64)void refresh(requestId);
    }
    if(event.data?.type==='elastos:runtime-events' && event.data?.schema==='elastos.home.runtime-events/v1'
      && Array.isArray(event.data.events)
      && event.data.events.some(item=>item?.kind==='wallet.accounts.changed'))void refresh();
  });
}

// Runtime owns the identity join. Clients select a view of that projection.
// `ask` is how the asking page speaks to Home, where that is a part of Home's page.
export async function readWalletInventory(token, ask = fetch) {
  const controller = new AbortController(), timer = setTimeout(() => controller.abort(), 15000);
  try {
    const response = await ask('/api/apps/wallet/wallet/inventory', {
      cache:'no-store', signal:controller.signal, headers:{'x-elastos-home-token':token},
    });
    if (!response.ok) throw new Error(say.english("home.home_could_not_load_your_wallets"));
    const inventory = await response.json();
    if (inventory.schema !== 'elastos.wallet.inventory/v1' || typeof inventory.principal_id !== 'string'
      || !Array.isArray(inventory.entries) || inventory.entries.length > 512) throw new Error(say.english("home.home_could_not_load_your_wallets"));
    return inventory;
  } finally {clearTimeout(timer);}
}

const managedProofTypes = ['managed_evm', 'managed_btc_p2wpkh'];
export function inventoryEntryUses(entry) {
  const accounts = Array.isArray(entry?.accounts) ? entry.accounts : [];
  return {
    payments: accounts.length > 0,
    signIn: Boolean(entry?.sign_in),
    builtIn: accounts.some(account => managedProofTypes.includes(account.proof_type)),
  };
}

export function inventorySigninMethods(inventory) {
  return inventory.entries.flatMap(entry => {
    const account = entry.accounts.find(account => account.connector_id
      && !['managed_evm', 'managed_btc_p2wpkh'].includes(account.proof_type));
    if (!entry.sign_in && !account) return [];
    const connector = walletConnectorKind(entry.sign_in?.connector || account.connector_id);
    const method = entry.sign_in || {
      proof_binding_id: `payment:${account.account_id}`, connector,
      address: entry.address,
      chain_id: connector === 'unisat' ? 0 : Number(entry.chain_namespace.split(':')[1]),
      network: connector === 'unisat' ? 'bitcoin' : '', sign_in_enabled: false,
      paymentOnly: true, last_used_at: null,
    };
    return [{...method, connector, inventory_id: entry.inventory_id,
      paymentConnected: Boolean(account),
      ...(account?.wallet_display_name ? {displayName: account.wallet_display_name} : {}),
      ...(account?.provider_id ? {providerId: account.provider_id} : {}),
    }];
  });
}
