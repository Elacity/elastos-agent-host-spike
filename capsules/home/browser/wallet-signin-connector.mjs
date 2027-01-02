// A display acknowledgement cannot hold Runtime's confirmed result open.
import "./words.js";
async function completeReview(send, reviewRequestId) {
  if (!reviewRequestId) return;
  let timer;
  try {
    await Promise.race([send('complete', {reviewRequestId}), new Promise((_, reject) => {
      timer = setTimeout(() => reject(new Error(say.english("home.wallet_completion_display_did_not_answer"))), 1500);
    })]);
  } finally { clearTimeout(timer); }
}

// Home talks only to its admitted WalletConnect window. Proof stays in memory.
export async function selectConnectedWalletConnect({signal,method,opened,action='signin',appUse=false,ready=()=>{},changed=()=>{}},{open,current,listen=window}) {
  const context=await open();signal.throwIfAborted();opened?.(context.focus);
  const pending=new Map();let sequence=0,monitor,closed=false;
  const prefix=crypto.randomUUID();let reviewRequestId;
  const valid=()=>!closed&&!signal.aborted&&current(context);
  const send=(operation,body={})=>new Promise((resolve,reject)=>{
    if(!valid())return reject(new Error(say.english("home.wallet_window_changed")));
    const requestId=`${prefix}:${++sequence}`;if(operation==='sign')reviewRequestId=requestId;pending.set(requestId,{resolve,reject});
    context.source.postMessage({type:'home:wallet-signin-effect',homeToken:context.homeToken,requestId,operation,...body},'*');
  });
  const receive=event=>{
    if(!valid()||event.source!==context.source||event.origin!=='null'||event.data?.type!=='home:wallet-signin-effect-result'||event.data.homeToken!==context.homeToken)return;
    const job=pending.get(event.data.requestId);if(!job)return;pending.delete(event.data.requestId);
    if(event.data.error)job.reject(Object.assign(new Error(say.english("home.wallet_could_not_sign")),{code:event.data.code||'disconnected'}));else job.resolve(event.data.result);
  };
  const close=()=>{
    if(closed)return;closed=true;clearInterval(monitor);
    listen.removeEventListener('message',receive);signal.removeEventListener('abort',close);
    if(current(context))context.source.postMessage({type:'home:wallet-signin-effect',homeToken:context.homeToken,requestId:`${prefix}:stop`,operation:'stop'},'*');
    for(const job of pending.values())job.reject(Object.assign(new Error(say.english("home.wallet_request_ended")),{code:'disconnected'}));pending.clear();
  };
  listen.addEventListener('message',receive);signal.addEventListener('abort',close,{once:true});
  monitor=setInterval(()=>{if(!current(context)||context.source.closed){close();changed('disconnected');}},250);
  try {
    const wallet=await send('select');
    if(!wallet||wallet.connector!=='walletconnect'||!/^0x[0-9a-fA-F]{40}$/.test(wallet.address)||!Number.isSafeInteger(wallet.chain_id)||wallet.chain_id<=0||wallet.network!=='')throw new Error(say.english("home.invalid_wallet_identity"));
    if(![20,8453].includes(wallet.chain_id))throw Object.assign(new Error(say.english("home.unsupported_sign_in_network")),{code:'network'});
    if(method&&(method.address.toLowerCase()!==wallet.address.toLowerCase()||method.chain_id!==wallet.chain_id))throw Object.assign(new Error(say.english("home.wallet_changed")),{code:'changed'});
    if (appUse) {
      if (!method) throw new Error(say.english("home.select_a_saved_wallet_first"));
      ready();
      const result = await send('connect-apps', {address:wallet.address,chain_id:wallet.chain_id});
      if (result?.status !== 'linked') throw new Error(say.english("home.home_could_not_confirm_app_use"));
      close(); return result;
    }
    return {...wallet,focus:context.focus,check:()=>send('check',{address:wallet.address,chain_id:wallet.chain_id}),
      complete:()=>completeReview(send,reviewRequestId),
      async sign(message){
        const proof=await send('sign',{address:wallet.address,chain_id:wallet.chain_id,message,action});
        if(typeof proof?.signature!=='string'||!proof.signature||proof.signature.length>16384||proof.signature_type!=='personal_sign'||proof.public_key!=='')throw new Error(say.english("home.invalid_wallet_proof"));
        return {signature:proof.signature,signature_type:'personal_sign',public_key:''};
      },close};
  }catch(error){close();throw error;}
}
