import "./words.js";
import {installWalletConnectStorage} from './walletconnect-storage.mjs';
import {createWalletConnectClient,walletConnectMessages} from './walletconnect-client.mjs';
import {connectionView,reduceSummary,mountConnection, captureConnectionPresentation, connectionKey} from './wallet-connection-view.mjs';
import {windowPresentation, walletConnectView, errorStage, baseActions, signableRequest, connectorId, sameAccount} from './walletconnect-window-state.mjs';
import {createHomeClipboardClient} from "/apps/home/home-clipboard-client.js?v=home-20261227a";

const CONNECTOR_ID = connectorId;
const root = document.querySelector('#wallet-window');
const frameHomeToken = readText(new URLSearchParams(location.hash.slice(1)).get('home_token'));
const homeOrigin = readText(new URLSearchParams(location.search).get('home_origin'));
const runtimeOrigin = new URL(import.meta.url).origin;
const clearMemory = installWalletConnectStorage(window);
let hostEffectInFlight = false, walletStateRevision = 0, connectionCheckInFlight = false, actionEpoch = 0;
let walletChanged=false;
let walletChange;
let effectPhase = 'idle';
let currentPhase = 'idle', connectionState, linkedAccounts = [], requests = [], accountsLoaded = false;
let recoveryAction, launchExpired = false, ownerConsentNeeded = false, connectionNeedsReplacement = false;
let pendingEffect, permissionStatus, connectionReturnPending = false, connectionTimer, connectionInterval;
let rememberedFocus, mounted;
let connectionPage, homeReadFailed=false;
const requestOutcomes=new Map();
let unrecordedHash,proofAccount;
let dispatchedRequestId;
let shownError;
let outcome, activeRequest, selectedId, deadline, qrData, qrControls, currentView, renderKey;
let showPicker = false, addingAccount = false;
let startAsked = 0, readRevision = 0, connectionRead = false;
let requestedSelection;
// The wallet that was just connected. The window leaves once nothing of it is on its way to Home any more.
let leaving = false, reads = 0;
let copying=false;
let clipboardFeedback = '';
let clipboardFeedbackKey;
let signinSelection,signinBusy=false,signinRequest,signinResult,appUseRequest;

const homeClipboard = createHomeClipboardClient({targetId: CONNECTOR_ID,homeOrigin,homeToken:frameHomeToken});
homeClipboard.start();
const api = (resource, init={}) => {
  if (init.method === 'POST' && (resource === '/api/auth/evm/verify' || /^wallet\/approvals\/[^/]+\/complete$/.test(resource))) {
    const hash=JSON.parse(init.body || '{}').transaction_hash;
    if (/^0x[0-9a-fA-F]{64}$/.test(hash || '')) unrecordedHash=hash;
    currentPhase='checking';draw();
  }
  return counted(fetchJson(resource.startsWith('/api/') ? runtimeOrigin + resource : `${runtimeOrigin}/api/apps/${CONNECTOR_ID}/${resource}`, {
    ...init,headers:shellHeaders({...init.headers,'content-type':'application/json'}),
  }));
};
const connector = createWalletConnectClient({api,origin:runtimeOrigin,clearMemory,copyLink:copyConnectionLink,
  pairingView:{show(data, controls){qrData=data;qrControls=controls;draw();},hide(result){qrData=undefined;qrControls=undefined;clipboardFeedback='';if(result?.connected)currentPhase='confirming';draw();}},
  onPhase(phase, detail) {
    if(signinRequest&&phase==='signature'){currentPhase=phase;draw();return;}
    if (phase === 'permission') {
      permissionStatus=detail.status;connectionState={...connectionState,permission:detail};draw();return;
    }
    if (phase === 'changed') {
      walletChanged ||= detail?.selectionChanged === true;
      if (detail?.selectionChanged) {
        const previous=connectionState?.session,next=detail.connection?.session;
        walletChange=!next?.address ? undefined : !sameAccount(previous?.address,next.address) ? 'account-changed' : previous?.chain !== next.chain ? 'network-changed' : walletChange;
      }
      // Wallet notifications carry facts locally. Home authority stays on the base routes.
      clipboardFeedback='';
      if (detail?.connection) connectionState={...connectionState,...detail.connection};
      const identityEvent=detail?.selectionChanged === true;
      const retained=knownOutcome() || activeRequest?.intent === 'transaction_intent' && Boolean(outcome);
      if (identityEvent && !retained && !dispatchedRequestId) outcome=undefined;
      if (!hostEffectInFlight && identityEvent && !retained && !dispatchedRequestId) activeRequest=undefined;
      draw();refreshReturnedWindow();
      return;
    }
    if (phase !== 'pairing') clipboardFeedback='';
    currentPhase = phase;effectPhase=phase;
    if(phase==='ownership')proofAccount={address:detail.address,chain:detail.chain,name:detail.name};
    if (['ownership','signature','transaction'].includes(phase)) {
      if (phase !== 'ownership' && activeRequest) {dispatchedRequestId=activeRequest.request_id;activeRequest.status='approved';activeRequest.walletName=detail?.name;}
      deadline = detail?.expiresAt || activeRequest?.expires_at || Math.floor(Date.now()/1000)+300;
      checkConnection().catch(()=>{});
    }
    draw();
  },
});

root.addEventListener('click', async event => {
  const button = event.target.closest('button[data-action]');
  if (!button || button.disabled || !mounted?.root.contains(button)) return;
  const action = button.dataset.action;
  // Whatever is pressed here is newer than a press in Wallet that still waits.
  startAsked=0;
  if(unresolvedPayment()&&['connect','start-over','finish','send-message','send-request','add-account','back-to-connection','view-requests','select-request'].includes(action)){draw();return;}
  if(action==='open-wallet'){window.top.postMessage({type:'home:open-target',target:'wallet',homeToken:frameHomeToken},homeOrigin);return;}
  leaving=false;
  if(action==='close-window'){closeWindow();return;}
  if((signinRequest||appUseRequest)&&action==='stop-waiting'){await stopHomeSignin();return;}
  if (action === 'connect' || action === 'start-over') return onConnect();
  if (action === 'finish' || action === 'send-message') return onConnect({fresh:false});
  if (action === 'cancel') return qrControls ? qrControls.cancel() : cancelWalletWait();
  if (action === 'stop-waiting') return cancelWalletWait();
  if (action === 'disconnect') return disconnect();
  if (action === 'inbox') return showInternetRequest();
  if (action === 'add-account') {addingAccount=true;connectionPage='add-account';showPicker=false;activeRequest=undefined;selectedId=undefined;outcome=undefined;draw();return;}
  if (action === 'back-to-connection') {
    if(activeRequest?.request_id===dispatchedRequestId&&['transaction-done','transaction-declined'].includes(outcome))dispatchedRequestId=undefined;
    addingAccount=false;connectionPage='overview';showPicker=false;activeRequest=undefined;selectedId=undefined;outcome=undefined;draw();return;
  }
  if (action === 'check-access' || action === 'check-status' || action === 'refresh-status') {
    outcome = undefined;activeRequest = undefined;
    await refreshWalletState().catch(()=>{});
    await checkConnection();draw();return;
  }
  if (action === 'send-request') {
    const id=button.dataset.walletRequestSign;
    if (id && id === currentView?.request?.id) return onRequestClick(id);
    return;
  }
  if (action === 'select-request') {
    return selectRequest(button.dataset.focusKey.slice('select-request:'.length));
  }
  if (action === 'view-requests') {addingAccount=false;connectionPage=undefined;outcome=undefined;activeRequest=undefined;selectedId=undefined;showPicker=true;draw();return;}
  if (action === 'copy-link' || action === 'copy-address') {
    const copyingQR=qrControls,copyingStage=copyFeedbackKey();
    copying=true;button.disabled = true;
    try {
      if (action === 'copy-link') await copyingQR.copy();
      else await homeClipboard.writeText(button.dataset.focusKey.slice('copy-address:'.length),{purpose:'wallet.address'});
      if (copyFeedbackKey() !== copyingStage || action === 'copy-link' && qrControls !== copyingQR) return;
      clipboardFeedback = action === 'copy-link' ? 'link-copied' : 'address-copied';
      clipboardFeedbackKey=copyingStage;
    } catch { if (copyFeedbackKey() !== copyingStage || action === 'copy-link' && qrControls !== copyingQR) return;clipboardFeedbackKey=copyingStage;clipboardFeedback = 'copy-failed'; }
    finally { copying=false;button.disabled = false;draw(); }
  }
});
root.addEventListener('focusin',event=>{
  const node=event.target;
  if(node?.dataset&&(node.dataset.action||node.dataset.focus))rememberedFocus={key:renderKey,action:node.dataset.action,focusKey:node.dataset.focusKey,outcome:node.dataset.focus};
});
root.addEventListener('keydown',event=>{
  if (!currentView) return;
  const result = connectionKey(currentView,{key:event.key,shiftKey:event.shiftKey,action:document.activeElement?.dataset.action});
  if (!result) return;
  event.preventDefault();
  if (result.intent === 'cancel') qrControls?.cancel();
  else root.querySelector(`[data-action="${result.focus}"]`)?.focus();
});
window.addEventListener('pagehide',()=>mounted?.dispose());
function selectRequest(id) {
  addingAccount=false;
  connectionPage=undefined;
  activeRequest=requests.find(row=>row.request_id===id);
  selectedId=activeRequest?.request_id;
  showPicker=!activeRequest&&requests.length>0;
  const saved=requestOutcomes.get(selectedId);
  outcome=saved?.outcome;
  unrecordedHash=saved?.hash;
  dispatchedRequestId=saved?.dispatched?selectedId:undefined;
  if(activeRequest&&saved?.walletName)activeRequest={...activeRequest,walletName:saved.walletName};
  draw();
}
window.addEventListener('message',event=>{
  const data=event.data;
  if(event.source!==window.top||event.origin!==homeOrigin||data?.type!=='home:wallet-connector-event'||data.connectorId!==CONNECTOR_ID)return;
  if(data.event==='select-request' && typeof data.value==='string' && data.value) requestedSelection=data.value;
  else if(data.event==='start') requestedSelection=undefined;
  else return;
  // A request that came while this window stood open is read first, and then keeps the window:
  // the start waits for a read as new as the press.
  startAsked=walletStateRevision+1;
  refreshWalletState().catch(()=>{});
});
// "Connect" in Wallet was the press for it. A new code ends the connection that is
// saved. So "Add address" leads to the page that says so, and only a press in this
// window does it, also after a connection that Home could not finish.
function startIfAsked() {
  if(!startAsked||readRevision<startAsked||currentView.stage==='wallet-loading')return;
  if(hostEffectInFlight?currentPhase==='disconnecting':!connectionRead)return;
  startAsked=0;
  if(hostEffectInFlight||unresolvedPayment())return;
  if(requestedSelection)return selectRequest(requestedSelection);
  // One more address can wait; a request does not.
  if(requests.length){
    if(!activeRequest&&(outcome||connectionPage)){outcome=undefined;connectionPage=undefined;addingAccount=false;draw();}
    return;
  }
  const saved=connectionState?.session||connectionState?.permission?.update_finishing;
  queueMicrotask(()=>mounted.root.querySelector(`[data-action="${saved?'add-account':'connect'}"]:not(:disabled)`)?.click());
}
// Without its list, Home cannot say that no request waits.
function showUnread() {
  startAsked=0;homeReadFailed=true;
  if(!activeRequest)outcome=undefined;
  draw();
}
window.addEventListener('focus',event=>{
  if (!root.contains(document.activeElement) && rememberedFocus?.key === renderKey) {
    const target=[...root.querySelectorAll('[data-action],[data-focus]')].find(node=>rememberedFocus.action ? node.dataset.action===rememberedFocus.action&&node.dataset.focusKey===rememberedFocus.focusKey : node.dataset.focus===rememberedFocus.outcome);
    target?.focus({preventScroll:true});
  }
  refreshReturnedWindow(event.detail?.requestId);
});
window.addEventListener('message',event=>{
  if (event.source !== window.parent || event.origin !== 'null' || event.data?.type !== 'elastos:shell-layout') return;
  if (event.data.layout?.visible === true) refreshReturnedWindow();
});

function unresolvedPayment() {
  return [activeRequest,...requests].find(row=>row?.intent==='transaction_intent'&&(row.request_id===dispatchedRequestId||row.status==='approved')&&
    !['transaction-done','transaction-declined'].includes(row.request_id===activeRequest?.request_id?outcome||requestOutcomes.get(row.request_id)?.outcome:requestOutcomes.get(row.request_id)?.outcome));
}

function draw() {
  const canRequestClose=Boolean(frameHomeToken&&homeOrigin&&window.top!==window);
  const shownSignin=signinRequest || signinResult?.request;
  if(shownSignin) {
    startAsked=0; // The sign-in has the window, and a press from before does not follow it.
    const account={name:(connectionState?.session?.name||say("wallet-walletconnect.your_wallet")).slice(0,40),mark:'wallet',connection:'WalletConnect',accounts:[{address:shownSignin.address,networks:[shownSignin.chain_namespace==='eip155:20'?'Elastos Smart Chain':'Base']}]};
    currentView=connectionView({window:'walletconnect',stage:signinResult?.stage||(currentPhase==='checking'?'checking-response':'request-phone'),purpose:'home-signin',signinAction:shownSignin.action,signinComplete:signinResult?.complete,summary:reduceSummary(shownSignin,{connector:CONNECTOR_ID}),account,homeOrigin,supportedActions:canRequestClose?['stop-waiting','close-window']:['stop-waiting']});
    mounted=mountConnection(root,currentView,mounted);renderKey='signin:'+shownSignin.request_id;return;
  }
  if(mounted){const saved=captureConnectionPresentation(mounted.root);if(saved.action)rememberedFocus={key:renderKey,action:document.activeElement?.dataset.action,focusKey:saved.key,outcome:saved.action};}
  if(activeRequest && /^(request|transaction)-/.test(outcome || '')) {
    if(dispatchedRequestId===activeRequest.request_id || unrecordedHash)requestOutcomes.set(activeRequest.request_id,{outcome,hash:unrecordedHash,dispatched:dispatchedRequestId===activeRequest.request_id,walletName:activeRequest.walletName});
    else requestOutcomes.delete(activeRequest.request_id);
  }
  const now = Math.floor(Date.now()/1000),payment=unresolvedPayment();
  const samePayment=!payment||payment.request_id===activeRequest?.request_id;
  const presentation = windowPresentation({loading:!accountsLoaded || !connectionState && !outcome && !hostEffectInFlight && !homeReadFailed && !launchExpired,connection:connectionState,accounts:linkedAccounts,requests:connectionPage ? [] : requests,busy:hostEffectInFlight && !outcome,
    phase:currentPhase,checking:currentPhase==='checking',effectPhase,permission:permissionStatus,cleanupPending:connectionState?.permission?.cleanup_pending===true,updateFinishing:connectionState?.permission?.update_finishing===true,pending:pendingEffect,ownerNeeded:ownerConsentNeeded,expired:launchExpired,
    outcome:!samePayment?requestOutcomes.get(payment.request_id)?.outcome:homeReadFailed&&!knownOutcome()&&!hostEffectInFlight ? 'home-read-unavailable' : outcome,qrData,selectedId,activeRequest:payment||activeRequest,deadline,homeOrigin,action:recoveryAction,unrecordedHash,proofAccount,walletChanged,walletChange,dispatchedRequestId,connectionPage,resultWalletName:outcome?activeRequest?.walletName:undefined,
    paymentPending:Boolean(payment)},now);
  if (connectionPage === 'add-account' && presentation.input.stage === 'linked') {presentation.input.stage='add-account';presentation.input.localReturn=false;}
  if (addingAccount && ['qr-cancelled','qr-expired','connection-declined','link-declined','link-timeout','link-error','link-cancelled'].includes(presentation.input.stage)) presentation.input.stage='add-'+presentation.input.stage;
  if (addingAccount && (['add-account','account-already-linked'].includes(presentation.input.stage) || presentation.input.stage.startsWith('add-'))) presentation.input.linkedConnection=false;
  if (presentation.input.stage === 'account-already-linked' || ['add-qr-cancelled','add-qr-expired','add-connection-declined','add-link-cancelled'].includes(presentation.input.stage)) presentation.input.localReturn=false;
  if (connectionPage) presentation.otherRequests=requests;
  if (connectionNeedsReplacement && ['request-waiting','request-multiple','transaction-waiting'].includes(presentation.input.stage) && !hostEffectInFlight) presentation.input.stage='request-new-connection';
  const canChooseRequests=Boolean(!payment&&accountsLoaded&&requests.length&&!hostEffectInFlight&&!launchExpired&&permissionStatus==='granted'&&!homeReadFailed);
  presentation.input.supportedActions=presentation.input.supportedActions.filter(action=>!['view-requests','select-request'].includes(action)||canChooseRequests);
  if(!canRequestClose)presentation.input.supportedActions=presentation.input.supportedActions.filter(action=>action!=='close-window');
  presentation.input.showNextRequests=canChooseRequests;
  if (showPicker && canChooseRequests) {
    presentation.input.stage='request-list';presentation.input.transactionHash=undefined;presentation.input.walletResult=undefined;presentation.request=requests.find(row=>row.request_id===selectedId)||requests[0];
    presentation.otherRequests=requests.filter(row=>row.request_id!==presentation.request.request_id);
  }
  if (clipboardFeedback && clipboardFeedbackKey === `${presentation.input.stage}:${(presentation.input.stage.startsWith('request-') || presentation.input.stage.startsWith('transaction-') || presentation.input.stage==='checking-response' ? presentation.request?.request_id : '') || ''}:${presentation.input.account?.accounts[0]?.address || ''}`) presentation.input.copyFeedback=clipboardFeedback;
  if (hostEffectInFlight && !outcome) presentation.input.supportedActions=presentation.input.supportedActions.filter(id=>['cancel','stop-waiting','copy-link'].includes(id));
  currentView=walletConnectView(presentation);
  const key=`${currentView.stage}:${currentView.request?.id || ''}`;
  mounted=mountConnection(root,currentView,mounted);renderKey=key;
  for (const button of mounted.root.querySelectorAll('[data-action=send-request]')) {button.dataset.walletRequestSign=currentView.request.id;button.dataset.walletRequestIntent=presentation.request.intent;}
  for(const button of mounted.root.querySelectorAll('[data-action=copy-link],[data-action=copy-address]'))button.disabled=copying;
  startIfAsked();
}

function watchConnection() {
  if (launchExpired) {clearInterval(connectionTimer);connectionTimer=undefined;return;}
  if (!frameHomeToken) return;
  const interval = pendingEffect || hostEffectInFlight || permissionStatus && permissionStatus !== 'granted' || qrData ? 1000 : 5000;
  if (connectionTimer && connectionInterval === interval) return;
  clearInterval(connectionTimer);connectionInterval=interval;
  connectionTimer = setInterval(checkConnection,interval);
}
async function checkConnection() {
  if (launchExpired || !frameHomeToken || !accountsLoaded) return;
  if (pendingEffect && (!pendingEffect.requestId || !Number.isFinite(pendingEffect.expiresAt) || pendingEffect.expiresAt <= Date.now())) pendingEffect=undefined;
  if (connectionCheckInFlight) {watchConnection();return;}
  connectionCheckInFlight=true;
  try {
    const saved=pendingEffect,epoch=actionEpoch;
    const current=await connector.effect({kind:'status'});
    if (epoch !== actionEpoch && current.permission.status === 'granted') return;
    const previousPermission=permissionStatus;
    if (current.permissionFresh !== false) permissionStatus=current.permission.status;
    if (permissionStatus === 'granted') ownerConsentNeeded=false;
    if (current.permissionFresh !== false && saved && pendingEffect === saved && (!saved.requestId || !Number.isFinite(saved.expiresAt) || saved.expiresAt <= Date.now() || current.permission.request?.id !== saved.requestId || !['requested','granted'].includes(permissionStatus))) pendingEffect=undefined;
    connectionState=current;connectionRead=true;
    if (previousPermission !== permissionStatus && !activeRequest) outcome=undefined;
    if (previousPermission !== permissionStatus && permissionStatus === 'granted' && activeRequest?.request_id !== dispatchedRequestId && !hostEffectInFlight) {outcome=undefined;activeRequest=undefined;}
    if (!hostEffectInFlight) await refreshWalletState();
    draw();
    if (current.permissionFresh !== false && permissionStatus === 'granted' && pendingEffect && pendingEffect === saved && !hostEffectInFlight) {
      const resume=pendingEffect.run;pendingEffect=undefined;resume();return;
    }
  } catch {
    // Keep established facts on a background failure; an initial failure needs recovery.
    if (!connectionState) {homeReadFailed=true;draw();}
  }
  finally {
    connectionCheckInFlight=false;watchConnection();
    if (connectionReturnPending) {connectionReturnPending=false;checkConnection().catch(()=>{});}
  }
}
function refreshReturnedWindow(requestId) {
  refreshWalletState(requestId).catch(()=>{});
  if (connectionCheckInFlight) connectionReturnPending=true;
  else checkConnection().catch(()=>{});
}
let requestedWalletRefresh = Promise.resolve();
function refreshWalletState(requestId) {
  if (!requestId) return performWalletRefresh();
  const refresh = requestedWalletRefresh.then(() => performWalletRefresh(requestId));
  requestedWalletRefresh = refresh.catch(() => {});
  return refresh;
}
async function performWalletRefresh(requestId) {
  if (!frameHomeToken) {launchExpired=true;draw();return;}
  let generation, applied = false;
  try {
    // Give an overtaken named request one retry before releasing the queue.
    for (let attempt = 0; attempt < (requestId ? 2 : 1); attempt++) {
      if (!frameHomeToken || launchExpired) break;
      generation = ++walletStateRevision;
      applied = await loadWalletState(generation);
      if (applied) break;
    }
  } catch (error) {
    if (startAsked && generation === walletStateRevision) showUnread();
    throw error;
  } finally {
    document.dispatchEvent(new CustomEvent("elastos-walletconnect-connection-settled", {
      detail: { requestId, generation, applied, accounts: linkedAccounts.length },
    }));
  }
}
async function loadWalletState(revision) {
  const [accountSummary,requestSummary]=await Promise.all([
    fetchJson(`/api/apps/${CONNECTOR_ID}/wallet/accounts`,{headers:shellHeaders()}),
    fetchJson(`/api/apps/${CONNECTOR_ID}/wallet/approvals`,{headers:shellHeaders()}),
  ]);
  if (revision !== walletStateRevision) return false;
  // A list that Home could not read is not an empty one.
  if (accountSummary?.available === false || requestSummary?.available === false) throw new Error(say.english("wallet-walletconnect.home_could_not_read_its_wallet_lists"));
  linkedAccounts=Array.isArray(accountSummary?.accounts) ? accountSummary.accounts : [];
  requests=(Array.isArray(requestSummary?.approval_requests) ? requestSummary.approval_requests : []).filter(signableRequest).map(row=>({...row,capsule_id:readText(row.capsule_id)}));
  if (selectedId && !requests.some(row=>row.request_id===selectedId)) selectedId=undefined;
  if(activeRequest&&!hostEffectInFlight&&!outcome&&activeRequest.request_id!==dispatchedRequestId&&!requests.some(row=>row.request_id===activeRequest.request_id))activeRequest=undefined;
  if (outcome==='request-done' && activeRequest && requests.some(row=>row.request_id !== activeRequest.request_id)) outcome='request-next';
  for(const id of requestOutcomes.keys())if(id!==activeRequest?.request_id&&!requests.some(row=>row.request_id===id))requestOutcomes.delete(id);
  readRevision=revision;homeReadFailed=false;const first=!accountsLoaded;accountsLoaded=true;draw();
  if (first) checkConnection().catch(()=>{});
  return true;
}
function copyFeedbackKey() {return `${renderKey}:${currentView?.account?.accounts[0]?.address || ''}`;}
function resetFeedback() {shownError=undefined;homeReadFailed=false;connectionPage=undefined;showPicker=false;proofAccount=undefined;unrecordedHash=undefined;dispatchedRequestId=undefined;walletChanged=false;walletChange=undefined;outcome=undefined;clipboardFeedback='';deadline=undefined;}
async function onConnect({fresh=true}={}) {
  if (hostEffectInFlight || launchExpired || unresolvedPayment()) return;
  resetFeedback();if(addingAccount)connectionPage='adding-account';activeRequest=undefined;connectionNeedsReplacement=false;
  const epoch=++actionEpoch;currentPhase='starting';effectPhase='starting';
  try {
    await requestCapsuleWalletEffect({kind:'link',fresh,addAccount:addingAccount});
    if (epoch !== actionEpoch) return;
    notifyHomeSummaryChanged();
    // Home's own list replaces the finished link. A failed read is not a failed link.
    await refreshWalletState().then(()=>{if(epoch===actionEpoch&&outcome==='linked'){outcome=undefined;leaving=true;}},()=>{});
  } catch (error) {if (epoch === actionEpoch && error !== shownError && !outcome && !awaitingAccess()) {connectionNeedsReplacement=Boolean(error.freshConnection);outcome=errorStage(error,recoveryAction,effectPhase);}}
  finally {if (epoch === actionEpoch) {draw();checkConnection().catch(()=>{});}}
}
async function onRequestClick(approvalRequestId=currentView?.request?.id || selectedId) {
  if (hostEffectInFlight || launchExpired || unresolvedPayment()) return;
  const request=(approvalRequestId ? requests.find(row=>row.request_id === approvalRequestId) : requests[0]) || (activeRequest?.request_id === approvalRequestId ? activeRequest : undefined);
  if (!request) return;
  resetFeedback();activeRequest=structuredClone(request);
  const epoch=++actionEpoch;currentPhase='starting';effectPhase='starting';
  try {
    await requestCapsuleWalletEffect({kind:'approve',approvalRequestId:request.request_id,intent:request.intent});
    if (epoch !== actionEpoch) return;
    notifyHomeSummaryChanged();await refreshWalletState().catch(()=>{});
  } catch (error) {if (epoch === actionEpoch && error !== shownError && !outcome && !awaitingAccess()) {connectionNeedsReplacement=Boolean(error.freshConnection);outcome=errorStage(error,recoveryAction,effectPhase);}}
  finally {draw();}
}
async function disconnect() {
  if (hostEffectInFlight || launchExpired) return;
  addingAccount=false;resetFeedback();const epoch=++actionEpoch;currentPhase='disconnecting';effectPhase='disconnecting';
  try {await requestCapsuleWalletEffect({kind:'disconnect'});}
  catch(error){if(epoch===actionEpoch&&error!==shownError&&!launchExpired)outcome=errorStage(error,{kind:'disconnect'},'disconnecting');}
  finally{draw();checkConnection().catch(()=>{});}
}
async function cancelWalletWait() {
  const phase=currentPhase === 'checking' ? effectPhase : currentPhase;
  const knownHash=currentPhase === 'checking' && phase === 'transaction' ? unrecordedHash : undefined;
  const sentId=dispatchedRequestId;
  const confirmationAccount=phase === 'ownership' ? proofAccount : undefined;
  const unsent=Boolean(pendingEffect) || activeRequest && activeRequest.request_id !== sentId;
  ++actionEpoch;pendingEffect=undefined;resetFeedback();if(addingAccount)connectionPage='adding-account';proofAccount=confirmationAccount;unrecordedHash=knownHash;dispatchedRequestId=sentId;
  try {hostEffectInFlight=true;currentPhase='disconnecting';draw();await connector.effect({kind:'cancel'});connectionState={};connectionRead=true;
    if (unsent) {activeRequest=undefined;outcome=undefined;}
    else outcome=phase === 'ownership' ? 'link-cancelled' : phase === 'signature' ? 'request-cancelled' : phase === 'transaction' ? 'transaction-cancelled' : 'qr-cancelled';
  } catch {outcome=!unsent && activeRequest?.intent === 'transaction_intent' ? 'transaction-wallet-error' : 'disconnect-error';draw();}
  finally {hostEffectInFlight=false;currentPhase='idle';draw();watchConnection();refreshWalletState().catch(()=>{});}
}
async function requestCapsuleWalletEffect(action) {
  const epoch=actionEpoch;recoveryAction=action;pendingEffect=undefined;
  watchConnection();
  if (!frameHomeToken || hostEffectInFlight) throw new Error(say.english("wallet-walletconnect.a_wallet_request_is_already_active"));
  hostEffectInFlight=true;connectionRead=false;draw();watchConnection();
  try {
    if (['link','approve'].includes(action.kind)) {
      const consent=await api('internet',{method:'POST',body:JSON.stringify({action:'request'})});
      if(epoch!==actionEpoch)throw new Error(say.english("wallet-walletconnect.wallet_connection_cancelled"));
      permissionStatus=consent.status;
      if (consent.status === 'granted') ownerConsentNeeded=false;
      if (consent.status !== 'granted') {
        pendingEffect={requestId:consent.request?.id,expiresAt:(consent.request?.issued_at+1800)*1000,action,run:action.kind === 'link' ? ()=>onConnect({fresh:action.fresh !== false}) : ()=>onRequestClick(action.approvalRequestId)};
        watchConnection();showInternetRequest();
        throw Object.assign(new Error(say.english("wallet-walletconnect.walletconnect_needs_internet_access_an_admin")),{tone:'muted'});
      }
    }
    const result=await connector.effect(action);
    if (epoch === actionEpoch) {
      if (action.kind === 'approve') {
        outcome=result.effect === 'transaction' ? 'transaction-done' : 'request-done';
        activeRequest.status=result.status === 'sent_after_dismissal' ? 'dismissed' : 'completed';
      } else outcome=action.kind === 'link' ? result.status === 'already-linked' ? 'account-already-linked' : walletChanged ? undefined : 'linked' : 'disconnected';
      if(result.status === 'linked'){addingAccount=false;connectionPage=undefined;}
      if(action.kind === 'disconnect')connectionState={};
      draw();
    }
    return result;
  } catch(error) {
    if (epoch === actionEpoch && /^0x[0-9a-fA-F]{64}$/.test(error?.transactionHash || '')) unrecordedHash=error.transactionHash;
    // The person can leave a result while the reads below still run. Callers
    // must not bring it back over the page or request they chose, also when
    // access was missing here and arrives before those reads end.
    if (epoch === actionEpoch) shownError=error;
    if (epoch === actionEpoch && (action.kind === 'disconnect' || !awaitingAccess())) {connectionNeedsReplacement=Boolean(error.freshConnection);outcome=errorStage(error,action,effectPhase);draw();}
    throw error;
  } finally {
    if (epoch === actionEpoch) {
      hostEffectInFlight=false;currentPhase='idle';effectPhase='idle';
      deadline=undefined;draw();watchConnection();
      try {connectionState=await connector.effect({kind:'status'});connectionRead=true;if(connectionState.permissionFresh !== false)permissionStatus=connectionState.permission.status;if(permissionStatus==='granted')ownerConsentNeeded=false;}catch{}
      draw();watchConnection();
    }
    await refreshWalletState().catch(()=>{});
  }
}
function showInternetRequest() {window.top.postMessage({type:'home:open-target',target:'inbox',query:{notification_id:'walletconnect-internet:permission'},homeToken:frameHomeToken},homeOrigin);}
async function copyConnectionLink(uri,{signal}) {
  signal.throwIfAborted();
  if (!homeClipboard.canRequest()) throw new Error(say.english("wallet-walletconnect.home_clipboard_is_unavailable"));
  const requestId=homeClipboard.newRequestId(),cancel=()=>homeClipboard.cancel(requestId);
  signal.addEventListener('abort',cancel,{once:true});
  try {await homeClipboard.writeText(uri,{purpose:'wallet.connection-link',requestId});signal.throwIfAborted();}
  finally {signal.removeEventListener('abort',cancel);}
}
function counted(answer) {
  reads++;
  return answer.finally(()=>{reads--;leaveWhenDone();});
}
// Wallet shows the address now. A request that waits, or a wallet that changed meanwhile, keeps the window.
function leaveWhenDone() {
  if(!leaving||reads||hostEffectInFlight)return;
  leaving=false;
  if(currentView?.stage==='linked'&&!requests.length)closeWindow();
}
function closeWindow() {window.top.postMessage({type:'home:close-self',homeToken:frameHomeToken},homeOrigin);}
async function fetchJson(url,init) {
  const response=await fetch(url,{...init,headers:{...init?.headers,accept:'application/json'}});
  if (!response.ok) {
    const detail=await response.text().catch(()=>'');
    let code;
    try {const body=JSON.parse(detail);code=body.code||body.error;} catch {}
    if (code === 'walletconnect_admin_required') {
      ownerConsentNeeded=true;permissionStatus='off';pendingEffect=undefined;draw();watchConnection();
      throw Object.assign(new Error(say.english("wallet-walletconnect.an_admin_of_this_home_can_allow_walletconnect")),{tone:'muted'});
    }
    if (code === 'walletconnect_update_finishing') throw Object.assign(new Error(walletConnectMessages.updateFinishing),{tone:'muted'});
    if (response.status === 403) {launchExpired=true;draw();watchConnection();}
    throw new Error(response.status === 403 ? say.english("wallet-walletconnect.this_wallet_window_expired_close_it_and_open") : detail.trim() || say.english("wallet-walletconnect.elastos_could_not_complete_this_request_try"));
  }
  return response.json();
}
function shellHeaders(extra={}) {return {...extra,'x-elastos-home-token':frameHomeToken};}
function notifyHomeSummaryChanged() {if(frameHomeToken && homeOrigin && window.top !== window)window.top.postMessage({type:'home:refresh-summary',homeToken:frameHomeToken},homeOrigin);}
function readText(value) {return typeof value === 'string' ? value.trim() : '';}
function knownOutcome() {return ['linked','request-done','request-next','transaction-done','request-declined','transaction-declined'].includes(outcome);}
function awaitingAccess() {return Boolean(pendingEffect) || permissionStatus !== 'granted' && Boolean(ownerConsentNeeded || activeRequest && activeRequest.request_id !== dispatchedRequestId);}

draw();watchConnection();refreshWalletState().catch(showUnread);

// Both stop controls retire only the Home request that they observed.
async function stopHomeSignin() {
  const owned=signinRequest,result=signinResult;signinSelection=undefined;
  if(owned){signinResult={request:owned,stage:'request-cancelled'};signinRequest=undefined;hostEffectInFlight=false;currentPhase='idle';draw();}
  if(appUseRequest){appUseRequest=undefined;hostEffectInFlight=false;currentPhase='idle';draw();}
  await connector.effect({kind:'stop-signin'});
  if(result&&signinResult===result){signinResult=undefined;closeWindow();}
}

// Only Home can ask this admitted window to sign its Runtime-built message.
addEventListener('message',async event=>{
  const data=event.data;
  if(event.source!==window.top||event.origin!==homeOrigin||data?.type!=='home:wallet-signin-effect'||data.homeToken!==frameHomeToken)return;
  if(typeof data.requestId!=='string'||data.requestId.length>128||!['select','check','sign','connect-apps','complete','stop'].includes(data.operation))return;
  const keys=['type','homeToken','requestId','operation',...(['check','sign','connect-apps'].includes(data.operation)?['address','chain_id']:[]),...(data.operation==='sign'?['message',...(Object.hasOwn(data,'action')?['action']:[])]:data.operation==='complete'?['reviewRequestId']:[])];
  if(Object.keys(data).length!==keys.length||keys.some(key=>!Object.hasOwn(data,key)))return;
  if(data.action!==undefined&&!['add','signin'].includes(data.action))return;
  const reply=result=>window.top.postMessage({type:'home:wallet-signin-effect-result',homeToken:frameHomeToken,requestId:data.requestId,...result},homeOrigin);
  if(data.operation==='stop'){await stopHomeSignin();return;}
  if(data.operation==='complete'){
    if(signinResult?.stage!=='request-done'||data.reviewRequestId!==signinResult.request.request_id)return reply({error:true});
    signinResult.complete=true;draw();reply({result:{}});return;
  }
  if(unresolvedPayment())return reply({error:true,code:'payment-pending'});
  if(signinBusy||hostEffectInFlight)return reply({error:true,code:'busy'});
  signinBusy=true;let ownedRequest;
  try {
    let result;
    if(data.operation==='select') {
      signinResult=undefined;
      await connector.effect({kind:'status'});
      result=signinSelection=await connector.effect({kind:'signin-select'});
    } else {
      if(!signinSelection||data.address!==signinSelection.address||data.chain_id!==signinSelection.chain_id)throw new Error(say.english("wallet-walletconnect.wallet_changed"));
      const status=await connector.effect({kind:'status'}),selected=status.session;
      if(!selected||selected.address?.toLowerCase()!==data.address.toLowerCase()||selected.chain!==`eip155:${data.chain_id}`)throw new Error(say.english("wallet-walletconnect.wallet_changed"));
      if(data.operation==='check')result={};
      else if(data.operation==='connect-apps') {
        signinResult=undefined;appUseRequest=ownedRequest={request_id:data.requestId};hostEffectInFlight=true;draw();
        result=await connector.effect({kind:'link',expectedAddress:data.address,expectedChain:`eip155:${data.chain_id}`});
      } else {signinResult=undefined;signinRequest=ownedRequest={connector_id:CONNECTOR_ID,request_id:data.requestId,capsule_id:'home',intent:'auth_challenge',address:data.address,chain_namespace:`eip155:${data.chain_id}`,status:'pending',reason:'',action:data.action,expires_at:Math.floor(Date.now()/1000)+180};hostEffectInFlight=true;draw();result=await connector.effect({kind:'signin',address:data.address,chain_id:data.chain_id,message:data.message});if(signinRequest===ownedRequest)signinResult={request:ownedRequest,stage:'request-done',complete:false};}
    }
    if(ownedRequest&&signinRequest!==ownedRequest&&appUseRequest!==ownedRequest)return reply({error:true});
    reply({result});
  } catch(error) {
    if(error.code==='permission') {
      try {
        const permission=await api('internet');
        if(permission.cleanup_pending)error.code='permission-cleanup';
        else await api('internet',{method:'POST',body:JSON.stringify({action:'request'})});
        showInternetRequest();
      } catch {}
    }
    reply({error:true,code:error.code});
  }
  finally {signinBusy=false;if(ownedRequest&&(signinRequest===ownedRequest||appUseRequest===ownedRequest)){signinRequest=undefined;appUseRequest=undefined;hostEffectInFlight=false;currentPhase='idle';}draw();}
});
