// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
// Identity/lifecycle only. No tabCapture, getUserMedia or audio processing.
let socket=null,instance='',seq=0,revision=0,timer=null,debounceTimer=null,snapshotInFlight=false,pendingReason=null;
const SNAPSHOT_DEBOUNCE_MS=75;
const blocked=new Set();
async function snapshot(reason){
 if(socket?.readyState!==WebSocket.OPEN)return;
 if(snapshotInFlight){pendingReason=reason;return;}
 snapshotInFlight=true;
 const rev=++revision;
 try{
  const [tabs,targets,windows]=await Promise.all([
   chrome.tabs.query({}),
   chrome.debugger.getTargets(),
   chrome.windows.getAll()
  ]);
  const targetByTab=new Map(targets.filter(t=>t.tabId!==undefined).map(t=>[t.tabId,t.id]));
  const bounds=new Map(windows.map(w=>[w.id,{left:w.left,top:w.top,width:w.width,height:w.height,state:w.state}]));
  const rows=await Promise.all(tabs.filter(t=>t.id!==undefined&&/^(https?|file):/.test(t.url||'')).map(async t=>{
   const frames=await chrome.webNavigation.getAllFrames({tabId:t.id}).catch(()=>[]);
   return {tabId:t.id,windowId:t.windowId,targetId:targetByTab.get(t.id),audible:!!t.audible,active:!!t.active,bounds:bounds.get(t.windowId),frames:(frames||[]).filter(f=>f.documentLifecycle==='active'&&f.processId>=0).map(f=>({frameId:f.frameId,parentFrameId:f.parentFrameId,documentId:f.documentId,processId:f.processId,lifecycle:f.documentLifecycle}))};
  }));
  if(rev!==revision||socket?.readyState!==WebSocket.OPEN)return;
  socket.send(JSON.stringify({version:1,instance,seq:++seq,reason,blockedTabs:[...blocked],tabs:rows}));
 }catch(e){console.debug('Merula identity snapshot',String(e));}
 finally{
  snapshotInFlight=false;
  if(pendingReason!==null&&debounceTimer===null&&socket?.readyState===WebSocket.OPEN){
   const nextReason=pendingReason;
   pendingReason=null;
   snapshot(nextReason);
  }
 }
}
function scheduleSnapshot(reason){
 if(socket?.readyState!==WebSocket.OPEN)return;
 pendingReason=reason;
 if(debounceTimer!==null)clearTimeout(debounceTimer);
 debounceTimer=setTimeout(()=>{
  debounceTimer=null;
  if(snapshotInFlight||pendingReason===null)return;
  const nextReason=pendingReason;
  pendingReason=null;
  snapshot(nextReason);
 },SNAPSHOT_DEBOUNCE_MS);
}
function clearScheduledSnapshot(){
 if(debounceTimer!==null){clearTimeout(debounceTimer);debounceTimer=null;}
 pendingReason=null;
}
function invalidate(details){if(details.frameId===0){blocked.add(details.tabId);socket?.readyState===WebSocket.OPEN&&socket.send(JSON.stringify({version:1,instance,seq:++seq,invalidateTab:details.tabId}));}scheduleSnapshot('navigation-start');}
function committed(details){if(details.frameId===0)blocked.delete(details.tabId);scheduleSnapshot('committed');}
async function connect(){
 const stored=await chrome.storage.session.get('instance');instance=stored.instance||crypto.randomUUID();if(!stored.instance)await chrome.storage.session.set({instance});
 const settings=await chrome.storage.local.get('port');const port=Number(settings.port)||8884;
 socket=new WebSocket('ws://127.0.0.1:'+port+'/identity');socket.onopen=()=>{clearScheduledSnapshot();snapshot('connected');};socket.onclose=()=>{clearScheduledSnapshot();socket=null;setTimeout(connect,1000);};socket.onerror=()=>socket?.close();
}
chrome.webNavigation.onBeforeNavigate.addListener(invalidate);
chrome.webNavigation.onCommitted.addListener(committed);
chrome.webNavigation.onErrorOccurred.addListener(d=>{if(d.frameId===0)blocked.delete(d.tabId);scheduleSnapshot('navigation-error');});
chrome.webNavigation.onCompleted.addListener(()=>scheduleSnapshot('completed'));
chrome.webNavigation.onTabReplaced.addListener(()=>scheduleSnapshot('replaced'));
chrome.tabs.onRemoved.addListener(id=>{blocked.delete(id);socket?.readyState===WebSocket.OPEN&&socket.send(JSON.stringify({version:1,instance,seq:++seq,invalidateTab:id}));scheduleSnapshot('removed');});
chrome.tabs.onUpdated.addListener(()=>scheduleSnapshot('updated'));
chrome.tabs.onAttached.addListener(()=>scheduleSnapshot('attached'));chrome.tabs.onDetached.addListener(()=>scheduleSnapshot('detached'));
chrome.windows.onBoundsChanged.addListener(()=>scheduleSnapshot('bounds'));
timer=setInterval(()=>{if(socket?.readyState===WebSocket.OPEN&&!snapshotInFlight&&debounceTimer===null)snapshot('heartbeat');},1000);connect();
