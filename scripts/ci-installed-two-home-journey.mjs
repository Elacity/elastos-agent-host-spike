import { withBrowserLaunchRecovery } from "./lib/browser-launch-recovery.mjs";
import assert from 'node:assert/strict';
import {createRequire} from 'node:module';
import {writeFileSync, readFileSync, renameSync} from 'node:fs';
import {fileURLToPath} from 'node:url';
import {join} from 'node:path';
import {openInstalledHomeKeys} from './ci-installed-home-navigation.mjs';
import {inside, launchToken, narrow, openScreen, openTarget, readyDesktop, runOf, screensOf} from './lib/home-place.mjs';
export function assertCommunityMessage(poll, id, text) {
  const message = poll.objects.find(row => row.message_id === id);
  assert(message && message.body === text && !message.from_current_session, 'Community exact text from the other Home');
  return message;
}
export function assertReceivedDirect(messages, id, text) {
  const message = messages.find(row => row.message_id === id);
  assert(message && message.direction === 'incoming' && message.text === text && message.delivery_state === 'received', 'recipient exact direct message');
  return message;
}
export function assertSenderDelivery(message, shown, details) {
  assert(message?.direction === 'outgoing' && message.delivery_state === 'receipt_settled', 'sender receipt settled');
  // The page with ticks shows arrival. Component Chat and the older page show the original time.
  let seconds = message.created_at;
  if (details !== undefined) {
    const receipt = details.messages.find(row => row.message_id === message.message_id);
    assert(receipt?.state === 'arrived' && Number.isSafeInteger(receipt.arrived_at), 'sender has the matching receipt time');
    seconds = receipt.arrived_at;
  }
  const time = new Date(seconds * 1000).toISOString().slice(11, 16);
  assert.equal(shown, time, 'sender shows the exact time, with neither Sending nor Expired');
}
/** An app that Home draws, in a tab of its own with Home's page. It is held as the page of an app is. */
export async function drawnApp(tab, base, target, query, wait = {timeout:60000}) {
  const answers = [];
  tab.on('response', answer => {
    if (new URL(answer.url()).pathname === '/api/apps/home/launch' && answer.request().postDataJSON()?.target === target) answers.push(answer);
  });
  assert((await tab.goto(base+'/home/',{waitUntil:'domcontentloaded'})).ok(),'Home answers in a second tab');
  const desktop = await readyDesktop(tab, wait);
  // A tab brings back the windows that this browser had. An app that stands there is not started a second time when
  // somebody only wants to see it, so its right is in the launch that brought it back.
  const back = Object.keys(query || {}).length === 0 && await screensOf(desktop, target).last().isVisible();
  let launched = back ? null : await openTarget(tab, target, query, wait);
  const screen = await openScreen(desktop, target, {press:false, wait});
  if (back) {
    const run = await runOf(screen);
    launched = (await Promise.all(answers.map(answer => answer.json().catch(() => null)))).findLast(one => one?.run === run);
  }
  assert(launched?.attach_kind === 'screen' && launched.app === target, 'Home draws the app itself');
  const own = Object.fromEntries(['goto','evaluate','screenshot','setViewportSize','close'].map(name => [name, (...asked) => tab[name](...asked)]));
  return {...own, drawn:true, token:launchToken(launched), inside:inside(screen),
    locator:(...asked) => screen.locator(...asked), getByRole:(...asked) => screen.getByRole(...asked)};
}
/** A part of an empty page of this Home that has no address itself. */
export async function withoutAddress(tab, base) {
  await tab.goto(base+'/healthz',{waitUntil:'domcontentloaded'});
  const part = await tab.evaluateHandle(() => {
    const frame = document.createElement('iframe');
    frame.sandbox = 'allow-scripts';
    frame.srcdoc = '<!doctype html><title>asks</title>';
    document.body.append(frame);
    return new Promise(done => { frame.onload = () => done(frame); });
  });
  const frame = await part.asElement().contentFrame();
  assert.equal(await frame.evaluate(() => window.origin),'null','the page that asks for an app has an address');
  return frame;
}
// A Home of today draws Chat in its own page. A released one has a page of Chat.
function componentChat(chat) {
  if (chat.drawn) return true;
  assert(new URL(chat.url()).pathname === '/apps/chat-room/', 'expected Chat launch');
  return false;
}
export function assertMessageOrigins(bases, browserHost) {
  assert(browserHost && bases.every(base => new URL(base).hostname === browserHost), 'Home origins match the network arrangement browser host');
}
export async function registrationRefusal(response, home) {
  const path = new URL(response.url()).pathname;
  if (!path.startsWith('/api/auth/passkey/register/') || response.ok()) return;
  return {home, method:response.request().method(), path, status:response.status(),
    reason:(await response.text()).slice(0,512)};
}
export function browserOptions(chromium, namespace, control, environment=process.env) {
  const options = {headless:true, args:['--two-home-fixture='+control]};
  if (namespace) {
    options.executablePath = fileURLToPath(new URL('./ci-two-home-browser.sh', import.meta.url));
    options.env = {...environment, ELASTOS_BROWSER_NAMESPACE:namespace,
      ELASTOS_BROWSER_EXECUTABLE:chromium.executablePath()};
  }
  return options;
}
// What stood on every open page when the journey failed. The texts stay private until the runner has redacted them.
export async function pagesAtFailure(contexts, picture, ms = 10000) {
  const within = ask => {
    let timer;
    return Promise.race([ask, new Promise(resolve => {timer = setTimeout(resolve, ms, null);})]).catch(() => null).finally(() => clearTimeout(timer));
  };
  // A page that is just loading ends the question, so it is asked again: that page is often the one that failed.
  const end = Date.now() + ms;
  const text = async frame => {
    try {return await frame.evaluate(() => document.body?.innerText ?? '');}
    catch (error) {
      if (frame.isDetached() || Date.now() >= end) throw error;
      await new Promise(resolve => setTimeout(resolve, 200));
      return text(frame);
    }
  };
  return Promise.all(contexts.flatMap(({name, context}) => context.pages().map(async (page, index) => {
    const texts = await Promise.all(page.frames().map(frame => within(text(frame))));
    const file = `failed-${name}-${index}.png`;
    const shown = await within(page.screenshot({path:picture(file), timeout:10000}));
    // The address can carry a Home token behind its #.
    return {home:name, path:URL.parse(page.url())?.pathname ?? '', picture:shown ? file : null,
      text:texts.every(text => text === null) ? null : texts.filter(Boolean).join('\n').replace(/\s*\n\s*/g, '\n').slice(0, 20000)};
  })));
}
async function run() {
  const require = createRequire(import.meta.url);
  const {chromium} = withBrowserLaunchRecovery(require(process.env.BROWSER_OPERATOR_PLAYWRIGHT_CORE || '../elastos/tools/browser-playwright-engine/node_modules/playwright'));
  const [baseA, baseB, evidence, control, browserHost] = process.argv.slice(2);
  const namespaces = JSON.parse(process.env.ELASTOS_TWO_HOME_NAMESPACES || "[]");
  assert(namespaces.length === 0 || namespaces.length === 3, "one namespace per Home");
  assertMessageOrigins([baseA, baseB], browserHost);
  const result = {stage:'sign_in', results:{}, negative_controls:{}, observations:[], registration_refusals:[], exchanges:{}, browser_cross_home_http_requests:0};
  // A released Home from before the Home passphrase never asks for one. The driver reads that from its source.
  const asksPassphrase = process.env.ELASTOS_TWO_HOME_PASSPHRASE !== 'none';
  const homeReady = (page, action) => asksPassphrase ? openInstalledHomeKeys(page, action)
    : page.waitForFunction(()=>document.body.dataset.homeStatus==='ready'&&document.body.dataset.homeAuthority==='signed',null,{timeout:60000});
  let sequence = 0;
  async function runtime(action) {
    const id = ++sequence;
    writeFileSync(join(control, 'request.json.next'), JSON.stringify({id, action}), {flag:'wx', mode:0o600});
    renameSync(join(control, 'request.json.next'), join(control, 'request.json'));
    return until('owned Runtime action '+action, async () => {
      let reply;
      try {reply = JSON.parse(readFileSync(join(control, 'response.json'), 'utf8'));}
      catch (error) {if (error.code !== 'ENOENT') throw error;}
      return reply?.id === id && reply.status === 'passed' && reply;
    }, 120000);
  }
  const sleep = ms => new Promise(resolve=>setTimeout(resolve,ms));
  // The last thing the journey set out to do or waited for. A failure names it.
  let step='start';
  async function until(label, fn, ms=150000) {
    step=label;
    const end=Date.now()+ms;
    while(Date.now()<end) {const value=await fn(); if(value) return value; await sleep(500);}
    throw new Error(label+' deadline');
  }
  const browsers=[], contexts=[];
  try {
    result.stage='browser_launch';
    if (!namespaces.length) browsers.push(await chromium.launch(browserOptions(chromium,null,control)));
    const homes=[];
    async function signIn(base) {
      const i=homes.length, name='abc'[i];
      step='sign in at '+name;
      const browser = namespaces.length ? await chromium.launch(browserOptions(chromium,namespaces[i],control)) : browsers[0];
      if (namespaces.length) browsers.push(browser);
      const context=await browser.newContext({timezoneId:'UTC', serviceWorkers:'block', viewport:{width:1440,height:900}});
      contexts.push({name, context});
      await context.route('**/*', route => {
        const url = new URL(route.request().url());
        if (['http:', 'https:'].includes(url.protocol) && url.origin !== base) {
          result.browser_cross_home_http_requests++;
          return route.abort();
        }
        return route.continue();
      });
      const page=await context.newPage();
      page.on("response", async response => {
        const refusal = await registrationRefusal(response, i);
        if (refusal) result.registration_refusals.push(refusal);
      });
      const cdp=await context.newCDPSession(page);
      await cdp.send('WebAuthn.enable');
      await cdp.send('WebAuthn.addVirtualAuthenticator',{options:{protocol:'ctap2',transport:'internal',hasResidentKey:true,hasUserVerification:true,isUserVerified:true,automaticPresenceSimulation:true}});
      result.stage='home_frontdoor_'+i;
      await page.goto(base+'/home/',{waitUntil:'domcontentloaded'});
      result.stage='home_name_'+i;
      await page.locator('#home-unlock-name').fill('Two Home '+name.toUpperCase(),{timeout:60000});
      result.stage='passkey_registration_'+i;
      const registered=page.waitForResponse(r=>r.url().endsWith('/api/auth/passkey/register/complete'));
      await page.locator('#home-unlock-primary').click();
      const registration = await registered;
      result.registration_http_status = registration.status();
      if (!registration.ok()) throw new Error('passkey registration HTTP '+registration.status()+' '+await registration.text());
      result.stage='home_ready_'+i;
      await homeReady(page);
      // What an app asks for comes from no address, so a page without one asks for the apps that Home draws.
      let nobody=null;
      async function asks() {
        if(!nobody||nobody.page().isClosed()) nobody=await withoutAddress(await context.newPage(),base);
        return nobody;
      }
      async function app(target,query={}) {
        step='open '+target+' at '+name;
        if(await page.locator('#home-desktop').count()>0) return {...await drawnApp(await context.newPage(),base,target,query),asks};
        const launch=await page.evaluate(async ({target,query})=>{
          const {fetchJson}=await import('/home/shell-core.js?v=home-wallpaper-20261030b');
          return fetchJson('/api/apps/home/launch',{method:'POST',body:JSON.stringify({target,query:{...query,home_origin:location.origin}})});
        },{target,query});
        const tab=await context.newPage();
        await tab.goto(new URL(launch.route,base).href,{waitUntil:'domcontentloaded'});
        return tab;
      }
      const home={name,context,page,app,base};
      homes.push(home);
      return home;
    }
    const a=await signIn(baseA), b=await signIn(baseB);
    async function api(page,path,body) {
      const from=page.drawn ? await page.asks() : page;
      return from.evaluate(async ({path,body,given})=>{
        const token=given||new URLSearchParams(location.hash.slice(1)).get('home_token');
        const r=await fetch(path,{method:body===undefined?'GET':'POST',headers:{'content-type':'application/json','accept':'application/json;elastos-direct-delivery-details=1','x-elastos-home-token':token},body:body===undefined?undefined:JSON.stringify(body),signal:AbortSignal.timeout(30000)});
        if(!r.ok) throw new Error('product API '+path+' HTTP '+r.status);
        return r.json();
      },{path,body,given:page.token});
    }
    async function openCommunity(home, timeout) {
      step='open Community at '+home.name;
      const component=componentChat(home.community);
      await home.community.locator(component?'[role="option"][data-key="community"]':'[data-conversation-choice="shared"]').click({timeout});
      await home.community.locator(component?'[data-id="text"] textarea:enabled':'#message-input:enabled').waitFor({timeout});
    }
    async function joinCommunity(home) {
      await api(home.community, '/api/apps/chat-room/session/start', {});
      await openCommunity(home, 60000);
    }
    const communityA=a.community=await a.app('chat-room'), communityB=b.community=await b.app('chat-room');
    result.stage='community_post';
    await openCommunity(a, 90000);
    await joinCommunity(b);
    const postText='Two Home Community '+crypto.randomUUID();
    const posted=await api(communityA, '/api/apps/chat-room/objects/send', {request_id:'two-home:'+crypto.randomUUID(),body:postText});
    let communityPoll;
    await until('Community exact text at B', async()=>{
      communityPoll=await api(communityB, '/api/apps/chat-room/poll', {since:0,mark_read:false});
      return communityPoll.objects.some(row=>row.message_id===posted.message_id && row.body===postText);
    });
    assertCommunityMessage(communityPoll, posted.message_id, postText);
    const post=communityB.locator(componentChat(communityB)?'.s-messages-row:not(.s-own) .s-said-text':'#message-list .message-body').filter({hasText:postText});
    await post.waitFor({state:'visible',timeout:60000});
    assert.equal(await post.innerText(),postText);
    result.results.community_post='passed';
    result.community_text=postText;
    await communityB.screenshot({path:join(evidence,'community-b-desktop.png'),fullPage:true});
    // B adds A from the people in Community, by the reference on A's card there. It is the same
    // in the released version, and needs no app beside Chat.
    result.stage='contact_request';
    const card=await until("A's card in B's Community",async()=>{
      const {participants}=await api(communityB,'/api/apps/chat-room/poll',{since:0,mark_read:false});
      return participants.find(person=>!person.is_current_session&&person.card?.can_add_contact)?.card;
    });
    const request=await api(communityB,'/api/apps/chat-room/contacts/request',{participant_ref:card.participant_ref});
    assert.equal(request.status,'requested','B asks A to be a contact');
    result.observations.push({step:'contact_request',status:request.status});
    const inbox=await a.app('inbox');
    function action(value) {
      if(!value||typeof value!=='object') return null;
      if(typeof value.action_id==='string'&&value.action_id.startsWith('contact-accept-request:')) return value.action_id;
      return Object.values(value).map(action).find(Boolean);
    }
    result.stage='contact_accept';
    const accept=await until('contact Inbox arrival',async()=>action(await api(inbox,'/api/apps/inbox/summary')));
    await api(inbox,'/api/apps/inbox/actions',{action_id:accept});
    result.observations.push({step:'contact_accept',status:'accepted'});
    const ac=await a.app('chat-room'), bc=await b.app('chat-room');
    result.stage='direct_conversation';
    const conversation=await until('A contact conversation',async()=> (await api(ac,'/api/apps/chat-room/direct/conversations')).conversations.find(c=>!c.removed));
    await until('B contact conversation',async()=> (await api(bc,'/api/apps/chat-room/direct/conversations')).conversations.find(c=>c.conversation_id===conversation.conversation_id));
    const text='Two Home direct '+crypto.randomUUID();
    result.stage='direct_send';
    const sent=await api(ac,'/api/apps/chat-room/direct/messages/send',{request_id:'two-home:'+crypto.randomUUID(),conversation_id:conversation.conversation_id,text});
    result.observations.push({step:'direct_send',status:sent.status,text});
    const conversationPath='/api/apps/chat-room/direct/conversations/'+encodeURIComponent(conversation.conversation_id);
    const path=conversationPath+'/messages';
    result.stage='direct_receive';
    let receivedMessages;
    const received=await until('B direct exact text',async()=> {
      receivedMessages=(await api(bc,path)).messages;
      return receivedMessages.find(m=>m.text===text&&m.direction==='incoming'&&m.delivery_state==='received');
    });
    assertReceivedDirect(receivedMessages, received.message_id, text);
    result.results.direct_received='passed';
    const senderMessage=async expected=> (await api(ac,path)).messages.find(m=>m.text===expected&&m.direction==='outgoing');
    const settled=await until('A settled receipt',async()=> {
      const message=await senderMessage(text);
      return message?.delivery_state==='receipt_settled' && message;
    });
    const direct=await a.app('chat-room',{conversation_id:conversation.conversation_id});
    const component=componentChat(direct);
    const ticks=!component && await direct.locator('#friend-search-toggle').count()>0;
    const deliveryDetails=()=>ticks ? api(ac,conversationPath+'/details') : undefined;
    const onItsWay=ticks?'On your Home, not there yet':'Sending';
    const body=component?'.s-said-text':'.message-body';
    const ownRow=expected=>direct.locator(component?'.s-messages-row.s-own':'#message-list li.message.self-message')
      .filter({has:(direct.inside||direct).locator(body).filter({hasText:expected})});
    async function detail(expected) {
      const row=ownRow(expected);
      await row.waitFor({state:'visible',timeout:60000});
      assert.equal(await row.locator(body).innerText(),expected);
      if(component) {
        const badge=row.locator('.s-badge:not(.s-tone-accent)');
        await badge.waitFor({state:'visible',timeout:60000});
        const state=await badge.evaluate(node=>node.firstChild.textContent);
        if(state!=='Arrived') return state;
        // The screen shows a localized date and clock. Check the visible time before comparing UTC minutes.
        const time=row.locator('.s-at time');
        await time.waitFor({state:'visible',timeout:60000});
        const [shown,formatted,utc]=await time.evaluate(node=>{
          const date=new Date(node.dateTime);
          const format={day:'numeric',month:'long',hour:'2-digit',minute:'2-digit'};
          if(date.getFullYear()!==new Date().getFullYear()) format.year='numeric';
          return [node.innerText,new Intl.DateTimeFormat(elastosWords.locale(),format).format(date),date.toISOString().slice(11,16)];
        });
        assert.equal(shown,formatted);
        return utc;
      }
      if(!ticks) return row.locator('.message-meta > span').last().innerText();
      const sign=row.locator('.friend-ticks');
      await sign.waitFor({state:'visible',timeout:60000});
      const words=await sign.getAttribute('aria-label');
      return words==='Arrived' ? row.locator('.friend-foot time').innerText() : words;
    }
    const senderDetail=await until('A delivered time',async()=>{
      const value=await detail(text);
      return /^\d{2}:\d{2}$/.test(value)&&value;
    });
    assertSenderDelivery(settled,senderDetail,await deliveryDetails());
    result.results.sender_delivered='passed';
    result.direct={text,recipient_state:received.delivery_state,sender_state:settled.delivery_state,sender_detail:senderDetail};
    if (process.env.ELASTOS_TWO_HOME_PROMOTION === '1') await runtime('promote');
    if (process.env.ELASTOS_TWO_HOME_FAILURE_CHECK === '1') {
      result.stage='visible_failure';
      await runtime('block_paths');
      const started=Date.now();
      const blockedText='Two Home blocked network '+crypto.randomUUID();
      const blockedMessage={request_id:'two-home:'+crypto.randomUUID(),conversation_id:conversation.conversation_id,text:blockedText};
      const blockedSend=await api(ac,'/api/apps/chat-room/direct/messages/send',blockedMessage);
      assert.equal(blockedSend.status,'pending');
      assert(Date.now()-started<15000,'failed attempt returns within its dial and receipt budgets');
      const reason=await until('bounded visible delivery failure',async()=>{
        const message=await senderMessage(blockedText);
        return message?.delivery_issue==='peer_unreachable' && await detail(blockedText)===onItsWay && message;
      },85000);
      const row=ownRow(blockedText);
      const sign=row.locator(component?'.s-row-button[title="More"]':'.friend-ticks');
      await sign.click();
      if(component) await direct.getByRole('menuitem',{name:'When it arrived',exact:true}).click();
      const box=direct.locator(component?'dialog[data-id="message-state"]':'#friend-dialog');
      const explanation=await box.innerText();
      await box.getByRole('button',{name:'OK',exact:true}).click();
      assert.match(explanation,/Not there yet/);
      assert.match(explanation,/Your Home keeps it and delivers it as soon as it reaches Two Home B’s Home\. You need not do anything\./);
      assert.equal(explanation.match(/\bdelivers\b/g)?.length,1,'one promise of delivery');
      assert.doesNotMatch(await row.innerText(),/Unconfirmed|Retry/,'nothing asks the person to do what Home does');
      await direct.screenshot({path:join(evidence,'direct-unconfirmed-desktop.png'),fullPage:true});
      await direct.setViewportSize({width:375,height:812});
      // Chat draws its messages anew for the new width. The button of a row that is being replaced has no box for a moment.
      // Where it has one, it has to be in reach at once.
      if(component) await narrow(direct);
      const signBox=await until('the delivery control is there on a phone',()=>sign.boundingBox(),10000);
      assert(signBox.x>=0&&signBox.x+signBox.width<=375,'the delivery control stays reachable on a phone');
      assert(await direct.evaluate(()=>document.documentElement.scrollWidth<=innerWidth+2),'phone delivery view fits its viewport');
      await direct.screenshot({path:join(evidence,'direct-unconfirmed-phone.png'),fullPage:true});
      await direct.setViewportSize({width:1440,height:900});
      const {observation}=await runtime('observe_blocked');
      assert.equal(observation.b_alive,true);
      assert.equal(observation.b_health,200);
      assert(observation.dropped_packets>0,'real Carrier packets hit the owned block');
      const again=await api(ac,'/api/apps/chat-room/direct/messages/send',blockedMessage);
      assert.equal(again.status,'pending');
      assert.equal((await senderMessage(blockedText)).message_id,reason.message_id);
      result.visible_failure={reason:reason.delivery_issue,component,ui_detail:await detail(blockedText),elapsed_ms:Date.now()-started,retry_same_message:true,...observation};
      result.results.visible_failure='passed';
      await runtime('unblock_paths');
      const recovered=await until('same running B receives after network recovery',async()=> {
        const messages=(await api(bc,path)).messages;
        return messages.find(message=>message.text===blockedText&&message.direction==='incoming');
      });
      assertReceivedDirect([recovered],reason.message_id,blockedText);
      const settled=await until('network recovery settles original receipt',async()=> {
        const message=await senderMessage(blockedText);
        return message?.delivery_state==='receipt_settled' && message;
      });
      const time=await until('network recovery replaces failure with time',async()=> {
        const value=await detail(blockedText);
        return /^\d{2}:\d{2}$/.test(value) && value;
      });
      assertSenderDelivery(settled,time,await deliveryDetails());
      result.results.network_recovery='passed';
    }
    // One round after a transition: every Home posts, every other Home reads
    // that exact text, and one direct message crosses the accepted contact.
    async function exchange(transition) {
      result.stage='exchange_'+transition;
      const round={community:[]};
      for(const sender of homes) {
        const sent=`Two Home ${transition} ${sender.name} ${crypto.randomUUID()}`;
        const post=await api(sender.community,'/api/apps/chat-room/objects/send',{request_id:'two-home:'+crypto.randomUUID(),body:sent});
        for(const receiver of homes.filter(home=>home!==sender)) {
          let poll;
          await until(`Community ${transition} from ${sender.name} at ${receiver.name}`,async()=>{
            poll=await api(receiver.community,'/api/apps/chat-room/poll',{since:0,mark_read:false});
            return poll.objects.some(row=>row.message_id===post.message_id&&row.body===sent);
          });
          round.community.push({from:sender.name,to:receiver.name,sent,received:assertCommunityMessage(poll,post.message_id,sent).body});
        }
      }
      const sent=`Two Home ${transition} direct ${crypto.randomUUID()}`;
      await api(a.community,'/api/apps/chat-room/direct/messages/send',{request_id:'two-home:'+crypto.randomUUID(),conversation_id:conversation.conversation_id,text:sent});
      let messages;
      const arrived=await until(`direct ${transition} at b`,async()=>{
        messages=(await api(b.community,path)).messages;
        return messages.find(m=>m.text===sent&&m.direction==='incoming'&&m.delivery_state==='received');
      });
      round.direct={from:a.name,to:b.name,sent,received:assertReceivedDirect(messages,arrived.message_id,sent).text};
      const back=`Two Home ${transition} answer ${crypto.randomUUID()}`;
      const backSent=await api(b.community,'/api/apps/chat-room/direct/messages/send',{request_id:'two-home:'+crypto.randomUUID(),conversation_id:conversation.conversation_id,text:back});
      await until(`direct ${transition} at a`,async()=>{
        const rows=(await api(a.community,path)).messages;
        const message=rows.find(m=>m.text===back&&m.direction==='incoming');
        return message && assertReceivedDirect(rows,message.message_id,back);
      });
      for(const [page,expected] of [[a.community,sent],[b.community,back]]) {
        await until(`receipt ${transition}`,async()=> (await api(page,path)).messages.some(m=>m.text===expected&&m.delivery_state==='receipt_settled'));
      }
      round.reverse={sent:back,received:back,accepted:backSent.status};
      return round;
    }
    result.exchanges.start=await exchange('start');
    await runtime('restart_community');
    result.exchanges.node_restart=await exchange('node_restart');
    const fresh=await runtime('start_c');
    assertMessageOrigins([fresh.base], browserHost);
    const c=await signIn(fresh.base);
    result.stage='fresh_home_community';
    c.community=await c.app('chat-room');
    await joinCommunity(c);
    result.exchanges.fresh_home=await exchange('fresh_home');
    result.stage='offline_pending';
    // Close B's projections before stopping its owned Runtime; retain only its passkey context.
    for(const page of b.context.pages()) if(page!==b.page) await page.close();
    await runtime('stop_b');
    const offlineText='Two Home recovery '+crypto.randomUUID();
    const pendingSend=await api(ac,'/api/apps/chat-room/direct/messages/send',{request_id:'two-home:'+crypto.randomUUID(),conversation_id:conversation.conversation_id,text:offlineText});
    assert.equal(pendingSend.status,'pending');
    let pending;
    await until('A sees that it is on its way',async()=>{
      pending=await senderMessage(offlineText);
      return pending?.delivery_state==='pending' && await detail(offlineText)===onItsWay;
    });
    const pendingObservations=[];
    for(let sample=0;sample<3;sample++) {
      pending=await senderMessage(offlineText);
      const value=await detail(offlineText);
      assert.equal(pending.delivery_state,'pending');
      assert.equal(value,onItsWay);
      assert.throws(()=>assertSenderDelivery(pending,value),{name:'AssertionError'});
      pendingObservations.push({api_state:pending.delivery_state,ui_detail:value});
      await sleep(500);
    }
    result.negative_controls.sender_delivered={assertion_rejected:true,broken_input:'B stopped before send',...pendingObservations.at(-1),samples:pendingObservations.length,observations:pendingObservations};
    result.results.offline_pending='passed';
    result.stage='restart_delivery';
    await runtime('start_b');
    // B's Home is locked again. Its open page hears that and loads itself again with the passphrase question. A reload from
    // here runs into that load, and the browser ends one of them with net::ERR_ABORTED. Nothing is pressed before the
    // question either: "Sign in" stands there only until Home has answered. A Home without a lock does none of this.
    step='B Home page asks for the passphrase again and opens';
    if(!asksPassphrase) {
      step='B loads Home again';
      await b.page.reload({waitUntil:'domcontentloaded'});
      await b.page.waitForFunction(()=>document.body.dataset.homeStatus==='ready'||document.querySelector('#home-unlock')?.hidden===false,null,{timeout:60000});
      if(await b.page.locator('#home-unlock-primary').isVisible()) await b.page.locator('#home-unlock-primary').click();
    }
    await homeReady(b.page,'Unlock Home');
    const restarted=await b.app('chat-room',{conversation_id:conversation.conversation_id});
    const recovered=await until('B receives after restart',async()=> (await api(restarted,path)).messages.find(m=>m.text===offlineText&&m.direction==='incoming'&&m.delivery_state==='received'));
    const settledAfterRestart=await until('A receipt settles after restart',async()=>{
      const message=await senderMessage(offlineText);
      return message?.delivery_state==='receipt_settled' && message;
    });
    const recoveredDetail=await until('A time and two ticks replace it',async()=> {
      const value=await detail(offlineText);
      return /^\d{2}:\d{2}$/.test(value) && value;
    });
    assertReceivedDirect([recovered],recovered.message_id,offlineText);
    assertSenderDelivery(settledAfterRestart,recoveredDetail,await deliveryDetails());
    result.recovery={text:offlineText,recipient_state:recovered.delivery_state,sender_state:settledAfterRestart.delivery_state,sender_detail:recoveredDetail};
    result.results.restart_delivery='passed';
    b.community=await b.app('chat-room');
    await joinCommunity(b);
    result.exchanges.restart_b=await exchange('restart_b');
    await direct.screenshot({path:join(evidence,'direct-a-desktop.png'),fullPage:true});
    await direct.setViewportSize({width:390,height:844});
    await direct.screenshot({path:join(evidence,'direct-a-phone.png'),fullPage:true});
    assert.equal(result.browser_cross_home_http_requests,0,'browser calls only its own Home; peer delivery belongs to Carrier');
    result.status='passed';
  } catch(error) {
    result.status='failed';
    result.failure=['AssertionError','TimeoutError'].includes(error.name)?error.name:'journey_failed';
    result.failed_step=step;
    process.exitCode=1;
    writeFileSync(join(control,'error.private.txt'),String(error.stack),{mode:0o600});
    const pages=await pagesAtFailure(contexts,file=>join(evidence,file));
    writeFileSync(join(control,'pages.private.json'),JSON.stringify(pages.map(page=>page.text)),{mode:0o600});
    result.pages_at_failure=pages.map(({text,...page})=>page);
  } finally {
    writeFileSync(join(evidence,'two-home-ui.json'),JSON.stringify(result,null,2)+'\n',{mode:0o600});
    console.log(JSON.stringify({stage:result.stage,status:result.status,...(result.failed_step?{failed_step:result.failed_step}:{})}));
    // Last: a browser that does not close leaves the record in place.
    for(const browser of browsers) await browser.close();
  }

}
if (process.argv[1] === fileURLToPath(import.meta.url)) await run();
