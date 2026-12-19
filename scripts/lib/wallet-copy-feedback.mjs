import { STATE_WAIT_MS } from "./browser-state-fixture.mjs";
// Observe transient product feedback before the action that produces it.
export async function observeCopiedFeedback(frame,selector,errorText){
 const observation=await frame.evaluateHandle(({selector,errorText})=>{
  const state={seen:false};
  const observer=new MutationObserver(()=>{
   const button=document.querySelector(selector);
   if(errorText){
    if(button?.hidden!==false||button.dataset.tone!=='error'||button.textContent!==errorText)return;
    const box=button.getBoundingClientRect();
    if(!box.width||!box.height||getComputedStyle(button).visibility!=='visible')return;
   }else if(!(button?.textContent==='Copied'||button?.getAttribute('title')==='Copied'&&button?.getAttribute('aria-label')==='Copied'))return;
   state.seen=true;observer.disconnect();
  });
  observer.observe(document,{subtree:true,attributes:true,childList:true,characterData:true,attributeFilter:errorText?['hidden','data-tone']:['title','aria-label']});
  return {state,stop:()=>observer.disconnect()};
 },{selector,errorText});
 return {
  wait:(timeout=STATE_WAIT_MS)=>frame.waitForFunction(observation=>observation.state.seen,observation,{timeout}),
  close:async()=>{try{await observation.evaluate(observation=>observation.stop());}finally{await observation.dispose();}},
 };
}
