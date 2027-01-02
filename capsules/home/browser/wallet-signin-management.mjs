import "./words.js";
import './yes-no-sheet.js?v=yes-no-sheet-1';
// Home owns the sign-in ceremony; this view presents System's account operation.
const names = {metamask:'MetaMask',unisat:'UniSat',walletconnect:'WalletConnect'};
const node = (tag,value,className='') => {const el=document.createElement(tag);el.textContent=elastosSheet.clean(value);el.className=className;return el;};
export function renderWalletSigninManagement(body, footer, state, {account, choose, confirm, approve, cancel, retry, methods, showRequest}) {
  const heading=node('h2', say("home.add_wallet_for_sign_in"));heading.id='wallet-signin-title';body.append(heading);
  const button=(label,action,primary=false)=>{const b=node('button',label,'el-button'+(primary?' el-button-primary':''));b.type='button';b.onclick=action;return b;};
  if(state.stage==='options') {
    body.append(node('p',say("home.sign_in_to_this_home"),'one-step'));
    const list=node('div','','connection-card connection-options-list');
    for(const choice of methods) {
      const row=button('',()=>choose(choice.providerId?`${choice.connector}:${choice.providerId}`:choice.connector));row.className='connection-option';
      const icon=document.createElement('img');icon.src=`./connection-${choice.connector}.png`;icon.alt='';
      const label=node('span',choice.label||names[choice.connector]);
      if(choice.connector==='walletconnect')label.append(node('small',say("home.rainbow_trust_and_other_phone_wallets")),node('small',say("home.connects_through_a_relay_that_can_see_this")));
      if(choice.used){label.append(node('small',say("home.already_signs_in")));row.disabled=true;}
      row.append(icon,label,node('span','›'));list.append(row);
    }
    body.append(list);
  } else if(['loading','choice','connecting','error','list-error','unknown','internet-pending','internet-off','internet-clearing'].includes(state.stage)) {
    const status=node('p',say.again(state.message) || (state.stage==='connecting'?say("home.continue_in_your_wallet"):say("home.loading_wallets")),'connection-note');status.setAttribute('role','status');body.append(status);
  } else {
    const signing=['review','signing'].includes(state.stage);
    body.append(node('p',signing?say("home.1_of_2_wallet_signature"):say("home.2_of_2_passkey"),'one-step'));
    if(!signing && ['approval','passkey','completing'].includes(state.stage))body.append(node('p',say("home.wallet_signature_received"),'one-completed'));
    if(state.wallet) {
      const card=node('div','','one-proof-wallet'), identity=node('div','','one-identity');
      const icon=document.createElement('img');icon.className='one-logo';icon.alt='';icon.src=`./connection-${state.wallet.connector}.png`;
      const copy=node('div',''),name=node('strong',state.wallet.displayName||names[state.wallet.connector]);name.dir='auto';
      const meta=node('div','','one-meta'),address=node('code',state.wallet.address.startsWith('bc1')?`${state.wallet.address.slice(0,8)}…${state.wallet.address.slice(-6)}`:`${state.wallet.address.slice(0,6)}…${state.wallet.address.slice(-4)}`);
      const network=state.wallet.connector==='unisat'?'Bitcoin':({20:'ESC',8453:'Base'}[state.wallet.chain_id]||say("home.chain_chain_id", { chain_id: state.wallet.chain_id }));
      meta.append(address,node('span',network));copy.append(name,meta);identity.append(icon,copy);card.append(identity);body.append(card);
    }
    if(signing) {
      body.append(node('div',say("home.add_this_wallet_as_a_way_to_sign_in_to_this"),'one-message'));
      const fields=node('dl','','one-proof-fields');
      for(const[label,value]of [[say("home.home"),say("home.account_s_home", { account })],[say("home.account"),account],[say("home.requested_by"),say("home.system")]]){const row=node('div','');row.append(node('dt',label),node('dd',value));fields.append(row);}body.append(fields);
    } else if(['approval','passkey'].includes(state.stage)) {const allow=node('p','');elastosSheet.fill(allow,say.parts("home.allow_this_wallet_to_sign_in_to_account_s",{account:{name:account}}));body.append(allow);}
    if(state.approvalNotice)body.append(node('p',state.approvalNotice,'connection-note'));
    if(state.message){const message=node('p',say.again(state.message),'connection-note');message.setAttribute('role','status');body.append(message);}
  }
  const actions=node('div','','connection-actions');
  actions.append(button(say("home.cancel"),cancel));
  if(['internet-pending','internet-off','internet-clearing'].includes(state.stage))actions.append(button(say("home.show_request"),showRequest,true));
  if(state.stage==='review')actions.append(button(say("home.sign_message"),confirm,true));
  if(state.stage==='approval')actions.append(button(say("home.approve_with_passkey"),approve,true));
  if(['error','list-error','unknown'].includes(state.stage))actions.append(button(state.stage==='unknown'?say("home.check_again"):say("home.try_again"),retry,true));
  footer.append(actions);
}
