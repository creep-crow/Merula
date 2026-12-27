import {hasStructuralChanges} from './configuration-model.js';
import {getLanguage,setLanguage} from './i18n.js';

let dialogAnswer=()=>true;
let focusedElement=null;

export function getDialogAnswer(){return dialogAnswer;}
export function setDialogAnswer(fn){dialogAnswer=typeof fn==='function'?fn:()=>true;}
export function getFocusedElement(){return focusedElement;}
export function setFocusedElement(el){focusedElement=el??null;}

export class Element {
 constructor(tag='div'){
  this.tag=tag;
  this.tagName=tag.toUpperCase();
  this.children=[];
  this.dataset={};
  this.listeners={};
  this.value='';
  this.checked=false;
  this.hidden=false;
  this.open=false;
  this.attrs={};
  this.focused=false;
 }
 set value(value){this._value=String(value);}
 get value(){return this._value;}
 append(...children){for(const child of children){child.parentElement=this;this.children.push(child);}}
 replaceChildren(...children){this.children=[];this.append(...children);}
 setAttribute(key,value){this.attrs[key]=value;}
 removeAttribute(key){delete this.attrs[key];}
 focus(){this.focused=true;focusedElement=this;}
 showModal(){
  this.open=true;
  this.returnValue=dialogAnswer(globalThis.document.getElementById('confirmText').textContent)?'accept':'cancel';
  this.open=false;
  this.onclose();
 }
 scrollIntoView(){}
 remove(){if(this.parentElement)this.parentElement.children=this.parentElement.children.filter(c=>c!==this);}
 addEventListener(key,fn){
  (this._listenerLists??={})[key]??=[];
  this._listenerLists[key].push(fn);
  this.listeners[key]=(...args)=>{let out;for(const handler of [...this._listenerLists[key]])out=handler(...args);return out;};
 }
 removeEventListener(key,fn){
  const list=this._listenerLists?.[key];
  if(!list)return;
  this._listenerLists[key]=list.filter(h=>h!==fn);
  if(this._listenerLists[key].length===0)delete this.listeners[key];
 }
 querySelectorAll(selector){
  const result=[];
  const attrMatches=selector.startsWith('[')?[...selector.matchAll(/\[([^=\]]+)(?:="([^"]*)")?\]/g)]:null;
  for(const child of this.children){
   const match=selector==='[data-path]'?Boolean(child.dataset.path):attrMatches?.length?attrMatches.every(([,attr,expected])=>{
    const actual=attr.startsWith('data-')?(child.dataset[attr.slice(5).replace(/-([a-z])/g,(_,c)=>c.toUpperCase())]??child.attrs[attr]):child.attrs[attr];
    return expected===undefined?actual!==undefined:String(actual)===expected;
   }):selector.startsWith('.')?String(child.className||child.attrs.class||'').split(/\s+/).includes(selector.slice(1)):child.tag===selector;
   if(match)result.push(child);
   result.push(...child.querySelectorAll(selector));
  }
  return result;
 }
 querySelector(selector){return this.querySelectorAll(selector)[0]??null;}
}

export function createElementMap(){
 const elements=new Map();
 const element=id=>{
  if(!elements.has(id))elements.set(id,new Element());
  return elements.get(id);
 };
 return {elements,element};
}

export const JSON_HEADERS={
 get:name=>name.toLowerCase()==='content-type'?'application/json; charset=utf-8':null,
};

export function jsonResponse(body,status=200){
 return {
  ok:status>=200&&status<300,
  status,
  headers:JSON_HEADERS,
  json:async()=>body,
 };
}

export const DEFAULT_FORM_DEFAULTS={
 pcmCapture:{
  captureDll:'D:/capture.dll',
  ingressDll:'D:/ingress.dll',
  inputEndpointId:'{0.0.0.00000000}.{aae198db-ab16-4130-aa7d-095c64105833}',
 },
 wasapiUpmix:{
  dllPath:'D:/joint.dll',
  modelPath:'D:/vocals.onnx',
  freeSurroundDll:'D:/fs.dll',
  cpuFallbackDll:'D:/cpu.dll',
 },
};

export const DEFAULT_MOCK_ENDPOINTS=[
 {id:'{0.0.0.00000000}.{77b2c5f3-cf42-4d93-8770-8528e102135e}',name:'Speakers (Realtek High Definition Audio)',isDefault:true},
 {id:'{0.0.0.00000000}.{aae198db-ab16-4130-aa7d-095c64105833}',name:'VB-Audio Virtual Cable',isDefault:false},
 {id:'{0.0.0.00000000}.{33333333-4444-5555-6666-777777777777}',name:'Headphones (USB DAC)',isDefault:false},
];

export function createAsio714Playback(overrides={}){
 const {
  outputProcessing:opOverride,
  mediaFoundation:mfOverride,
  positionMapping:pmOverride,
  recording:recOverride,
  routing:routingOverride,
  trim,
  delayFrames,
  mute,
  invert,
  eq,
  ...rest
 }=overrides;

 const baseOutputProcessing={
  bypass:false,
  trim:Array(12).fill(1),
  delayFrames:Array(12).fill(0),
  limiter:{enabled:true,ceiling:0.99,releaseMs:50,lookaheadFrames:48},
 };
 const outputProcessing={
  ...baseOutputProcessing,
  ...(opOverride??{}),
  ...(opOverride?.limiter?{limiter:{...baseOutputProcessing.limiter,...opOverride.limiter}}:{}),
 };
 if(trim!==undefined)outputProcessing.trim=structuredClone(trim);
 if(delayFrames!==undefined)outputProcessing.delayFrames=structuredClone(delayFrames);
 if(mute!==undefined)outputProcessing.mute=structuredClone(mute);
 if(invert!==undefined)outputProcessing.invert=structuredClone(invert);
 if(eq!==undefined)outputProcessing.eq=structuredClone(eq);

 return {
  renderer:'roar',
  mode:'olr',
  outputBackend:'asio',
  outputLayout:'7.1.4',
  sourcePolicy:'fixed',
  sourceStream:0,
  bridgeDll:'D:/bridge.dll',
  asioDll:'D:/asio.dll',
  rendererDll:'D:/lira.dll',
  driver:'asio:{fixture}',
  channelOrder:'olr',
  sampleRate:48000,
  master:1,
  bufferFrames:128,
  clockSync:true,
  prebufferFrames:384,
  drainTimeoutMs:200,
  mediaFoundation:{enabled:false,...(mfOverride??{})},
  positionMapping:{mode:'scaled',reference:1,...(pmOverride??{})},
  recording:{rawStreamStats:false,pcm:false,telemetrySnapshots:false,...(recOverride??{})},
  outputProcessing,
  routing:{physicalChannels:Array.from({length:12},(_,i)=>i),...(routingOverride??{})},
  ...rest,
 };
}

export function createMockConfigApi(options={}){
 const {
  beforeRequest=null,
  routes={},
  state:externalState=null,
  enforceToken=false,
  checkRevision=true,
  updateRevisionOnPut=false,
  revisionPrefix='fixture-revision',
  ...initialState
 }=options;

 const defaultState={
  token:'fixture',
  bootstrapExtra:{},
  bootstrapCalls:0,
  writeCalls:0,
  statusCalls:0,
  endpointsFetchCount:0,
  saves:0,
  backendSaves:0,
  liveApplies:0,
  presetActivations:0,
  drivers:[{name:'Fixture driver',driver:'asio:{fixture}'}],
  endpoints:structuredClone(DEFAULT_MOCK_ENDPOINTS),
  formDefaults:structuredClone(DEFAULT_FORM_DEFAULTS),
  playback:createAsio714Playback(),
  backendConfig:{version:1,spatialFormat:'WindowsSonic',fullTiming:false},
  backendRevision:'fixture-revision',
  sessionState:null,
  statusEndpoint:'fixture',
  statusFsa:{known:true,stale:false,message:'fixture',endpoint:'fixture'},
  statusExtra:{},
  currentRevision:revisionPrefix,
  activeConfigurationRevision:null,
  pendingConfigurationRevision:null,
  dspReloadError:null,
  liveApplyMode:'applied',
  presetActivateMode:'applied',
  nextPlaybackExists:true,
  nextPutError:null,
  nextGetValidationDetail:null,
  holdNextActivation:null,
  holdNextLiveApply:null,
  presetStore:new Map(),
  presetSeq:0,
  rejectAllWrites:false,
  testSignal:{active:false,running:false,stopPending:false,waveform:'pink',channel:0,levelDb:-20,frequencyHz:1000,remainingSec:0},
  ...initialState,
 };

 const state=externalState??defaultState;
 if(externalState){
  for(const [key,value] of Object.entries(defaultState)){
   if(!(key in externalState))externalState[key]=value;
  }
 }

 const matchRoute=(method,url)=>{
  for(const [pattern,handler] of Object.entries(routes)){
   if(typeof handler!=='function')continue;
   const spaceIdx=pattern.indexOf(' ');
   if(spaceIdx>0){
    const routeMethod=pattern.slice(0,spaceIdx).toUpperCase();
    const routePath=pattern.slice(spaceIdx+1);
    if(method===routeMethod&&(url===routePath||url.endsWith(routePath)))return handler;
   }else if(url===pattern||url.endsWith(pattern)){
    return handler;
   }
  }
  return null;
 };

 const checkWriteToken=(optionsObj)=>{
  state.writeCalls++;
  if(!enforceToken)return null;
  const reqToken=optionsObj.headers?.['X-NSP-Token']??'';
  if(state.rejectAllWrites||reqToken!==state.token){
   return jsonResponse({error:'WriteAuthorizationRequired'},403);
  }
  return null;
 };

 const fetch=async(input,optionsObj={})=>{
  const url=String(input);
  const method=(optionsObj.method||'GET').toUpperCase();
  const ctx={url,method,options:optionsObj,state,jsonResponse};

  if(beforeRequest){
   let early=beforeRequest(url,optionsObj,ctx);
   if(early&&typeof early.then==='function')early=await early;
   if(early!==undefined)return early;
  }

  const customHandler=matchRoute(method,url);
  if(customHandler){
   let customResult=customHandler(ctx);
   if(customResult&&typeof customResult.then==='function')customResult=await customResult;
   if(customResult!==undefined)return customResult;
  }

  if(url.endsWith('/bootstrap')){
   state.bootstrapCalls++;
   return jsonResponse({token:state.token,...state.bootstrapExtra});
  }
  if(url.endsWith('/drivers')){
   return jsonResponse({drivers:structuredClone(state.drivers)});
  }
  if(url.endsWith('/endpoints')){
   state.endpointsFetchCount++;
   return jsonResponse({endpoints:structuredClone(state.endpoints)});
  }
  if(url.endsWith('/test-signal/status')&&method==='GET'){
   if(enforceToken){
    const reqToken=optionsObj.headers?.['X-NSP-Token']??'';
    if(reqToken!==state.token)return jsonResponse({error:'WriteAuthorizationRequired'},403);
   }
   return jsonResponse({...state.testSignal});
  }
  if(url.endsWith('/test-signal/start')&&method==='POST'){
   const denied=checkWriteToken(optionsObj);
   if(denied)return denied;
   const body=JSON.parse(optionsObj.body||'{}');
   state.testSignal={
    running:true,
    active:true,
    waveform:body.waveform,
    channel:body.channel,
    levelDbfs:body.levelDbfs,
    frequencyHz:body.frequencyHz??1000,
    remainingSeconds:60,
   };
   return jsonResponse({...state.testSignal});
  }
  if(url.endsWith('/test-signal/stop')&&method==='POST'){
   const denied=checkWriteToken(optionsObj);
   if(denied)return denied;
   state.testSignal={...state.testSignal,active:false,stopPending:false,remainingSeconds:0,error:null};
   return jsonResponse({...state.testSignal});
  }
  if(url.endsWith('/status')){
   state.statusCalls++;
   const backend=state.sessionState?{
    sessionState:state.sessionState,
    config:structuredClone(state.backendConfig),
    session:state.sessionState==='idle'?null:{endpoint:state.statusEndpoint,playback:structuredClone(state.playback)},
   }:null;
   return jsonResponse({
    fsa:structuredClone(state.statusFsa),
    backend,
    activeConfigurationRevision:state.activeConfigurationRevision,
    pendingConfigurationRevision:state.pendingConfigurationRevision,
    dspReloadError:state.dspReloadError,
    ...state.statusExtra,
   });
  }
  if(url.endsWith('/dsp/apply')&&method==='POST'){
   const denied=checkWriteToken(optionsObj);
   if(denied)return denied;
   const request=JSON.parse(optionsObj.body);
   if(state.holdNextLiveApply){
    const gate=state.holdNextLiveApply;
    state.holdNextLiveApply=null;
    await gate;
   }
   if(checkRevision&&request.revision!==state.currentRevision){
    return jsonResponse({error:'RevisionConflict'},409);
   }
   state.liveApplies++;
   state.playback=request.config;
   state.currentRevision=`${revisionPrefix}-live-${state.liveApplies}`;
   const running=state.sessionState==='running';
   let appliedLive=false;
   let pendingLive=false;
   if(running&&state.liveApplyMode==='applied'){
    appliedLive=true;
    state.activeConfigurationRevision=state.currentRevision;
    state.pendingConfigurationRevision=null;
    state.dspReloadError=null;
   }else if(running&&state.liveApplyMode==='pending'){
    pendingLive=true;
    state.pendingConfigurationRevision=state.currentRevision;
    state.dspReloadError=null;
   }else if(running&&state.liveApplyMode==='failed'){
    state.pendingConfigurationRevision=null;
    state.dspReloadError='NoDspPipelineAvailable';
   }
   return jsonResponse({
    id:'playback',
    exists:true,
    path:'D:/fixture.json',
    revision:state.currentRevision,
    config:structuredClone(state.playback),
    formDefaults:state.formDefaults,
    appliedLive,
    pendingLive,
    activeConfigurationRevision:state.activeConfigurationRevision,
    pendingConfigurationRevision:state.pendingConfigurationRevision,
    dspReloadError:state.dspReloadError,
   });
  }
  if(url.endsWith('/config/playback')){
   if(method==='PUT'){
    const denied=checkWriteToken(optionsObj);
    if(denied)return denied;
    if(state.nextPutError){
     const err=state.nextPutError;
     state.nextPutError=null;
     return jsonResponse(err,400);
    }
    const request=JSON.parse(optionsObj.body);
    if(checkRevision&&request.revision!==state.currentRevision){
     return jsonResponse({error:'RevisionConflict'},409);
    }
    state.saves++;
    state.playback=request.config;
    if(updateRevisionOnPut){
     state.currentRevision=`${revisionPrefix}-put-${state.saves}`;
    }
   }
   const detail=state.nextGetValidationDetail;
   state.nextGetValidationDetail=null;
   const exists=state.nextPlaybackExists;
   state.nextPlaybackExists=true;
   return jsonResponse({
    id:'playback',
    exists,
    path:'D:/fixture.json',
    revision:state.currentRevision,
    config:structuredClone(state.playback),
    formDefaults:state.formDefaults,
    validationError:detail?.code??null,
    validationErrorDetail:detail??null,
   });
  }
  if(url.endsWith('/config/backend')){
   if(method==='PUT'){
    const denied=checkWriteToken(optionsObj);
    if(denied)return denied;
    const request=JSON.parse(optionsObj.body);
    state.backendSaves++;
    state.backendConfig=request.config;
    state.backendRevision=`backend-rev-${state.backendSaves+1}`;
   }
   return jsonResponse({
    id:'backend',
    exists:true,
    path:'D:/backend.json',
    revision:state.backendRevision,
    config:structuredClone(state.backendConfig),
   });
  }
  if(url.endsWith('/presets')&&method==='GET'){
   const running=state.sessionState==='running';
   const list=[...state.presetStore.entries()].sort((a,b)=>a[0].localeCompare(b[0])).map(([name,entry])=>({
    name,
    revision:entry.revision,
    modifiedMs:entry.modifiedMs,
    active:(running?state.activeConfigurationRevision:state.currentRevision)===entry.revision,
    liveCompatible:running?!hasStructuralChanges(state.playback,entry.config):null,
    valid:true,
   }));
   return jsonResponse({
    presets:list,
    sessionRunning:running,
    activeRevision:running?state.activeConfigurationRevision:state.currentRevision,
   });
  }
  if(url.includes('/presets/')){
   const after=url.slice(url.indexOf('/presets/')+'/presets/'.length);
   const isActivate=after.endsWith('/activate');
   const rawName=isActivate?after.slice(0,-'/activate'.length):after;
   const name=decodeURIComponent(rawName);
   if(method==='POST'||method==='PUT'||method==='DELETE'){
    const denied=checkWriteToken(optionsObj);
    if(denied)return denied;
   }
   if(name.includes('..')||name.includes('/')||name.includes('\\')||/^con$/i.test(name)){
    return jsonResponse({error:'InvalidPresetName',field:'name',expected:'Safe preset name'},400);
   }
   if(isActivate&&method==='POST'){
    const request=JSON.parse(optionsObj.body||'{}');
    if(state.holdNextActivation){
     const gate=state.holdNextActivation;
     state.holdNextActivation=null;
     await gate;
    }
    if(checkRevision&&request.revision!==state.currentRevision){
     return jsonResponse({error:'RevisionConflict'},409);
    }
    const entry=state.presetStore.get(name);
    if(!entry)return jsonResponse({error:'PresetNotFound',field:'name',expected:'Existing preset name'},404);
    state.presetActivations++;
    const running=state.sessionState==='running';
    const liveCompatible=running?!hasStructuralChanges(state.playback,entry.config):null;
    state.playback=structuredClone(entry.config);
    state.currentRevision=entry.revision;
    if(running&&state.presetActivateMode==='restart'){
     return jsonResponse({
      id:'playback',preset:name,exists:true,path:'D:/fixture.json',revision:state.currentRevision,
      config:structuredClone(state.playback),formDefaults:state.formDefaults,
      apply:'restart-required',appliedLive:false,pendingLive:false,requiresRestart:true,liveCompatible:false,
      activeConfigurationRevision:state.activeConfigurationRevision,pendingConfigurationRevision:null,dspReloadError:null,
     });
    }
    if(running&&liveCompatible){
     if(state.presetActivateMode==='pending'){
      state.pendingConfigurationRevision=state.currentRevision;
      state.dspReloadError=null;
      return jsonResponse({
       id:'playback',preset:name,exists:true,path:'D:/fixture.json',revision:state.currentRevision,
       config:structuredClone(state.playback),formDefaults:state.formDefaults,
       apply:'live-pending',appliedLive:false,pendingLive:true,requiresRestart:false,liveCompatible:true,
       activeConfigurationRevision:state.activeConfigurationRevision,pendingConfigurationRevision:state.pendingConfigurationRevision,dspReloadError:state.dspReloadError,
      });
     }
     if(state.presetActivateMode==='failed'){
      state.pendingConfigurationRevision=null;
      state.dspReloadError='NoDspPipelineAvailable';
      return jsonResponse({
       id:'playback',preset:name,exists:true,path:'D:/fixture.json',revision:state.currentRevision,
       config:structuredClone(state.playback),formDefaults:state.formDefaults,
       apply:'live-failed',appliedLive:false,pendingLive:false,requiresRestart:false,liveCompatible:true,
       activeConfigurationRevision:state.activeConfigurationRevision,pendingConfigurationRevision:state.pendingConfigurationRevision,dspReloadError:state.dspReloadError,
      });
     }
     state.activeConfigurationRevision=state.currentRevision;
     state.pendingConfigurationRevision=null;
     state.dspReloadError=null;
     return jsonResponse({
      id:'playback',preset:name,exists:true,path:'D:/fixture.json',revision:state.currentRevision,
      config:structuredClone(state.playback),formDefaults:state.formDefaults,
      apply:'live-applied',appliedLive:true,pendingLive:false,requiresRestart:false,liveCompatible:true,
      activeConfigurationRevision:state.activeConfigurationRevision,pendingConfigurationRevision:state.pendingConfigurationRevision,dspReloadError:state.dspReloadError,
     });
    }
    if(running){
     return jsonResponse({
      id:'playback',preset:name,exists:true,path:'D:/fixture.json',revision:state.currentRevision,
      config:structuredClone(state.playback),formDefaults:state.formDefaults,
      apply:'restart-required',appliedLive:false,pendingLive:false,requiresRestart:true,liveCompatible:false,
      activeConfigurationRevision:state.activeConfigurationRevision,pendingConfigurationRevision:null,dspReloadError:null,
     });
    }
    return jsonResponse({
     id:'playback',preset:name,exists:true,path:'D:/fixture.json',revision:state.currentRevision,
     config:structuredClone(state.playback),formDefaults:state.formDefaults,
     apply:'next-session',appliedLive:false,pendingLive:false,requiresRestart:false,liveCompatible:null,
     activeConfigurationRevision:null,pendingConfigurationRevision:null,dspReloadError:null,
    });
   }
   if(method==='PUT'){
    const request=JSON.parse(optionsObj.body);
    const existingKey=[...state.presetStore.keys()].find(k=>k.toLowerCase()===name.toLowerCase());
    if(existingKey&&request.overwrite!==true){
     return jsonResponse({error:'PresetAlreadyExists',field:'name',expected:'Unique preset name or explicit overwrite=true'},409);
    }
    const targetKey=existingKey??name;
    state.presetSeq++;
    const rev=`preset-rev-${state.presetSeq}`;
    const modifiedMs=1700000000000+state.presetSeq;
    state.presetStore.set(targetKey,{config:structuredClone(request.config),revision:rev,modifiedMs});
    return jsonResponse({name:targetKey,path:`D:/presets/${targetKey}.json`,revision:rev,modifiedMs,config:structuredClone(request.config)});
   }
   if(method==='DELETE'){
    if(!state.presetStore.has(name))return jsonResponse({error:'PresetNotFound',field:'name',expected:'Existing preset name'},404);
    state.presetStore.delete(name);
    return jsonResponse({deleted:true,name});
   }
   const entry=state.presetStore.get(name);
   if(!entry)return jsonResponse({error:'PresetNotFound',field:'name',expected:'Existing preset name'},404);
   return jsonResponse({
    name,
    path:`D:/presets/${name}.json`,
    revision:entry.revision,
    modifiedMs:entry.modifiedMs,
    config:structuredClone(entry.config),
    validationError:null,
    validationErrorDetail:null,
   });
  }

  throw Error(`Unexpected API ${method} ${url}`);
 };

 return {fetch,state};
}

let sessionCounter=0;

export async function runConfigurationHarness({
 locale='en',
 tag='fixture',
 api=null,
 fetchHandler=null,
 beforeImport=null,
 afterCleanup=null,
}={}){
 const previousLanguage=getLanguage();
 const previousDialogAnswer=dialogAnswer;
 const previousFocusedElement=focusedElement;
 setLanguage(locale);
 dialogAnswer=()=>true;
 focusedElement=null;

 const {elements,element}=createElementMap();
 element('configForm').append(element('fields'));
 element('savePresetInline').hidden=true;
 element('savePresetAs').setAttribute('aria-expanded','false');

 const prior={
  document:globalThis.document,
  window:globalThis.window,
  fetch:globalThis.fetch,
  setTimeout:globalThis.setTimeout,
  clearTimeout:globalThis.clearTimeout,
  localStorage:globalThis.localStorage,
 };

 const storageMap=new Map();
 const activeTimers=new Map();
 const windowListeners=new Map();
 let timerSeq=0;
 let nextPoll=null;

 const resolvedApi=fetchHandler?null:(api&&typeof api.fetch==='function'?api:createMockConfigApi(api??{}));

 globalThis.localStorage={
  getItem:k=>storageMap.has(k)?storageMap.get(k):null,
  setItem:(k,v)=>storageMap.set(k,String(v)),
  removeItem:k=>storageMap.delete(k),
  clear:()=>storageMap.clear(),
 };
 globalThis.document={
  getElementById:element,
  createElement:t=>new Element(t),
  hidden:false,
 };
 globalThis.window={
  addEventListener(type,fn){
   if(!windowListeners.has(type))windowListeners.set(type,new Set());
   windowListeners.get(type).add(fn);
  },
  removeEventListener(type,fn){
   windowListeners.get(type)?.delete(fn);
  },
 };
 globalThis.setTimeout=(fn,delay=0)=>{
  const id=++timerSeq;
  activeTimers.set(id,{fn,delay});
  nextPoll=()=>{activeTimers.delete(id);return fn();};
  return id;
 };
 globalThis.clearTimeout=id=>{activeTimers.delete(id);};
 globalThis.fetch=fetchHandler??resolvedApi.fetch;

 const dispatchWindow=(type,event={})=>{
  let out;
  for(const fn of [...(windowListeners.get(type)??[])])out=fn(event);
  return out;
 };

 const withScopedWindow=async(fn)=>{
  const scopedListeners=new Map();
  const prevWin=globalThis.window;
  globalThis.window={
   addEventListener(type,handler){
    if(!scopedListeners.has(type))scopedListeners.set(type,new Set());
    scopedListeners.get(type).add(handler);
   },
   removeEventListener(type,handler){
    scopedListeners.get(type)?.delete(handler);
   },
  };
  const dispatchScoped=(type,event={})=>{
   let out;
   for(const handler of [...(scopedListeners.get(type)??[])])out=handler(event);
   return out;
  };
  try{
   return await fn({windowListeners:scopedListeners,dispatchWindow:dispatchScoped});
  }finally{
   globalThis.window=prevWin;
  }
 };

 let cleanedUp=false;
 const cleanup=()=>{
  if(cleanedUp)return;
  cleanedUp=true;
  try{
   setLanguage(previousLanguage);
   dialogAnswer=previousDialogAnswer;
   focusedElement=previousFocusedElement;
   for(const [key,value] of Object.entries(prior))globalThis[key]=value;
  }finally{
   afterCleanup?.();
  }
 };

 const context={
  element,
  elements,
  storageMap,
  activeTimers,
  windowListeners,
  api:resolvedApi,
  getNextPoll:()=>nextPoll,
  runNextPoll:()=>nextPoll?.(),
  dispatchWindow,
  withScopedWindow,
  setDialogAnswer,
  get focusedElement(){return focusedElement;},
  set focusedElement(el){focusedElement=el??null;},
  cleanup,
 };

 try{
  if(beforeImport)await beforeImport(context);
  await import(new URL('./configuration.js',import.meta.url).href+`?${tag}=${++sessionCounter}-${Date.now()}`);
 }catch(err){
  cleanup();
  throw err;
 }

 return context;
}
