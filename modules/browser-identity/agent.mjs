// Modified by the Merula project, 2026-12-28. See MODIFICATIONS.md.
// Local metadata bridge. Does not capture, buffer, route, or submit audio.
import fs from 'node:fs';
import path from 'node:path';
import http from 'node:http';
import net from 'node:net';
import crypto from 'node:crypto';
import {spawn,execFile} from 'node:child_process';
import {fileURLToPath} from 'node:url';
import {atomicAsync,flushAtomicWrites} from './atomic-file.mjs';
import {buildDiagnosticHookScript,buildDiagnosticPollScript,selectAudioRenderers,selectLogicalOwners,selectPhysicalStreams} from './media-internals-cache.mjs';
const here=path.dirname(fileURLToPath(import.meta.url));

export const PEER_TTL_MS=3000;
export const MAX_SNAPSHOT_TABS=512;
export const NATIVE_LEASE_MS=500;

export function frame(socket,opcode,payload=Buffer.alloc(0)){const h=payload.length<126?Buffer.from([0x80|opcode,payload.length]):Buffer.from([0x80|opcode,126,payload.length>>8,payload.length&255]);socket.write(Buffer.concat([h,payload]));}

function hasValidActiveTopFrame(frames){
 if(!Array.isArray(frames)||frames.length===0)return false;
 let hasActiveTop=false;
 for(let i=0;i<frames.length;i++){
  const f=frames[i];
  if(!f||typeof f!=='object'||Array.isArray(f))return false;
  if(!hasActiveTop&&f.frameId===0&&f.lifecycle==='active'&&f.processId>=0&&Boolean(f.documentId))hasActiveTop=true;
 }
 return hasActiveTop;
}

export function collectOwners(peers,targetIds,now=Date.now()){
 const map=new Map();
 if(!targetIds)return map;
 for(const peer of peers){
  if(!peer.latest||!peer.snapshotValid||peer.latest.instance!==peer.instance||now-peer.seen>PEER_TTL_MS)continue;
  const blocked=new Set(peer.latest.blockedTabs||[]);
  const tabs=peer.latest.tabs||[];
  let peerComplete=true;
  for(const t of tabs){
   if(blocked.has(t.tabId))continue;
   if(typeof t.targetId!=='string'||!t.targetId||!targetIds.has(t.targetId)||!hasValidActiveTopFrame(t.frames)){
    peerComplete=false;
    break;
   }
  }
  if(!peerComplete)continue;
  for(const t of tabs){
   if(blocked.has(t.tabId))continue;
   const top=t.frames.find(f=>f.frameId===0&&f.lifecycle==='active'&&f.processId>=0&&Boolean(f.documentId));
   if(!top)continue;
   for(const f of t.frames){
    if(f.processId<0||f.lifecycle!=='active')continue;
    const owner={instance:peer.instance,tabId:t.tabId,windowId:t.windowId,documentId:top.documentId,bounds:t.bounds};
    const key=peer.instance+':'+t.tabId;
    const entries=map.get(f.processId)||new Map();
    entries.set(key,owner);
    map.set(f.processId,entries);
   }
  }
 }
 return map;
}

export function hasSameRouteState(prev,next){
 if(!prev||!next)return false;
 const pb=prev.blockedTabs,nb=next.blockedTabs;
 if(Array.isArray(pb)!==Array.isArray(nb))return false;
 if(Array.isArray(pb)){
  if(pb.length!==nb.length)return false;
  for(let i=0;i<pb.length;i++)if(pb[i]!==nb[i])return false;
 }else if(pb!==nb){
  return false;
 }
 const pt=prev.tabs,nt=next.tabs;
 if(!Array.isArray(pt)||!Array.isArray(nt)||pt.length!==nt.length)return false;
 for(let i=0;i<pt.length;i++){
  const a=pt[i],b=nt[i];
  if(!a||!b||typeof a!=='object'||typeof b!=='object'||Array.isArray(a)||Array.isArray(b))return false;
  if(a.tabId!==b.tabId||a.targetId!==b.targetId)return false;
  const af=a.frames,bf=b.frames;
  if(!Array.isArray(af)||!Array.isArray(bf)||af.length!==bf.length)return false;
  for(let j=0;j<af.length;j++){
   const fa=af[j],fb=bf[j];
   if(fa===fb)continue;
   if(!fa||!fb||typeof fa!=='object'||typeof fb!=='object'||Array.isArray(fa)||Array.isArray(fb))return false;
   if(
    fa.frameId!==fb.frameId||
    fa.parentFrameId!==fb.parentFrameId||
    fa.processId!==fb.processId||
    fa.documentId!==fb.documentId||
    fa.lifecycle!==fb.lifecycle
   )return false;
  }
 }
 return true;
}

function isValidSnapshotMessage(m){
 if(m.snapshotValid===false||m.complete===false||m.partial===true)return false;
 if(!Array.isArray(m.tabs)||m.tabs.length>MAX_SNAPSHOT_TABS)return false;
 for(const t of m.tabs){
  if(!t||typeof t!=='object'||!Number.isSafeInteger(t.tabId))return false;
  if(typeof t.targetId!=='string'||t.targetId.length===0)return false;
  if(!hasValidActiveTopFrame(t.frames))return false;
 }
 return true;
}

export function createPeerConsumer({peer,socket,onInvalidateTab,onInvalidateAll,onRouteChange,onPublish,now=()=>Date.now()}){
 let wire=Buffer.alloc(0),fragments=[];
 function requestResync(reason){
  if(typeof socket?.write==='function'){
   frame(socket,1,Buffer.from(JSON.stringify({version:1,resync:true,reason})));
  }
 }
 function invalidatePeer(){
  peer.latest=null;
  peer.snapshotValid=false;
  peer.snapshotSeq=0;
  peer.routeKey=undefined;
  if(onInvalidateAll){
   onInvalidateAll();
  }else{
   onRouteChange();
   onPublish();
  }
 }
 function consume(chunk){
  if(chunk&&chunk.length)wire=wire.length?Buffer.concat([wire,chunk]):chunk;
  try{
   while(wire.length>=2){
    const op=wire[0]&15,fin=!!(wire[0]&128),masked=!!(wire[1]&128);
    let length=wire[1]&127,at=2;
    if(!masked)throw Error('unmasked');
    if(length===126){if(wire.length<4)return;length=wire.readUInt16BE(2);at=4;}
    else if(length===127){if(wire.length<10)return;length=Number(wire.readBigUInt64BE(2));at=10;}
    if(length>1048576)throw Error('oversized');
    if(wire.length<at+4+length)return;
    const mask=wire.subarray(at,at+4);at+=4;
    const data=Buffer.from(wire.subarray(at,at+length));
    wire=wire.subarray(at+length);
    for(let i=0;i<data.length;i++)data[i]^=mask[i%4];
    if(op===8){socket.end();return;}
    if(op===9){frame(socket,10,data);continue;}
    if(op!==0&&op!==1)continue;
    fragments.push(data);
    if(fragments.reduce((n,x)=>n+x.length,0)>1048576)throw Error('oversized message');
    if(!fin)continue;
    const rawBuf=fragments.length===1?fragments[0]:Buffer.concat(fragments);
    const m=JSON.parse(rawBuf.toString());
    fragments=[];
    if(m.version!==1||typeof m.instance!=='string'||!Number.isSafeInteger(m.seq))continue;
    const currentNow=now();
    const hadPreviousValid=Boolean(peer.snapshotValid||peer.latest);
    const expired=peer.seen>0&&currentNow-peer.seen>PEER_TTL_MS;
    const instanceChanged=peer.instance!==m.instance;
    if(instanceChanged||expired){
     if(instanceChanged){
      peer.instance=m.instance;
      peer.seq=0;
      peer.overCap=false;
      peer.overCapSeq=0;
     }
     peer.latest=null;
     peer.snapshotValid=false;
     peer.snapshotSeq=0;
     peer.routeKey=undefined;
    }
    if(m.seq<=peer.seq){
     if(expired){
      if(hadPreviousValid)invalidatePeer();
      if(!peer.overCap)requestResync('expired');
     }
     continue;
    }
    peer.seq=m.seq;peer.seen=currentNow;
    if(m.heartbeat===true){
     if(m.overCap===true){
      peer.overCap=true;
      if(peer.snapshotValid||peer.latest||hadPreviousValid)invalidatePeer();
      continue;
     }
     const seqMismatch=peer.snapshotValid&&m.snapshotSeq!==undefined&&m.snapshotSeq!==peer.snapshotSeq;
     const invalidHeartbeat=m.snapshotValid===false||seqMismatch;
     if(invalidHeartbeat&&(peer.snapshotValid||peer.latest||hadPreviousValid)){
      invalidatePeer();
     }else if((instanceChanged||expired)&&hadPreviousValid){
      invalidatePeer();
     }
     const suppressOverCapResync=Boolean(peer.overCap&&(m.snapshotSeq===undefined||m.snapshotSeq===peer.overCapSeq));
     if(!suppressOverCapResync&&m.snapshotValid!==false&&(!peer.snapshotValid||expired||seqMismatch)){
      requestResync(expired?'expired':seqMismatch?'seq-mismatch':'desync');
     }
     continue;
    }
    if(m.invalidateAll===true){
     peer.overCap=false;
     peer.overCapSeq=0;
     invalidatePeer();
     continue;
    }
    if(m.invalidateTab!==undefined){
     peer.routeKey=undefined;
     onInvalidateTab(m.invalidateTab);
     if(expired&&!peer.overCap)requestResync('expired');
     continue;
    }
    if(Array.isArray(m.tabs)){
     if(m.tabs.length>MAX_SNAPSHOT_TABS){
      peer.overCap=true;
      peer.overCapSeq=m.seq;
      invalidatePeer();
      continue;
     }
     peer.overCap=false;
     peer.overCapSeq=0;
     if(!isValidSnapshotMessage(m)){
      invalidatePeer();
      continue;
     }
     const changed=!peer.snapshotValid||peer.routeKey===undefined||!hasSameRouteState(peer.latest,m);
     if(changed)onRouteChange();
     peer.routeKey=m.seq;
     peer.latest=m;
     peer.snapshotValid=true;
     peer.snapshotSeq=m.seq;
     if(changed)onPublish();
    }else if((instanceChanged||expired)&&hadPreviousValid){
     invalidatePeer();
     if(expired&&!peer.overCap)requestResync('expired');
    }
   }
  }catch{socket.destroy();}
 }
 return consume;
}

export function buildBindingKey(records){
 const list=Array.isArray(records)?records:[];
 const b=Buffer.alloc(4+88*list.length);
 b.writeUInt32LE(list.length>>>0,0);
 list.forEach((r,i)=>{
  const o=4+i*88;
  b.writeUInt32LE(r.hostPid>>>0,o);
  b.writeUInt32LE(r.sourcePid>>>0,o+4);
  for(const [off,v] of [[8,r.sourceStarted],[16,r.queue],[24,r.mapping],[32,r.control],[40,r.keyHi],[48,r.keyLo],[72,r.browserStarted]]){
   b.writeBigUInt64LE(BigInt(v),o+off);
  }
  for(const [off,v] of [[56,r.browserPid],[60,r.tabId],[64,r.windowId],[68,r.generation]]){
   b.writeUInt32LE(v>>>0,o+off);
  }
 });
 return b;
}

export function formatBackendPublishCommand(records){
 const list=Array.isArray(records)?records:[];
 const parts=['publish','$SEQ',String(list.length)];
 for(const r of list){
  parts.push(
   String(r.hostPid>>>0),
   String(r.sourcePid>>>0),
   BigInt(r.sourceStarted).toString(),
   BigInt(r.queue).toString(),
   BigInt(r.mapping).toString(),
   BigInt(r.control).toString(),
   BigInt(r.keyHi).toString(),
   BigInt(r.keyLo).toString(),
   String(r.browserPid>>>0),
   String(r.tabId>>>0),
   String(r.windowId>>>0),
   String(r.generation>>>0),
   BigInt(r.browserStarted).toString(),
  );
 }
 return parts.join(' ');
}

export function createBindingPublisher({isBackendReady,sendCommand,onError=e=>console.error('Merula identity publish error',String(e))}){
 let lastPublishedKey=null;
 function reset(){lastPublishedKey=null;}
 function publish(records){
  const list=Array.isArray(records)?records:[];
  const key=buildBindingKey(list);
  if(lastPublishedKey&&key.equals(lastPublishedKey))return false;
  if(!isBackendReady()){
   if(list.length===0)lastPublishedKey=key;
   return false;
  }
  lastPublishedKey=key;
  const command=formatBackendPublishCommand(list);
  Promise.resolve(sendCommand(command)).then(r=>{
   if(!r?.ok&&lastPublishedKey===key)lastPublishedKey=null;
  }).catch(e=>{
   if(lastPublishedKey===key)lastPublishedKey=null;
   onError(e);
  });
  return true;
 }
 function clear({fromBackend=false}={}){
  const emptyKey=buildBindingKey([]);
  const hadBindings=Boolean(lastPublishedKey&&!emptyKey.equals(lastPublishedKey));
  lastPublishedKey=emptyKey;
  if(fromBackend||!isBackendReady())return false;
  if(!hadBindings)return false;
  Promise.resolve(sendCommand('clear $SEQ')).catch(e=>{
   lastPublishedKey=null;
   onError(e);
  });
  return true;
 }
 return {publish,clear,reset};
}

export function createBackendConsumer({onPublish,onInvalidate,onInvalidatedEvent,onResponse,now=()=>Date.now(),leaseMs=NATIVE_LEASE_MS}){
 let wire='';
 let lastNative=null;
 let lastNativeAt=0;
 function getNative(){return lastNative;}
 function getLastNativeAt(){return lastNativeAt;}
 function isLeaseFresh(currentNow=now()){return Boolean(lastNative&&currentNow-lastNativeAt<=leaseMs);}
 function setBound(r,currentNow=now()){lastNative=r;lastNativeAt=currentNow;}
 function clearNative(){lastNative=null;lastNativeAt=0;}
 function checkLease(currentNow=now()){
  if(lastNative&&currentNow-lastNativeAt>leaseMs){
   clearNative();
   onInvalidate({fromBackend:false});
   return false;
  }
  return Boolean(lastNative);
 }
 function resetWire(){wire='';}
 function consume(data){
  wire+=typeof data==='string'?data:data.toString();
  let at;
  while((at=wire.indexOf('\n'))>=0){
   const r=JSON.parse(wire.slice(0,at));
   wire=wire.slice(at+1);
   if(r.event){
    if(r.event==='invalidated'){
     if(onInvalidatedEvent)onInvalidatedEvent(r);
     clearNative();
     onInvalidate({fromBackend:true});
    }else if(r.event==='heartbeat'){
     if(lastNative&&(typeof r.validatedQpcNs==='string'||typeof r.validatedQpcNs==='number')&&String(r.validatedQpcNs).length>0){
      lastNative.validatedQpcNs=r.validatedQpcNs;
      lastNativeAt=now();
     }
    }else{
     lastNative=r;
     lastNativeAt=now();
     onPublish();
    }
   }else if(onResponse){
    onResponse(r);
   }
  }
 }
 return {consume,resetWire,getNative,getLastNativeAt,isLeaseFresh,setBound,clearNative,checkLease};
}

async function runAgent(){
const args=process.argv.slice(2),arg=n=>args[args.indexOf(n)+1];
const config=JSON.parse(fs.readFileSync(arg('--config'),'utf8').replace(/^\uFEFF/,''));
const hostPid=Number(arg('--host-pid')),ownerPid=Number(arg('--owner-pid')),out=arg('--output');
const cfg=config.browserIdentity??config.pcmCapture?.browserIdentity;if(!cfg?.enabled||!hostPid||!ownerPid||!out)throw Error('Missing identity settings');
const endpoint=config.inputEndpointId??config.pcmCapture.inputEndpointId;let base=cfg.devtoolsUrl||'http://127.0.0.1:9229';
const endpointUrl=new URL(base);if(endpointUrl.protocol!=='http:'||!['127.0.0.1','localhost'].includes(endpointUrl.hostname))throw Error('DevTools must be local');
fs.mkdirSync(out,{recursive:true});fs.mkdirSync(path.dirname(cfg.identityFile),{recursive:true});
const statusFile=path.join(out,'browser-identity.json'),targetFile=cfg.identityFile+'.target.json';
let running=true,browser=null,diag=null,diagId=null,lastCacheVersion=-1,sourceInfo=null,backend=null,backendPeer=null,backendReady=false,lastSignature='',dirty=true,nextBackendTry=0,nextBindTry=0,inFlight=false,sequence=0,generation=0;
const peers=new Set(),pending=new Map(),identities=new Map(),retiredControllers=new Map();let lastStatus='starting',lastError=null,bindCount=0,invalidations=0;const sleep=ms=>new Promise(r=>setTimeout(r,ms));
const bindingPublisher=createBindingPublisher({isBackendReady:()=>Boolean(backendReady&&backendPeer),sendCommand:cmd=>request(cmd)});
const nativeState=createBackendConsumer({
 onPublish:()=>publish(),
 onInvalidate:opts=>invalidate(opts),
 onInvalidatedEvent:()=>{invalidations++;},
 onResponse:r=>{if(pending.has(r.seq)){const p=pending.get(r.seq);pending.delete(r.seq);p.resolve(r);}},
});
function status(state,error=null,extra={diagnostics:diagnosticSummary()}){lastStatus=state;lastError=error;return atomicAsync(statusFile,JSON.stringify({version:1,state,error,at:new Date().toISOString(),hostPid,ownerPid,browserPid:sourceInfo?.browserPid,sourcePid:sourceInfo?.clientPid,bindings:currentRecords().map(r=>({...r,sourceStarted:r.sourceStarted.toString(),browserStarted:r.browserStarted.toString(),validatedQpcNs:r.validatedQpcNs.toString(),queue:r.queue.toString(),mapping:r.mapping.toString(),control:r.control.toString(),keyHi:r.keyHi.toString(),keyLo:r.keyLo.toString()})),bindCount,invalidations,devtoolsUrl:base,metadataPort:cfg.metadataPort||8884,...extra},null,2)).catch(e=>{console.error('Merula identity status error',String(e));return false;});}
function diagnosticSummary(){return {extensionPeers:peers.size,reportedTabs:[...peers].reduce((n,p)=>n+(p.latest?.tabs?.length||0),0),targets:browser?.targetIds?.size||0,components:browser?.components?.length||0,ownerRenderers:[...owners().keys()],audioRenderers:selectAudioRenderers(browser?.components)};}
function owners(){return collectOwners(peers,browser?.targetIds);}
function logicalOwners(){return selectLogicalOwners(browser?.components,owners(),retiredControllers);}
function currentRecords(){const lastNative=nativeState.getNative();if(!lastNative||!sourceInfo||!nativeState.isLeaseFresh())return [];const owned=logicalOwners(),records=[];for(const link of lastNative.links||[]){const owner=owned.get(link.controller);if(!owner)continue;const key=[owner.instance,sourceInfo.browserPid,sourceInfo.browserStarted,owner.tabId,owner.documentId,link.controller,link.queue,link.mapping,link.control].join(':');let identity=identities.get(key);if(!identity){const h=crypto.createHash('sha256').update([owner.instance,sourceInfo.browserPid,sourceInfo.browserStarted,owner.tabId,owner.documentId].join(':')).digest();identity={keyHi:h.readBigUInt64LE(0),keyLo:h.readBigUInt64LE(8),generation:++generation};identities.set(key,identity);if(identities.size>4096)identities.delete(identities.keys().next().value);}
 records.push({...identity,hostPid:link.hostPid,sourcePid:link.sourcePid,sourceStarted:BigInt(link.sourceStarted),queue:BigInt(link.queue),mapping:BigInt(link.mapping),control:BigInt(link.control),validatedQpcNs:BigInt(lastNative.validatedQpcNs),browserPid:sourceInfo.browserPid,browserStarted:BigInt(sourceInfo.browserStarted),tabId:owner.tabId,windowId:owner.windowId,documentId:owner.documentId,controller:link.controller,bounds:owner.bounds});}return records.slice(0,128);}
function publish(){bindingPublisher.publish(currentRecords());}
function invalidate({fromBackend=false}={}){nativeState.clearNative();dirty=true;lastSignature='';bindingPublisher.clear({fromBackend});}
const server=http.createServer((req,res)=>{res.writeHead(404);res.end();});
server.on('upgrade',(req,socket,head)=>{if(req.url!=='/identity'||req.headers.origin!=='chrome-extension://'+cfg.extensionId||!req.headers['sec-websocket-key']){socket.destroy();return;}const accept=crypto.createHash('sha1').update(req.headers['sec-websocket-key']+'258EAFA5-E914-47DA-95CA-C5AB0DC85B11').digest('base64');socket.write('HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: '+accept+'\r\n\r\n');const peer={socket,latest:null,seen:0,seq:0,instance:null,routeKey:undefined,snapshotValid:false,snapshotSeq:0,overCap:false,overCapSeq:0};peers.add(peer);
 const consume=createPeerConsumer({
  peer,
  socket,
  onInvalidateTab(tabId){for(const [token,owner]of logicalOwners())if(owner.instance===peer.instance&&owner.tabId===tabId)retiredControllers.set(token,owner.documentId);if(peer.latest){peer.latest.blockedTabs=[...new Set([...(peer.latest.blockedTabs||[]),tabId])];}invalidate();},
  onInvalidateAll(){invalidate();},
  onRouteChange(){dirty=true;},
  onPublish(){publish();}
 });
 socket.on('data',data=>consume(data));socket.on('close',()=>{peers.delete(peer);invalidate();});socket.on('error',()=>socket.destroy());consume(head);});
async function cdp(url){const ws=new WebSocket(url);await new Promise((ok,no)=>{const timer=setTimeout(()=>{ws.close();no(Error('Browser connection approval timeout'));},90000);ws.onopen=()=>{clearTimeout(timer);ok();};ws.onerror=e=>{clearTimeout(timer);no(e);};});let id=0;const requests=new Map();ws.onmessage=e=>{const m=JSON.parse(e.data);if(m.id&&requests.has(m.id)){const p=requests.get(m.id);requests.delete(m.id);m.error?p.reject(Error(JSON.stringify(m.error))):p.resolve(m.result);}};return {ws,call(method,params={},sessionId,timeoutMs=5000){return new Promise((resolve,reject)=>{const i=++id;requests.set(i,{resolve,reject});ws.send(JSON.stringify({id:i,method,params,...(sessionId?{sessionId}:{})}));setTimeout(()=>{if(requests.delete(i))reject(Error('DevTools timeout '+method));},timeoutMs).unref();});}};}
async function evaluate(client,expression){const r=await client.call('Runtime.evaluate',{expression,returnByValue:true});if(r.exceptionDetails)throw Error(r.exceptionDetails.text);return r.result.value;}
async function connectBrowser(){let socketUrl;if(cfg.devtoolsActivePortFile){const lines=fs.readFileSync(cfg.devtoolsActivePortFile,'utf8').trim().split(/\r?\n/);const port=Number(lines[0]);if(!Number.isInteger(port)||port<1||port>65535||!/^\/devtools\/browser\/[a-f0-9-]+$/i.test(lines[1]||''))throw Error('Invalid Edge debugging port file');base='http://127.0.0.1:'+port;socketUrl='ws://127.0.0.1:'+port+lines[1];}else{const response=await fetch(base+'/json/version',{signal:AbortSignal.timeout(1500)});socketUrl=(await response.json()).webSocketDebuggerUrl;}status('awaiting-browser-connection');const c=await cdp(socketUrl);let info;try{info=await c.call('SystemInfo.getProcessInfo',{},undefined,60000);}catch(e){c.ws.close();throw e;}const roots=info.processInfo.filter(p=>p.type==='browser');if(roots.length!==1){c.ws.close();throw Error('Cannot identify browser root');}browser={client:c,pid:Number(roots[0].id),targetIds:new Set(),components:[]};
 await connectDiagnostic();
}
async function connectDiagnostic(){const c=browser.client;
 const all=(await c.call('Target.getTargets')).targetInfos;let saved;try{saved=JSON.parse(fs.readFileSync(targetFile,'utf8'));}catch{}const existing=all.find(t=>t.targetId===saved?.targetId&&t.url.startsWith('edge://media-internals'));
 diagId=existing?.targetId||(await c.call('Target.createTarget',{url:'edge://media-internals',background:true})).targetId;await atomicAsync(targetFile,JSON.stringify({targetId:diagId}));const attached=await c.call('Target.attachToTarget',{targetId:diagId,flatten:true});diag={ws:c.ws,call:(method,params={})=>c.call(method,params,attached.sessionId)};await diag.call('Runtime.enable');for(let i=0;i<40;i++){if(await evaluate(diag,'!!(window.media&&media.updateAudioComponent)'))break;await sleep(50);}
 await evaluate(diag,buildDiagnosticHookScript());lastCacheVersion=-1;dirty=true;
}
function exec(file,args){return new Promise((resolve,reject)=>execFile(file,args,{windowsHide:true,timeout:10000},(e,out)=>e?reject(e):resolve(out)));}
async function stopBackend(){if(backendPeer){try{backendPeer.end('quit 0\n');}catch{}backendPeer.destroy();backendPeer=null;}backendReady=false;lastSignature='';sourceInfo=null;bindingPublisher.reset();for(const p of pending.values())p.reject(Error('Backend stopped'));pending.clear();invalidate({fromBackend:true});}
async function ensureBackend(){if(backendReady)return true;if(Date.now()<nextBackendTry)return false;nextBackendTry=Date.now()+3000;
 const raw=await exec('powershell.exe',['-NoProfile','-ExecutionPolicy','Bypass','-File',path.join(here,'Inspect-Browser.ps1'),'-BrowserPid',String(browser.pid),'-HostPid',String(hostPid)]);sourceInfo=JSON.parse(raw.trim().replace(/^\uFEFF/,''));const readyFile=path.join(out,'backend-ready.json');try{fs.unlinkSync(readyFile);}catch{}
 const log=fs.openSync(path.join(out,'browser-backend.log'),'a');backend=spawn(cfg.backendExe,[String(hostPid),String(sourceInfo.clientPid),sourceInfo.edgeBase,readyFile,endpoint,String(process.pid),cfg.identityFile],{windowsHide:true,stdio:['ignore',log,log]});fs.closeSync(log);const ownedBackend=backend;backend.on('exit',code=>{if(backend===ownedBackend&&backendReady)stopBackend();status(code===6?'unsupported-browser':'backend-exited',String(code));});backend.on('error',e=>status('backend-error',String(e)));
 let ready;for(let i=0;i<60;i++){if(backend.exitCode!==null)throw Error('Backend exited '+backend.exitCode);if(fs.existsSync(readyFile)){ready=JSON.parse(fs.readFileSync(readyFile,'utf8'));break;}await sleep(50);}if(!ready)throw Error('Backend startup timeout');backendPeer=net.connect(ready.port,'127.0.0.1');await new Promise((ok,no)=>{backendPeer.once('connect',ok);backendPeer.once('error',no);});nativeState.resetWire();backendPeer.on('data',data=>nativeState.consume(data));backendPeer.on('error',()=>stopBackend());backendPeer.on('close',()=>{backendReady=false;bindingPublisher.reset();invalidate({fromBackend:true});});backendReady=true;bindingPublisher.reset();return true;
}
function request(command){return new Promise((resolve,reject)=>{const id=++sequence;pending.set(id,{resolve,reject});backendPeer.write(command.replace('$SEQ',id)+'\n');setTimeout(()=>{if(pending.delete(id))reject(Error('Native request timeout'));},5000).unref();});}
async function cycle(){if(inFlight||!running)return;inFlight=true;try{
 if(!browser||browser.client.ws.readyState!==WebSocket.OPEN){if(browser){browser.client.ws.close();await stopBackend();browser=null;diag=null;}await connectBrowser();}
 const targets=(await browser.client.call('Target.getTargets')).targetInfos;browser.targetIds=new Set(targets.map(t=>t.targetId));
 if(!diag||!targets.some(t=>t.targetId===diagId&&t.url.startsWith('edge://media-internals')))await connectDiagnostic();
 const snapshot=await evaluate(diag,buildDiagnosticPollScript(lastCacheVersion));
 if(snapshot===null){await connectDiagnostic();browser.components=[];invalidate();status('recovering-diagnostic-page');return;}
 if(!snapshot.unchanged){lastCacheVersion=snapshot.version;browser.components=snapshot.components;}
 const owned=logicalOwners();if(!owned.size){const hadSig=Boolean(lastSignature);if(hadSig&&backendReady)await request('clear $SEQ');invalidate({fromBackend:hadSig});status(peers.size?'awaiting-unambiguous-stream':'awaiting-extension');return;}
 const physical=selectPhysicalStreams(browser.components);const logical=[...owned.keys()].sort();if(!physical.length){status('awaiting-physical-stream');return;}
 if(!await ensureBackend())return;const signature=physical.join(',')+'|'+logical.join(',');if((signature!==lastSignature||dirty||!nativeState.getNative())&&Date.now()>=nextBindTry){nextBindTry=Date.now()+250;const r=await request('bind $SEQ '+physical.length+' '+logical.length+' '+[...physical,...logical].join(' '));bindCount++;dirty=false;if(r.ok){lastSignature=signature;nativeState.setBound(r);publish();status('bound',null,{lastBindMs:r.wallMs});}else{invalidate();status('unbound',r.reason);}}
 else {publish();if(lastStatus!=='bound'&&nativeState.getNative())status('bound');}
 }catch(e){invalidate();status(browser?'identity-error':'awaiting-devtools',String(e));if(browser?.client.ws.readyState!==WebSocket.OPEN){browser=null;diag=null;}else if(String(e).includes('Runtime.')||String(e).includes('Session'))diag=null;nextBindTry=Date.now()+1000;}finally{inFlight=false;}}
await new Promise((ok,no)=>{server.once('error',no);server.listen(cfg.metadataPort||8884,'127.0.0.1',ok);});publish();status('starting');
const interval=setInterval(cycle,150),lease=setInterval(()=>{nativeState.checkLease();},100);
// Refresh telemetry even when no binding generation changes. After a crash the
// previous file's timestamp makes it distinguishable from a live bound state.
const heartbeat=setInterval(()=>status(lastStatus,lastError,{diagnostics:diagnosticSummary()}),1000);
process.on('SIGTERM',()=>{running=false;});process.on('SIGINT',()=>{running=false;});
// Scheduler process ownership; a terminated parent cannot leave a resident bridge.
while(running){if(fs.existsSync(path.join(out,'browser-identity.stop'))){running=false;break;}try{process.kill(ownerPid,0);}catch{running=false;break;}await sleep(500);}
clearInterval(interval);clearInterval(lease);clearInterval(heartbeat);await stopBackend();for(const peer of peers)peer.socket.destroy();server.close();if(browser){try{await browser.client.call('Target.closeTarget',{targetId:diagId});}catch{}browser.client.ws.close();diag?.ws.close();}await flushAtomicWrites();await status('stopped');await flushAtomicWrites();
}

function isMainModule(){
 if(!process.argv[1])return false;
 const selfPath=fileURLToPath(import.meta.url);
 try{return fs.realpathSync(process.argv[1])===fs.realpathSync(selfPath);}
 catch{return path.resolve(process.argv[1])===selfPath;}
}

if(isMainModule()){
 await runAgent();
}
