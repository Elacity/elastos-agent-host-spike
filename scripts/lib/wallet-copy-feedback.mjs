import {STATE_WAIT_MS} from './browser-state-fixture.mjs';
// Observe transient product feedback before the action that produces it.
export async function observeCopiedFeedback(frame,selector,errorText){
 const observation=await frame.evaluateHandle(({selector,errorText})=>{
  const state={seen:false};
  const observer=new MutationObserver(()=>{
   const button=document.querySelector(selector);
   const box=errorText&&button?.getBoundingClientRect();
   if(errorText ? box?.width&&box.height&&!button.hidden&&button.dataset.tone==='error'&&button.textContent===errorText&&getComputedStyle(button).visibility==='visible'
    : button?.textContent==='Copied'||button?.getAttribute('title')==='Copied'&&button?.getAttribute('aria-label')==='Copied'){
    state.seen=true;observer.disconnect();
   }
  });
  observer.observe(document,{subtree:true,attributes:true,childList:true,characterData:true,attributeFilter:errorText?['hidden','data-tone']:['title','aria-label']});
  return {state,stop:()=>observer.disconnect()};
 },{selector,errorText});
 return {
  wait:(timeout=STATE_WAIT_MS)=>frame.waitForFunction(observation=>observation.state.seen,observation,{timeout}),
  close:async()=>{try{await observation.evaluate(observation=>observation.stop());}finally{await observation.dispose();}},
 };
}
