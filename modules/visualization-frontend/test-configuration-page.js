// Adapted from BestGreed/NativeSpatialPipe, 2026-12-27.
// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
// DOM contract fixture only: does not drive a browser or operate the desktop.
import assert from 'node:assert/strict';
import {execFileSync} from 'node:child_process';
import {mkdtempSync,readFileSync,rmSync,writeFileSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {dirname,join,resolve} from 'node:path';
import {evaluateEqMagnitudeDb,hasStructuralChanges} from './configuration-model.js';
import {getLanguage,setLanguage,t} from './i18n.js';
function normalizeWindowsPath(value){
 return String(value??'').replaceAll('/','\\').replace(/\\+$/,'').toLowerCase();
}
function assertResolvedInstallModule(actual,relativePath){
 const exe=process.env.NSP_SCHEDULER_TEST_EXE;
 assert.ok(exe,'NSP_SCHEDULER_TEST_EXE must be set');
 const root=process.env.NSP_SCHEDULER_TEST_ROOT??dirname(dirname(dirname(resolve(exe))));
 const actualNorm=normalizeWindowsPath(actual);
 const expectedNorm=normalizeWindowsPath(join(root,relativePath));
 if(/^[a-z]:\\/i.test(expectedNorm)){
  assert.equal(actualNorm,expectedNorm);
 }else{
  const suffix=`\\${normalizeWindowsPath(relativePath)}`;
  assert.ok(actualNorm.endsWith(suffix),`Expected ${actual} to end with ${suffix}`);
 }
}
function validatePlayback(config){
 const exe=process.env.NSP_SCHEDULER_TEST_EXE;
 if(!exe)return null;
 const dir=mkdtempSync(join(tmpdir(),'nsp-validate-'));
 try{
  const file=join(dir,'playback.json');
  writeFileSync(file,JSON.stringify(config),'utf8');
  const root=process.env.NSP_SCHEDULER_TEST_ROOT;
  const parsed=JSON.parse(execFileSync(exe,['validate-playback','--playback-config',file,...(root?['--root',root]:[])],{encoding:'utf8',stdio:['ignore','pipe','pipe']}));
  assert.equal(parsed.valid,true);
  return parsed;
 }finally{
  rmSync(dir,{recursive:true,force:true});
 }
}
function assertValidatePlaybackError(config,expectedError){
 assert.throws(
  ()=>validatePlayback(config),
  err=>{
   const output=`${err?.stderr??''}\n${err?.stdout??''}\n${err?.message??''}`;
   assert.match(output,new RegExp(`\\b${expectedError}\\b`),`Expected ${expectedError}, got: ${output.trim()}`);
   return true;
  }
 );
}
let answerDialog=()=>true;
class Element {
 constructor(tag='div'){this.tag=tag;this.tagName=tag.toUpperCase();this.children=[];this.dataset={};this.listeners={};this.value='';this.checked=false;this.hidden=false;this.open=false;this.attrs={};this.focused=false;}
 set value(value){this._value=String(value);}
 get value(){return this._value;}
 append(...children){for(const child of children){child.parentElement=this;this.children.push(child);}}
 replaceChildren(...children){this.children=[];this.append(...children);}
 setAttribute(key,value){this.attrs[key]=value;}
 removeAttribute(key){delete this.attrs[key];}
 focus(){this.focused=true;focusedElement=this;}
 showModal(){
  this.open=true;
  this.returnValue=answerDialog(document.getElementById('confirmText').textContent)?'accept':'cancel';
  this.open=false;
  this.onclose();
 }
 scrollIntoView(){}
 remove(){if(this.parentElement)this.parentElement.children=this.parentElement.children.filter(c=>c!==this);}
 addEventListener(key,fn){(this._listenerLists??={})[key]??=[];this._listenerLists[key].push(fn);this.listeners[key]=(...args)=>{let out;for(const handler of [...this._listenerLists[key]])out=handler(...args);return out;};}
 removeEventListener(key,fn){const list=this._listenerLists?.[key];if(!list)return;this._listenerLists[key]=list.filter(h=>h!==fn);if(this._listenerLists[key].length===0)delete this.listeners[key];}
 dispatchEvent(event){let target=this;while(target){target.listeners[event?.type]?.(event);if(!event?.bubbles)break;target=target.parentElement;}return true;}
 querySelectorAll(selector){const result=[];const attrMatches=selector.startsWith('[')?[...selector.matchAll(/\[([^=\]]+)(?:="([^"]*)")?\]/g)]:null;for(const child of this.children){const match=selector==='[data-path]'?Boolean(child.dataset.path):attrMatches?.length?attrMatches.every(([,attr,expected])=>{const actual=attr.startsWith('data-')?(child.dataset[attr.slice(5).replace(/-([a-z])/g,(_,c)=>c.toUpperCase())]??child.attrs[attr]):child.attrs[attr];return expected===undefined?actual!==undefined:String(actual)===expected;}):selector.startsWith('.')?String(child.className||child.attrs.class||'').split(/\s+/).includes(selector.slice(1)):child.tag===selector;if(match)result.push(child);result.push(...child.querySelectorAll(selector));}return result;}
 querySelector(selector){return this.querySelectorAll(selector)[0]??null;}
}
let focusedElement=null;
const elements=new Map();
const element=id=>{if(!elements.has(id))elements.set(id,new Element());return elements.get(id);};
const prior={document:globalThis.document,window:globalThis.window,fetch:globalThis.fetch,setTimeout:globalThis.setTimeout,clearTimeout:globalThis.clearTimeout,setInterval:globalThis.setInterval,clearInterval:globalThis.clearInterval,localStorage:globalThis.localStorage};
const storageMap=new Map();
globalThis.localStorage={getItem:k=>storageMap.has(k)?storageMap.get(k):null,setItem:(k,v)=>storageMap.set(k,String(v)),removeItem:k=>storageMap.delete(k),clear:()=>storageMap.clear()};
globalThis.document={getElementById:element,createElement:tag=>new Element(tag),hidden:false};
// Mirror the real form hierarchy used by configuration.js.
element('configForm').append(element('fields'));
element('savePresetInline').hidden=true;
element('savePresetAs').setAttribute('aria-expanded','false');
let nextPoll=null,timerSeq=0;
const activeTimers=new Map();
let configKeydown;
const windowListeners={};
globalThis.window={addEventListener(type,fn){(windowListeners[type]??=[]).push(fn);if(type==='keydown')configKeydown=fn;},removeEventListener(type,fn){if(windowListeners[type])windowListeners[type]=windowListeners[type].filter(h=>h!==fn);}};answerDialog=()=>true;
globalThis.setTimeout=(fn,delay=0)=>{const id=++timerSeq;activeTimers.set(id,{fn,delay});nextPoll=()=>{activeTimers.delete(id);return fn();};return id;};
globalThis.clearTimeout=id=>{activeTimers.delete(id);};
let saves=0,liveApplies=0,presetActivations=0,sessionState=null,activeConfigurationRevision=null,pendingConfigurationRevision=null,dspReloadError=null,liveApplyMode='applied',presetActivateMode='applied',currentRevision='fixture-revision';
let nextPlaybackExists=true;
let profileRollback=null;
let nextPutError=null,nextLiveApplyError=null,nextGetValidationDetail=null,holdNextActivation=null,holdNextLiveApply=null;
let sessionRates={},backendError=null,inputHealth=null,dataState=null;
const compilePosts=[];
let compileResponse={ok:true,source:'model-5128',firFile:'D:/compiled/fixture.wav',digest:'a'.repeat(64),reference:'Fixture FR'};
let compileNextError=null;
const l1CompilePosts=[];
let l1CompileResponse={ok:true,firFile:'D:/compiled/personal-l1.wav',digest:'1'.repeat(64),sealLeakLeft:false,sealLeakRight:false,loo:{meanLeftRmsDb:0.421987,meanRightRmsDb:0.381234},gainRangeDb:{minDb:-4.512345,maxDb:3.219876}};
let l1CompileNextError=null;
let holdNextL1Compile=null;
const previewRequests=[];
let holdNextPreviewStart=null;
let mockEndpoints=[
 {id:'{0.0.0.00000000}.{77b2c5f3-cf42-4d93-8770-8528e102135e}',name:'Speakers (Realtek High Definition Audio)',isDefault:true},
 {id:'{0.0.0.00000000}.{aae198db-ab16-4130-aa7d-095c64105833}',name:'VB-Audio Virtual Cable',isDefault:false},
 {id:'{0.0.0.00000000}.{33333333-4444-5555-6666-777777777777}',name:'Headphones (USB DAC)',isDefault:false}
];
let endpointsFetchCount=0;
const presetStore=new Map();
const recenterPosts=[];
let recenterErrorResponse=null;
let midiQueries=0;
const midiDevice='\\\\?\\usb#vid_1234&pid_1060#device';
let mockMidiDevices=[
 {name:'Unusable port',midiDevice:null,selectable:false},
 {name:'Supperware fixture',midiDevice,selectable:true},
 {name:'Ambiguous port',midiDevice:'\\\\?\\duplicate',selectable:false}
];
let midiInputsOffline=false;
let presetSeq=0;
let playback={renderer:'roar',bridgeDll:'D:/bridge.dll',asioDll:'D:/asio.dll',rendererDll:'D:/lira.dll',driver:'asio:{fixture}',master:1};
let backendConfig={version:1,spatialFormat:'WindowsSonic',fullTiming:false};
const formDefaults={pcmCapture:{captureDll:'D:/capture.dll',ingressDll:'D:/ingress.dll',inputEndpointId:'{0.0.0.00000000}.{aae198db-ab16-4130-aa7d-095c64105833}'},
 wasapiUpmix:{dllPath:'D:/joint.dll',modelPath:'D:/vocals.onnx',freeSurroundDll:'D:/fs.dll',cpuFallbackDll:'D:/cpu.dll'}};
globalThis.fetch=async(url,options={})=>{
 let body;
 if(url.endsWith('/bootstrap'))body={token:'fixture'};
 else if(url.endsWith('/drivers'))body={drivers:[{name:'Fixture driver',driver:'asio:{fixture}'}]};
 else if(url.endsWith('/endpoints')){endpointsFetchCount++;body={endpoints:structuredClone(mockEndpoints)};}
 else if(url.endsWith('/status'))body={fsa:{known:true,stale:false,message:'fixture',endpoint:'fixture'},backend:sessionState?{sessionState,error:backendError,inputHealth,dataState,config:{version:1,spatialFormat:'WindowsSonic',fullTiming:false},session:{endpoint:'fixture',playback:structuredClone(playback),...sessionRates}}:null,activeConfigurationRevision,pendingConfigurationRevision,dspReloadError,profileRollback};
 else if(url.endsWith('/head-tracking/recenter')){
  assert.equal(options.method,'POST');
  assert.equal(options.headers['X-NSP-Token'],'fixture');
  assert.equal(options.headers['Content-Type'],'application/json');
  recenterPosts.push(JSON.parse(options.body));
  if(recenterErrorResponse){
   const err=recenterErrorResponse;
   return {ok:false,status:err.status??409,json:async()=>err.body};
  }
  body={queued:true,revisionUs:7000+recenterPosts.length};
 }
 else if(url.endsWith('/head-tracking/midi-inputs')){
  assert.equal(options.headers['X-NSP-Token'],'fixture');
  midiQueries++;
  if(midiInputsOffline)throw new TypeError('Failed to fetch');
  body={inputsOpened:false,devices:structuredClone(mockMidiDevices)};
 }
 else if(url.endsWith('/binaural/libraries')){
  body={libraries:[{id:'lib-fixture',name:'Fixture Library',revision:'1',enabled:true,results:[
   {path:'D:/heads/p0200.sofa',role:'human_hrtf',duplicate:false,reason:null},
   {path:'D:/rooms/hall.sofa',role:'room_brir',duplicate:false,reason:null},
  ]}]};
 }
 else if(url.endsWith('/binaural/catalog')){
  body={defaultRoot:'D:/sofa-libraries',packs:[]};
 }
 else if(url.endsWith('/binaural/selection/candidates')){
  body={candidates:[
   {clusterId:'cluster-0',sofaPath:'D:/heads/p0200.sofa'},
   {clusterId:'cluster-1',sofaPath:'D:/heads/p0201.sofa'},
  ],control:{clusterId:'control',sofaPath:'D:/heads/p0200.sofa'}};
 }
 else if(url.endsWith('/binaural/selection/preview')){
  assert.equal(options.method,'POST');
  assert.equal(options.headers['X-NSP-Token'],'fixture');
  const reqBody=JSON.parse(options.body);
  previewRequests.push({body:reqBody,keepalive:options.keepalive,headers:structuredClone(options.headers)});
  if(reqBody.action==='preview'&&holdNextPreviewStart){
   const gate=holdNextPreviewStart;
   holdNextPreviewStart=null;
   await gate;
  }
  body={ok:true,previewId:reqBody.previewId,action:reqBody.action};
 }
 else if(url.endsWith('/binaural/calibration/compile-fr')){
  assert.equal(options.method,'POST');
  assert.equal(options.headers['X-NSP-Token'],'fixture');
  assert.equal(options.headers['Content-Type'],'application/json');
  compilePosts.push({url,headers:structuredClone(options.headers),body:JSON.parse(options.body)});
  if(compileNextError){const error=compileNextError;compileNextError=null;return {ok:false,status:error.status??400,json:async()=>error.body};}
  body=structuredClone(compileResponse);
 }
 else if(url.endsWith('/calibration/compile-personal-l1')){
  assert.equal(options.method,'POST');
  l1CompilePosts.push({url,body:JSON.parse(options.body)});
  if(holdNextL1Compile){const gate=holdNextL1Compile;holdNextL1Compile=null;await gate;}
  if(l1CompileNextError){const error=l1CompileNextError;l1CompileNextError=null;return {ok:false,status:error.status??400,json:async()=>error.body};}
  body=structuredClone(l1CompileResponse);
 }
 else if(url.endsWith('/dsp/apply')){
  const request=JSON.parse(options.body);
  if(holdNextLiveApply){const gate=holdNextLiveApply;holdNextLiveApply=null;await gate;}
  if(nextLiveApplyError){const err=nextLiveApplyError;nextLiveApplyError=null;return {ok:false,status:409,json:async()=>err};}
  if(request.revision!==currentRevision)return {ok:false,status:409,json:async()=>({error:'RevisionConflict'})};
  liveApplies++;
  playback=request.config;
  currentRevision='fixture-revision-live-'+liveApplies;
  const running=sessionState==='running';
  let appliedLive=false,pendingLive=false;
  if(running&&liveApplyMode==='applied'){appliedLive=true;activeConfigurationRevision=currentRevision;pendingConfigurationRevision=null;dspReloadError=null;}
  else if(running&&liveApplyMode==='pending'){pendingLive=true;pendingConfigurationRevision=currentRevision;dspReloadError=null;}
  else if(running&&liveApplyMode==='failed'){pendingConfigurationRevision=null;dspReloadError='NoDspPipelineAvailable';}
  body={id:'playback',exists:true,path:'D:/fixture.json',revision:currentRevision,config:structuredClone(playback),formDefaults,appliedLive,pendingLive,activeConfigurationRevision,pendingConfigurationRevision,dspReloadError};
 }
 else if(url.endsWith('/config/playback')){
  if(options.method==='PUT'){
   if(nextPutError){const err=nextPutError;nextPutError=null;return {ok:false,status:400,json:async()=>err};}
   const request=JSON.parse(options.body);
   if(request.revision!==currentRevision)return {ok:false,status:409,json:async()=>({error:'RevisionConflict'})};
   saves++;playback=request.config;
  }
  const detail=nextGetValidationDetail;nextGetValidationDetail=null;
  body={id:'playback',exists:nextPlaybackExists,path:'D:/fixture.json',revision:currentRevision,config:structuredClone(playback),formDefaults,validationError:detail?.code??null,validationErrorDetail:detail??null};
  nextPlaybackExists=true;
 }
 else if(url.endsWith('/config/backend')){
  if(options.method==='PUT'){
   const request=JSON.parse(options.body);
   backendConfig=request.config;
  }
  body={id:'backend',exists:true,path:'D:/backend.json',revision:'fixture-revision',config:structuredClone(backendConfig)};
 }
 else if(url.endsWith('/presets')){
  const running=sessionState==='running';
  const list=[...presetStore.entries()].sort((a,b)=>a[0].localeCompare(b[0])).map(([name,entry])=>({
   name,
   revision:entry.revision,
   modifiedMs:entry.modifiedMs,
   active:(running?activeConfigurationRevision:currentRevision)===entry.revision,
   liveCompatible:running?!hasStructuralChanges(playback,entry.config):null,
   valid:true
  }));
  body={presets:list,sessionRunning:running,activeRevision:running?activeConfigurationRevision:currentRevision};
 }
 else if(url.includes('/presets/')){
  const after=url.slice(url.indexOf('/presets/')+'/presets/'.length);
  const isActivate=after.endsWith('/activate');
  const rawName=isActivate?after.slice(0,-'/activate'.length):after;
  const name=decodeURIComponent(rawName);
  if(name.includes('..')||name.includes('/')||name.includes('\\')||/^con$/i.test(name)){
   return {ok:false,status:400,json:async()=>({error:'InvalidPresetName',field:'name',expected:'Safe preset name'})};
  }
  if(isActivate&&options.method==='POST'){
   const request=JSON.parse(options.body||'{}');
   if(holdNextActivation){const gate=holdNextActivation;holdNextActivation=null;await gate;}
   if(request.revision!==currentRevision)return {ok:false,status:409,json:async()=>({error:'RevisionConflict'})};
   const entry=presetStore.get(name);
   if(!entry)return {ok:false,status:404,json:async()=>({error:'PresetNotFound',field:'name',expected:'Existing preset name'})};
   presetActivations++;
   const running=sessionState==='running';
   const liveCompatible=running?!hasStructuralChanges(playback,entry.config):null;
   playback=structuredClone(entry.config);
   currentRevision=entry.revision;
   if(running&&liveCompatible){
    if(presetActivateMode==='pending'){
     pendingConfigurationRevision=currentRevision;
     dspReloadError=null;
     body={id:'playback',preset:name,exists:true,path:'D:/fixture.json',revision:currentRevision,config:structuredClone(playback),formDefaults,apply:'live-pending',appliedLive:false,pendingLive:true,requiresRestart:false,liveCompatible:true,activeConfigurationRevision,pendingConfigurationRevision,dspReloadError};
    }else if(presetActivateMode==='failed'){
     pendingConfigurationRevision=null;
     dspReloadError='NoDspPipelineAvailable';
     body={id:'playback',preset:name,exists:true,path:'D:/fixture.json',revision:currentRevision,config:structuredClone(playback),formDefaults,apply:'live-failed',appliedLive:false,pendingLive:false,requiresRestart:false,liveCompatible:true,activeConfigurationRevision,pendingConfigurationRevision,dspReloadError};
    }else{
     activeConfigurationRevision=currentRevision;
     pendingConfigurationRevision=null;
     dspReloadError=null;
     body={id:'playback',preset:name,exists:true,path:'D:/fixture.json',revision:currentRevision,config:structuredClone(playback),formDefaults,apply:'live-applied',appliedLive:true,pendingLive:false,requiresRestart:false,liveCompatible:true,activeConfigurationRevision,pendingConfigurationRevision,dspReloadError};
    }
   }else if(running){
    body={id:'playback',preset:name,exists:true,path:'D:/fixture.json',revision:currentRevision,config:structuredClone(playback),formDefaults,apply:'restart-required',appliedLive:false,pendingLive:false,requiresRestart:true,liveCompatible:false,activeConfigurationRevision,pendingConfigurationRevision:null,dspReloadError:null};
   }else{
    body={id:'playback',preset:name,exists:true,path:'D:/fixture.json',revision:currentRevision,config:structuredClone(playback),formDefaults,apply:'next-session',appliedLive:false,pendingLive:false,requiresRestart:false,liveCompatible:null,activeConfigurationRevision:null,pendingConfigurationRevision:null,dspReloadError:null};
   }
  }else if(options.method==='PUT'){
   const request=JSON.parse(options.body);
   const existingKey=[...presetStore.keys()].find(k=>k.toLowerCase()===name.toLowerCase());
   if(existingKey&&request.overwrite!==true){
    return {ok:false,status:409,json:async()=>({error:'PresetAlreadyExists',field:'name',expected:'Unique preset name or explicit overwrite=true'})};
   }
   const targetKey=existingKey??name;
   presetSeq++;
   const rev='preset-rev-'+presetSeq;
   presetStore.set(targetKey,{config:structuredClone(request.config),revision:rev,modifiedMs:1700000000000+presetSeq});
   body={name:targetKey,path:`D:/presets/${targetKey}.json`,revision:rev,modifiedMs:1700000000000+presetSeq,config:structuredClone(request.config)};
  }else if(options.method==='DELETE'){
   if(!presetStore.has(name))return {ok:false,status:404,json:async()=>({error:'PresetNotFound',field:'name',expected:'Existing preset name'})};
   presetStore.delete(name);
   body={deleted:true,name};
  }else{
   const entry=presetStore.get(name);
   if(!entry)return {ok:false,status:404,json:async()=>({error:'PresetNotFound',field:'name',expected:'Existing preset name'})};
   body={name,path:`D:/presets/${name}.json`,revision:entry.revision,modifiedMs:entry.modifiedMs,config:structuredClone(entry.config),validationError:null,validationErrorDetail:null};
  }
 }
 else throw Error('Unexpected API '+url);
 return {ok:true,json:async()=>body};
};
try{
 await import(new URL('./configuration.js',import.meta.url).href+'?fixture='+Date.now());
 assert.equal(element('fields').children.find(item=>item.dataset.section==='calibration').open,true,'Calibration starts expanded');
 const input=path=>element('fields').querySelectorAll('[data-path]').find(item=>item.dataset.path===path);
 const unitToggle=(kind,val)=>element('fields').querySelectorAll('button').find(b=>b.dataset.unitToggle===kind&&b.dataset.unitValue===val);
 const unitReadout=path=>element('fields').querySelectorAll('small').find(s=>s.dataset.unitReadoutFor===path);
 // Verify default dB and ms calibration unit rendering, readouts, mute handling, untouched precision, validation, and JSON round-trip.
 assert.equal(unitToggle('gain','db').attrs['aria-pressed'],'true');
 assert.equal(unitToggle('gain','linear').attrs['aria-pressed'],'false');
 assert.equal(unitToggle('delay','ms').attrs['aria-pressed'],'true');
 assert.equal(unitToggle('delay','frames').attrs['aria-pressed'],'false');
 assert.equal(input('master').type,'text');
 assert.equal(input('master').value,'0');
 assert.equal(unitReadout('master').textContent,'≈ 1× linear');
 assert.equal(input('outputProcessing.trim.0').value,'0');
 assert.equal(input('outputProcessing.delayFrames.0').value,'0');
 assert.equal(unitReadout('outputProcessing.delayFrames.0').textContent,'0 frames');
 // Load precise linear trim & delay values via JSON; verify untouched channels keep exact linear values on save (no rounding drift).
 const preciseTrim=0.731234567891;
 element('rawConfig').value=JSON.stringify({...playback,master:0.5,outputProcessing:{bypass:false,trim:[preciseTrim,1,0,1,1,1,1,1,1,1,1,1],delayFrames:[7,48,0,0,0,0,0,0,0,0,0,0],limiter:{enabled:true,ceiling:0.99,releaseMs:50,lookaheadFrames:48}}});
 element('rawConfig').listeners.input();
 element('fromJson').onclick();
 assert.equal(input('master').value,'−6.02');
 assert.equal(unitReadout('master').textContent,'≈ 0.5× linear');
 assert.equal(input('outputProcessing.trim.2').value,'−∞');
 assert.equal(unitReadout('outputProcessing.trim.2').textContent,'0× linear (mute)');
 assert.equal(input('outputProcessing.delayFrames.1').value,'1');
 assert.equal(unitReadout('outputProcessing.delayFrames.1').textContent,'48 frames');
 const trim=input('outputProcessing.trim.0');
 trim.listeners.focus();
 trim.listeners.keydown({key:'Enter',preventDefault(){}});
 assert.equal(trim._rawValue,preciseTrim,'Untouched Enter preserves the full calibration gain');
 trim.listeners.focus();
 trim.value='−7';trim.listeners.input();
 trim.value='−7bad';trim.listeners.input();
 trim.listeners.blur();
 assert.equal(trim._rawValue,preciseTrim);
 assert.equal(trim.value,'−2.72');
 // Edit only trim[1] in dB (-6 dB), delayFrames[2] in ms (1.5 ms -> 72 frames), and trim[3] to -inf (mute -> 0 linear).
 input('outputProcessing.trim.1').value='-6';input('outputProcessing.trim.1').listeners.input();
 assert.equal(unitReadout('outputProcessing.trim.1').textContent,'≈ 0.501× linear');
 input('outputProcessing.trim.3').value='-inf';input('outputProcessing.trim.3').listeners.input();
 assert.equal(unitReadout('outputProcessing.trim.3').textContent,'0× linear (mute)');
 input('outputProcessing.delayFrames.2').value='1.5';input('outputProcessing.delayFrames.2').listeners.input();
 assert.equal(unitReadout('outputProcessing.delayFrames.2').textContent,'72 frames');
 // Out-of-range dB value (+30 dB > +24.08 dB) is rejected on save AND blocks switching to Linear.
 input('master').value='30';input('master').listeners.input();
 const savesBeforeInvalidDb=saves;
 await element('configForm').listeners.submit({preventDefault(){}});
 assert.equal(saves,savesBeforeInvalidDb);
 assert.equal(input('master').attrs['aria-invalid'],'true');
 assert.ok(input('master').parentElement.querySelector('.field-error'));
 unitToggle('gain','linear').onclick();
 assert.equal(unitToggle('gain','db').attrs['aria-pressed'],'true');
 assert.equal(unitToggle('gain','linear').attrs['aria-pressed'],'false');
 assert.equal(storageMap.get('merula.config.gainUnit'),undefined);
 assert.equal(input('master').value,'30');
 assert.equal(input('master').attrs['aria-invalid'],'true');
 await element('configForm').listeners.submit({preventDefault(){}});
 assert.equal(saves,savesBeforeInvalidDb);
 // Restore valid master in dB (0 dB -> 1 linear).
 input('master').value='0';input('master').listeners.input();
 assert.equal(input('master').attrs['aria-invalid'],undefined);
 // Out-of-range delay (1100 ms > 1000 ms) is rejected on save AND blocks switching to Frames so 1100 cannot become 1100 frames.
 input('outputProcessing.delayFrames.2').value='1100';input('outputProcessing.delayFrames.2').listeners.input();
 const savesBeforeInvalidDelay=saves;
 await element('configForm').listeners.submit({preventDefault(){}});
 assert.equal(saves,savesBeforeInvalidDelay);
 assert.equal(input('outputProcessing.delayFrames.2').attrs['aria-invalid'],'true');
 assert.ok(input('outputProcessing.delayFrames.2').parentElement.querySelector('.field-error'));
 unitToggle('delay','frames').onclick();
 assert.equal(unitToggle('delay','ms').attrs['aria-pressed'],'true');
 assert.equal(unitToggle('delay','frames').attrs['aria-pressed'],'false');
 assert.equal(storageMap.get('merula.config.delayUnit'),undefined);
 assert.equal(input('outputProcessing.delayFrames.2').value,'1100');
 assert.equal(input('outputProcessing.delayFrames.2').attrs['aria-invalid'],'true');
 await element('configForm').listeners.submit({preventDefault(){}});
 assert.equal(saves,savesBeforeInvalidDelay);
 // Restore valid delay (1.5 ms -> 72 frames) and verify JSON sync + save round-trip.
 input('outputProcessing.delayFrames.2').value='1.5';input('outputProcessing.delayFrames.2').listeners.input();
 assert.equal(input('outputProcessing.delayFrames.2').attrs['aria-invalid'],undefined);
 const calDisclosure=element('fields').children.find(c=>c.tag==='details'&&c.dataset.section==='calibration');
 assert.equal(calDisclosure.open,true,'Invalid calibration delay auto-expands calibration disclosure');
 calDisclosure.open=false;calDisclosure.listeners.toggle();
 element('toJson').onclick();
 const syncedJson=JSON.parse(element('rawConfig').value);
 assert.equal(syncedJson.master,1);
 assert.equal(syncedJson.outputProcessing.trim[0],preciseTrim,'Untouched channel must preserve exact linear value');
 assert.ok(Math.abs(syncedJson.outputProcessing.trim[1]-10**(-6/20))<1e-12);
 assert.equal(syncedJson.outputProcessing.trim[2],0,'Untouched mute channel must stay exact 0');
 assert.equal(syncedJson.outputProcessing.trim[3],0,'Edited -inf mute must serialize to 0');
 assert.equal(syncedJson.outputProcessing.delayFrames[0],7,'Untouched delay must preserve exact integer frames');
 assert.equal(syncedJson.outputProcessing.delayFrames[1],48);
 assert.equal(syncedJson.outputProcessing.delayFrames[2],72,'1.5 ms at 48 kHz must serialize to 72 frames');
 // Toggle display units to Linear and Frames without marking dirty; verify localStorage persistence and readouts.
 unitToggle('gain','linear').onclick();
 unitToggle('delay','frames').onclick();
 assert.equal(storageMap.get('merula.config.gainUnit'),'linear');
 assert.equal(storageMap.get('merula.config.delayUnit'),'frames');
 assert.equal(unitToggle('gain','linear').attrs['aria-pressed'],'true');
 assert.equal(unitToggle('delay','frames').attrs['aria-pressed'],'true');
 assert.equal(input('master').type,'text');
 assert.equal(input('master').attrs.role,'spinbutton');
 assert.equal(input('master').attrs['aria-valuemax'],'16');
 assert.equal(input('outputProcessing.trim.0').value,'0.731235');
 assert.equal(input('outputProcessing.trim.0')._rawValue,preciseTrim);
 assert.equal(input('outputProcessing.trim.2').value,'0');
 assert.equal(unitReadout('outputProcessing.trim.2').textContent,'−∞ dB (mute)');
 assert.equal(input('outputProcessing.delayFrames.1').value,'48');
 assert.equal(unitReadout('outputProcessing.delayFrames.1').textContent,'1 ms');
 assert.equal(input('outputProcessing.delayFrames.2').value,'72');
 unitToggle('delay','m').onclick();
 assert.equal(input('outputProcessing.delayFrames.1').value,'0.343');
 assert.equal(input('outputProcessing.delayFrames.1').attrs['aria-valuemax'],'343');
 unitToggle('delay','cm').onclick();
 const cmDelay=input('outputProcessing.delayFrames.1');
 assert.equal(cmDelay.value,'34.3');
 assert.equal(cmDelay.parentElement.dataset.displayUnit,'cm');
 cmDelay.listeners.focus();
 cmDelay.value='68.6';cmDelay.listeners.input();
 cmDelay.listeners.blur();
 unitToggle('delay','frames').onclick();
 assert.equal(cmDelay.value,'96','Distance uses the 48 kHz DSP timeline and speed of sound of 343 m/s');
 assert.equal(input('outputProcessing.delayFrames.0')._rawValue,7);
 // Entering linear master 0.731234 then switching to dB (-2.72) before saving must preserve canonical 0.731234 until edited.
 input('master').value='0.731234';input('master').listeners.input();
 unitToggle('gain','db').onclick();
 assert.equal(input('master').value,'−2.72');
 assert.equal(unitReadout('master').textContent,'≈ 0.731× linear');
 element('toJson').onclick();
 assert.equal(JSON.parse(element('rawConfig').value).master,0.731234,'Switching linear->dB must preserve canonical value before save');
 await element('configForm').listeners.submit({preventDefault(){}});
 assert.equal(playback.master,0.731234,'Saving after linear->dB conversion must not round canonical master');
 unitToggle('gain','linear').onclick();
 assert.equal(input('master').value,'0.731234');
 // Editing after a unit switch uses the newly edited value rather than the prior canonical value.
 unitToggle('gain','db').onclick();
 input('master').value='-6';input('master').listeners.input();
 element('toJson').onclick();
 assert.ok(Math.abs(JSON.parse(element('rawConfig').value).master-10**(-6/20))<1e-12);
 unitToggle('gain','linear').onclick();
 // Moving a speaker to another index must not count as an unsaved edit.
 playback={...playback,outputLayout:'7.1.4',outputProcessing:{
  trim:Array.from({length:12},(_,i)=>i===0?.75:1),
  delayFrames:Array.from({length:12},(_,i)=>i===0?100:0),
  mute:Array.from({length:12},(_,i)=>i===0),
  invert:Array.from({length:12},(_,i)=>i===0)
 }};
 await element('reload').onclick();
 input('outputLayout').value='9.1.6';input('outputLayout').listeners.change();
 for(const property of ['trim','delayFrames','mute','invert']){
  assert.equal(input(`outputProcessing.${property}.0`).dataset.modified,undefined,'New wide speaker uses neutral calibration');
  assert.equal(input(`outputProcessing.${property}.6`).dataset.modified,undefined,'Migrated left retains saved values');
 }
 input('outputProcessing.trim.6').value='0.5';input('outputProcessing.trim.6').listeners.input();
 assert.equal(input('outputProcessing.trim.6').dataset.modified,'true');
 // An untouched first-run template has no driver. Existing invalid settings
 // still show the structured error and target the driver on load.
 playback={renderer:'roar',driver:'',master:1};
 const noDriver={code:'InvalidDesktopPlayback',field:'driver',expected:'asio:{CLSID}'};
 nextPlaybackExists=false;
 nextGetValidationDetail=noDriver;
 await element('reload').onclick();
 assert.equal(element('chooseOutput').hidden,false);
 assert.equal(element('presetBar').dataset.empty,'true');
 assert.notEqual(input('driver').attrs['aria-invalid'],'true');
 assert.notEqual(focusedElement,input('driver'));
 element('chooseOutput').onclick();
 assert.equal(focusedElement,input('driver'));
 input('driver').value='asio:{fixture}';
 input('driver').listeners.change();
 assert.equal(element('chooseOutput').hidden,true);
 nextGetValidationDetail=noDriver;
 await element('reload').onclick();
 assert.equal(element('chooseOutput').hidden,true);
 assert.equal(input('driver').attrs['aria-invalid'],'true');
 assert.equal(focusedElement,input('driver'));
 // Reset fixture back to clean initial state in Linear/Frames mode for existing regression checks.
 playback={renderer:'roar',bridgeDll:'D:/bridge.dll',asioDll:'D:/asio.dll',rendererDll:'D:/lira.dll',driver:'asio:{fixture}',master:1};
 saves=0;
 await element('reload').onclick();
 assert.ok(input('outputProcessing.bypass'));
 assert.equal(input('pcmCapture.captureDll').value,formDefaults.pcmCapture.captureDll);
 assert.equal(input('pcmCapture.captureDll').disabled,true);
 assert.equal(input('wasapiUpmix.enabled').disabled,true);
 assert.equal(input('recording.pcm').checked,false);assert.equal(input('recording.telemetrySnapshots').checked,false);
 input('recording.pcm').checked=true;
 assert.equal(element('asioDrivers').children.length,1);
 const preview=()=>element('fields').querySelectorAll('p').find(item=>item.dataset.routePreview==='true');
 assert.equal(input('routing.physicalChannels.0').value,'1');
 const labelSpan=path=>input(path)?.parentElement?.querySelector('span');
 assert.equal(labelSpan('outputProcessing.trim.0').hidden,false);
 assert.ok(String(labelSpan('outputProcessing.trim.0').className).split(/\s+/).includes('sr-only'));
 assert.equal(labelSpan('outputProcessing.delayFrames.0').hidden,false);
 assert.ok(String(labelSpan('outputProcessing.delayFrames.0').className).split(/\s+/).includes('sr-only'));
 assert.equal(labelSpan('routing.physicalChannels.0').hidden,false);
 assert.ok(String(labelSpan('routing.physicalChannels.0').className).split(/\s+/).includes('sr-only'));
 // ASIO routing table uses semantic thead, tbody, and scope="col" headers.
 const routingTable=element('fields').querySelectorAll('details').find(d=>d.dataset.section==='routing')?.querySelector('table');
 assert.ok(routingTable,'ASIO routing table renders');
 const routingThead=routingTable.children.find(c=>c.tag==='thead');
 const routingTbody=routingTable.children.find(c=>c.tag==='tbody');
 assert.ok(routingThead,'ASIO routing table wraps header row in thead');
 assert.ok(routingTbody,'ASIO routing table wraps data rows in tbody');
 const routingHeaderCells=routingThead.querySelectorAll('th');
 assert.equal(routingHeaderCells.length,4,'ASIO routing table has 4 column headers');
 for(const th of routingHeaderCells){
  assert.equal(th.scope,'col','ASIO routing header th sets scope="col" property');
  assert.equal(th.attrs.scope,'col','ASIO routing header th sets scope="col" attribute');
 }
 assert.equal(routingTbody.querySelectorAll('tr').length,12,'ASIO routing tbody holds all 12 channel rows');
 assert.equal(element('playbackTab').attrs['aria-pressed'],'true');
 assert.equal(element('backendTab').attrs['aria-pressed'],'false');
 assert.equal(element('dirtyState').attrs.role,'status');
 assert.equal(element('dirtyState').attrs['aria-live'],'polite');
 assert.equal(element('dirtyState').textContent,'');
 assert.ok(preview().textContent.startsWith('Channel order: L → R → C → LFE'));
 input('master').value='0.75';input('master').listeners.input();
 assert.equal(element('dirtyState').textContent,'Unsaved changes');
 await element('configForm').listeners.submit({preventDefault(){}});
 assert.equal(element('dirtyState').textContent,'Saved. Restart the session to apply.');
 assert.equal(saves,1);assert.equal(playback.master,.75);
 assert.equal(playback.pcmCapture,undefined);
 assert.equal(playback.wasapiUpmix,undefined);
 assert.equal(playback.recording.pcm,true);assert.equal(playback.recording.telemetrySnapshots,false);
 assert.equal(playback.outputProcessing.trim.length,12);
 assert.deepEqual(playback.outputProcessing.limiter,{enabled:true,ceiling:0.99,releaseMs:50,lookaheadFrames:48});
 assert.equal(playback.routing.physicalChannels[0],0);
 input('outputProcessing.limiter.enabled').checked=false;input('outputProcessing.limiter.enabled').listeners.change();
 input('outputProcessing.limiter.ceiling').value='0.85';input('outputProcessing.limiter.ceiling').listeners.input();
 await element('configForm').listeners.submit({preventDefault(){}});
 assert.deepEqual(playback.outputProcessing.limiter,{enabled:false,ceiling:0.85,releaseMs:50,lookaheadFrames:48});
 input('master').value='0.8';input('master').listeners.input();
 await element('configForm').listeners.submit({preventDefault(){}});
 assert.equal(playback.master,0.8);
 assert.deepEqual(playback.outputProcessing.limiter,{enabled:false,ceiling:0.85,releaseMs:50,lookaheadFrames:48});
 input('outputProcessing.limiter.lookaheadFrames').value='0';input('outputProcessing.limiter.lookaheadFrames').listeners.input();
 await element('configForm').listeners.submit({preventDefault(){}});
 assert.deepEqual(playback.outputProcessing.limiter,{enabled:false,ceiling:0.85,releaseMs:50,lookaheadFrames:0});
 input('channelOrder').value='dvs-speakers';input('channelOrder').listeners.change();
 assert.ok(preview().textContent.startsWith('Channel order: L → C → R → Rs → Ls → Rrs → Lrs → LFE → Ltr → Ltf → Rtf → Rtr'));
 assert.ok(preview().textContent.includes('C → Channel 2'));
 input('routing.physicalChannels.1').value='5';input('routing.physicalChannels.1').listeners.input();
 assert.ok(preview().textContent.includes('C → Channel 5'));
 await element('configForm').listeners.submit({preventDefault(){}});
 assert.equal(playback.channelOrder,'dvs-speakers');assert.equal(playback.routing.physicalChannels[1],4);
 assert.equal(playback.outputProcessing.trim[2],1);
 input('renderer').value='lira';input('renderer').listeners.change();
 assert.equal(input('positionMapping.reference'),undefined);
 await element('configForm').listeners.submit({preventDefault(){}});
 assert.equal(playback.renderer,'lira');assert.equal(playback.mode,null);assert.equal(playback.positionMapping,undefined);
 input('channelOrder').value='custom';input('channelOrder').listeners.change();
 assert.ok(input('routing.sourceChannelIndices.11'));
 for(let i=0;i<12;i++){
  const span=labelSpan(`routing.sourceChannelIndices.${i}`);
  assert.ok(span,`ASIO custom slot ${i+1} speaker cell keeps accessible label span`);
  assert.equal(span.hidden,false);
  assert.ok(String(span.className).split(/\s+/).includes('sr-only'),`ASIO custom slot ${i+1} speaker label is visually hidden via sr-only`);
 }
 input('routing.sourceChannelIndices.0').value='2';input('routing.sourceChannelIndices.0').listeners.change();
 assert.ok(preview().textContent.startsWith('Channel order: C →'));
 await element('configForm').listeners.submit({preventDefault(){}});
 assert.equal(playback.routing.sourceChannelIndices.length,12);
 assert.equal(playback.routing.sourceChannelIndices[0],2);
 element('rawConfig').value='{broken';element('rawConfig').listeners.input();
 const before=saves;await element('configForm').listeners.submit({preventDefault(){}});assert.equal(saves,before);
 element('rawConfig').value=JSON.stringify({...playback,master:.5});element('fromJson').onclick();
 await element('configForm').listeners.submit({preventDefault(){}});assert.equal(playback.master,.5);
 for(const [layout,count] of [['5.1.2',8],['5.1.4',10],['7.1.2',10],['7.1.4',12],['7.1.6',14],['9.1.4',14],['9.1.6',16]]){
  input('outputLayout').value=layout;input('outputLayout').listeners.change();
  assert.ok(input(`outputProcessing.trim.${count-1}`));
  assert.equal(input(`outputProcessing.trim.${count}`),undefined);
  assert.ok(input(`routing.physicalChannels.${count-1}`));
  for(let i=0;i<count;i++){
   for(const path of [`outputProcessing.trim.${i}`,`outputProcessing.delayFrames.${i}`,`routing.physicalChannels.${i}`]){
    const span=labelSpan(path);
    assert.equal(span.hidden,false);
    assert.ok(String(span.className).split(/\s+/).includes('sr-only'));
   }
  }
  await element('configForm').listeners.submit({preventDefault(){}});
  assert.equal(playback.outputLayout,layout);
  assert.equal(playback.outputProcessing.trim.length,count);
 }
 input('renderer').value='roar';input('renderer').listeners.change();
 assert.equal(input('roarCustomLayout.measurementFile'),undefined);
 assert.ok(!input('outputLayout').children.some(o=>o.value==='roar-custom-6dof'));
 const asioBefore=structuredClone(playback);
 input('outputBackend').value='aoip';input('outputBackend').listeners.change();
 assert.equal(input('driver'),undefined);assert.equal(input('routing.physicalChannels.0'),undefined);
 assert.equal(input('aoip.txLatencyUs').value,'4000');assert.equal(input('aoip.framesPerPacket').value,'32');
 input('aoip.interfaceIp').value='192.168.50.1';input('aoip.masterIp').value='192.168.50.2';input('aoip.mac').value='f0d7afd04b1d';
 input('aoip.txLatencyUs').value='1200';input('aoip.framesPerPacket').value='0';input('sourcePolicy').value='active';
 await element('configForm').listeners.submit({preventDefault(){}});
 assert.equal(playback.outputBackend,'aoip');assert.equal(playback.aoip.txLatencyUs,1200);assert.equal(playback.aoip.framesPerPacket,0);
 assert.equal(playback.driver,asioBefore.driver);assert.equal(JSON.stringify(playback.routing),JSON.stringify(asioBefore.routing));
 input('outputBackend').value='asio';input('outputBackend').listeners.change();
 assert.equal(input('aoip.interfaceIp'),undefined);assert.equal(input('driver').value,asioBefore.driver);
 await element('configForm').listeners.submit({preventDefault(){}});
 assert.equal(playback.outputBackend,'asio');assert.equal(playback.aoip.txLatencyUs,1200);assert.equal(playback.sourcePolicy,'fixed');
 input('sourcePolicy').value='unified';input('sourcePolicy').listeners.change();
 assert.equal(input('sourceStream'),undefined);
 assert.equal(input('unifiedSlotProfile').value,'standard');
 input('unifiedSlotProfile').value='dtsxHtCompact';
 assert.equal(input('unifiedPrimaryPolicy').value,'legacy');
 input('unifiedPrimaryPolicy').value='objectCount';
 input('outputBackend').value='aoip';input('outputBackend').listeners.change();
 assert.equal(input('sourcePolicy').value,'unified');
 assert.equal(input('sourceStream'),undefined);
 input('outputLayout').value='7.1.4';input('outputLayout').listeners.change();
 input('pcmCapture.enabled').checked=true;input('pcmCapture.enabled').listeners.change();
 assert.equal(input('pcmCapture.inputEndpointId').value,'');
 assert.equal(input('pcmCapture.inputEndpointId').disabled,true);
 input('pcmCapture.captureDll').value='D:/custom-capture.dll';
 input('wasapiUpmix.enabled').checked=true;input('wasapiUpmix.enabled').listeners.change();
 assert.equal(input('wasapiUpmix.modelPath').value,formDefaults.wasapiUpmix.modelPath);
 await element('configForm').listeners.submit({preventDefault(){}});
 assert.equal(playback.outputBackend,'aoip');assert.equal(playback.sourcePolicy,'unified');assert.equal(playback.sourceStream,0);
 assert.equal(playback.unifiedSlotProfile,'dtsxHtCompact');
 assert.equal(playback.unifiedPrimaryPolicy,'objectCount');
 assert.equal(playback.pcmCapture.inputEndpointId,undefined);
 assert.equal(playback.pcmCapture.captureDll,'D:/custom-capture.dll');
 assert.equal(playback.pcmCapture.ingressDll,formDefaults.pcmCapture.ingressDll);
 assert.equal(playback.wasapiUpmix.modelPath,formDefaults.wasapiUpmix.modelPath);
 input('outputBackend').value='wasapi';input('outputBackend').listeners.change();
 assert.equal(input('driver'),undefined);assert.equal(input('asioDll'),undefined);
 assert.equal(input('outputLayout').value,'7.1.4');
 assert.ok(input('wasapi.endpointId'));assert.ok(input('wasapi.dllPath'));
 input('wasapi.endpointId').value='{0.0.0.00000000}.{77b2c5f3-cf42-4d93-8770-8528e102135e}';
 input('wasapi.dllPath').value='D:/NSP.WasapiOutput.dll';
 input('lsac.filterFile').value='D:/filters/notebook.nbf';
 await element('configForm').listeners.submit({preventDefault(){}});
 assert.equal(playback.outputBackend,'wasapi');assert.equal(playback.sourcePolicy,'unified');
 assert.equal(playback.outputProcessing.trim.length,12);assert.equal(playback.lsac.trim.length,2);assert.equal(playback.sampleRate,48000);
 assert.ok(input('lsac.trim.0'));assert.ok(input('lsac.delayFrames.1'));assert.equal(input('outputProcessing.trim.0'),undefined);
 {
  const original=structuredClone(playback);
  const filter=()=>input('lsac.filterFile');
  const note=()=>filter().parentElement.querySelector('small');
  const edit=(path,value)=>{input(path).value=value;input(path).listeners.input();input(path).listeners.change();};
  const apply=cfg=>{
   element('rawConfig').value=JSON.stringify(cfg);
   element('rawConfig').listeners.input();
   element('fromJson').onclick();
  };
  const submit=()=>element('configForm').listeners.submit({preventDefault(){}});
  const downmix=()=>element('fields').querySelector('[data-stereo-downmix]');
  const installed='C:\\Merula\\build\\nsp-product\\profiles\\Merula-Stereo-48k.nbf';
  const beforeSelection={saves,liveApplies};
  assert.equal(downmix(),null,'An older host offers no built-in profile');
  for(const missing of [null,'','relative.nbf']){
   formDefaults.stereoDownmixFilter=missing;
   apply(original);
   assert.equal(downmix(),null);
  }
  formDefaults.stereoDownmixFilter=installed;
  for(const lang of ['en','zh']){
   setLanguage(lang);
   const zh=lang==='zh';
   await element('reload').onclick();
   const button=downmix();
   assert.equal(button.type,'button');
   assert.equal(button.disabled,false);
   assert.notEqual(button.parentElement,filter().parentElement,'The action is outside the input label');
   assert.equal(button.attrs['aria-controls'],filter().id);
   assert.equal(button.attrs['aria-describedby'],'stereoDownmixHelp');
   const help=button.parentElement.querySelectorAll('small').find(node=>node.id==='stereoDownmixHelp');
   assert.match(help.textContent,zh?/7\.1\.4.*2\.0.*音量较低.*空间定位.*设备校准.*耳机双耳渲染/:/7\.1\.4.*2\.0.*lower level.*spatial positioning.*device calibration.*Binaural headphones/);
   const label=zh?'使用内置立体声下混':'Use built-in stereo downmix';
   assert.equal(button.textContent,label);
   assert.equal(filter().value,original.lsac.filterFile);
   let prompt='';
   answerDialog=text=>{prompt=text;return false;};
   await button.onclick();
   assert.match(prompt,zh?/草稿.*LSAC/:/LSAC.*draft/);
   assert.equal(filter().value,original.lsac.filterFile);
   assert.equal(element('save').disabled,true);
   answerDialog=()=>true;
   await button.onclick();
   assert.equal(filter().value,installed);
   assert.equal(button.disabled,true);
   assert.match(button.textContent,zh?/已选择内置/:/selected/);
   assert.equal(focusedElement,filter());
   assert.equal(element('save').disabled,false);
   assert.equal(element('undoAction').hidden,false);
   assert.match(element('result').textContent,zh?/尚未保存/:/unsaved/);
   element('undoAction').onclick();
   assert.equal(filter().value,original.lsac.filterFile);
   assert.equal(button.textContent,label);
   assert.equal(button.disabled,false);
   assert.equal(element('save').disabled,true,'Undo restores an initially clean form');
   edit('lsac.filterFile','');
   answerDialog=()=>{throw Error('An empty draft does not need a replacement prompt');};
   await button.onclick();
   assert.equal(filter().value,installed);
   element('undoAction').onclick();
   assert.equal(filter().value,'');
   assert.equal(element('save').disabled,false,'Undo preserves earlier edits');
   await button.onclick();
   edit('lsac.filterFile','D:/Personal/custom.nbf');
   assert.equal(button.disabled,false);
   assert.equal(element('undoAction').hidden,true);
   assert.equal(element('result').textContent,'','Editing the matrix clears the stale built-in selection message');
   assert.equal(filter().value,'D:/Personal/custom.nbf');
   answerDialog=()=>true;
   element('rawConfig').listeners.input();
   assert.equal(button.disabled,true,'Pending raw JSON takes precedence over the form');
   await button.onclick();
   assert.equal(filter().value,'D:/Personal/custom.nbf');
   apply({...original,lsac:{...original.lsac,enabled:false}});
   assert.equal(downmix(),null);
   apply(original);
   const replaced=downmix();
   edit('renderer','binaural');
   assert.equal(downmix(),null);
   await replaced.onclick();
   assert.equal(filter(),undefined,'A stale button cannot change the headphone draft');
  }
  setLanguage('en');
  await element('reload').onclick();
  const onlineFetch=globalThis.fetch;
  globalThis.fetch=(url,options)=>url.endsWith('/status')?Promise.reject(new TypeError('Offline')):onlineFetch(url,options);
  await nextPoll();
  assert.equal(downmix().disabled,true);
  await downmix().onclick();
  assert.equal(filter().value,original.lsac.filterFile);
  globalThis.fetch=onlineFetch;
  await nextPoll();
  assert.equal(downmix().disabled,false);
  assert.deepEqual({saves,liveApplies},beforeSelection,'Choosing a built-in matrix never writes or applies settings');
  assert.deepEqual(playback,original);
  await downmix().onclick();
  assert.deepEqual(playback,original);
  await submit();
  assert.equal(saves,beforeSelection.saves+1);
  assert.equal(playback.lsac.filterFile,installed);
  assert.equal(playback.stereoDownmixFilter,undefined,'A suggestion is never persisted as a new setting');
  await element('reload').onclick();
  assert.equal(downmix().disabled,true);
  assert.equal(filter().value,installed);
  edit('lsac.filterFile',original.lsac.filterFile);
  await submit();
  assert.equal(playback.lsac.filterFile,original.lsac.filterFile);
  delete formDefaults.stereoDownmixFilter;
  console.log('PASS optional stereo downmix draft, confirmation, undo, manual edits, offline and renderer isolation');
  for(const lang of ['en','zh']){
   setLanguage(lang);
   const zh=lang==='zh';
   const headphones=zh?/耳机双耳渲染/:/Binaural headphones/;
   apply(original);
   assert.match(filter().attrs['aria-describedby'],/lsacFilterGuide/);
   assert.match(note().textContent,/48 kHz.*7\.1\.4 → 2\.0.*NSPNBF01.*\.nbf/);
   assert.match(note().textContent,headphones);
   assert.match(note().textContent,/WAV/);
   filter().value='D:/filters/reverb.WaV ';
   filter().listeners.input();
   assert.equal(note().className,'field-warning');
   assert.match(note().textContent,/WAV.*NSPNBF01/);
   assert.match(note().textContent,headphones);
   assert.equal(filter().attrs['aria-invalid'],undefined,'A suffix alone cannot prove invalid file contents');
   edit('renderer','lira');
   assert.equal(input('sourcePolicy').value,'fixed');
   assert.equal(input('sourcePolicy').children.find(o=>o.value==='unified').disabled,true);
   assert.equal(input('sourceStream').value,'0');
   assert.equal(note().className,'field-warning','LIRA also uses the active LSAC matrix');
   edit('lsac.filterFile','D:/filters/renamed.nbf');
   assert.notEqual(note().className,'field-warning');
   // A .nbf suffix is not proof either. Show actual backend validation on
   // the editable field, including migrated legacy paths.
   for(const [error,field] of [['LsacFilterInvalid','lsac.filterFile'],['LsacFilterUnavailable','notebookFilterFile']]){
    nextPutError={error,field};
    await submit();
    assert.equal(nextPutError,null);
    assert.equal(focusedElement,filter());
    assert.equal(filter().attrs['aria-invalid'],'true');
    assert.match(filter().attrs['aria-describedby'],/lsacFilterGuide/);
    assert.match(element('result').textContent,headphones);
    assert.match(element('result').textContent,error==='LsacFilterInvalid'?/NSPNBF01.*WAV/:zh?/读取权限/:/read permissions/);
   }
   edit('lsac.filterFile','D:/filters/room.wav');
   assert.equal(filter().attrs['aria-invalid'],undefined);
   edit('renderer','binaural');
   assert.equal(filter(),undefined);
   const before=saves;
   await submit();
   assert.equal(saves,before+1,'An inactive speaker filter must not block headphone settings');
   assert.equal(playback.renderer,'binaural');
   assert.equal(playback.lsac?.enabled,false);
  }
  setLanguage('en');
  playback=original;
  await element('reload').onclick();
  console.log('PASS LSAC matrix guidance, WAV warning, LIRA source selection and inactive speaker filter isolation');
 }
 element('rawConfig').value=JSON.stringify({...playback,outputLayout:'2.0',lsac:null,notebookFilterFile:'D:/filters/notebook.nbf',outputProcessing:{trim:[0.82,0.91],delayFrames:[4,7]}});
 element('rawConfig').listeners.input();await element('fromJson').onclick();
 assert.equal(input('lsac.trim.0').value,'0.82');assert.equal(input('lsac.trim.1').value,'0.91');
 assert.equal(input('lsac.delayFrames.0').value,'4');assert.equal(input('lsac.delayFrames.1').value,'7');
 assert.ok(input('lsac.virtualBass.enabled'));assert.equal(input('lsac.virtualBass.amount').value,'0.18');
 input('lsac.virtualBass.enabled').checked=true;input('lsac.virtualBass.amount').value='0.2';
 await element('configForm').listeners.submit({preventDefault(){}});
 assert.equal(playback.lsac.virtualBass.enabled,true);assert.equal(playback.lsac.virtualBass.amount,0.2);assert.equal(playback.lsac.virtualBass.highpassHz,130);
 // Disposable 7.1.4 ASIO calibration + reversed routing: in-memory toggle and save/reload roundtrip.
 const trims12=Array.from({length:12},(_,i)=>Number((0.75+i*0.02).toFixed(2)));
 const delays12=Array.from({length:12},(_,i)=>i*3+1);
 const reversed12=Array.from({length:12},(_,i)=>11-i);
 element('rawConfig').value=JSON.stringify({
  renderer:'roar',mode:'olr',outputBackend:'asio',outputLayout:'7.1.4',
  bridgeDll:'D:/bridge.dll',asioDll:'D:/asio.dll',rendererDll:'D:/lira.dll',driver:'asio:{fixture}',
  channelOrder:'dvs-speakers',sampleRate:48000,master:1,
  outputProcessing:{bypass:false,trim:trims12,delayFrames:delays12,limiter:{enabled:false,ceiling:1,releaseMs:50,lookaheadFrames:0}},
  routing:{physicalChannels:reversed12},
  positionMapping:{mode:'scaled',reference:2.5},
  roarCustomLayout:{version:1,measurementFile:'D:/measure.json'},
  wasapi:{dllPath:'D:/NSP.WasapiOutput.dll',endpointId:'{0.0.0.00000000}.{77b2c5f3-cf42-4d93-8770-8528e102135e}',mode:'shared',periodFrames:480},
  lsac:{enabled:false,filterFile:'D:/filters/notebook.nbf'}
 });
 element('rawConfig').listeners.input();await element('fromJson').onclick();
 // In-memory toggle: asio -> wasapi -> asio without saving.
 input('outputBackend').value='wasapi';input('outputBackend').listeners.change();
 assert.ok(input('lsac.trim.0'));assert.equal(input('lsac.trim.0').value,'1');
 assert.equal(input('outputProcessing.trim.0'),undefined);
 input('outputBackend').value='asio';input('outputBackend').listeners.change();
 for(let i=0;i<12;i++){
  assert.equal(Number(input(`outputProcessing.trim.${i}`).value),trims12[i]);
  assert.equal(Number(input(`outputProcessing.delayFrames.${i}`).value),delays12[i]);
  assert.equal(Number(input(`routing.physicalChannels.${i}`).value),reversed12[i]+1);
 }
 assert.equal(input('channelOrder').value,'dvs-speakers');
 // Renderer toggle: roar -> lira -> roar without saving preserves positionMapping and roarCustomLayout (in model JSON without rendering 6DoF fieldset).
 input('renderer').value='lira';input('renderer').listeners.change();
 assert.equal(input('positionMapping.reference'),undefined);
 assert.equal(input('roarCustomLayout.measurementFile'),undefined);
 input('renderer').value='roar';input('renderer').listeners.change();
 assert.equal(input('positionMapping.reference').value,'2.5');
 assert.equal(input('roarCustomLayout.measurementFile'),undefined);
 // Save + reload roundtrip: asio -> wasapi (save + reload) -> asio (save + reload).
 await element('configForm').listeners.submit({preventDefault(){}});
 assert.deepEqual(playback.roarCustomLayout,{version:1,measurementFile:'D:/measure.json'});
 input('outputBackend').value='wasapi';input('outputBackend').listeners.change();
 input('lsac.trim.0').value='0.65';input('lsac.delayFrames.1').value='9';
 await element('configForm').listeners.submit({preventDefault(){}});
 await element('reload').onclick();
 assert.equal(input('lsac.trim.0').value,'0.65');assert.equal(input('lsac.delayFrames.1').value,'9');
 assert.deepEqual(playback.outputProcessing.trim,trims12);
 assert.deepEqual(playback.outputProcessing.delayFrames,delays12);
 assert.deepEqual(playback.routing.physicalChannels,reversed12);
 input('outputBackend').value='asio';input('outputBackend').listeners.change();
 await element('configForm').listeners.submit({preventDefault(){}});
 await element('reload').onclick();
 assert.deepEqual(playback.outputProcessing.trim,trims12);
 assert.deepEqual(playback.outputProcessing.delayFrames,delays12);
 assert.deepEqual(playback.routing.physicalChannels,reversed12);
 assert.equal(playback.channelOrder,'dvs-speakers');
 assert.deepEqual(playback.lsac.trim,[0.65,1]);
 assert.deepEqual(playback.lsac.delayFrames,[0,9]);
 // Non-7.1.4 layouts (5.1.2 and 9.1.6): preserve original layout, calibration, and routing across WASAPI save/reload roundtrip.
 for(const [layout,count,editedIndex] of [['5.1.2',8,7],['9.1.6',16,14]]){
  const trims=Array.from({length:count},(_,i)=>Number((0.72+i*0.015).toFixed(3)));
  const delays=Array.from({length:count},(_,i)=>i*2+3);
  const routing=Array.from({length:count},(_,i)=>count-1-i);
  element('rawConfig').value=JSON.stringify({
   renderer:'roar',mode:'olr',outputBackend:'asio',outputLayout:layout,
   driver:'asio:{fixture}',
   channelOrder:'olr',sampleRate:48000,master:1,
   outputProcessing:{bypass:false,trim:trims,delayFrames:delays,limiter:{enabled:false,ceiling:1,releaseMs:50,lookaheadFrames:0}},
   routing:{physicalChannels:routing},
   wasapi:{endpointId:'{0.0.0.00000000}.{77b2c5f3-cf42-4d93-8770-8528e102135e}',mode:'shared',periodFrames:480},
   lsac:{enabled:false,filterFile:'D:/filters/notebook.nbf'}
  });
  element('rawConfig').listeners.input();await element('fromJson').onclick();
  assert.equal(input('outputLayout').value,layout);
  assert.ok(input(`outputProcessing.trim.${count-1}`));
  assert.equal(input(`outputProcessing.trim.${count}`),undefined);
  trims[editedIndex]=0.68;
  input(`outputProcessing.trim.${editedIndex}`).value='0.68';
  input(`outputProcessing.trim.${editedIndex}`).listeners.input();
  await element('configForm').listeners.submit({preventDefault(){}});
  assert.equal(playback.outputLayout,layout);
  assert.equal(playback.outputProcessing.trim[editedIndex],0.68);
  // Switch to WASAPI, edit stereo calibration, save, and reload.
  input('outputBackend').value='wasapi';input('outputBackend').listeners.change();
  assert.equal(input('outputLayout').value,'7.1.4');
  assert.ok(input('lsac.trim.0'));assert.equal(input('outputProcessing.trim.0'),undefined);
  input('lsac.trim.0').value='0.77';input('lsac.delayFrames.1').value='6';
  await element('configForm').listeners.submit({preventDefault(){}});
  assert.equal(playback.outputBackend,'wasapi');
  assert.equal(playback.outputLayout,'7.1.4');
  assert.equal(playback.preservedOutputLayout,layout);
  assert.deepEqual(playback.outputProcessing.trim,trims);
  assert.deepEqual(playback.outputProcessing.delayFrames,delays);
  assert.deepEqual(playback.routing.physicalChannels,routing);
  const wasapiValidated=validatePlayback(playback);
  if(wasapiValidated){
   assert.equal(wasapiValidated.outputLayout,'7.1.4');
   assert.equal(wasapiValidated.deviceOutputLayout,'2.0');
   assert.equal(wasapiValidated.sourceChannels,2);
   assertResolvedInstallModule(wasapiValidated.playback.bridgeDll,'build/nsp-product/runtime/release/nsp_croksor.dll');
   assertResolvedInstallModule(wasapiValidated.playback.wasapi.dllPath,'build/audio-backends/wasapi-exclusive-v1/NSP.WasapiOutput.dll');
   assert.equal(wasapiValidated.playback.asioDll,'');
   assert.equal(wasapiValidated.playback.rendererDll,'');
  }
  await element('reload').onclick();
  assert.equal(input('lsac.trim.0').value,'0.77');assert.equal(input('lsac.delayFrames.1').value,'6');
  // Switch back to ASIO, verify restored layout & form rows, save, reload, and run validate-playback.
  input('outputBackend').value='asio';input('outputBackend').listeners.change();
  assert.equal(input('outputLayout').value,layout);
  assert.ok(input(`outputProcessing.trim.${count-1}`));
  assert.equal(input(`outputProcessing.trim.${count}`),undefined);
  for(let i=0;i<count;i++){
   assert.equal(Number(input(`outputProcessing.trim.${i}`).value),trims[i]);
   assert.equal(Number(input(`outputProcessing.delayFrames.${i}`).value),delays[i]);
   assert.equal(Number(input(`routing.physicalChannels.${i}`).value),routing[i]+1);
  }
  await element('configForm').listeners.submit({preventDefault(){}});
  assert.equal(playback.outputBackend,'asio');
  assert.equal(playback.outputLayout,layout);
  assert.equal(playback.preservedOutputLayout,undefined);
  assert.deepEqual(playback.outputProcessing.trim,trims);
  assert.deepEqual(playback.outputProcessing.delayFrames,delays);
  assert.deepEqual(playback.routing.physicalChannels,routing);
  assert.deepEqual(playback.lsac.trim,[0.77,1]);
  assert.deepEqual(playback.lsac.delayFrames,[0,6]);
  const asioValidated=validatePlayback(playback);
  if(asioValidated){
   assert.equal(asioValidated.outputLayout,layout);
   assert.equal(asioValidated.deviceOutputLayout,layout);
   assert.equal(asioValidated.sourceChannels,count);
   assert.deepEqual(asioValidated.effectiveOutputProcessing.trim,trims);
   assert.deepEqual(asioValidated.effectiveOutputProcessing.delayFrames,delays);
   assert.deepEqual(asioValidated.physicalChannelIndices,routing);
   assertResolvedInstallModule(asioValidated.playback.bridgeDll,'build/nsp-product/runtime/release/nsp_croksor.dll');
   assertResolvedInstallModule(asioValidated.playback.asioDll,'build/backend-relocation-20261022/asio/NSP.AsioOutput.dll');
   assert.equal(playback.wasapi.dllPath,'');
   assert.equal(asioValidated.playback.wasapi,null);
   assert.equal(asioValidated.playback.rendererDll,'');
  }
  await element('reload').onclick();
  assert.equal(input('outputLayout').value,layout);
  assert.equal(Number(input(`outputProcessing.trim.${editedIndex}`).value),0.68);
 }
 // Offline clean form disables the single primary save button in Save for Next Restart mode.
 assert.equal(element('save').hidden,false);
 assert.equal(element('save').disabled,true);
 assert.equal(element('save').dataset.mode,'restart');
 assert.equal(element('save').textContent,'Save for Next Restart');
 input('master').value='0.82';input('master').listeners.input();
 assert.equal(element('save').disabled,false);
 const savesBeforeOffline=saves;
 await element('save').onclick();
 assert.equal(saves,savesBeforeOffline+1);assert.equal(playback.master,0.82);
 assert.equal(element('dirtyState').textContent,'Saved. Restart the session to apply.');
 assert.equal(element('save').disabled,true);
 // Switch to backend tab: clean form keeps Save for Next Restart disabled, Config version is read-only metadata, and saving preserves version: 1.
 await element('backendTab').onclick();
 assert.equal(input('version'),undefined,'Backend defaults must not expose an editable Config version input');
 assert.ok(input('spatialFormat')&&input('fullTiming'));
 assert.equal(input('master'),undefined);
 assert.equal(element('save').hidden,false);
 assert.equal(element('save').disabled,true);
 assert.equal(element('save').dataset.mode,'restart');
 assert.equal(element('save').textContent,'Save for Next Restart');
 assert.equal(element('fields').querySelector('[data-schema-version]')?.textContent,'Schema v1 · Read-only');
 assert.equal(element('schemaVersionMeta').hidden,false);
 assert.equal(element('schemaVersionMeta').textContent,'Schema v1 · Read-only');
 input('fullTiming').checked=true;input('fullTiming').listeners.change();
 await element('configForm').listeners.submit({preventDefault(){}});
 assert.equal(backendConfig.version,1,'Saving Backend defaults must preserve version: 1');
 assert.equal(backendConfig.fullTiming,true);
 input('fullTiming').checked=false;input('fullTiming').listeners.change();
 await element('configForm').listeners.submit({preventDefault(){}});
 assert.equal(backendConfig.version,1);
 assert.equal(element('save').disabled,true);
 assert.equal(element('playbackTab').attrs['aria-pressed'],'false');
 assert.equal(element('backendTab').attrs['aria-pressed'],'true');
 // Switch back to playback tab with a running session and test pending, consecutive, failed, and confirmed live apply.
 sessionState='running';activeConfigurationRevision=currentRevision;pendingConfigurationRevision=null;dspReloadError=null;
 await nextPoll();
 await element('playbackTab').onclick();
 assert.equal(element('save').hidden,false);
 assert.equal(element('save').disabled,true);
 assert.equal(element('save').dataset.mode,'live');
 assert.equal(element('save').textContent,'Apply Live');
 const priorActiveRev=activeConfigurationRevision;
 // Pending live apply must NOT mark the unconfirmed revision as synced/active.
 liveApplyMode='pending';
 input('master').value='0.88';input('master').listeners.input();
 assert.equal(element('save').disabled,false);
 await element('save').onclick();
 assert.equal(liveApplies,1);assert.equal(playback.master,0.88);
 assert.equal(activeConfigurationRevision,priorActiveRev);
 const firstPendingRev=pendingConfigurationRevision;
 assert.equal(firstPendingRev,currentRevision);
 assert.equal(element('dirtyState').dataset.tone,'pending');
 assert.equal(element('sessionRevision').dataset.state,'pending');
 // Consecutive pending save advances pendingConfigurationRevision without promoting priorActiveRev.
 input('master').value='0.86';input('master').listeners.input();
 await element('save').onclick();
 assert.equal(liveApplies,2);assert.equal(playback.master,0.86);
 assert.equal(activeConfigurationRevision,priorActiveRev);
 assert.notEqual(pendingConfigurationRevision,firstPendingRev);
 assert.equal(pendingConfigurationRevision,currentRevision);
 assert.equal(element('dirtyState').dataset.tone,'pending');
 assert.equal(element('sessionRevision').dataset.state,'pending');
 // Failed live apply must surface error and keep prior active revision.
 liveApplyMode='failed';
 input('master').value='0.85';input('master').listeners.input();
 await element('save').onclick();
 assert.equal(liveApplies,3);assert.equal(activeConfigurationRevision,priorActiveRev);
 assert.equal(element('dirtyState').dataset.tone,'warn');
 assert.equal(element('sessionRevision').dataset.state,'drift');
 assert.equal(element('result').dataset.error,'true');
 // Confirmed live apply updates activeConfigurationRevision and transitions to synced.
 liveApplyMode='applied';
 input('master').value='0.91';input('master').listeners.input();
 await element('save').onclick();
 assert.equal(liveApplies,4);assert.equal(playback.master,0.91);
 assert.equal(element('dirtyState').textContent,'Applied live to active session');
 assert.equal(element('sessionRevision').dataset.state,'synced');
 // Structural edit while running: switching ASIO (9.1.6) -> WASAPI switches primary button to Save for Next Restart with inline guidance.
 input('outputBackend').value='wasapi';input('outputBackend').listeners.change();
 assert.equal(element('save').dataset.structural,'true');
 assert.equal(element('save').dataset.mode,'restart');
 assert.equal(element('save').textContent,'Save for Next Restart');
 assert.equal(element('save').disabled,false);
 assert.equal(element('save').attrs.title,undefined);
 assert.equal(element('dirtyState').dataset.tone,'warn');
 assert.equal(element('dirtyState').textContent,'Structural changes apply on next session restart');
 // Switching to AoIP while running also keeps primary button in Save for Next Restart mode.
 input('outputBackend').value='aoip';input('outputBackend').listeners.change();
 assert.equal(element('save').dataset.structural,'true');
 assert.equal(element('save').dataset.mode,'restart');
 assert.equal(element('save').disabled,false);
 // Running WASAPI session with preservedOutputLayout ('5.1.2'): switching back to ASIO is still a structural change.
 playback={...playback,outputBackend:'wasapi',outputLayout:'7.1.4',preservedOutputLayout:'5.1.2',outputProcessing:{bypass:false,trim:Array(8).fill(1),delayFrames:Array(8).fill(0),limiter:{enabled:false,ceiling:1,releaseMs:50,lookaheadFrames:0}},routing:{physicalChannels:Array.from({length:8},(_,i)=>i)},lsac:{enabled:true,filterFile:'D:/filters/notebook.nbf',trim:[1,1],delayFrames:[0,0]}};
 currentRevision='fixture-revision-wasapi-preserved';
 activeConfigurationRevision=currentRevision;pendingConfigurationRevision=null;dspReloadError=null;
 await nextPoll();
 await element('reload').onclick();
 assert.equal(element('save').disabled,true);
 assert.equal(element('save').dataset.structural,'false');
 assert.equal(element('save').dataset.mode,'live');
 input('outputBackend').value='asio';input('outputBackend').listeners.change();
 assert.equal(input('outputLayout').value,'5.1.2');
 assert.equal(element('save').dataset.structural,'true');
 assert.equal(element('save').dataset.mode,'restart');
 assert.equal(element('save').disabled,false);
 assert.equal(element('dirtyState').dataset.tone,'warn');
 // Verify progressive disclosure structure, ASIO driver display names, runtime summary, and structured error handling.
 const topChildren=element('fields').children;
 assert.ok(topChildren[0].className.includes('eq-section'),'Parametric EQ opens the playback workspace');
 assert.equal(topChildren[1].dataset.section,'calibration','Channel calibration follows the EQ graph in tab order');
 const topLevelFieldsets=topChildren.filter(c=>c.tag==='fieldset');
 assert.ok(topLevelFieldsets.length>=4,'EQ, master volume, output and speaker layout are always exposed');
 const topLevelPaths=topLevelFieldsets.flatMap(fs=>fs.querySelectorAll('[data-path]').map(el=>el.dataset.path));
 assert.ok(topLevelPaths.includes('outputBackend'));
 assert.ok(topLevelPaths.includes('driver'));
 assert.ok(topLevelPaths.includes('outputLayout'));
 assert.ok(topLevelPaths.includes('master'));
 for(const hiddenPath of ['bridgeDll','asioDll','rendererDll','recording.pcm','recording.rawStreamStats','recording.telemetrySnapshots','unifiedSlotProfile','unifiedPrimaryPolicy','roarCustomLayout.measurementFile']){
  assert.ok(!topLevelPaths.includes(hiddenPath),`${hiddenPath} must not appear outside collapsed disclosures`);
 }
 const disclosures=topChildren.filter(c=>c.tag==='details');
 assert.ok(disclosures.length>=3);
 assert.ok(disclosures.filter(d=>d.dataset.section!=='calibration').every(d=>d.open===false),'All advanced disclosures start collapsed');
 assert.equal(disclosures.find(d=>d.dataset.section==='calibration').open,false,'Manual calibration collapse survives a re-render');
 // Human-readable ASIO driver name in <select> while keeping asio:{CLSID} value.
 const driverSelect=input('driver');
 assert.equal(driverSelect.tag,'select');
 const driverOpt=driverSelect.children.find(o=>o.value==='asio:{fixture}');
 assert.ok(driverOpt);
 assert.equal(driverOpt.textContent,'Fixture driver');
 // Structured runtime summary instead of raw JSON dump in #runtimeConfig.
 const runtimeItems=element('runtimeConfig').querySelectorAll('.runtime-item');
 assert.ok(runtimeItems.length>=4,'#runtimeConfig renders structured key-value items');
 assert.ok(!runtimeItems.some(item=>String(item.textContent||'').includes('{"')));
 assert.ok(element('runtimeRawJson').textContent.includes('"spatialFormat"'));
 // Structured validation error inside a collapsed disclosure auto-expands parent <details>, sets aria-invalid, renders .field-error, and focuses input.
 focusedElement=null;
 nextPutError={error:'DuplicatePhysicalChannel',field:'routing.physicalChannels.1',expected:'Unique 1-based physical channel per output slot'};
 await element('configForm').listeners.submit({preventDefault(){}});
 const badChannel=input('routing.physicalChannels.1');
 assert.equal(badChannel.attrs['aria-invalid'],'true');
 assert.ok(badChannel.parentElement.querySelector('.field-error'));
 assert.equal(focusedElement,badChannel);
 const routingDisclosure=disclosures.find(d=>d.dataset.section==='routing');
 assert.equal(routingDisclosure.open,true,'Parent disclosure auto-expands on validation error');
 // Editing the invalid field clears aria-invalid and inline error.
 badChannel.value='2';badChannel.listeners.input();
 assert.equal(badChannel.attrs['aria-invalid'],undefined);
 assert.equal(badChannel.attrs['aria-describedby'],undefined,'Clearing error with no helper removes aria-describedby');
 assert.equal(badChannel.parentElement.querySelector('.field-error'),null);
 // Preserved helper aria-describedby tokens survive applyValidationError and clearFieldError.
 badChannel.setAttribute('aria-describedby','customRoutingHint');
 nextPutError={error:'DuplicatePhysicalChannel',field:'routing.physicalChannels.1',expected:'Unique 1-based physical channel per output slot'};
 await element('configForm').listeners.submit({preventDefault(){}});
 assert.equal(badChannel.attrs['aria-describedby'],'customRoutingHint err-routing-physicalChannels-1','applyValidationError appends error ID without overwriting helper ID');
 badChannel.value='2';badChannel.listeners.input();
 assert.equal(badChannel.attrs['aria-describedby'],'customRoutingHint','clearFieldError removes only error ID and preserves helper ID');
 badChannel.removeAttribute('aria-describedby');
 // Narrow 320 px routing-field fixture: invalid routing.physicalChannels.0 clipped horizontally at x=372..480 inside .config-channels still scrolls inline into view even when vertically inside safe bounds.
 {
  const badChannel0=input('routing.physicalChannels.0');
  let routeWrap=badChannel0.parentElement;
  while(routeWrap&&!String(routeWrap.className||'').split(/\s+/).includes('config-channels'))routeWrap=routeWrap.parentElement;
  assert.ok(routeWrap,'routing.physicalChannels.0 must live inside .config-channels');
  const prevScrollTo=window.scrollTo;
  const prevMatchMedia=window.matchMedia;
  const prevInnerWidth=window.innerWidth;
  const prevInnerHeight=window.innerHeight;
  const prevScrollX=window.scrollX;
  const prevScrollY=window.scrollY;
  const prevWrapRect=routeWrap.getBoundingClientRect;
  const prevWrapScrollLeft=routeWrap.scrollLeft;
  const prevWrapScrollWidth=routeWrap.scrollWidth;
  const prevWrapClientWidth=routeWrap.clientWidth;
  const prevTargetRect=badChannel0.getBoundingClientRect;
  const prevFocus=badChannel0.focus;
  try{
   const scrollCalls=[];
   window.innerWidth=320;
   window.innerHeight=640;
   window.scrollX=0;
   window.scrollY=0;
   window.matchMedia=()=>({matches:true});
   window.scrollTo=opts=>{
    scrollCalls.push(opts);
    if(typeof opts?.left==='number')window.scrollX=opts.left;
    if(typeof opts?.top==='number')window.scrollY=opts.top;
   };
   routeWrap.scrollLeft=0;
   routeWrap.scrollWidth=520;
   routeWrap.clientWidth=296;
   routeWrap.getBoundingClientRect=()=>({left:12,right:308,top:140,bottom:420,width:296,height:280});
   badChannel0.getBoundingClientRect=()=>({
    left:372-routeWrap.scrollLeft,
    right:480-routeWrap.scrollLeft,
    top:200-window.scrollY,
    bottom:236-window.scrollY,
    width:108,
    height:36,
   });
   let focusOpts=null;
   badChannel0.focus=opts=>{focusOpts=opts;prevFocus.call(badChannel0,opts);};
   focusedElement=null;
   nextPutError={error:'DuplicatePhysicalChannel',field:'routing.physicalChannels.0',expected:'Unique 1-based physical channel per output slot'};
   await element('configForm').listeners.submit({preventDefault(){}});
   assert.equal(focusedElement,badChannel0,'Invalid routing.physicalChannels.0 receives focus');
   assert.deepEqual(focusOpts,{preventScroll:true});
   assert.ok(routeWrap.scrollLeft>0,'Routing table wrapper scrolls horizontally to reveal clipped control');
   const visibleRect=badChannel0.getBoundingClientRect();
   assert.ok(visibleRect.left>=12&&visibleRect.right<=308,`Expected routing.physicalChannels.0 within [12, 308], got [${visibleRect.left}, ${visibleRect.right}]`);
   assert.ok(visibleRect.left>=0&&visibleRect.right<=320,`Expected routing.physicalChannels.0 within 320px viewport, got [${visibleRect.left}, ${visibleRect.right}]`);
   assert.equal(scrollCalls.length,0,'Window does not scroll vertically when control is already within vertical safe bounds');
   // Also verify scrolling back left when the table was panned past the control.
   routeWrap.scrollLeft=224;
   badChannel0.getBoundingClientRect=()=>({
    left:160-routeWrap.scrollLeft,
    right:268-routeWrap.scrollLeft,
    top:200-window.scrollY,
    bottom:236-window.scrollY,
    width:108,
    height:36,
   });
   nextPutError={error:'DuplicatePhysicalChannel',field:'routing.physicalChannels.0',expected:'Unique 1-based physical channel per output slot'};
   await element('configForm').listeners.submit({preventDefault(){}});
   const scrolledBackRect=badChannel0.getBoundingClientRect();
   assert.ok(scrolledBackRect.left>=12&&scrolledBackRect.right<=308,`Expected control scrolled back into [12, 308], got [${scrolledBackRect.left}, ${scrolledBackRect.right}]`);
   badChannel0.value='1';badChannel0.listeners.input();
  }finally{
   if(prevScrollTo===undefined)delete window.scrollTo;else window.scrollTo=prevScrollTo;
   if(prevMatchMedia===undefined)delete window.matchMedia;else window.matchMedia=prevMatchMedia;
   if(prevInnerWidth===undefined)delete window.innerWidth;else window.innerWidth=prevInnerWidth;
   if(prevInnerHeight===undefined)delete window.innerHeight;else window.innerHeight=prevInnerHeight;
   if(prevScrollX===undefined)delete window.scrollX;else window.scrollX=prevScrollX;
   if(prevScrollY===undefined)delete window.scrollY;else window.scrollY=prevScrollY;
   if(prevWrapRect===undefined)delete routeWrap.getBoundingClientRect;else routeWrap.getBoundingClientRect=prevWrapRect;
   if(prevWrapScrollLeft===undefined)delete routeWrap.scrollLeft;else routeWrap.scrollLeft=prevWrapScrollLeft;
   if(prevWrapScrollWidth===undefined)delete routeWrap.scrollWidth;else routeWrap.scrollWidth=prevWrapScrollWidth;
   if(prevWrapClientWidth===undefined)delete routeWrap.clientWidth;else routeWrap.clientWidth=prevWrapClientWidth;
   if(prevTargetRect===undefined)delete badChannel0.getBoundingClientRect;else badChannel0.getBoundingClientRect=prevTargetRect;
   badChannel0.focus=prevFocus;
  }
 }
 // Load-time structured validationErrorDetail highlights and focuses the target field.
 focusedElement=null;
 nextGetValidationDetail={code:'AoipRequires48000',field:'sampleRate',expected:'48000'};
 await element('reload').onclick();
 const sampleRateInput=input('sampleRate');
 assert.equal(sampleRateInput.attrs['aria-invalid'],'true');
 assert.ok(sampleRateInput.parentElement.querySelector('.field-error'));
 assert.equal(focusedElement,sampleRateInput);
 // WASAPI exclusive periodFrames boundary contract: 127/1921 rejected with 128..1920 guidance; 128 and 143 accepted.
 input('outputBackend').value='wasapi';input('outputBackend').listeners.change();
 input('wasapi.mode').value='exclusive';input('wasapi.mode').listeners.change();
 const periodInput=input('wasapi.periodFrames');
 const periodHint=periodInput.parentElement.querySelector('small');
 assert.ok(periodHint&&periodHint.textContent.includes('128–1920')&&!periodHint.textContent.includes('144'));
 for(const badPeriod of [127,1921]){
  focusedElement=null;
  periodInput.value=String(badPeriod);periodInput.listeners.input();
  nextPutError={error:'InvalidWasapiPeriod',field:'wasapi.periodFrames',expected:'128..1920'};
  await element('configForm').listeners.submit({preventDefault(){}});
  assert.equal(periodInput.attrs['aria-invalid'],'true');
  const periodErr=periodInput.parentElement.querySelector('.field-error');
  assert.ok(periodErr&&periodErr.textContent.includes('128')&&periodErr.textContent.includes('1920')&&!periodErr.textContent.includes('128..1920')&&!periodErr.textContent.includes('144'));
  assert.equal(focusedElement,periodInput);
  if(process.env.NSP_SCHEDULER_TEST_EXE){
   assertValidatePlaybackError(
    {...playback,outputBackend:'wasapi',outputLayout:'7.1.4',sampleRate:48000,lsac:{enabled:true,filterFile:'D:/filters/notebook.nbf'},wasapi:{endpointId:'{0.0.0.00000000}.{77b2c5f3-cf42-4d93-8770-8528e102135e}',mode:'exclusive',periodFrames:badPeriod}},
    'InvalidWasapiPeriod'
   );
  }
 }
 for(const goodPeriod of [128,143]){
  periodInput.value=String(goodPeriod);periodInput.listeners.input();
  assert.equal(periodInput.attrs['aria-invalid'],undefined);
  assert.equal(periodInput.parentElement.querySelector('.field-error'),null);
  await element('configForm').listeners.submit({preventDefault(){}});
  assert.equal(playback.wasapi.periodFrames,goodPeriod);
  const checked=validatePlayback(playback);
  if(checked){
   assert.equal(checked.valid,true);
   assertResolvedInstallModule(checked.playback.bridgeDll,'build/nsp-product/runtime/release/nsp_croksor.dll');
   assertResolvedInstallModule(checked.playback.wasapi.dllPath,'build/audio-backends/wasapi-exclusive-v1/NSP.WasapiOutput.dll');
   assert.equal(checked.playback.wasapi.periodFrames,goodPeriod);
  }
 }
 if(process.env.NSP_SCHEDULER_TEST_EXE){
  assertValidatePlaybackError({...playback,bridgeDll:'D:/bridge.dll'},'UntrustedModulePath');
  assert.equal(validatePlayback({...playback,asioDll:'D:/asio.dll'}).playback.asioDll,'');
  assertValidatePlaybackError({...playback,outputBackend:'asio',driver:'asio:{fixture}',lsac:{enabled:false},asioDll:'D:/asio.dll'},'UntrustedModulePath');
  assertValidatePlaybackError({...playback,wasapi:{...playback.wasapi,dllPath:'D:/NSP.WasapiOutput.dll'}},'UntrustedModulePath');
 }
 // Preset Switcher Bar contract: Save As, Overwrite, live-compatible apply, A/B toggle, structural restart-required apply, Import, Export, Delete, and backend tab hiding.
 playback={renderer:'roar',mode:'olr',outputBackend:'asio',outputLayout:'7.1.4',bridgeDll:'D:/bridge.dll',asioDll:'D:/asio.dll',rendererDll:'D:/lira.dll',driver:'asio:{fixture}',channelOrder:'olr',sampleRate:48000,master:1,positionMapping:{mode:'scaled',reference:1},outputProcessing:{bypass:false,trim:Array(12).fill(1),delayFrames:Array(12).fill(0),limiter:{enabled:true,ceiling:0.99,releaseMs:50,lookaheadFrames:0}},routing:{physicalChannels:Array.from({length:12},(_,i)=>i)}};
 sessionState='running';currentRevision='fixture-preset-base';activeConfigurationRevision=currentRevision;pendingConfigurationRevision=null;dspReloadError=null;
 await element('reload').onclick();
 input('master').value='1';input('master').listeners.input();
 await element('configForm').listeners.submit({preventDefault(){}});
 await nextPoll();
 await element('reload').onclick();
 assert.equal(element('presetBar').hidden,false);
 assert.equal(element('applyPreset').disabled,true);
 assert.equal(element('abTogglePreset').disabled,true);
 // Save As disclosure: Cancel, Escape, and Save restore focus and aria-expanded="false" on #savePresetAs.
 element('savePresetAs').onclick();
 assert.equal(element('savePresetInline').hidden,false);
 assert.equal(element('savePresetAs').attrs['aria-expanded'],'true');
 assert.equal(focusedElement,element('presetNameInput'));
 element('cancelSavePreset').onclick();
 assert.equal(element('savePresetInline').hidden,true);
 assert.equal(element('savePresetAs').attrs['aria-expanded'],'false');
 assert.equal(focusedElement,element('savePresetAs'));
 // Closing when already hidden does not steal focus.
 focusedElement=element('applyPreset');
 element('cancelSavePreset').onclick();
 assert.equal(focusedElement,element('applyPreset'));
 // Escape closes the inline form and restores focus and aria-expanded="false".
 element('savePresetAs').onclick();
 assert.equal(element('savePresetAs').attrs['aria-expanded'],'true');
 assert.equal(focusedElement,element('presetNameInput'));
 element('presetNameInput').listeners.keydown({key:'Escape'});
 assert.equal(element('savePresetInline').hidden,true);
 assert.equal(element('savePresetAs').attrs['aria-expanded'],'false');
 assert.equal(focusedElement,element('savePresetAs'));
 // Closing while #savePresetAs is disabled skips focus restoration.
 element('savePresetAs').onclick();
 element('savePresetAs').disabled=true;
 focusedElement=element('presetNameInput');
 element('cancelSavePreset').onclick();
 assert.equal(element('savePresetInline').hidden,true);
 assert.equal(element('savePresetAs').attrs['aria-expanded'],'false');
 assert.equal(focusedElement,element('presetNameInput'));
 element('savePresetAs').disabled=false;
 // Save As "Daytime 7.1.4" (input must start empty, never pre-filled with selected preset)
 element('savePresetAs').onclick();
 assert.equal(element('savePresetInline').hidden,false);
 assert.equal(element('savePresetAs').attrs['aria-expanded'],'true');
 assert.equal(element('presetNameInput').value,'');
 element('presetNameInput').value='Daytime 7.1.4';
 await element('confirmSavePreset').onclick();
 assert.equal(element('savePresetInline').hidden,true);
 assert.equal(element('savePresetAs').attrs['aria-expanded'],'false');
 assert.equal(focusedElement,element('savePresetAs'));
 assert.equal(presetStore.has('Daytime 7.1.4'),true);
 assert.equal(element('presetSelect').value,'Daytime 7.1.4');
 assert.equal(element('presetBar').dataset.empty,'false');
 assert.equal(element('applyPreset').disabled,false);
 // Unchanged status polls must not rebuild #presetSelect option elements.
 const presetSelectEl=element('presetSelect');
 const originalReplaceChildren=presetSelectEl.replaceChildren.bind(presetSelectEl);
 let presetSelectRebuilds=0;
 presetSelectEl.replaceChildren=(...args)=>{presetSelectRebuilds++;return originalReplaceChildren(...args);};
 const optionsBeforePoll=presetSelectEl.children.slice();
 await nextPoll();
 assert.equal(presetSelectRebuilds,0,'Unchanged poll must not call replaceChildren() on #presetSelect');
 assert.equal(presetSelectEl.children.length,optionsBeforePoll.length);
 for(let i=0;i<optionsBeforePoll.length;i++)assert.equal(presetSelectEl.children[i],optionsBeforePoll[i]);
 // Session state transitions must refresh #presetSelect option labels.
 sessionState='stopped';
 await nextPoll();
 assert.ok(presetSelectRebuilds>0,'Session stop must refresh #presetSelect option labels');
 assert.equal(presetSelectEl.children.find(o=>o.value==='Daytime 7.1.4').textContent,'Daytime 7.1.4');
 presetSelectRebuilds=0;
 await nextPoll();
 assert.equal(presetSelectRebuilds,0,'Unchanged stopped poll must not rebuild #presetSelect');
 sessionState='running';
 await nextPoll();
 assert.ok(presetSelectRebuilds>0,'Session start must refresh #presetSelect option labels');
 assert.equal(presetSelectEl.children.find(o=>o.value==='Daytime 7.1.4').textContent,'Daytime 7.1.4 (Live DSP)');
 // Language switches must refresh #presetSelect option labels without breaking poll stability.
 presetSelectRebuilds=0;
 setLanguage('zh');
 await nextPoll();
 assert.ok(presetSelectRebuilds>0,'Language change must refresh #presetSelect option labels');
 assert.equal(presetSelectEl.children.find(o=>o.value==='Daytime 7.1.4').textContent,'Daytime 7.1.4（实时 DSP）');
 presetSelectRebuilds=0;
 await nextPoll();
 assert.equal(presetSelectRebuilds,0,'Unchanged zh poll must not rebuild #presetSelect');
 setLanguage('en');
 await nextPoll();
 assert.equal(presetSelectEl.children.find(o=>o.value==='Daytime 7.1.4').textContent,'Daytime 7.1.4 (Live DSP)');
 presetSelectEl.replaceChildren=originalReplaceChildren;
 // Opening Save As again while "Daytime 7.1.4" is selected must still start empty.
 element('savePresetAs').onclick();
 assert.equal(element('presetNameInput').value,'');
 // Duplicate & case-only Save As collision must reject without overwriting when confirm is cancelled.
 input('master').value='0.65';input('master').listeners.input();
 input('outputProcessing.limiter.ceiling').value='0.85';input('outputProcessing.limiter.ceiling').listeners.input();
 answerDialog=()=>false;
 element('presetNameInput').value='daytime 7.1.4';
 await element('confirmSavePreset').onclick();
 assert.equal(presetStore.get('Daytime 7.1.4').config.master,1);
 assert.equal(element('savePresetInline').hidden,false);
 assert.equal(element('result').dataset.error,'true');
 answerDialog=()=>true;
 // Save As with a new unique name "Late-Night Limiter" succeeds.
 element('presetNameInput').value='Late-Night Limiter';
 await element('confirmSavePreset').onclick();
 assert.equal(presetStore.has('Late-Night Limiter'),true);
 // Cancellation when dirty or rawDirty: Apply and A/B must prompt and preserve unsaved edits when cancelled.
 const activationsBeforeCancel=presetActivations;
 answerDialog=()=>false;
 element('presetSelect').value='Daytime 7.1.4';element('presetSelect').listeners.change();
 await element('applyPreset').onclick();
 assert.equal(presetActivations,activationsBeforeCancel);
 assert.equal(input('master').value,'0.65');
 assert.equal(element('dirtyState').dataset.tone,'dirty');
 element('rawConfig').value='{"unsaved":true}';element('rawConfig').listeners.input();
 await element('applyPreset').onclick();
 assert.equal(presetActivations,activationsBeforeCancel);
 assert.equal(element('rawConfig').value,'{"unsaved":true}');
 answerDialog=()=>true;
 // Activate "Daytime 7.1.4" then "Late-Night Limiter" -> live-applied, enables A/B Toggle.
 element('presetSelect').value='Daytime 7.1.4';element('presetSelect').listeners.change();
 assert.equal(element('applyPreset').dataset.restartRequired,'false');
 await element('applyPreset').onclick();
 assert.equal(playback.master,1);
 assert.equal(element('dirtyState').dataset.tone,'live');
 element('presetSelect').value='Late-Night Limiter';element('presetSelect').listeners.change();
 await element('applyPreset').onclick();
 assert.equal(playback.master,0.65);
 assert.equal(element('abTogglePreset').disabled,false);
 assert.ok(element('abTogglePreset').textContent.includes('Daytime 7.1.4'));
 // A/B Toggle cancellation when dirty preserves edits and does not activate.
 input('master').value='0.55';input('master').listeners.input();
 const activationsBeforeAbCancel=presetActivations;
 answerDialog=()=>false;
 await element('abTogglePreset').onclick();
 assert.equal(presetActivations,activationsBeforeAbCancel);
 assert.equal(input('master').value,'0.55');
 assert.equal(element('dirtyState').dataset.tone,'dirty');
 answerDialog=()=>true;
 // A/B Toggle swaps back to "Daytime 7.1.4" and then back to "Late-Night Limiter" in one click each.
 await element('abTogglePreset').onclick();
 assert.equal(playback.master,1);
 assert.ok(element('abTogglePreset').textContent.includes('Late-Night Limiter'));
 await element('abTogglePreset').onclick();
 assert.equal(playback.master,0.65);
 // Stale revision on activation returns 409 RevisionConflict without clobbering working state.
 const savedRevBeforeStale=currentRevision;
 currentRevision='external-stale-revision';
 element('presetSelect').value='Daytime 7.1.4';element('presetSelect').listeners.change();
 await element('applyPreset').onclick();
 assert.equal(element('result').dataset.error,'true');
 assert.equal(input('master').value,'0.65');
 currentRevision=savedRevBeforeStale;
 // Delayed activation must not clobber newer edits made while the request is in flight,
 // and must advance the server revision baseline so an immediate Save succeeds.
 let releaseEditGate;
 holdNextActivation=new Promise(resolve=>{releaseEditGate=resolve;});
 element('presetSelect').value='Daytime 7.1.4';element('presetSelect').listeners.change();
 const delayedEditPromise=element('applyPreset').onclick();
 input('master').value='0.42';input('master').listeners.input();
 releaseEditGate();
 await delayedEditPromise;
 assert.equal(input('master').value,'0.42');
 assert.equal(element('dirtyState').dataset.tone,'dirty');
 await element('configForm').listeners.submit({preventDefault(){}});
 assert.equal(playback.master,0.42);
 assert.equal(element('dirtyState').dataset.tone,'live');
 // An unrelated external revision change after a delayed activation must still produce 409 on Save.
 let releaseConflictGate;
 holdNextActivation=new Promise(resolve=>{releaseConflictGate=resolve;});
 element('presetSelect').value='Late-Night Limiter';element('presetSelect').listeners.change();
 const delayedConflictPromise=element('applyPreset').onclick();
 input('master').value='0.39';input('master').listeners.input();
 releaseConflictGate();
 await delayedConflictPromise;
 assert.equal(input('master').value,'0.39');
 assert.equal(element('dirtyState').dataset.tone,'dirty');
 const revAfterDelayedActivation=currentRevision;
 currentRevision='unrelated-external-revision';
 await element('configForm').listeners.submit({preventDefault(){}});
 assert.equal(element('result').dataset.error,'true');
 assert.equal(playback.master,0.65);
 assert.equal(input('master').value,'0.39');
 assert.equal(element('dirtyState').dataset.tone,'dirty');
 currentRevision=revAfterDelayedActivation;
 // Delayed applyLive must also preserve newer edits while advancing the server baseline so immediate Save succeeds.
 await element('reload').onclick();
 let releaseLiveEditGate;
 holdNextLiveApply=new Promise(resolve=>{releaseLiveEditGate=resolve;});
 input('master').value='0.77';input('master').listeners.input();
 const delayedLivePromise=element('save').onclick();
 input('master').value='0.38';input('master').listeners.input();
 releaseLiveEditGate();
 await delayedLivePromise;
 assert.equal(playback.master,0.77);
 assert.equal(input('master').value,'0.38');
 assert.equal(element('dirtyState').dataset.tone,'dirty');
 await element('configForm').listeners.submit({preventDefault(){}});
 assert.equal(playback.master,0.38);
 assert.equal(element('dirtyState').dataset.tone,'live');
 // While typing, a same-session ACK can advance the revision but cannot
 // replace the focused draft or make its eventual commit stale.
 let releaseFocusedGate;
 holdNextLiveApply=new Promise(resolve=>{releaseFocusedGate=resolve;});
 const delayedFocused=element('save').onclick();
 const activeMaster=input('master');
 document.activeElement=activeMaster;
 activeMaster.listeners.focus();
 activeMaster.value='0.395';activeMaster.listeners.input();
 releaseFocusedGate();
 await delayedFocused;
 assert.equal(activeMaster.value,'0.395');
 activeMaster.listeners.blur();
 delete document.activeElement;
 await element('configForm').listeners.submit({preventDefault(){}});
 assert.equal(playback.master,0.395);
 // An ACK for another layout must not install its revision or reset the current form.
 let releaseLayoutGate;
 holdNextLiveApply=new Promise(resolve=>{releaseLayoutGate=resolve;});
 const beforeLayoutChange=element('revisionInfo').textContent;
 const delayedLayout=element('save').onclick();
 input('outputLayout').value='5.1';input('outputLayout').listeners.change();
 releaseLayoutGate();
 await delayedLayout;
 assert.equal(input('outputLayout').value,'5.1');
 assert.equal(element('revisionInfo').textContent,beforeLayoutChange);
 await element('reload').onclick();
 // Delayed applyLive must not clobber the Backend tab or its revision baseline if the user switches tabs while in flight.
 let releaseLiveTabGate;
 holdNextLiveApply=new Promise(resolve=>{releaseLiveTabGate=resolve;});
 input('master').value='0.73';input('master').listeners.input();
 const delayedLiveTabPromise=element('save').onclick();
 await element('backendTab').onclick();
 releaseLiveTabGate();
 await delayedLiveTabPromise;
 assert.equal(element('presetBar').hidden,true);
 assert.equal(element('save').dataset.mode,'restart');
 assert.ok(input('fullTiming'));
 assert.equal(input('master'),undefined);
 assert.ok(element('revisionInfo').textContent.includes('fixture-revision'));
 // Delayed activation must not clobber the Backend tab or its revision baseline if the user switches tabs while it is in flight.
 await element('playbackTab').onclick();
 let releaseTabGate;
 holdNextActivation=new Promise(resolve=>{releaseTabGate=resolve;});
 element('presetSelect').value='Late-Night Limiter';element('presetSelect').listeners.change();
 const delayedTabPromise=element('applyPreset').onclick();
 await element('backendTab').onclick();
 releaseTabGate();
 await delayedTabPromise;
 assert.equal(element('presetBar').hidden,true);
 assert.equal(element('save').dataset.mode,'restart');
 assert.ok(input('fullTiming'));
 assert.equal(input('master'),undefined);
 assert.ok(element('revisionInfo').textContent.includes('fixture-revision'));
 // Return to playback tab and verify single polling chain across consecutive pending activations.
 await element('playbackTab').onclick();
 presetActivateMode='pending';
 element('presetSelect').value='Daytime 7.1.4';element('presetSelect').listeners.change();
 await element('applyPreset').onclick();
 assert.equal(element('dirtyState').dataset.tone,'pending');
 assert.equal(activeTimers.size,1,'Pending activation must reuse a single polling timer');
 element('presetSelect').value='Late-Night Limiter';element('presetSelect').listeners.change();
 await element('applyPreset').onclick();
 assert.equal(element('dirtyState').dataset.tone,'pending');
 assert.equal(activeTimers.size,1,'Consecutive pending activations must not spawn additional polling chains');
 presetActivateMode='applied';
 // Offline preset activation uses the savedOffline branch cleanly.
 sessionState='stopped';
 element('presetSelect').value='Daytime 7.1.4';element('presetSelect').listeners.change();
 await element('applyPreset').onclick();
 assert.equal(element('dirtyState').dataset.tone,'saved');
 assert.equal(element('dirtyState').textContent,'Saved; applies on next session start');
 assert.equal(element('result').dataset.error,'false');
 assert.equal(element('result').textContent,'Preset saved to playback.json; applies on next session start.');
 assert.equal(element('presetFeedback').dataset.tone,'live');
 assert.equal(element('presetFeedback').textContent,element('result').textContent);
 sessionState='running';activeConfigurationRevision=currentRevision;pendingConfigurationRevision=null;dspReloadError=null;
 // Stale pendingLive activation after tab switch still records activated preset and schedules a poll.
 let releasePendingTabGate;
 holdNextActivation=new Promise(resolve=>{releasePendingTabGate=resolve;});
 presetActivateMode='pending';
 element('presetSelect').value='Late-Night Limiter';element('presetSelect').listeners.change();
 const stalePendingTabPromise=element('applyPreset').onclick();
 await element('backendTab').onclick();
 activeTimers.clear();
 releasePendingTabGate();
 await stalePendingTabPromise;
 assert.equal(activeTimers.size,1,'Stale pendingLive response after tab switch must still schedule a poll');
 assert.equal(element('presetBar').hidden,true);
 assert.equal(element('presetFeedback').textContent,'','Stale preset activation after tab switch must not repopulate #presetFeedback');
 presetActivateMode='applied';
 await element('playbackTab').onclick();
 assert.ok(element('abTogglePreset').textContent.includes('Daytime 7.1.4'),'recordActivatedPreset must still run even when switching tabs mid-request');
 // applyLive with rawDirty surfaces applyRawFirst error and resets writeBusy without leaking into #presetFeedback.
 element('rawConfig').value='{"unsavedLive":true}';element('rawConfig').listeners.input();
 await element('save').onclick();
 assert.equal(element('result').dataset.error,'true');
 assert.equal(element('result').textContent,'Apply your JSON edits to the form before saving.');
 assert.equal(element('presetFeedback').textContent,'','applyLive validation error must remain global and not populate #presetFeedback');
 assert.equal(element('save').disabled,false);
 await element('reload').onclick();
 element('presetSelect').value='Late-Night Limiter';element('presetSelect').listeners.change();
 // Overwrite selected preset requires explicit confirmation and cancels when dismissed.
 focusedElement=element('overwritePreset');
 input('master').value='0.6';input('master').listeners.input();
 const beforeCancelMaster=presetStore.get('Late-Night Limiter').config.master;
 let seenOverwritePrompt='';
 answerDialog=text=>{seenOverwritePrompt=text;return false;};
 await element('overwritePreset').onclick();
 assert.ok(seenOverwritePrompt.includes('Late-Night Limiter'),'Overwrite confirmation prompt includes selected preset name');
 assert.equal(presetStore.get('Late-Night Limiter').config.master,beforeCancelMaster,'Dismissing overwrite dialog leaves preset untouched');
 answerDialog=()=>true;
 await element('overwritePreset').onclick();
 assert.equal(presetStore.get('Late-Night Limiter').config.master,0.6);
 assert.equal(focusedElement,element('overwritePreset'));
 // Duplicate/case-only Import must require explicit overwrite confirmation.
 answerDialog=()=>false;
 element('importPresetFile').files=[{name:'daytime 7.1.4.json',text:async()=>JSON.stringify({...playback,master:0.33})}];
 await element('importPresetFile').listeners.change({target:element('importPresetFile')});
 assert.equal(presetStore.get('Daytime 7.1.4').config.master,1);
 assert.equal(element('result').dataset.error,'true');
 answerDialog=()=>true;
 element('importPresetFile').files=[{name:'daytime 7.1.4.json',text:async()=>JSON.stringify({...playback,master:0.95})}];
 await element('importPresetFile').listeners.change({target:element('importPresetFile')});
 assert.equal(presetStore.get('Daytime 7.1.4').config.master,0.95);
 // Import a structurally different preset (different driver) -> marked as requiring session restart.
 const structuralJson=JSON.stringify({...playback,driver:'asio:{other-driver}',master:0.8});
 element('importPresetFile').files=[{name:'Studio Headphone.json',text:async()=>structuralJson}];
 await element('importPresetFile').listeners.change({target:element('importPresetFile')});
 assert.equal(presetStore.has('Studio Headphone'),true);
 assert.equal(element('presetSelect').value,'Studio Headphone');
 assert.equal(element('presetSelect').children.find(o=>o.value==='Daytime 7.1.4').textContent,'Daytime 7.1.4 (Live DSP)');
 assert.equal(element('presetSelect').children.find(o=>o.value==='Studio Headphone').textContent,'Studio Headphone (Requires session restart)');
 assert.equal(element('applyPreset').dataset.restartRequired,'true');
 assert.equal(element('applyPreset').textContent,'Save for Next Session');
 assert.equal(element('presetHint').dataset.tone,'warn');
 // Live reload failure preserves dynamic {error} parameter in EN.
 presetActivateMode='failed';
 element('presetSelect').value='Daytime 7.1.4';element('presetSelect').listeners.change();
 await element('applyPreset').onclick();
 assert.equal(element('result').dataset.error,'true');
 assert.equal(element('result').textContent,'Preset saved to playback.json, but live DSP reload failed: NoDspPipelineAvailable.');
 presetActivateMode='applied';
 // Activating structural preset writes playback.json and informs user to restart via Merula.
 element('presetSelect').value='Studio Headphone';element('presetSelect').listeners.change();
 await element('applyPreset').onclick();
 assert.equal(playback.driver,'asio:{other-driver}');
 assert.equal(element('dirtyState').dataset.tone,'warn');
 assert.ok(element('result').textContent.includes('Merula'));
 // Export & Delete preset.
 await element('exportPreset').onclick();
 assert.equal(element('result').dataset.error,'false');
 await element('deletePreset').onclick();
 assert.equal(presetStore.has('Studio Headphone'),false);
 // Backend tab hides Preset Switcher Bar.
 await element('backendTab').onclick();
 assert.equal(element('presetBar').hidden,true);
 // Verify Chinese (zh) language setting across configuration form and Preset Switcher Bar.
 setLanguage('zh');
 playback={renderer:'roar',mode:'olr',outputBackend:'asio',outputLayout:'7.1.4',bridgeDll:'D:/bridge.dll',asioDll:'D:/asio.dll',rendererDll:'D:/lira.dll',driver:'asio:{fixture}',channelOrder:'olr',sampleRate:48000,master:1,positionMapping:{mode:'scaled',reference:1},outputProcessing:{bypass:false,trim:Array(12).fill(1),delayFrames:Array(12).fill(0),limiter:{enabled:true,ceiling:0.99,releaseMs:50,lookaheadFrames:48}},routing:{physicalChannels:Array.from({length:12},(_,i)=>i)}};
 currentRevision='fixture-zh-base';activeConfigurationRevision=currentRevision;pendingConfigurationRevision=null;dspReloadError=null;
 await element('playbackTab').onclick();
 assert.ok(preview().textContent.startsWith('声道排列：L → R → C → LFE'));
 assert.ok(preview().textContent.includes('L → 第 1 路'));
 input('master').value='0.85';input('master').listeners.input();
 assert.equal(element('dirtyState').textContent,'有未保存修改');
 await element('configForm').listeners.submit({preventDefault(){}});
 assert.equal(element('dirtyState').textContent,'已实时应用到当前会话');
 // Re-import structural preset under zh and verify parameterized option labels, buttons, hints, A/B target, and status messages.
 element('importPresetFile').files=[{name:'Studio Headphone.json',text:async()=>structuralJson}];
 await element('importPresetFile').listeners.change({target:element('importPresetFile')});
 assert.equal(element('result').textContent,'预设已导入并保存。');
 assert.equal(element('presetSelect').children.find(o=>o.value==='Daytime 7.1.4').textContent,'Daytime 7.1.4（实时 DSP）');
 assert.equal(element('presetSelect').children.find(o=>o.value==='Studio Headphone').textContent,'Studio Headphone（需重启会话）');
 assert.equal(element('applyPreset').textContent,'保存供下次会话');
 assert.equal(element('presetHint').textContent,'所选预设包含结构性变更，将保存至 playback.json 供下次会话通过 Merula 重启生效。');
 element('presetSelect').value='Daytime 7.1.4';element('presetSelect').listeners.change();
 assert.equal(element('applyPreset').textContent,'应用预设');
 assert.equal(element('presetHint').textContent,'所选预设与当前运行会话兼容，可实时切换。');
 await element('applyPreset').onclick();
 assert.equal(element('dirtyState').textContent,'已实时应用到当前会话');
 assert.equal(element('result').textContent,'预设已实时应用到当前会话。');
 element('presetSelect').value='Late-Night Limiter';element('presetSelect').listeners.change();
 await element('applyPreset').onclick();
 assert.equal(element('abTogglePreset').textContent,'A/B 切换 (Daytime 7.1.4)');
 // Confirm prompt and live-reload failure preserve Chinese copy and dynamic {error} parameter.
 let lastConfirmPrompt='';
 answerDialog=msg=>{lastConfirmPrompt=msg;return false;};
 input('master').value='0.52';input('master').listeners.input();
 await element('abTogglePreset').onclick();
 assert.equal(lastConfirmPrompt,'放弃未保存的修改并应用所选预设？');
 answerDialog=()=>true;
 presetActivateMode='failed';
 await element('abTogglePreset').onclick();
 assert.equal(element('result').dataset.error,'true');
 assert.equal(element('result').textContent,'预设已保存至 playback.json，但实时 DSP 应用失败：NoDspPipelineAvailable。');
 presetActivateMode='applied';
 element('presetSelect').value='Studio Headphone';element('presetSelect').listeners.change();
 await element('applyPreset').onclick();
 assert.equal(element('dirtyState').textContent,'预设已保存，需通过 Merula 重启会话生效');
 assert.equal(element('result').textContent,'所选预设包含结构性变更，已保存至 playback.json，请通过 Merula 重启会话后生效。');

 // WASAPI live calibration & native endpoint picker (EN + ZH).
 setLanguage('en');
 const speakerId='{0.0.0.00000000}.{77b2c5f3-cf42-4d93-8770-8528e102135e}';
 const cableId='{0.0.0.00000000}.{aae198db-ab16-4130-aa7d-095c64105833}';
 const usbDacId='{0.0.0.00000000}.{33333333-4444-5555-6666-777777777777}';
 const disconnectedId='{0.0.0.00000000}.{99999999-8888-7777-6666-555555555555}';
 sessionState='stopped';
 await nextPoll();
 sessionState='running';
 playback={
  renderer:'roar',mode:'olr',outputBackend:'wasapi',outputLayout:'7.1.4',sourcePolicy:'fixed',sourceStream:0,
  bridgeDll:'D:/bridge.dll',rendererDll:'D:/lira.dll',sampleRate:48000,master:1,drainTimeoutMs:200,
  mediaFoundation:{enabled:false},positionMapping:{mode:'scaled',reference:1},
  recording:{rawStreamStats:false,pcm:false,telemetrySnapshots:false},
  wasapi:{dllPath:'D:/NSP.WasapiOutput.dll',endpointId:speakerId,mode:'shared',periodFrames:480},
  lsac:{enabled:true,filterFile:'D:/filters/notebook.nbf',gain:1,trim:[1,1],delayFrames:[0,0],limiter:{enabled:true,ceiling:0.99,releaseMs:50,lookaheadFrames:48},virtualBass:{enabled:false,amount:0.18,highpassHz:130}},
  pcmCapture:{enabled:true,inputEndpointId:cableId,sourcePid:0,captureDll:'D:/capture.dll',ingressDll:'D:/ingress.dll'}
 };
 currentRevision='wasapi-live-base';activeConfigurationRevision=currentRevision;pendingConfigurationRevision=null;dspReloadError=null;
 await nextPoll();
 await element('playbackTab').onclick();
 const endpointSelect=path=>element('fields').querySelectorAll('select').find(s=>s.dataset.endpointSelect===path);
 const endpointRefresh=path=>element('fields').querySelectorAll('button').find(b=>b.dataset.endpointRefresh===path);
 const endpointWarning=path=>input(path)?.parentElement?.querySelector('.field-warning');
 const wasapiHint=()=>input('wasapi.endpointId').parentElement.querySelector('small').textContent;
 assert.match(wasapiHint(),/Windows stereo mix/);
 assert.doesNotMatch(wasapiHint(),/48\s*kHz|48000/i,'the shared endpoint hint must not imply a fixed device rate');
 assert.equal(endpointSelect('wasapi.endpointId').value,speakerId);
 assert.equal(endpointSelect('wasapi.endpointId').children.find(o=>o.value===speakerId).textContent,'Speakers (Realtek High Definition Audio) · Default');
 assert.equal(input('wasapi.endpointId').hidden,true);
 // Live WASAPI calibration edits keep Save & Apply Live enabled and apply via POST /api/web/dsp/apply.
 input('lsac.trim.0').value='0.85';input('lsac.trim.0').listeners.input();
 input('lsac.delayFrames.0').value='12';input('lsac.delayFrames.0').listeners.input();
 assert.equal(input('lsac.trim.0').dataset.modified,'true');
 assert.equal(input('lsac.delayFrames.0').dataset.modified,'true');
 assert.equal(element('save').dataset.structural,'false');
 assert.equal(element('save').dataset.mode,'live');
 assert.equal(element('save').disabled,false);
 const liveAppliesBeforeWasapi=liveApplies;
 await element('save').onclick();
 assert.equal(liveApplies,liveAppliesBeforeWasapi+1);
 assert.deepEqual(playback.lsac.trim,[0.85,1]);
 assert.deepEqual(playback.lsac.delayFrames,[12,0]);
 assert.equal(input('lsac.trim.0').dataset.modified,undefined);
 // Structural WASAPI edits switch primary button to Save for Next Restart while session is running.
 endpointSelect('wasapi.endpointId').value=usbDacId;endpointSelect('wasapi.endpointId').listeners.change();
 assert.equal(input('wasapi.endpointId').value,usbDacId);
 assert.equal(element('save').dataset.structural,'true');
 assert.equal(element('save').dataset.mode,'restart');
 assert.equal(element('save').disabled,false);
 // Revert endpoint and verify Refresh updates device list without clobbering dirty edits.
 endpointSelect('wasapi.endpointId').value=speakerId;endpointSelect('wasapi.endpointId').listeners.change();
 input('lsac.trim.1').value='0.91';input('lsac.trim.1').listeners.input();
 assert.equal(element('dirtyState').textContent,'Unsaved changes');
 const prevFetchCount=endpointsFetchCount;
 const addedId='{0.0.0.00000000}.{44444444-5555-6666-7777-888888888888}';
 mockEndpoints.push({id:addedId,name:'Studio Monitor DAC',isDefault:false});
 await endpointRefresh('wasapi.endpointId').onclick();
 assert.equal(endpointsFetchCount,prevFetchCount+1);
 assert.ok(endpointSelect('wasapi.endpointId').children.some(o=>o.value===addedId&&o.textContent==='Studio Monitor DAC'));
 assert.equal(input('lsac.trim.1').value,'0.91');
 assert.equal(element('dirtyState').textContent,'Unsaved changes');
 // PCM capture picker disables option matching WASAPI output and warns on collision.
 const pcmSelect=endpointSelect('pcmCapture.inputEndpointId');
 const pcmSpeakerOpt=pcmSelect.children.find(o=>o.value===speakerId);
 assert.equal(pcmSpeakerOpt.disabled,true);
 assert.ok(pcmSpeakerOpt.textContent.includes('In use by WASAPI output'));
 assert.equal(endpointWarning('pcmCapture.inputEndpointId').hidden,true);
 // Switch PCM to Custom ID and enter the colliding WASAPI endpoint ID -> shows inline warning.
 pcmSelect.value='__custom__';pcmSelect.listeners.change();
 assert.equal(input('pcmCapture.inputEndpointId').hidden,false);
 input('pcmCapture.inputEndpointId').value=speakerId;input('pcmCapture.inputEndpointId').listeners.input();
 assert.equal(endpointWarning('pcmCapture.inputEndpointId').hidden,false);
 assert.ok(endpointWarning('pcmCapture.inputEndpointId').textContent.includes('WASAPI output'));
 // Disconnected saved endpoint ID is preserved in dropdown.
 playback.wasapi.endpointId=disconnectedId;
 playback.pcmCapture.inputEndpointId=cableId;
 await element('reload').onclick();
 assert.equal(endpointSelect('wasapi.endpointId').value,disconnectedId);
 assert.ok(endpointSelect('wasapi.endpointId').children.find(o=>o.value===disconnectedId).textContent.includes('Saved / disconnected'));
 assert.equal(input('wasapi.endpointId').hidden,true);
 // Empty endpoint list falls back cleanly to Custom ID input with guidance.
 const savedMockEndpoints=structuredClone(mockEndpoints);
 mockEndpoints=[];
 playback.wasapi.endpointId='';
 await element('reload').onclick();
 await endpointRefresh('wasapi.endpointId').onclick();
 assert.equal(endpointSelect('wasapi.endpointId').value,'__custom__');
 assert.equal(input('wasapi.endpointId').hidden,false);
 assert.equal(endpointWarning('wasapi.endpointId').hidden,false);
 // Chinese (zh) localization for endpoint picker badges and collision warning.
 mockEndpoints=savedMockEndpoints;
 setLanguage('zh');
 playback.wasapi.endpointId=speakerId;
 playback.pcmCapture.inputEndpointId=speakerId;
 await element('reload').onclick();
 await endpointRefresh('wasapi.endpointId').onclick();
 assert.equal(endpointSelect('wasapi.endpointId').children.find(o=>o.value===speakerId).textContent,'Speakers (Realtek High Definition Audio) · 默认');
 assert.equal(endpointWarning('pcmCapture.inputEndpointId').hidden,false);
 assert.ok(endpointWarning('pcmCapture.inputEndpointId').textContent.includes('WASAPI'));
 assert.match(wasapiHint(),/Windows 立体声混音格式/);
 assert.doesNotMatch(wasapiHint(),/48\s*kHz|48000/i);
 // Parametric EQ live-apply UI: scope switching, band add/edit/delete, REW/APO import, live apply, and preset preservation.
 setLanguage('en');
 sessionState='stopped';
 await nextPoll();
 playback={
  renderer:'roar',mode:'olr',outputBackend:'asio',outputLayout:'7.1.4',sourcePolicy:'fixed',sourceStream:0,
  bridgeDll:'D:/bridge.dll',asioDll:'D:/asio.dll',rendererDll:'D:/lira.dll',driver:'asio:{fixture}',
  bufferFrames:256,clockSync:false,prebufferFrames:512,drainTimeoutMs:200,master:1,
  mediaFoundation:{enabled:false},positionMapping:{mode:'scaled',reference:1},
  recording:{rawStreamStats:false,pcm:false,telemetrySnapshots:false}
 };
 sessionState='running';
 currentRevision='eq-live-base';activeConfigurationRevision=currentRevision;pendingConfigurationRevision=null;dspReloadError=null;
 await nextPoll();
 await element('reload').onclick();
 const eqToggle=()=>element('fields').querySelectorAll('button').find(b=>b.dataset.eqToggle==='true');
 const eqPreamp=()=>element('fields').querySelectorAll('input').find(i=>i.dataset.eqPreamp==='true');
 const eqAdd=()=>element('fields').querySelectorAll('button').find(b=>b.dataset.eqAddBand==='true');
 const eqImport=()=>element('fields').querySelectorAll('input').find(i=>i.id==='eqImportFile');
 const eqScopeBtn=scope=>element('fields').querySelectorAll('button').find(b=>b.dataset.eqScope===scope);
 assert.ok(eqToggle()&&eqPreamp()&&eqAdd()&&eqImport(),'Parametric EQ controls render');
 assert.equal(eqToggle().attrs['aria-checked'],'false');
 assert.ok(eqScopeBtn('Global')&&eqScopeBtn('L')&&eqScopeBtn('R'),'Global and channel scope pills render');
 // Toggle EQ enabled, set preamp, add a Global band.
 eqToggle().listeners.click();
 assert.equal(eqToggle().attrs['aria-checked'],'true');
 eqPreamp().value='-2.5';eqPreamp().listeners.input();
 eqAdd().listeners.click();
 assert.equal(element('fields').querySelectorAll('input').filter(i=>i.dataset.eqProp==='frequencyHz').length,1);
 // Switch scope to L and import REW / Equalizer APO text.
 eqScopeBtn('L').listeners.click();
 assert.equal(eqScopeBtn('L').attrs['aria-pressed'],'true');
 eqImport().files=[{text:async()=>'Preamp: -3.5 dB\nFilter 1: ON PK Fc 63 Hz Gain -6.2 dB Q 4.5\nFilter 2: ON HS Fc 8000 Hz Gain -1.5 dB Q 0.71\n'}];
 await eqImport().listeners.change();
 const eqFreqInputs=element('fields').querySelectorAll('input').filter(i=>i.dataset.eqProp==='frequencyHz');
 assert.equal(eqFreqInputs.length,2,'Imported 2 bands into L scope');
 assert.equal(eqFreqInputs[0].value,'63');
 assert.equal(eqFreqInputs[1].value,'8000');
 assert.equal(eqPreamp().value,'−3.5');
 assert.equal(element('save').dataset.structural,'false','EQ edits are live-reloadable without restart');
 assert.equal(element('save').dataset.mode,'live');
 assert.equal(element('save').disabled,false);
 const liveAppliesBeforeEq=liveApplies;
 await element('save').onclick();
 assert.equal(liveApplies,liveAppliesBeforeEq+1,'Apply Live posts EQ via /api/web/dsp/apply');
 assert.equal(playback.outputProcessing.eq.enabled,true);
 assert.equal(playback.outputProcessing.eq.preampDb,-3.5);
 assert.equal(playback.outputProcessing.eq.globalBands.length,1);
 assert.equal(playback.outputProcessing.eq.channelBands.L.length,2);
 // Save EQ preset, disable EQ, then activate EQ preset (A/B) and confirm EQ is preserved.
 element('savePresetAs').onclick();
 element('presetNameInput').value='RoomEQ';
 await element('confirmSavePreset').onclick();
 assert.equal(presetStore.get('RoomEQ').config.outputProcessing.eq.channelBands.L.length,2);
 eqToggle().listeners.click();
 await element('save').onclick();
 assert.equal(playback.outputProcessing.eq.enabled,false);
 element('presetSelect').value='RoomEQ';element('presetSelect').listeners.change();
 await element('applyPreset').onclick();
 assert.equal(playback.outputProcessing.eq.enabled,true,'Preset activation restores EQ enabled state');
 assert.equal(playback.outputProcessing.eq.preampDb,-3.5,'Preset activation restores EQ preampDb');
 assert.equal(playback.outputProcessing.eq.channelBands.L.length,2,'Preset activation restores per-channel EQ bands');
 // Regression: explicit Channel: L / Channel: R import while on Global scope must preserve L and R scopes without clobbering Global.
 eqScopeBtn('Global').listeners.click();
 assert.equal(eqScopeBtn('Global').attrs['aria-pressed'],'true');
 eqImport().files=[{text:async()=>'Channel: L\nFilter 1: ON PK Fc 200 Hz Gain -4 dB Q 1\nChannel: R\nFilter 2: ON PK Fc 400 Hz Gain 3 dB Q 1\n'}];
 await eqImport().listeners.change();
 assert.equal(element('result').dataset.error,'false');
 await element('save').onclick();
 assert.equal(playback.outputProcessing.eq.globalBands.length,1,'Global bands preserved when importing explicit L/R channel scopes');
 assert.deepEqual(playback.outputProcessing.eq.channelBands.L,[{enabled:true,type:'PK',frequencyHz:200,gainDb:-4,q:1}]);
 assert.deepEqual(playback.outputProcessing.eq.channelBands.R,[{enabled:true,type:'PK',frequencyHz:400,gainDb:3,q:1}]);
 // Regression: unsupported directives and malformed numeric tokens reject before mutating existing EQ state.
 const eqBeforeRejectedImport=structuredClone(playback.outputProcessing.eq);
 eqImport().files=[{text:async()=>'Include: extra.txt\nFilter 1: ON PK Fc 250 Hz Gain -2 dB Q 1\n'}];
 await eqImport().listeners.change();
 assert.equal(element('result').dataset.error,'true','Unsupported directive is rejected');
 eqImport().files=[{text:async()=>'Filter 1: ON PK Fc 1,000 Hz Gain -4 dB Q 1\n'}];
 await eqImport().listeners.change();
 assert.equal(element('result').dataset.error,'true','Malformed 1,000 Hz token is rejected without becoming 10 Hz');
 assert.ok(element('result').textContent.includes('1'),'Rejected malformed import reports skipped count');
 // Confirm existing EQ settings were not mutated by either rejected import.
 assert.equal(element('dirtyState').dataset.tone,'live','Rejected imports do not mark form dirty');
 assert.deepEqual(playback.outputProcessing.eq,eqBeforeRejectedImport);
 // Regression: partial import with skipped and truncated filters reports both counts.
 eqScopeBtn('Global').listeners.click();
 const partialWithOverflow=[
  'Filter 1: ON PK Fc 1,000 Hz Gain -4 dB Q 1',
  ...Array.from({length:18},(_,i)=>`Filter ${i+2}: ON PK Fc ${100+i*100} Hz Gain -1 dB Q 2`)
 ].join('\n');
 eqImport().files=[{text:async()=>partialWithOverflow}];
 await eqImport().listeners.change();
 assert.equal(element('result').dataset.error,'false');
 assert.ok(element('result').textContent.includes('1 skipped')&&element('result').textContent.includes('2 truncated'),`Expected skipped and truncated counts in result: ${element('result').textContent}`);
 // Regression: stacked global Preamp directives sum in dB, omitted-Q NO notch defaults to Q=30, and out-of-range cumulative Preamp rejects cleanly.
 eqScopeBtn('Global').listeners.click();
 eqImport().files=[{text:async()=>'Preamp: -4.0 dB\nPreamp: -2.5 dB\nFilter 1: ON NO Fc 60 Hz\n'}];
 await eqImport().listeners.change();
 assert.equal(element('result').dataset.error,'false','Stacked global Preamp + omitted-Q NO import succeeds');
 assert.equal(eqPreamp().value,'−6.5','Stacked global Preamp displays summed -6.5 dB');
 const importedNotchQInputs=element('fields').querySelectorAll('input').filter(i=>i.dataset.eqProp==='q');
 assert.equal(importedNotchQInputs.length,1,'Imported 1 notch band into Global scope');
 assert.equal(importedNotchQInputs[0].value,'30','Omitted-Q NO filter defaults to Q=30 in UI');
 await element('save').onclick();
 assert.equal(playback.outputProcessing.eq.preampDb,-6.5,'Saved EQ preampDb preserves summed -6.5 dB');
 assert.deepEqual(playback.outputProcessing.eq.globalBands,[{enabled:true,type:'NO',frequencyHz:60,gainDb:0,q:30}]);
 const eqBeforePreampOverflow=structuredClone(playback.outputProcessing.eq);
 eqImport().files=[{text:async()=>'Preamp: -15 dB\nPreamp: -12 dB\nFilter 1: ON NO Fc 60 Hz\n'}];
 await eqImport().listeners.change();
 assert.equal(element('result').dataset.error,'true','Out-of-range cumulative Preamp is rejected');
 assert.equal(element('dirtyState').dataset.tone,'live','Rejected cumulative Preamp import does not mark form dirty');
 assert.deepEqual(playback.outputProcessing.eq,eqBeforePreampOverflow);
 // Regression: blank EQ numeric fields must show invalid state and prevent Save and Save & Apply Live instead of silently submitting stale values.
 playback={
  renderer:'roar',mode:'olr',outputBackend:'asio',outputLayout:'7.1.4',sourcePolicy:'fixed',sourceStream:0,
  bridgeDll:'D:/bridge.dll',asioDll:'D:/asio.dll',rendererDll:'D:/lira.dll',driver:'asio:{fixture}',
  sampleRate:48000,bufferFrames:256,clockSync:false,prebufferFrames:512,drainTimeoutMs:200,master:1,
  mediaFoundation:{enabled:false},positionMapping:{mode:'scaled',reference:1},
  recording:{rawStreamStats:false,pcm:false,telemetrySnapshots:false},
  outputProcessing:{eq:{enabled:true,preampDb:-3.5,globalBands:[{enabled:true,type:'PK',frequencyHz:63,gainDb:-6.2,q:4.5}],channelBands:{}}}
 };
 currentRevision='eq-blank-validation-base';activeConfigurationRevision=currentRevision;pendingConfigurationRevision=null;dspReloadError=null;
 await nextPoll();
 await element('reload').onclick();
 eqScopeBtn('Global').listeners.click();
 const blankEqFreqInputs=element('fields').querySelectorAll('input').filter(i=>i.dataset.eqProp==='frequencyHz');
 assert.equal(blankEqFreqInputs[0].value,'63');
 assert.equal(eqPreamp().value,'−3.5');
 const curve=()=>element('fields').querySelector('[data-eq-curve="effective"]').attrs.d;
 const initialCurve=curve();
 const originalTone=element('dirtyState').dataset.tone;
 eqPreamp().listeners.focus();
 eqPreamp().value='4.5';eqPreamp().listeners.input();
 assert.notEqual(curve(),initialCurve,'A valid preamp draft previews the effective curve');
 eqPreamp().value='40';eqPreamp().listeners.input();
 eqPreamp().listeners.keydown({key:'Enter',preventDefault(){}});
 assert.equal(eqPreamp().value,'−3.5');
 assert.equal(curve(),initialCurve,'Bad input rolls back the preview without persisting the last good draft');
 assert.equal(element('dirtyState').dataset.tone,originalTone);
 blankEqFreqInputs[0].listeners.focus();
 blankEqFreqInputs[0].value='500';blankEqFreqInputs[0].listeners.input();
 assert.notEqual(curve(),initialCurve);
 blankEqFreqInputs[0].listeners.keydown({key:'Escape',preventDefault(){}});
 assert.equal(blankEqFreqInputs[0].value,'63');
 assert.equal(curve(),initialCurve);
 assert.equal(element('dirtyState').dataset.tone,originalTone);
 eqPreamp().value='-2.5';eqPreamp().listeners.input();
 blankEqFreqInputs[0].value='';blankEqFreqInputs[0].listeners.input();
 eqPreamp().value='';eqPreamp().listeners.input();
 assert.equal(blankEqFreqInputs[0].attrs['aria-invalid'],'true','Cleared EQ frequency input shows aria-invalid');
 assert.equal(eqPreamp().attrs['aria-invalid'],'true','Cleared EQ preamp input shows aria-invalid');
 const savesBeforeBlank=saves;
 const liveAppliesBeforeBlank=liveApplies;
 await element('configForm').listeners.submit({preventDefault(){}});
 assert.equal(saves,savesBeforeBlank,'Save is prevented when EQ numeric fields are blank');
 assert.equal(element('result').dataset.error,'true','Save reports validation error for blank EQ numeric fields');
 assert.equal(eqPreamp().attrs['aria-invalid'],'true','Preamp remains aria-invalid after rejected Save');
 assert.equal(blankEqFreqInputs[0].attrs['aria-invalid'],'true','Band frequency remains aria-invalid after rejected Save');
 await element('save').onclick();
 assert.equal(liveApplies,liveAppliesBeforeBlank,'Apply Live is prevented when EQ numeric fields are blank');
 assert.equal(element('result').dataset.error,'true','Apply Live reports validation error for blank EQ numeric fields');
 assert.equal(playback.outputProcessing.eq.preampDb,-3.5);
 assert.equal(playback.outputProcessing.eq.globalBands[0].frequencyHz,63);
 // Restoring valid numbers clears invalid state and allows Apply Live.
 eqPreamp().value='-2.0';eqPreamp().listeners.input();
 blankEqFreqInputs[0].value='80';blankEqFreqInputs[0].listeners.input();
 assert.equal(eqPreamp().attrs['aria-invalid'],undefined);
 assert.equal(blankEqFreqInputs[0].attrs['aria-invalid'],undefined);
 await element('save').onclick();
 assert.equal(liveApplies,liveAppliesBeforeBlank+1,'Save & Apply Live succeeds after restoring valid EQ numbers');
 assert.equal(playback.outputProcessing.eq.preampDb,-2.0);
 assert.equal(playback.outputProcessing.eq.globalBands[0].frequencyHz,80);
 // Multichannel FIR Convolution UI, APO Convolution: import, relative-path rejection, and WASAPI LSAC isolation.
 const convEnable=()=>element('fields').querySelectorAll('button').find(b=>b.dataset?.convEnable==='true');
 const convField=path=>element('fields').querySelectorAll('input').find(i=>i.dataset?.convField===path);
 assert.ok(convEnable(),'FIR convolution toggle renders on ASIO');
 assert.equal(convEnable().attrs['aria-label'],'Enable FIR Convolution','FIR convolution switch exposes localized accessible name');
 assert.ok(convField('outputProcessing.convolution.gainDb'),'FIR convolution gainDb input renders');
 assert.ok(convField('outputProcessing.convolution.globalFile'),'FIR convolution globalFile input renders');
 assert.ok(convField('outputProcessing.convolution.channelFiles.L'),'FIR convolution per-channel L input renders');
 eqImport().files=[{text:async()=>'Convolution: C:\\RoomCorrection\\714_48k.wav\nFilter 1: ON PK Fc 120 Hz Gain -2.5 dB Q 1.4\nChannel: L\nConvolution: D:/RoomCorrection/L_48k.wav\n'}];
 await eqImport().listeners.change();
 assert.equal(convEnable().attrs['aria-checked'],'true','APO Convolution: import enables FIR convolution');
 assert.equal(convField('outputProcessing.convolution.globalFile').value,'C:\\RoomCorrection\\714_48k.wav');
 assert.equal(convField('outputProcessing.convolution.channelFiles.L').value,'D:/RoomCorrection/L_48k.wav');
 const firGain=convField('outputProcessing.convolution.gainDb');
 const firGainErr=firGain.parentElement.querySelector('.conv-field-error');
 assert.ok(firGainErr,'FIR gainDb renders inline .conv-field-error');
 assert.equal(firGainErr.attrs.role,'alert','FIR gainDb error uses role="alert"');
 assert.equal(firGainErr.id,'err-outputProcessing-convolution-gainDb');
 // Out-of-range live draft gain shows localized config.conv.errorGainRange and submit reuses single alert node.
 firGain.value='30';firGain.listeners.input();
 assert.equal(firGain.attrs['aria-invalid'],'true');
 assert.equal(firGainErr.hidden,false);
 assert.equal(firGainErr.textContent,'Gain must be between −24 and +24 dB.');
 assert.equal(firGain.attrs['aria-describedby'],firGainErr.id);
 await element('configForm').listeners.submit({preventDefault(){}});
 assert.equal(element('result').textContent,'Gain must be between −24 and +24 dB.');
 assert.equal(firGain.parentElement.querySelectorAll('.field-error').length,0,'Submit reuses .conv-field-error without stacking p.field-error');
 assert.equal(firGainErr.hidden,false);
 firGain.listeners.focus();
 firGain.value='-3.5';firGain.listeners.input();firGain.listeners.change();
 assert.equal(firGainErr.hidden,true,'Valid gain clears inline FIR gain error');
 assert.equal(firGain.attrs['aria-describedby'],undefined);
 firGain.listeners.focus();
 firGain.value='';firGain.listeners.input();firGain.listeners.blur();
 assert.equal(firGain.value,'−3.5','An empty FIR gain cannot become 0 dB');
 await element('configForm').listeners.submit({preventDefault(){}});
 assert.equal(playback.outputProcessing.convolution.enabled,true);
 assert.equal(playback.outputProcessing.convolution.gainDb,-3.5);
 assert.equal(playback.outputProcessing.convolution.globalFile,'C:\\RoomCorrection\\714_48k.wav');
 assert.equal(playback.outputProcessing.convolution.channelFiles.L,'D:/RoomCorrection/L_48k.wav');
 // Relative path in FIR convolution globalFile must be flagged invalid with single role="alert" and block submit.
 const prevConvGlobal=playback.outputProcessing.convolution.globalFile;
 const convGlobalInput=convField('outputProcessing.convolution.globalFile');
 const convGlobalErr=convGlobalInput.parentElement.querySelector('.conv-field-error');
 assert.equal(convGlobalErr.attrs.role,'alert');
 assert.equal(convGlobalErr.id,'err-outputProcessing-convolution-globalFile');
 convGlobalInput.value='relative/ir.wav';
 convGlobalInput.listeners.input();
 assert.equal(convGlobalInput.attrs['aria-invalid'],'true');
 assert.equal(convGlobalInput.attrs['aria-describedby'],convGlobalErr.id);
 assert.equal(convGlobalErr.hidden,false);
 await element('configForm').listeners.submit({preventDefault(){}});
 assert.equal(playback.outputProcessing.convolution.globalFile,prevConvGlobal,'Relative FIR path is not saved');
 assert.equal(convGlobalInput.parentElement.querySelectorAll('.field-error').length,0,'Global path submit reuses .conv-field-error without appending p.field-error');
 assert.equal(convGlobalInput.parentElement.querySelectorAll('.conv-field-error').length,1);
 // Restore valid path and verify per-channel path also uses role="alert" and single error node.
 convGlobalInput.value=prevConvGlobal;
 convGlobalInput.listeners.input();
 assert.equal(convGlobalErr.hidden,true);
 assert.equal(convGlobalInput.attrs['aria-describedby'],undefined);
 const convChLInput=convField('outputProcessing.convolution.channelFiles.L');
 const convChLErr=convChLInput.parentElement.querySelector('.conv-field-error');
 assert.equal(convChLErr.attrs.role,'alert');
 assert.equal(convChLErr.id,'err-outputProcessing-convolution-channelFiles-L');
 const prevConvChL=convChLInput.value;
 convChLInput.value='rel/left.wav';
 convChLInput.listeners.input();
 await element('configForm').listeners.submit({preventDefault(){}});
 assert.equal(convChLInput.parentElement.querySelectorAll('.field-error').length,0,'Per-channel path submit reuses .conv-field-error');
 convChLInput.value=prevConvChL;
 convChLInput.listeners.input();
 input('outputBackend').value='wasapi';input('outputBackend').listeners.change();
 assert.equal(convEnable(),undefined,'FIR convolution controls hidden on WASAPI (LSAC isolated)');
  const loudnessToggle=element('fields').querySelector('[data-loudness-enabled]');
  assert.ok(loudnessToggle,'Loudness uses a local UI toggle');
  assert.equal(input('outputProcessing.loudness.enabled'),undefined,'Loudness enabled is never a schema data-path');
  loudnessToggle.checked=true;loudnessToggle.listeners.change();
  element('toJson').onclick();
  const loudnessJson=JSON.parse(element('rawConfig').value).outputProcessing.loudness;
  assert.deepEqual(Object.keys(loudnessJson).sort(),['levels','referenceSplDb'],'Loudness JSON contains only schema fields');
  assert.equal(loudnessJson.levels.length,2,'Loudness enable creates the two safe default levels');
 input('outputBackend').value='aoip';input('outputBackend').listeners.change();
 assert.ok(convEnable(),'FIR convolution controls render on AoIP');
 // Exercise the actual form and serializer for both headphone output paths.
 {
  const change=(path,value)=>{const control=input(path);control.value=value;control.listeners.change();};
  const profile=()=>element('fields').querySelector('[data-binaural-profile]');
  const chooseProfile=value=>{profile().value=value;profile().listeners.change();};
  const submit=()=>element('configForm').listeners.submit({preventDefault(){}});
  const applyJson=config=>{
   element('rawConfig').value=JSON.stringify(config);
   element('rawConfig').listeners.input();
   element('fromJson').onclick();
  };
  const band={enabled:true,type:'PK',frequencyHz:1000,gainDb:-2,q:1};
  const speakerConfig={
   renderer:'roar',mode:'olr',outputBackend:'asio',outputLayout:'9.1.6',sampleRate:96000,
   driver:'asio:{fixture}',wasapi:{endpointId:speakerId},
   routing:{physicalChannels:Array.from({length:16},(_,i)=>15-i)},
   outputProcessing:{
    trim:Array.from({length:16},(_,i)=>0.6+i/100),
    eq:{enabled:true,channelBands:{C:[band],R:[band]}},
    convolution:{enabled:true,channelFiles:{C:'D:/center.wav',L:'D:/left.wav'}},
   },
  };
  applyJson(speakerConfig);
  change('renderer','binaural');
  assert.equal(input('sampleRate').tag,'select');
  assert.deepEqual(input('sampleRate').children.map(option=>option.value),['44100','48000','88200','96000','176400','192000']);
  assert.equal(input('sampleRate').value,'96000');
  assert.equal(profile().value,'sadie-h7');
  assert.equal(input('binaural.sofaFile').disabled,true);
  assert.equal(input('binaural.decoder').value,'bimagls');
  assert.equal(input('binaural.nearFieldDvf').checked,true);
  assert.equal(input('outputLayout'),undefined);
  assert.equal(input('channelOrder').children.find(o=>o.value==='dvs-speakers').disabled,true);
  assert.ok(Math.abs(20*Math.log10(Number(input('outputProcessing.limiter.ceiling').value))+1)<1e-12);
  assert.equal(input('binaural.mode').value,'hybrid');
  // Omitted headphone calibration controls show their schema defaults without
  // creating an extension block in the collected configuration.
  assert.equal(input('outputProcessing.headphoneCalibration.source').value,'bypass');
  assert.equal(input('outputProcessing.headphoneCalibration.compensationPolicy').value,'auto');
  const defaultDirtyState=element('dirtyState').textContent;
  element('toJson').onclick();
  const omittedCalibration=JSON.parse(element('rawConfig').value);
  assert.equal(Object.hasOwn(omittedCalibration.outputProcessing??{},'headphoneCalibration'),false);
  assert.equal(element('dirtyState').textContent,defaultDirtyState);
  // Clearing explicit optional strings serializes null so schema validators do
  // not receive empty paths, digests, or labels.
  const changeCalibration=(path,value)=>{const control=input(path);control.value=value;control.listeners.input();control.listeners.change();};
  const validFixtureDigest='0123456789abcdef'.repeat(4);
  changeCalibration('outputProcessing.headphoneCalibration.digest',validFixtureDigest);
  changeCalibration('outputProcessing.headphoneCalibration.reference','Fixture reference');
  element('toJson').onclick();
  const configuredCalibration=JSON.parse(element('rawConfig').value);
  assert.equal(configuredCalibration.outputProcessing.headphoneCalibration.digest,validFixtureDigest);
  assert.equal(configuredCalibration.outputProcessing.headphoneCalibration.reference,'Fixture reference');
  changeCalibration('outputProcessing.headphoneCalibration.digest','');
  changeCalibration('outputProcessing.headphoneCalibration.reference','');
  element('toJson').onclick();
  const clearedCalibration=JSON.parse(element('rawConfig').value);
  assert.equal(clearedCalibration.outputProcessing.headphoneCalibration.digest,null);
  assert.equal(clearedCalibration.outputProcessing.headphoneCalibration.reference,null);
  // The compiler shelf presets set all five values, and manual edits select
  // the custom preset.
  const frPanel=()=>element('fields').querySelector('.fr-compiler');
  const frField=key=>frPanel().querySelector(`[data-fr-field="${key}"]`);
  const shelfCases=[
   ['studio-nearfield',['3.5','160','-1.5','3000','0.55']],
   ['living-room-speaker',['5.5','140','-2.2','2800','0.55']],
   ['cinema-atmos',['6.5','110','-2.5','2500','0.6']],
   ['flat',['0','125','0','2500','0.7071']]
  ];
  for(const [preset,values] of shelfCases){
   frField('shelfPreset').value=preset;frField('shelfPreset').listeners.change();
   assert.deepEqual(['bassShelfDb','bassShelfHz','trebleShelfDb','trebleShelfHz','shelfQ'].map(frField).map(control=>control.value),values,preset+' shelf preset');
  }
  frField('bassShelfDb').value='1.2';frField('bassShelfDb').listeners.input();
  assert.equal(frField('shelfPreset').value,'custom');
  // Load a CSV, compile it through the authorized route, populate calibration,
  // and retain the compiler summary across the saved configuration.
  const leftFr=frPanel().querySelector('[data-fr-input="left"]');
  const leftText='20,3.0\\n1000,0.0\\n20000,-2.0\\n';
  leftFr.files=[{name:'Studio Reference.csv',size:new TextEncoder().encode(leftText).byteLength,text:async()=>leftText}];
  await leftFr.listeners.change();
  frField('bassShelfDb').value='6.4';frField('bassShelfDb').listeners.input();
  frField('bassShelfHz').value='125';frField('bassShelfHz').listeners.input();
  frField('trebleShelfDb').value='-1.4';frField('trebleShelfDb').listeners.input();
  frField('trebleShelfHz').value='2500';frField('trebleShelfHz').listeners.input();
  frField('shelfQ').value='0.7071';frField('shelfQ').listeners.input();
  frField('shelfPreset').value='studio-nearfield';frField('shelfPreset').listeners.change();
  frField('taps').value='4096';frField('taps').listeners.change();
  frField('name').value='Studio Reference';frField('name').listeners.input();
  const studioDigest='fedcba9876543210'.repeat(4);
  compileResponse={ok:true,source:'personal',firFile:'D:/compiled/studio.wav',digest:studioDigest,reference:'Studio Reference (speaker target +3.5/-1.5 dB shelf)',compensationPolicy:'auto',channels:1,sampleRateHz:48000,taps:4096,preampDb:-3.25,detectedFormat:'AutoEq CSV',detectedRig:'5128',curveMode:'raw-5128',shelfPreset:'studio-nearfield',warnings:['Low-frequency extrapolation'],t7:{preOnsetDb:-240,maxGainDb:-0.2,gain1khzDb:-3.25,minPhase:true,passed:true}};
  const compileButton=frPanel().querySelector('[data-fr-compile="true"]');
  const l1Panel=()=>element('fields').querySelector('.personal-l1-compiler');
  assert.equal(l1Panel().hidden,true,'Personal L1 panel starts hidden before compileFr switches source to personal');
  await compileButton.listeners.click();
  assert.equal(compilePosts.at(-1).url,'/api/web/binaural/calibration/compile-fr');
  assert.deepEqual(compilePosts.at(-1).body,{format:'auto',curveMode:'raw-5128',leftText,leftFilename:'Studio Reference.csv',rightText:null,rightFilename:null,targetText:null,targetFilename:null,targetIsInverse:false,shelfPreset:'studio-nearfield',bassShelfDb:3.5,bassShelfHz:160,trebleShelfDb:-1.5,trebleShelfHz:3000,shelfQ:0.55,taps:4096,maxBoostDb:6.0,name:'Studio Reference'});
  assert.equal(input('outputProcessing.headphoneCalibration.source').value,'personal');
  assert.equal(l1Panel().hidden,false,'compileFr dispatches change so l1Panel is shown when source becomes personal');
  assert.equal(frPanel().open,false,'compileFr keeps frPanel collapsed when source becomes personal');
  assert.equal(input('outputProcessing.headphoneCalibration.firFile').value,'D:/compiled/studio.wav');
  assert.equal(input('outputProcessing.headphoneCalibration.digest').value,studioDigest);
  assert.equal(input('outputProcessing.headphoneCalibration.reference').value,'Studio Reference (speaker target +3.5/-1.5 dB shelf)');
  assert.equal(input('outputProcessing.headphoneCalibration.compensationPolicy').value,'auto');
  assert.match(frPanel().querySelector('.fr-compiler-status').textContent,/Auto-preamp: -3\.25 dB/);
  assert.match(frPanel().querySelector('.fr-compiler-status').textContent,/Filter verification: passed/);
  assert.match(frPanel().querySelector('.fr-compiler-status').textContent,/Low-frequency extrapolation/);
  assert.equal(input('outputProcessing.headphoneCalibration.source')._fieldEdited,true);
  element('toJson').onclick();
  const compiledDraft=JSON.parse(element('rawConfig').value);
  assert.deepEqual(compiledDraft.outputProcessing.headphoneCalibration,{source:'personal',firFile:'D:/compiled/studio.wav',digest:studioDigest,reference:'Studio Reference (speaker target +3.5/-1.5 dB shelf)',compensationPolicy:'auto'});
  validatePlayback(compiledDraft);
  await submit();
  assert.deepEqual(playback.outputProcessing.headphoneCalibration,compiledDraft.outputProcessing.headphoneCalibration);
  // Switching back to model-5128 via compileFr hides l1Panel and opens frPanel immediately.
  compileResponse={...compileResponse,source:'model-5128'};
  await compileButton.listeners.click();
  assert.equal(input('outputProcessing.headphoneCalibration.source').value,'model-5128');
  assert.equal(l1Panel().hidden,true,'compileFr dispatches change so l1Panel is hidden when source becomes model-5128');
  assert.equal(frPanel().open,true,'compileFr opens frPanel when source becomes model-5128');
  compileResponse={...compileResponse,source:'personal'};
  await compileButton.listeners.click();
  assert.equal(input('outputProcessing.headphoneCalibration.source').value,'personal');
  assert.equal(l1Panel().hidden,false,'compileFr re-shows l1Panel when source returns to personal');
  assert.equal(frPanel().open,false,'compileFr collapses frPanel when source returns to personal');
  // A compiler failure is announced without overwriting the existing result.
  const calibrationBeforeFailure=structuredClone(playback.outputProcessing.headphoneCalibration);
  compileNextError={status:400,body:{detail:'FR data has no usable frequency rows'}};
  await compileButton.listeners.click();
  assert.match(frPanel().querySelector('.fr-compiler-status').textContent,/FR data has no usable frequency rows/);
  assert.deepEqual({source:input('outputProcessing.headphoneCalibration.source').value,firFile:input('outputProcessing.headphoneCalibration.firFile').value,digest:input('outputProcessing.headphoneCalibration.digest').value,reference:input('outputProcessing.headphoneCalibration.reference').value,compensationPolicy:input('outputProcessing.headphoneCalibration.compensationPolicy').value},calibrationBeforeFailure);
  // FR shelf labels include (dB) and (Hz) units in both English and Chinese locales.
  const prevLang=getLanguage();
  setLanguage('en');
  assert.match(t('config.fr.bassShelfDb'),/\(dB\)/);
  assert.match(t('config.fr.bassShelfHz'),/\(Hz\)/);
  assert.match(t('config.fr.trebleShelfDb'),/\(dB\)/);
  assert.match(t('config.fr.trebleShelfHz'),/\(Hz\)/);
  setLanguage('zh');
  assert.match(t('config.fr.bassShelfDb'),/\(dB\)/);
  assert.match(t('config.fr.bassShelfHz'),/\(Hz\)/);
  assert.match(t('config.fr.trebleShelfDb'),/\(dB\)/);
  assert.match(t('config.fr.trebleShelfHz'),/\(Hz\)/);
  setLanguage(prevLang);
  // Clearing bassShelfDb or trebleShelfDb raises a validation error instead of compiling with 0.
  const postsBeforeBlank=compilePosts.length;
  frField('bassShelfDb').value='';frField('bassShelfDb').listeners.input();
  await compileButton.listeners.click();
  assert.equal(compilePosts.length,postsBeforeBlank,'Blank bassShelfDb must block FR compile');
  assert.equal(frPanel().querySelector('.fr-compiler-status').dataset.tone,'error');
  assert.match(frPanel().querySelector('.fr-compiler-status').textContent,/-12/);
  frField('bassShelfDb').value='0';frField('bassShelfDb').listeners.input();
  frField('trebleShelfDb').value='   ';frField('trebleShelfDb').listeners.input();
  await compileButton.listeners.click();
  assert.equal(compilePosts.length,postsBeforeBlank,'Whitespace trebleShelfDb must block FR compile');
  assert.equal(frPanel().querySelector('.fr-compiler-status').dataset.tone,'error');
  frField('shelfPreset').value='studio-nearfield';frField('shelfPreset').listeners.change();
  // Unified visibility sync: bypass collapses FR and hides Personal L1; FR compile to model-5128 hides Personal L1 immediately.
  const calSource=input('outputProcessing.headphoneCalibration.source');
  calSource.value='bypass';calSource.listeners.change();
  assert.equal(l1Panel().hidden,true,'Personal L1 hides on bypass');
  assert.equal(l1Panel().open,false,'Personal L1 collapses on bypass');
  assert.equal(frPanel().open,false,'FR compiler collapses on bypass');
  calSource.value='personal';calSource.listeners.change();
  assert.equal(l1Panel().hidden,false,'Personal L1 is visible when source is personal');
  assert.equal(frPanel().open,false,'FR compiler collapses when source is personal');
  l1Panel().open=true;
  compileResponse={ok:true,source:'model-5128',firFile:'D:/compiled/model5128.wav',digest:'b'.repeat(64),reference:'Model 5128 FR',compensationPolicy:'auto',channels:1,sampleRateHz:48000,taps:4096,preampDb:-2.0,detectedFormat:'AutoEq CSV',t7:{passed:true,maxGainDb:0,gain1khzDb:-2.0}};
  await compileButton.listeners.click();
  assert.equal(calSource.value,'model-5128');
  assert.equal(l1Panel().hidden,true,'Compiling FR curve to model-5128 hides Personal L1 immediately');
  assert.equal(l1Panel().open,false,'Personal L1 collapses after FR compile switches away from personal');
  assert.equal(frPanel().open,true,'FR compiler stays open after compiling');
  // Personal L1 layout, 5-per-ear validation, live counters, structured HTTP 400 errors, and localized summary card.
  calSource.value='personal';calSource.listeners.change();
  assert.equal(l1Panel().querySelectorAll('.personal-l1-column').length,2,'Personal L1 renders dedicated Left and Right columns');
  assert.equal(l1Panel().querySelector('[data-l1-note="true"]')?.textContent,t('config.l1.requirement'));
  const l1LeftInputs=l1Panel().querySelectorAll('[data-l1-measurement="left"]');
  const l1RightInputs=l1Panel().querySelectorAll('[data-l1-measurement="right"]');
  const l1LeftCount=l1Panel().querySelector('[data-l1-count="left"]');
  const l1RightCount=l1Panel().querySelector('[data-l1-count="right"]');
  const l1Compile=l1Panel().querySelector('[data-l1-compile="true"]');
  const l1Result=l1Panel().querySelector('[data-l1-result="true"]');
  assert.equal(l1LeftInputs.length,5);assert.equal(l1RightInputs.length,5);
  assert.equal(l1LeftCount.textContent,'0/5');assert.equal(l1RightCount.textContent,'0/5');
  const l1PostsBefore=l1CompilePosts.length;
  await l1Compile.listeners.click();
  assert.equal(l1CompilePosts.length,l1PostsBefore,'Empty Personal L1 inputs block network request');
  assert.equal(l1Result.textContent,t('config.l1.filesRequired'));
  assert.equal(l1Result.dataset.tone,'error');
  assert.equal(l1LeftInputs[0].attrs['aria-invalid'],'true','Empty left slot is marked aria-invalid');
  assert.equal(l1RightInputs[0].attrs['aria-invalid'],'true','Empty right slot is marked aria-invalid');
  // Filling 2 per ear updates counters to 2/5 and still blocks submission.
  for(let i=0;i<2;i++){
   l1LeftInputs[i].value=`D:/meas/left${i+1}.wav`;l1LeftInputs[i].listeners.input?.();
   l1RightInputs[i].value=`D:/meas/right${i+1}.wav`;l1RightInputs[i].listeners.input?.();
  }
  assert.equal(l1LeftCount.textContent,'2/5');
  assert.equal(l1RightCount.textContent,'2/5');
  assert.equal(l1LeftInputs[0].attrs['aria-invalid'],undefined,'Filled left slot clears aria-invalid on input');
  await l1Compile.listeners.click();
  assert.equal(l1CompilePosts.length,l1PostsBefore,'Fewer than 5 paths per ear blocks Personal L1 request');
  assert.equal(l1Result.textContent,t('config.l1.filesRequired'));
  assert.equal(l1Result.dataset.tone,'error');
  assert.equal(l1LeftInputs[2].attrs['aria-invalid'],'true','Remaining empty left slots are highlighted');
  assert.equal(l1RightInputs[4].attrs['aria-invalid'],'true','Remaining empty right slots are highlighted');
  // Fill all 5 per ear -> counters reach 5/5 and submission proceeds.
  for(let i=2;i<5;i++){
   l1LeftInputs[i].value=`D:/meas/left${i+1}.wav`;l1LeftInputs[i].listeners.input?.();
   l1RightInputs[i].value=`D:/meas/right${i+1}.wav`;l1RightInputs[i].listeners.input?.();
  }
  assert.equal(l1LeftCount.textContent,'5/5');assert.equal(l1RightCount.textContent,'5/5');
  let releaseL1;
  holdNextL1Compile=new Promise(resolve=>{releaseL1=resolve;});
  const staleFirBefore=input('outputProcessing.headphoneCalibration.firFile').value;
  const staleCompilePromise=l1Compile.listeners.click();
  assert.equal(l1Compile.disabled,true,'Personal L1 button disables while compiling');
  assert.equal(l1Result.textContent,t('config.l1.compiling'));
  assert.equal(l1Result.dataset.tone,'live');
  // Switch binaural profile mid-flight: stale response must be ignored.
  chooseProfile('user-sofa');
  releaseL1();
  await staleCompilePromise;
  assert.equal(l1Compile.disabled,false);
  assert.equal(input('outputProcessing.headphoneCalibration.firFile').value,staleFirBefore,'Stale Personal L1 response does not overwrite calibration after profile switch');
  // Structured HTTP 400 validation error displays localized guidance + CLI detail instead of outage text.
  l1CompileNextError={status:400,body:{ok:false,error:'InvalidMeasurements',detail:'left_reseat_3.csv: non-monotonic frequencies'}};
  await l1Compile.listeners.click();
  assert.equal(l1Result.dataset.tone,'error');
  assert.ok(l1Result.textContent.includes(t('config.err.InvalidMeasurements')),'Displays localized guidance for structured error code');
  assert.ok(l1Result.textContent.includes('left_reseat_3.csv: non-monotonic frequencies'),'Displays specific CLI validation detail');
  // Successful Personal L1 compilation renders localized badges and rounded dB values without raw booleans or 6-decimal floats.
  await l1Compile.listeners.click();
  assert.equal(input('outputProcessing.headphoneCalibration.source').value,'personal');
  assert.equal(input('outputProcessing.headphoneCalibration.firFile').value,'D:/compiled/personal-l1.wav');
  assert.equal(input('outputProcessing.headphoneCalibration.digest').value,'1'.repeat(64));
  assert.equal(l1Result.dataset.tone,'live');
  const sealLeftBadge=l1Result.querySelector('[data-l1-seal="left"]');
  const sealRightBadge=l1Result.querySelector('[data-l1-seal="right"]');
  const looSummary=l1Result.querySelector('[data-l1-loo="true"]');
  const gainSummary=l1Result.querySelector('[data-l1-gain="true"]');
  assert.equal(sealLeftBadge?.dataset.sealState,'ok');
  assert.equal(sealLeftBadge?.textContent,'Left: OK');
  assert.equal(sealRightBadge?.dataset.sealState,'ok');
  assert.equal(sealRightBadge?.textContent,'Right: OK');
  assert.equal(looSummary?.textContent,'L 0.42 dB · R 0.38 dB');
  assert.equal(gainSummary?.textContent,'-4.5 to +3.2 dB');
  const collectNodeText=node=>[node?.textContent,...(node?.children??[]).map(collectNodeText)].filter(Boolean).join(' ');
  const renderedL1Summary=collectNodeText(l1Result);
  assert.ok(!/\bfalse\b|\btrue\b/i.test(renderedL1Summary),'Personal L1 summary must not leak raw boolean values');
  assert.ok(!/-4\.512345|3\.219876/.test(renderedL1Summary),'Personal L1 summary must not leak 6-decimal floats');
  // Seal leak detected renders warning badge without raw true.
  const savedL1Response=structuredClone(l1CompileResponse);
  l1CompileResponse={...savedL1Response,sealLeakLeft:true,sealLeakRight:false};
  await l1Compile.listeners.click();
  assert.equal(l1Result.querySelector('[data-l1-seal="left"]')?.dataset.sealState,'leak');
  assert.equal(l1Result.querySelector('[data-l1-seal="left"]')?.textContent,'Left: Leak detected');
  // Chinese localization: seal-leak badges, rounded dB metrics, and five-per-ear validation message without raw booleans.
  const savedLang=getLanguage();
  try{
   setLanguage('zh');
   await l1Compile.listeners.click();
   assert.equal(l1Result.querySelector('[data-l1-seal="left"]')?.textContent,'左耳：检测到泄漏');
   assert.equal(l1Result.querySelector('[data-l1-seal="right"]')?.textContent,'右耳：正常');
   assert.equal(l1Result.querySelector('[data-l1-loo="true"]')?.textContent,'左 0.42 dB · 右 0.38 dB');
   assert.equal(l1Result.querySelector('[data-l1-gain="true"]')?.textContent,'-4.5 至 +3.2 dB');
   assert.ok(!/\bfalse\b|\btrue\b/i.test(collectNodeText(l1Result)),'Chinese Personal L1 summary must not leak raw booleans');
   const savedSlot=l1LeftInputs[4].value;
   l1LeftInputs[4].value='';l1LeftInputs[4].listeners.input?.();
   await l1Compile.listeners.click();
   assert.equal(l1Result.textContent,t('config.l1.filesRequired'));
   assert.ok(l1Result.textContent.includes('5'),'Chinese filesRequired states five paths per ear');
   l1LeftInputs[4].value=savedSlot;l1LeftInputs[4].listeners.input?.();
  }finally{
   setLanguage(savedLang);
   l1CompileResponse=savedL1Response;
  }
  // Personal L1 error localization: known backend codes resolve via formatBinauralError(), unknown CamelCase falls back to config.l1.failed.
  l1CompileNextError={status:504,body:{error:'CalibrationCompilerTimeout'}};
  await l1Compile.listeners.click();
  assert.equal(l1Result.dataset.tone,'error');
  assert.equal(l1Result.textContent,t('config.err.CalibrationCompilerTimeout'));
  l1CompileNextError={status:400,body:{error:'InvalidPath'}};
  await l1Compile.listeners.click();
  assert.equal(l1Result.dataset.tone,'error');
  assert.equal(l1Result.textContent,t('config.err.InvalidPath'));
  l1CompileNextError={status:500,body:{error:'UnknownCompilerCode'}};
  await l1Compile.listeners.click();
  assert.equal(l1Result.dataset.tone,'error');
  assert.equal(l1Result.textContent,t('config.l1.failed'));
  // Restore profile to default sadie-h7 for subsequent assertions.
  chooseProfile('sadie-h7');
  assert.equal(input('binaural.sofaLibrary').value,'');
  change('binaural.sofaLibrary','[]');
  element('toJson').onclick();
  const configuredSofaLibrary=JSON.parse(element('rawConfig').value);
  assert.deepEqual(configuredSofaLibrary.binaural.sofaLibrary,[]);
  change('binaural.sofaLibrary','');
  element('toJson').onclick();
  const clearedSofaLibrary=JSON.parse(element('rawConfig').value);
  assert.equal(Object.hasOwn(clearedSofaLibrary.binaural,'sofaLibrary'),false);
  validatePlayback(clearedSofaLibrary);
  // Hybrid mode progressive disclosure: room & loudness at top level, expert geometry collapsed, SOFA only under profiles.
  assert.ok(input('binaural.equalLoudnessMatch')&&input('binaural.externalization')&&input('binaural.rt60MidS')&&input('binaural.lfeGainDb'));
  assert.ok(input('binaural.sofaFile'));
  assert.equal(input('binaural.brirFile'),undefined);
  assert.equal(input('binaural.crossfeed.angleDeg'),undefined);
  assert.equal(input('binaural.crossfeed.feedDb'),undefined);
  assert.equal(input('binaural.crossfeed.lowpassHz'),undefined);
  assert.equal(input('binaural.crossfeed.itdUs'),undefined);
  assert.ok(input('outputProcessing.headphoneCalibration.source'));
  assert.ok(element('fields').querySelector('[data-section="headphone-calibration"]'));
  const geometryDetails=element('fields').querySelector('[data-section="binaural-geometry"]');
  assert.ok(geometryDetails&&geometryDetails.open===false,'Acoustic geometry inner disclosure starts collapsed in hybrid mode');
  assert.ok(input('binaural.headRadiusMm')&&input('binaural.maxDirectObjects')&&input('binaural.hoaOrder'));
  // Validation error on a collapsed geometry field must expand the inner disclosure before focusing.
  const before=saves,liveBefore=liveApplies;
  const savedRadius=input('binaural.headRadiusMm').value;
  input('binaural.headRadiusMm').value='not-a-number';
  await submit();
  assert.equal(saves,before);
  assert.equal(geometryDetails.open,true,'Validation failure on collapsed geometry field expands inner disclosure');
  assert.equal(focusedElement,input('binaural.headRadiusMm'));
  input('binaural.headRadiusMm').value=savedRadius;
  // Reset geometry disclosure to collapsed and validate SOFA path in hybrid mode.
  geometryDetails.open=false;geometryDetails.listeners.toggle?.();
  chooseProfile('user-sofa');
  assert.equal(input('binaural.sofaFile').disabled,false);
  change('binaural.sofaFile','//host/share/head.sofa');
  await element('save').onclick();
  assert.equal(liveApplies,liveBefore);
  assert.equal(focusedElement,input('binaural.sofaFile'));
  assert.equal(input('bridgeDll').attrs['aria-invalid'],undefined);
  change('binaural.sofaFile','D:/head.SOFA');
  // Switch to crossfeed mode: focus stays on Listening mode, 4 crossfeed fields shown, profiles hidden.
  const modeBeforeCrossfeed=input('binaural.mode');
  document.activeElement=modeBeforeCrossfeed;
  change('binaural.mode','crossfeed');
  assert.equal(focusedElement,input('binaural.mode'),'Focus stays on Listening mode after switching to crossfeed');
  assert.ok(input('binaural.equalLoudnessMatch')&&input('binaural.crossfeed.angleDeg')&&input('binaural.crossfeed.feedDb')&&input('binaural.crossfeed.lowpassHz')&&input('binaural.crossfeed.itdUs'));
  assert.equal(input('binaural.externalization'),undefined);
  assert.equal(input('binaural.rt60MidS'),undefined);
  assert.equal(input('binaural.lfeGainDb'),undefined);
  assert.equal(input('binaural.headRadiusMm'),undefined);
  assert.equal(input('binaural.sofaFile'),undefined);
  assert.equal(input('binaural.brirFile'),undefined);
  assert.equal(element('fields').querySelector('[data-section="profiles"]'),null,'Head and room profiles group is hidden in crossfeed mode');
  assert.equal(input('binaural.decoder'),undefined);
  assert.equal(input('binaural.nearFieldDvf'),undefined);
  assert.equal(profile(),null);
  assert.ok(input('outputProcessing.headphoneCalibration.source'),'HpTF calibration remains available in crossfeed mode');
  assert.ok(element('fields').querySelector('[data-section="headphone-calibration"]'));
  // Edit crossfeed numbers, switch to hybrid and back, and confirm values are retained.
  input('binaural.crossfeed.angleDeg').value='35';
  input('binaural.crossfeed.feedDb').value='-6';
  input('binaural.crossfeed.lowpassHz').value='850';
  input('binaural.crossfeed.itdUs').value='260';
  document.activeElement=input('binaural.mode');
  change('binaural.mode','hybrid');
  assert.equal(focusedElement,input('binaural.mode'),'Focus stays on Listening mode after switching to hybrid');
  assert.equal(input('binaural.sofaFile').value,'D:/head.SOFA');
  change('binaural.mode','crossfeed');
  assert.equal(input('binaural.crossfeed.angleDeg').value,'35');
  assert.equal(input('binaural.crossfeed.feedDb').value,'−6');
  assert.equal(input('binaural.crossfeed.lowpassHz').value,'850');
  assert.equal(input('binaural.crossfeed.itdUs').value,'260');
  element('toJson').onclick();
  const savedCrossfeed=JSON.parse(element('rawConfig').value).binaural.crossfeed;
  assert.deepEqual(savedCrossfeed,{angleDeg:35,feedDb:-6,lowpassHz:850,itdUs:260});
  // Measured room settings replace synthetic room and crossfeed controls.
  document.activeElement=input('binaural.mode');
  change('binaural.mode','brir');
  assert.equal(focusedElement,input('binaural.mode'),'Focus stays on Listening mode after switching to brir');
  assert.ok(input('binaural.equalLoudnessMatch')&&input('binaural.lfeGainDb')&&input('binaural.brirFile'));
  assert.equal(input('binaural.decayTrimS').value,'');
  assert.equal(input('binaural.externalization'),undefined);
  assert.equal(input('binaural.rt60MidS'),undefined);
  assert.equal(input('binaural.headRadiusMm'),undefined);
  assert.equal(input('binaural.sofaFile'),undefined);
  assert.equal(input('binaural.crossfeed.angleDeg'),undefined);
  assert.ok(input('outputProcessing.headphoneCalibration.source'),'HpTF calibration remains available in BRIR mode');
  // SofaLibraryPanel mounts in brir mode without the ear-wizard trigger and guards mismatched head entries.
  await new Promise(resolve=>setImmediate(resolve));
  const brirSofaPanel=element('fields').querySelector('[data-section="sofa-library"]');
  assert.ok(brirSofaPanel,'SofaLibraryPanel mounts in brir mode');
  assert.equal(brirSofaPanel.querySelector('[data-sofa-library-action="wizard"]'),null,'Ear wizard trigger is omitted in brir mode');
  const brirUseButtons=brirSofaPanel.querySelectorAll('[data-sofa-library-action="use"]');
  assert.equal(brirUseButtons.length,2);
  assert.equal(brirUseButtons[0].disabled,true,'Head entry Use profile button is disabled in brir mode');
  assert.equal(brirUseButtons[1].disabled,false,'Room entry Use profile button is enabled in brir mode');
  // Switch to hybrid mode to verify SofaLibraryPanel mounts with the ear-wizard trigger and popup/pagehide unload rollback.
  change('binaural.mode','hybrid');
  await new Promise(resolve=>setImmediate(resolve));
  const hybridSofaPanel=element('fields').querySelector('[data-section="sofa-library"]');
  assert.ok(hybridSofaPanel,'SofaLibraryPanel mounts in hybrid mode');
  const wizardBtn=hybridSofaPanel.querySelector('[data-sofa-library-action="wizard"]');
  assert.ok(wizardBtn,'Ear wizard trigger is shown in hybrid mode');
  // Regression: popup pending-start + popup-close (beforeunload/pagehide) and main-window pagehide unload roll back live preview with keepalive: true.
  {
   const origBaseURI=document.baseURI;
   const origDocEl=document.documentElement;
   const origOpen=globalThis.window.open;
   document.baseURI='http://127.0.0.1:8867/configuration.html';
   document.documentElement={lang:'en',dataset:{theme:'dark'}};
   const makeFakePopup=()=>{
    const host=new Element('main');
    host.id='earSelectionPopup';
    const listeners={};
    const popup={
     closed:false,
     focused:false,
     onbeforeunload:null,
     addEventListener(type,fn){(listeners[type]??=[]).push(fn);},
     removeEventListener(type,fn){if(listeners[type])listeners[type]=listeners[type].filter(h=>h!==fn);},
     dispatchUnload(){
      this.onbeforeunload?.();
      for(const fn of [...(listeners.pagehide??[])])fn();
     },
     focus(){this.focused=true;},
     close(){
      if(this.closed)return;
      this.closed=true;
      this.dispatchUnload();
     },
     document:{
      open(){},
      write(){},
      close(){},
      querySelector(sel){return sel==='#earSelectionPopup'?host:null;},
     },
    };
    host.ownerDocument={defaultView:popup};
    return {popup,host};
   };
   try{
    // 1. Popup pending-start + popup-close dispatches keepalive restore synchronously and never leaks livePreview on late resolve.
    previewRequests.length=0;
    const firstPopup=makeFakePopup();
    globalThis.window.open=()=>firstPopup.popup;
    wizardBtn.listeners.click();
    const modeSelect=firstPopup.host.querySelector('[data-ear-wizard-mode]');
    assert.ok(modeSelect,'Wizard setup mode selector renders in popup');
    modeSelect.value='live-preview';
    let releasePreviewStart;
    holdNextPreviewStart=new Promise(resolve=>{releasePreviewStart=resolve;});
    const submitPromise=firstPopup.host.querySelector('form').listeners.submit({preventDefault(){}});
    await new Promise(resolve=>setImmediate(resolve));
    const startPreviewReq=previewRequests.find(r=>r.body.action==='preview');
    assert.ok(startPreviewReq,'Initial live-preview request is in flight');
    // Close popup while previewProfile is still pending (fires both beforeunload and pagehide).
    firstPopup.popup.close();
    const syncRestores=previewRequests.filter(r=>r.body.action==='restore');
    assert.equal(syncRestores.length,1,'Popup unload dispatches restorePreview synchronously once for pending preview');
    assert.equal(syncRestores[0].body.previewId,startPreviewReq.body.previewId);
    assert.equal(syncRestores[0].keepalive,true,'Popup unload restorePreview sets keepalive: true');
    // Late previewProfile completion does not duplicate restorePreview and stays unmounted.
    releasePreviewStart();
    await submitPromise;
    await new Promise(resolve=>setImmediate(resolve));
    const postResolveRestores=previewRequests.filter(r=>r.body.action==='restore');
    assert.equal(postResolveRestores.length,1,'Late previewProfile resolution does not duplicate restorePreview after popup unload');
    assert.equal(firstPopup.host.querySelector('[data-ear-wizard-slot]'),null,'Stale pending start does not render round controls');

    // 2. Main-window pagehide unload restores active live preview with keepalive: true and closes popup.
    previewRequests.length=0;
    const secondPopup=makeFakePopup();
    globalThis.window.open=()=>secondPopup.popup;
    wizardBtn.listeners.click();
    secondPopup.host.querySelector('[data-ear-wizard-mode]').value='live-preview';
    secondPopup.host.querySelector('form').listeners.submit({preventDefault(){}});
    for(let i=0;i<6;i++)await new Promise(resolve=>setImmediate(resolve));
    const activePreviewReq=previewRequests.find(r=>r.body.action==='preview');
    assert.ok(activePreviewReq,'Second popup live preview is active');
    for(const fn of [...(windowListeners.pagehide??[])])fn();
    const mainUnloadRestores=previewRequests.filter(r=>r.body.action==='restore');
    assert.equal(mainUnloadRestores.length,1,'Main-window pagehide dispatches restorePreview synchronously with keepalive');
    assert.equal(mainUnloadRestores[0].body.previewId,activePreviewReq.body.previewId);
    assert.equal(mainUnloadRestores[0].keepalive,true);
    assert.equal(secondPopup.popup.closed,true,'Main-window pagehide closes open wizard popup');
   }finally{
    holdNextPreviewStart=null;
    if(origOpen===undefined)delete globalThis.window.open; else globalThis.window.open=origOpen;
    if(origBaseURI===undefined)delete document.baseURI; else document.baseURI=origBaseURI;
    if(origDocEl===undefined)delete document.documentElement; else document.documentElement=origDocEl;
   }
  }
  // Restore brir mode and clear brirFile to keep subsequent baseline assertions unchanged.
  change('binaural.mode','brir');
  change('binaural.brirFile','');
  await submit();
  assert.equal(saves,before);
  assert.equal(focusedElement,input('binaural.brirFile'));
  assert.match(element('result').textContent,/multichannel BRIR/);
  change('binaural.brirFile','D:/room.sofa');
  change('binaural.decayTrimS','-0.25');
  await submit();
  assert.equal(saves,before);
  assert.equal(focusedElement,input('binaural.decayTrimS'));
  assert.match(element('result').textContent,/zero or more seconds/);
  change('binaural.decayTrimS','0.25');
  await submit();
  assert.equal(saves,before+1);
  assert.equal(input('binaural.brirFile').attrs['aria-invalid'],undefined);
  assert.equal(playback.binaural.brirFile,'D:/room.sofa');
  assert.equal(playback.binaural.decayTrimS,0.25);
  change('binaural.decayTrimS','0');
  element('toJson').onclick();
  assert.equal(JSON.parse(element('rawConfig').value).binaural.decayTrimS,0);
  change('binaural.mode','crossfeed');
  element('toJson').onclick();
  assert.equal(JSON.parse(element('rawConfig').value).binaural.decayTrimS,0,'switching modes retains the selected room and explicit zero');
  change('binaural.mode','brir');
  change('binaural.brirFile','');
  change('binaural.mode','hybrid');
  element('toJson').onclick();
  const removedRoom=JSON.parse(element('rawConfig').value);
  assert.equal(removedRoom.binaural.mode,'hybrid');
  assert.equal(removedRoom.binaural.brirFile,null);
  assert.equal(removedRoom.binaural.decayTrimS,null,'removing the room clears its hidden decay limit');
  validatePlayback(removedRoom);
  change('binaural.mode','brir');
  assert.equal(input('binaural.decayTrimS').value,'');
  change('binaural.brirFile','D:/room.sofa');
  change('binaural.decayTrimS','0.25');
  change('binaural.decayTrimS','');
  element('toJson').onclick();
  assert.equal(JSON.parse(element('rawConfig').value).binaural.decayTrimS,null);
  change('binaural.brirFile','D:/room.txt');
  await submit();
  assert.equal(saves,before+1);
  assert.equal(focusedElement,input('binaural.brirFile'));
  assert.equal(input('binaural.brirFile').attrs['aria-invalid'],'true');
  assert.match(element('result').textContent,/\.wav or \.sofa/);
  change('binaural.brirFile','D:/room.wav');
  change('binaural.mode','hybrid');
  assert.equal(profile().value,'user-sofa');
  change('binaural.sofaFile','');
  await submit();
  assert.equal(saves,before+1);
  assert.equal(focusedElement,input('binaural.sofaFile'));
  assert.match(element('result').textContent,/SADIE II H7/);
  change('binaural.sofaFile','D:/head.SOFA');
  chooseProfile('sadie-h7');
  element('toJson').onclick();
  assert.equal(JSON.parse(element('rawConfig').value).binaural.sofaFile,null);
  chooseProfile('user-sofa');
  assert.equal(input('binaural.sofaFile').value,'D:/head.SOFA');
  change('binaural.sofaFile','');
  change('outputBackend','wasapi');
  assert.equal(profile().value,'user-sofa');
  assert.equal(input('binaural.sofaFile').value,'','switching outputs must not reinstate a cleared custom profile');
  await submit();
  assert.equal(saves,before+1);
  assert.equal(focusedElement,input('binaural.sofaFile'));
  change('outputBackend','asio');
  change('binaural.sofaFile','D:/head.SOFA');
  change('binaural.mode','brir');
  assert.equal(profile(),null);
  assert.equal(input('binaural.decoder'),undefined);
  assert.equal(input('binaural.nearFieldDvf'),undefined);
  change('renderer','roar');
  assert.equal(input('sampleRate').value,'96000');
  assert.ok(!input('sampleRate').disabled);
  assert.equal(input('outputLayout').value,'9.1.6');
  element('toJson').onclick();
  const restored=JSON.parse(element('rawConfig').value);
  assert.deepEqual(restored.outputProcessing.trim,speakerConfig.outputProcessing.trim);
  assert.deepEqual(restored.routing,speakerConfig.routing);
  assert.equal(restored.outputProcessing.convolution.channelFiles.C,'D:/center.wav');
  assert.deepEqual(restored.outputProcessing.eq.channelBands.C,[band]);
  change('renderer','binaural');
  assert.equal(input('binaural.brirFile').value,'D:/room.wav');
  assert.equal(input('binaural.mode').value,'brir');
  for(const backend of ['asio','wasapi']){
   if(backend==='wasapi')change('outputBackend',backend);
   assert.equal(input('renderer').value,'binaural');
   assert.ok(!input('sampleRate').disabled);
   assert.equal(input('lsac.filterFile'),undefined);
   assert.ok(input('outputProcessing.trim.0')&&input('outputProcessing.delayFrames.1'));
   assert.equal(input('outputProcessing.trim.2'),undefined);
   assert.equal(input('lsac.trim.0'),undefined);
   assert.ok(eqScopeBtn('L')&&eqScopeBtn('R')&&!eqScopeBtn('C'));
   assert.ok(convEnable()&&convField('outputProcessing.convolution.channelFiles.R'));
   assert.equal(convField('outputProcessing.convolution.channelFiles.C'),undefined);
   await submit();
   assert.equal(playback.outputBackend,backend);
   assert.equal(playback.outputLayout,'7.1.4');
   assert.equal(playback.renderer,'binaural');
   assert.equal(playback.mode,null);
   assert.equal(playback.binaural.brirFile,'D:/room.wav');
   assert.equal(playback.binaural.sofaFile,'D:/head.SOFA');
   assert.equal(playback.binaural.profile,undefined);
   assert.deepEqual(playback.outputProcessing.trim,speakerConfig.outputProcessing.trim.slice(6,8));
   assert.deepEqual(playback.outputProcessing.eq.channelBands,{R:[band]});
   assert.deepEqual(playback.outputProcessing.convolution.channelFiles,{L:'D:/left.wav'});
   assert.deepEqual(playback.routing.physicalChannels,[9,8]);
   for(const key of ['delayFrames','mute','invert'])assert.equal(playback.outputProcessing[key].length,2);
   const checked=validatePlayback(playback);
   if(checked){
    assert.equal(checked.deviceOutputLayout,'2.0');
    assert.equal(checked.sourceChannels,2);
   }
  }
  input('master').listeners.input();
  for(const [code,field] of [
   ['InvalidBinauralConfig','binaural.headRadiusMm'],
   ['BinauralBrirRequired','binaural.brirFile'],
   ['BinauralConflictsWithLsac','lsac.enabled'],
   ['BinauralRequiresStereo48000','sampleRate'],
   ['InvalidBinauralSampleRate','sampleRate'],
   ['BinauralRequiresStereo','outputBackend'],
   ['InvalidBinauralConfig','binaural.decoder'],
   ['InvalidBinauralConfig','binaural.nearFieldDvf'],
   ['ExternalTrackerUnavailable','binaural.headTracking.enabled'],
   ['InvalidDesktopPlaybackPath','binaural.sofaFile'],
   ['InvalidCalibrationChannelCount','outputProcessing.trim.0'],
  ]){
   nextPutError={error:code,field};
   await submit();
   const feedback=element('result').textContent;
   assert.ok(feedback&&!feedback.includes(code),code);
   if(code==='BinauralRequiresStereo48000')assert.match(feedback,/renderer version.*48000 Hz/);
   assert.equal(focusedElement,input(field)??element('rawConfig'),code);
   assert.equal(input('bridgeDll').attrs['aria-invalid'],undefined);
  }
  const raw={...playback,sampleRate:32000};
  applyJson(raw);
  assert.equal(input('sampleRate').value,'32000');
  assert.equal(input('sampleRate').children[0].disabled,true);
  assert.ok(!input('sampleRate').disabled,'an invalid imported rate remains repairable');
  const savesBeforeRate=saves;
  await submit();
  assert.equal(saves,savesBeforeRate);
  assert.equal(focusedElement,input('sampleRate'));
  assert.match(element('result').textContent,/44\.1, 48, 88\.2/);
  change('sampleRate','48000');
  await submit();
  assert.equal(playback.sampleRate,48000);
  assert.ok(!input('sampleRate').disabled);
  for(const invalidRate of [null,'44100',48000.5]){
   const invalid={...playback,sampleRate:invalidRate};
   applyJson(invalid);
   const count=saves;
   await submit();
   assert.equal(saves,count);
   assert.equal(focusedElement,input('sampleRate'));
   assert.deepEqual(JSON.parse(element('rawConfig').value),invalid);
   if(process.env.NSP_SCHEDULER_TEST_EXE)assertValidatePlaybackError(invalid,'InvalidBinauralSampleRate');
  }
  for(const [path,badValue] of [['decoder','unknown'],['nearFieldDvf','false']]){
   const invalid=structuredClone(playback);
   invalid.binaural.mode='hybrid';
   invalid.binaural[path]=badValue;
   applyJson(invalid);
   const count=saves;
   await submit();
   assert.equal(saves,count);
   assert.equal(focusedElement,input('binaural.'+path));
   assert.match(element('result').textContent,path==='decoder'?/BiMagLS.*MagLS-PC/:/DVF/);
   assert.deepEqual(JSON.parse(element('rawConfig').value),invalid);
  }
  const bad=structuredClone(playback);
  bad.outputProcessing.eq.channelBands.C=[band];
  applyJson(bad);
  const savesBeforeBad=saves;
  await submit();
  assert.equal(saves,savesBeforeBad);
  assert.equal(focusedElement,element('rawConfig'));
  assert.deepEqual(JSON.parse(element('rawConfig').value),bad);
  assert.match(element('result').textContent,/only L and R/);
  {
   const start=structuredClone(playback);
   assert.equal(start.binaural.headTracking,undefined,'old profiles keep tracking omitted');
   applyJson(start);
   const tracker=key=>input('binaural.headTracking.'+key);
   const source=value=>change('binaural.headTracking.source',value);
   const saveTracking=async expected=>{
    const count=saves;
    await submit();
    assert.equal(saves,count+1,element('result').textContent);
    assert.deepEqual(playback.binaural.headTracking,expected);
    const checked=validatePlayback(playback);
    if(checked)for(const [key,value] of Object.entries(expected))assert.equal(checked.playback.binaural.headTracking[key],value);
   };
   assert.equal(tracker('source').value,'none');
   assert.equal(tracker('enabled').checked,false);
   assert.equal(tracker('enabled').disabled,true,'Enable head tracking is disabled when source is None');
   assert.match(tracker('enabled').parentElement.querySelector('small').textContent,/tracker source/i);
   // Imported {source: "none", enabled: true} must remain repairable instead of checked+disabled.
   applyJson({...start,binaural:{...start.binaural,headTracking:{source:'none',enabled:true}}});
   assert.equal(tracker('source').value,'none');
   assert.equal(tracker('enabled').checked,true);
   assert.equal(tracker('enabled').disabled,false,'imported {source: "none", enabled: true} stays enabled for UI repair');
   const savesBeforeBrokenTracking=saves;
   await submit();
   assert.equal(saves,savesBeforeBrokenTracking,'submitting {source: "none", enabled: true} is blocked before repair');
   assert.equal(focusedElement,tracker('enabled'),'validation focuses the repairable Enable head tracking checkbox');
   tracker('enabled').checked=false;
   tracker('enabled').listeners.change();
   assert.equal(tracker('enabled').disabled,true,'unchecking Enable head tracking while source is None locks the toggle');
   await saveTracking({source:'none',enabled:false});
   applyJson(start);
   source('opentrack');
   assert.equal(tracker('enabled').disabled,false,'selecting a concrete tracker enables the toggle');
   assert.equal(tracker('enabled').checked,true,'switching from none to a concrete tracker auto-checks Enable head tracking');
   change('binaural.headTracking.invertAxes','5');
   await saveTracking({enabled:true,source:'opentrack',port:4242,invertAxes:5});
   // Scenario: pausing a configured tracker preserves source and transport fields.
   tracker('enabled').checked=false;
   tracker('enabled').listeners.change();
   await saveTracking({enabled:false,source:'opentrack',port:4242,invertAxes:5});
   tracker('enabled').checked=true;
   tracker('enabled').listeners.change();
   await saveTracking({enabled:true,source:'opentrack',port:4242,invertAxes:5});
   source('osc');
   assert.equal(tracker('invertAxes'),undefined);
   assert.equal(tracker('oscPath').value,'/SceneRotator/quaternions');
   change('binaural.headTracking.port','8000');
   change('binaural.headTracking.oscPath','/x//q');
   const beforeInvalid=saves;
   await submit();
   assert.equal(saves,beforeInvalid);
   assert.equal(focusedElement,tracker('oscPath'));
   assert.match(element('result').textContent,/OSC address/);
   source('opentrack');
   element('toJson').onclick();
   const restoredOpenTrack=JSON.parse(element('rawConfig').value);
   assert.equal(restoredOpenTrack.binaural.headTracking.source,'opentrack');
   assert.equal(restoredOpenTrack.binaural.headTracking.oscPath,undefined);
   validatePlayback(restoredOpenTrack);
   source('osc');
   change('binaural.headTracking.port','8000');
   change('binaural.headTracking.oscPath','/q');
   await saveTracking({enabled:true,source:'osc',port:8000,invertAxes:0,oscPath:'/q'});
   source('usb-imu');
   await submit();
   assert.equal(saves,beforeInvalid+1);
   assert.equal(focusedElement,tracker('serialPort'));
   change('binaural.headTracking.serialPort','7');
   await saveTracking({enabled:true,source:'usb-imu',port:8000,invertAxes:0,oscPath:'/q',serialPort:7});
   source('midi');
   const picker=element('fields').querySelector('[data-midi-inputs]');
   const scanBtn=element('fields').querySelector('[data-scan-midi]');
   const midiRow=picker.parentElement.parentElement;
   assert.equal(tracker('midiDevice').hidden,true,'raw MIDI device ID stays hidden until custom mode or unmatched saved ID');
   assert.equal(midiRow.children[1],picker.parentElement,'friendly MIDI dropdown and List inputs appear before raw input');
   assert.equal(midiRow.children[2],tracker('midiDevice'));
   await submit();
   assert.equal(focusedElement,picker,'validation focuses the visible MIDI inputs dropdown when raw input is hidden');
   assert.equal(midiQueries,0,'opening the MIDI configuration must not scan devices');
   await scanBtn.onclick();
   assert.equal(midiQueries,1);
   assert.equal(tracker('midiDevice').value,'','listing inputs never activates the first device');
   assert.equal(tracker('midiDevice').hidden,true);
   assert.ok(!picker.disabled);
   assert.deepEqual(picker.children.map(item=>item.value),['',midiDevice,'__custom__']);
   picker.value='__custom__';picker.listeners.change();
   assert.equal(tracker('midiDevice').hidden,false,'choosing Custom device ID reveals the raw input');
   assert.equal(focusedElement,tracker('midiDevice'));
   picker.value=midiDevice;picker.listeners.change();
   assert.equal(tracker('midiDevice').hidden,true,'choosing a friendly MIDI input hides the raw input again');
   assert.equal(tracker('midiDevice').value,midiDevice);
   await saveTracking({enabled:true,source:'midi',port:8000,invertAxes:0,oscPath:'/q',serialPort:7,midiDevice});
   // Duplicate MIDI device names render with numbered friendly suffixes and keep raw WinMM ID in title.
   const dupA='\\\\?\\usb#vid_1234&pid_1060#first';
   const dupB='\\\\?\\usb#vid_1234&pid_1060#second';
   const prevMockMidi=mockMidiDevices;
   mockMidiDevices=[
    {name:'Supperware Head Tracker',midiDevice:dupA,selectable:true},
    {name:'Supperware Head Tracker',midiDevice:dupB,selectable:true},
    {name:'Supperware fixture',midiDevice,selectable:true}
   ];
   await scanBtn.onclick();
   mockMidiDevices=prevMockMidi;
   assert.deepEqual(
    picker.children.slice(1,-1).map(item=>[item.textContent,item.title]),
    [['Supperware Head Tracker (1)',dupA],['Supperware Head Tracker (2)',dupB],['Supperware fixture',midiDevice]]
   );
   assert.equal(tracker('midiDevice').value,midiDevice,'rescanning never overwrites an existing saved device ID');
   // Unmatched saved MIDI device ID reveals custom input while offline scan disables List inputs.
   applyJson({...playback,binaural:{...playback.binaural,headTracking:{enabled:true,source:'midi',midiDevice:'\\\\?\\usb#vid_1234&pid_1060#unmatched'}}});
   assert.equal(tracker('midiDevice').hidden,false,'an unmatched saved MIDI ID stays visible for editing');
   assert.equal(element('fields').querySelector('[data-midi-inputs]').value,'__custom__');
   midiInputsOffline=true;
   const offlineScanBtn=element('fields').querySelector('[data-scan-midi]');
   await offlineScanBtn.onclick();
   midiInputsOffline=false;
   assert.equal(offlineScanBtn.disabled,true,'List inputs is disabled when the host goes offline');
   const midiStatusEl=offlineScanBtn.parentElement.parentElement.querySelector('small');
   assert.equal(midiStatusEl.id,'trackerMidiStatus');
   assert.match(midiStatusEl.textContent,/offline/i);
   // Recover online state before continuing.
   await element('retryNow').onclick();
   assert.equal(offlineScanBtn.disabled,false,'List inputs re-enables once the host reconnects');
   applyJson({...playback,binaural:{...playback.binaural,headTracking:{enabled:true,source:'midi',port:8000,invertAxes:0,oscPath:'/q',serialPort:7,midiDevice}}});
   change('binaural.headTracking.midiDevice','invalid');
   source('usb-imu');
   change('binaural.headTracking.serialPort','not-a-number');
   source('osc');
   change('binaural.headTracking.port','');
   change('binaural.headTracking.oscPath','');
   source('none');
   assert.equal(tracker('enabled').disabled,true,'returning to None disables Enable head tracking');
   assert.equal(tracker('enabled').checked,false);
   element('toJson').onclick();
   const restoredDraft=JSON.parse(element('rawConfig').value);
   assert.deepEqual(restoredDraft.binaural.headTracking,{enabled:false,source:'none',port:8000,invertAxes:0,oscPath:'/q',serialPort:7,midiDevice});
   validatePlayback(restoredDraft);
   source('opentrack');
   assert.equal(tracker('enabled').checked,true);
   source('none');
   assert.equal(tracker('enabled').checked,false);
   assert.equal(tracker('enabled').disabled,true);
   assert.equal(tracker('serialPort'),undefined);
   applyJson(start);
   await submit();
   assert.equal(playback.binaural.headTracking,undefined);
  }
  const loudness={referenceSplDb:80,levels:[{splDb:40,lowDb:2,highDb:0.5},{splDb:80,lowDb:0,highDb:0}]};
  applyJson({...playback,outputProcessing:{...playback.outputProcessing,loudness}});
  change('outputBackend','asio');element('toJson').onclick();
  assert.equal(JSON.parse(element('rawConfig').value).outputProcessing.loudness,undefined);
  change('outputBackend','wasapi');element('toJson').onclick();
  assert.deepEqual(JSON.parse(element('rawConfig').value).outputProcessing.loudness,loudness);
  change('binaural.mode','hybrid');
  chooseProfile('sadie-h7');
  {
   const alignmentPaths=['binaural.drrFrontProtectDb','binaural.drrFrComp','binaural.preferenceTiltDbPerOct','binaural.roomDimsM.0','binaural.roomDimsM.1','binaural.roomDimsM.2'];
   assert.equal(input('binaural.drrFrontProtectDb').value,'3');
   assert.equal(input('binaural.drrFrComp').value,'0');
   assert.equal(input('binaural.preferenceTiltDbPerOct').value,'0');
   assert.equal(input('binaural.roomDimsM.0').value,'4.2');
   assert.equal(input('binaural.roomDimsM.1').value,'5');
   assert.equal(input('binaural.roomDimsM.2').value,'2.8');
   for(const path of alignmentPaths){
    const ctl=input(path);
    assert.equal(ctl.attrs.role,'spinbutton',path);
    assert.equal(ctl.dataset.scrub,'',path);
    let ancestor=ctl.parentElement,insideGeometry=false;
    while(ancestor){
     if(ancestor.dataset?.section==='binaural-geometry')insideGeometry=true;
     ancestor=ancestor.parentElement;
    }
    assert.equal(insideGeometry,false,`${path} should render inline outside Acoustic geometry`);
   }
   assert.equal(input('binaural.drrFrontProtectDb').attrs['aria-valuemin'],'0');
   assert.equal(input('binaural.drrFrontProtectDb').attrs['aria-valuemax'],'24');
   assert.equal(input('binaural.drrFrComp').attrs['aria-valuemin'],'0');
   assert.equal(input('binaural.drrFrComp').attrs['aria-valuemax'],'1');
   assert.equal(input('binaural.preferenceTiltDbPerOct').attrs['aria-valuemin'],'-1.2');
   assert.equal(input('binaural.preferenceTiltDbPerOct').attrs['aria-valuemax'],'0.6');
   assert.equal(input('binaural.roomDimsM.2').attrs['aria-valuemin'],'2.5');
   assert.equal(input('binaural.roomDimsM.2').attrs['aria-valuemax'],'12');
   const drrPreview=element('fields').querySelector('.drr-fr-comp-preview');
   assert.ok(drrPreview);
   assert.match(drrPreview.textContent,/Off/);
   assert.match(drrPreview.textContent,/Schroeder 138 Hz.*low \+3\.3 dB.*wet DI @ 8 kHz -4\.3 dB/);
   assert.doesNotMatch(drrPreview.textContent,/NaN/);

   change('binaural.drrFrontProtectDb','6.5');
   change('binaural.roomDimsM.0','6.4');
   change('binaural.roomDimsM.1','7.2');
   change('binaural.roomDimsM.2','3.1');
   change('binaural.drrFrComp','0.5');
   const previewBeforeTilt=drrPreview.textContent;
   change('binaural.preferenceTiltDbPerOct','-0.4');
   assert.notEqual(drrPreview.textContent,previewBeforeTilt,'DRR preview updates with preference tilt');
   assert.match(drrPreview.textContent,/preference tilt/);
   const previewBeforeRoom= drrPreview.dataset.inputSignature;
   change('binaural.roomDimsM.0','6.0');
   assert.notEqual(drrPreview.dataset.inputSignature,previewBeforeRoom,'DRR preview updates with room dimensions');
   change('binaural.roomDimsM.0','6.4');
   const previewBeforeRt60=drrPreview.textContent;
   change('binaural.rt60MidS','0.34');
   assert.notEqual(drrPreview.textContent,previewBeforeRt60,'DRR preview updates with RT60');
   const previewBeforeExternalization=drrPreview.dataset.inputSignature;
   change('binaural.externalization','1');
   assert.notEqual(drrPreview.dataset.inputSignature,previewBeforeExternalization,'DRR preview updates with room level');
   const previewBeforeComp=drrPreview.textContent;
   change('binaural.drrFrComp','0.75');
   assert.notEqual(drrPreview.textContent,previewBeforeComp,'DRR preview updates with compensation amount');
   assert.match(drrPreview.textContent,/Active/);
   assert.match(drrPreview.textContent,/Schroeder \d+ Hz/);
   assert.match(drrPreview.textContent,/sub-Schroeder low shelf [+-]\d+\.\d dB/);
   assert.match(drrPreview.textContent,/wet-only speaker DI @ 8 kHz [+-]\d+\.\d dB/);
   assert.match(drrPreview.textContent,/direct 500 Hz–20 kHz 0\.0 dB/);
   assert.doesNotMatch(drrPreview.textContent,/NaN/);
   for(const hiddenMode of ['crossfeed','brir']){
    change('binaural.mode',hiddenMode);
    for(const path of alignmentPaths)assert.equal(input(path),undefined,`${path} hidden in ${hiddenMode}`);
   }
   change('binaural.mode','hybrid');
   assert.equal(input('binaural.drrFrontProtectDb').value,'6.5');
   assert.equal(input('binaural.roomDimsM.0').value,'6.4');
   assert.equal(input('binaural.roomDimsM.1').value,'7.2');
   assert.equal(input('binaural.roomDimsM.2').value,'3.1');
   assert.equal(input('binaural.preferenceTiltDbPerOct').value,'−0.4');

   const savesBeforeValid=saves;
   await submit();
   assert.equal(saves,savesBeforeValid+1,element('result').textContent);
   assert.equal(Array.isArray(playback.binaural.roomDimsM),true);
   assert.deepEqual(playback.binaural.roomDimsM,[6.4,7.2,3.1]);
   assert.equal(playback.binaural.drrFrontProtectDb,6.5);
   assert.equal(playback.binaural.drrFrComp,0.75);
   assert.equal(playback.binaural.preferenceTiltDbPerOct,-0.4);

   // Live-reloadable classification: editing room alignment does not require restart.
   const savedSnapshot=structuredClone(playback);
   change('binaural.drrFrontProtectDb','4.5');
   change('binaural.roomDimsM.0','5.5');
   change('binaural.drrFrComp','0.6');
   change('binaural.preferenceTiltDbPerOct','0.2');
   element('toJson').onclick();
   const liveDraft=JSON.parse(element('rawConfig').value);
   assert.equal(Array.isArray(liveDraft.binaural.roomDimsM),true);
   assert.deepEqual(liveDraft.binaural.roomDimsM,[5.5,7.2,3.1]);
   assert.equal(liveDraft.binaural.drrFrontProtectDb,4.5);
   assert.equal(liveDraft.binaural.drrFrComp,0.6);
   assert.equal(liveDraft.binaural.preferenceTiltDbPerOct,0.2);
   assert.equal(hasStructuralChanges(savedSnapshot,liveDraft),false);

   // Out-of-range form inputs: scrubber rejects on change/blur, and an unblurred draft is caught client-side before submission.
   for(const [path,badVal,prevVal,pattern] of [
    ['binaural.roomDimsM.0','1','5.5',/2\.5.*12/],
    ['binaural.roomDimsM.2','12.5','3.1',/2\.5.*12/],
    ['binaural.drrFrontProtectDb','30','4.5',/0.*24/],
    ['binaural.drrFrComp','-0.01','0.6',/0.*1/],
    ['binaural.drrFrComp','1.01','0.6',/0.*1/],
    ['binaural.preferenceTiltDbPerOct','-1.3','0.2',/-1\.2.*0\.6/],
    ['binaural.preferenceTiltDbPerOct','0.7','0.2',/-1\.2.*0\.6/],
   ]){
    change(path,badVal);
    assert.equal(input(path).value,prevVal,`${path}=${badVal} reverts on scrubber change`);
    const beforeReject=saves;
    const ctl=input(path);
    ctl.value=badVal;
    ctl.listeners.input();
    await submit();
    assert.equal(saves,beforeReject,`${path}=${badVal} must not submit`);
    assert.equal(focusedElement,ctl,`focus ${path}`);
    assert.equal(ctl.attrs['aria-invalid'],'true',`aria-invalid ${path}`);
    assert.match(element('result').textContent,pattern,path);
    change(path,prevVal);
   }

   // Volume out-of-range via inline form controls (per-axis valid, volume < 30 m³ or > 250 m³).
   for(const [w,d,h] of [['3','3','3'],['10','10','3']]){
    change('binaural.roomDimsM.0',w);
    change('binaural.roomDimsM.1',d);
    change('binaural.roomDimsM.2',h);
    const beforeReject=saves;
    await submit();
    assert.equal(saves,beforeReject,`volume [${w},${d},${h}] must not submit`);
    assert.equal(focusedElement,input('binaural.roomDimsM.0'),`focus volume [${w},${d},${h}]`);
    for(const idx of [0,1,2])assert.equal(input(`binaural.roomDimsM.${idx}`).attrs['aria-invalid'],'true',`aria-invalid volume axis ${idx}`);
    assert.match(element('result').textContent,/30.*250/,`volume error text [${w},${d},${h}]`);
   }

   // Out-of-range Full JSON values (per-axis and volume) also target the inline controls before submission.
   for(const [fieldPath,focusPath,mutate,pattern] of [
    ['binaural.roomDimsM.0','binaural.roomDimsM.0',cfg=>{cfg.binaural.roomDimsM=[1,5,2.8];},/2\.5.*12/],
    ['binaural.roomDimsM','binaural.roomDimsM.0',cfg=>{cfg.binaural.roomDimsM=[3,3,3];},/30.*250/],
    ['binaural.roomDimsM','binaural.roomDimsM.0',cfg=>{cfg.binaural.roomDimsM=[10,10,3];},/30.*250/],
    ['binaural.drrFrontProtectDb','binaural.drrFrontProtectDb',cfg=>{cfg.binaural.drrFrontProtectDb=30;},/0.*24/],
    ['binaural.drrFrComp','binaural.drrFrComp',cfg=>{cfg.binaural.drrFrComp=1.01;},/0.*1/],
    ['binaural.preferenceTiltDbPerOct','binaural.preferenceTiltDbPerOct',cfg=>{cfg.binaural.preferenceTiltDbPerOct=0.7;},/-1\.2.*0\.6/],
   ]){
    const badJson=structuredClone(playback);
    badJson.binaural.mode='hybrid';
    mutate(badJson);
    applyJson(badJson);
    const beforeReject=saves;
    await submit();
    assert.equal(saves,beforeReject,`${fieldPath} JSON must not submit`);
    assert.equal(focusedElement,input(focusPath),`focus JSON ${fieldPath}`);
    assert.match(element('result').textContent,pattern,fieldPath);
   }

   // Restore clean hybrid defaults before continuing.
   const cleanHybrid=structuredClone(playback);
   cleanHybrid.binaural.mode='hybrid';
   cleanHybrid.binaural.roomDimsM=[4.2,5,2.8];
   cleanHybrid.binaural.drrFrontProtectDb=3;
   cleanHybrid.binaural.drrFrComp=0;
   cleanHybrid.binaural.preferenceTiltDbPerOct=0;
   applyJson(cleanHybrid);
   await submit();
   chooseProfile('sadie-h7');
  }
  change('binaural.headRadiusMm','92.5');
  change('binaural.maxDirectObjects','24');
  change('binaural.hoaOrder','4');
  const priorDelayUnit=unitToggle('delay','ms').attrs['aria-pressed']==='true'?'ms':'frames';
  unitToggle('delay','ms').onclick();
  change('outputProcessing.delayFrames.0','1');
  for(const [backend,mode] of [['wasapi','shared'],['wasapi','exclusive'],['asio',null]]){
   if(mode)change('wasapi.mode',mode);else change('outputBackend',backend);
   const rates=input('sampleRate');
   assert.deepEqual(rates.children.map(option=>option.value),['44100','48000','88200','96000','176400','192000']);
   assert.equal(rates.children[1].textContent,mode==='shared'?'Follow Windows mix rate':'48 kHz');
   for(const rate of [44100,48000,88200,96000,176400,192000]){
    const automatic=mode==='shared'&&rate===48000;
    const dvf=rate!==44100,decoder=rate===48000?'magls-pc':'bimagls';
    change('sampleRate',String(rate));
    change('binaural.decoder',decoder);
    input('binaural.nearFieldDvf').checked=dvf;
    input('binaural.nearFieldDvf').listeners.change();
    const count=saves;
    await submit();
    assert.equal(saves,count+1,element('result').textContent);
    assert.equal(playback.outputBackend,backend);
    if(mode)assert.equal(playback.wasapi.mode,mode);
    assert.equal(playback.sampleRate,rate);
    assert.equal(playback.outputProcessing.delayFrames[0],48,'1 ms uses source frames');
    assert.equal(playback.binaural.decoder,decoder);
    assert.equal(playback.binaural.nearFieldDvf,dvf);
    assert.equal(playback.binaural.sofaFile,null);
    assert.equal(playback.binaural.headRadiusMm,92.5);
    assert.equal(playback.binaural.hoaOrder,4);
    assert.equal(playback.binaural.maxDirectObjects,24);
    const checked=validatePlayback(playback);
    if(checked){
     assert.equal(checked.sourceSampleRate,48000);
     assert.equal(checked.configuredDeviceSampleRate,rate);
     assert.equal(checked.requestedDeviceSampleRate,automatic?null:rate);
     assert.equal(checked.deviceRatePolicy,automatic?'system-mix':'exact');
     assert.equal(checked.deviceSampleRate,null,'offline validation never claims an opened endpoint');
     assert.equal(checked.playback.binaural.decoder,decoder);
     assert.equal(checked.playback.binaural.nearFieldDvf,dvf);
    }
   }
  }
  unitToggle('delay',priorDelayUnit).onclick();
  change('sampleRate','44100');
  change('outputBackend','wasapi');
  assert.equal(input('sampleRate').value,'192000');
  change('sampleRate','44100');
  change('wasapi.mode','shared');
  assert.equal(input('sampleRate').value,'192000');
  change('sampleRate','48000');
  change('wasapi.mode','exclusive');
  assert.equal(input('sampleRate').value,'44100');
  change('outputBackend','asio');
  assert.equal(input('sampleRate').value,'44100');
  change('outputBackend','wasapi');
  change('wasapi.mode','shared');
  assert.equal(input('sampleRate').value,'48000');
  await submit();
  currentRevision='binaural-clock';activeConfigurationRevision=currentRevision;
  pendingConfigurationRevision=null;dspReloadError=null;
  const summary=()=>new Map(element('runtimeConfig').querySelectorAll('.runtime-item').map(row=>row.children.map(cell=>cell.textContent)));
  sessionRates={sourceSampleRate:48000,configuredDeviceSampleRate:48000,
   requestedDeviceSampleRate:null,deviceRatePolicy:'system-mix',deviceSampleRate:96000,deviceBufferFrames:192};
  await nextPoll();
  await element('reload').onclick();
  assert.equal(summary().get('Source / DSP rate'),'48,000 Hz');
  assert.equal(summary().get('Configured rate'),'48,000 Hz');
  assert.equal(summary().get('Device request'),'Follow Windows mix rate');
  assert.equal(summary().get('Reported device rate'),'96,000 Hz');
  assert.equal(summary().get('Device buffer'),'192 frames · 2.00 ms');
  {
   const confirmed=structuredClone(playback);
   const initialSession=sessionState;
   sessionState='running';
   await nextPoll();
   const before=liveApplies;
   liveApplyMode='pending';
   chooseProfile('user-sofa');
   change('binaural.sofaFile','D:/bad.sofa');
   await element('save').onclick();
   assert.equal(liveApplies,before+1,'SOFA file changes are submitted live');
   profileRollback={failed:currentRevision,restored:'binaural-clock'};
   playback=structuredClone(confirmed);currentRevision=profileRollback.restored;
   pendingConfigurationRevision=null;dspReloadError='BinauralSofaTooLarge';
   await nextPoll();
   assert.equal(profile().value,'sadie-h7');
   assert.equal(JSON.parse(element('rawConfig').value).binaural.sofaFile,null);
   assert.match(element('result').textContent,/restored the previous settings/);
   assert.match(element('result').textContent,/128 MiB/);
   assert.match(element('dirtyState').textContent,/128 MiB/);
   assert.match(element('sessionRevision').textContent,/128 MiB/);
   chooseProfile('user-sofa');
   change('binaural.sofaFile','D:/unknown-err.sofa');
   await element('save').onclick();
   assert.equal(liveApplies,before+2,'retry uses the restored document revision');
   profileRollback={failed:currentRevision,restored:'binaural-clock'};
   playback=structuredClone(confirmed);currentRevision=profileRollback.restored;
   pendingConfigurationRevision=null;dspReloadError='UnknownFutureReloadCode';
   await nextPoll();
   assert.match(element('result').textContent,/Check the head and room files before retrying/);
   chooseProfile('user-sofa');
   change('binaural.sofaFile','D:/sync-409.sofa');
   nextLiveApplyError={error:'BinauralProfileReloadFailed',dspReloadError:'BinauralSofaReadFailed'};
   await element('save').onclick();
   assert.match(element('result').textContent,/restored the previous settings/);
   assert.match(element('result').textContent,/Could not read the head profile \(SOFA\) file/);
   assert.match(element('sessionRevision').textContent,/Could not read the head profile \(SOFA\) file/);
   assert.equal(input('binaural.sofaFile').attrs['aria-invalid'],'true');
   change('binaural.sofaFile','D:/retry.sofa');
   await element('save').onclick();
   assert.equal(liveApplies,before+3,'sync 409 retry uses the restored document revision');
   change('binaural.sofaFile','D:/newer-draft.sofa');
   profileRollback={failed:currentRevision,restored:'binaural-clock'};
   playback=structuredClone(confirmed);currentRevision=profileRollback.restored;
   pendingConfigurationRevision=null;dspReloadError='InvalidBinauralConfig';
   await nextPoll();
   assert.equal(input('binaural.sofaFile').value,'D:/newer-draft.sofa');
   liveApplyMode='applied';
   await element('save').onclick();
   assert.equal(liveApplies,before+4);
   assert.equal(playback.binaural.sofaFile,'D:/newer-draft.sofa');
   profileRollback=null;
   playback=confirmed;sessionState=initialSession;
   currentRevision='binaural-clock';activeConfigurationRevision=currentRevision;
   pendingConfigurationRevision=null;dspReloadError=null;
   await nextPoll();
   await element('reload').onclick();
  }
  {
   const before={saves,liveApplies};
   const button=element('fields').querySelector('[data-recenter]');
   const feedback=button.parentElement.querySelector('small');
   const raw=element('rawConfig').value;
   assert.equal(button.type,'button');
   assert.equal(button.attrs['aria-keyshortcuts'],'Control+Alt+H');
   assert.equal(button.disabled,true,'an enabled draft cannot arm a live recenter command');
   const active=structuredClone(playback);
   active.binaural.headTracking={enabled:true,source:'opentrack'};
   sessionRates.id='tracking-one';
   sessionRates.playback=active;
   sessionRates.headTrackingStatus={fresh:false,fault:'stale',recenteredUs:null};
   await nextPoll();
   await button.onclick();
   assert.equal(recenterPosts.length,0);
   assert.match(feedback.textContent,/paused/);
   sessionRates.headTrackingStatus={fresh:true,fault:null,recenteredUs:null};
   await nextPoll();
   assert.equal(button.disabled,false);
   await button.onclick();
   assert.deepEqual(recenterPosts,[{sessionId:'tracking-one'}]);
   assert.match(feedback.textContent,/Waiting for the next pose/);
   assert.equal(button.disabled,true);
   await button.onclick();
   assert.equal(recenterPosts.length,1,'pending requests coalesce');
   sessionRates.headTrackingStatus.recenteredUs=6999;
   await nextPoll();
   assert.match(feedback.textContent,/Waiting for the next pose/,'old ACK cannot satisfy new command');
   sessionRates.headTrackingStatus.recenteredUs=7001;
   await nextPoll();
   assert.match(feedback.textContent,/Forward direction set/);
   assert.equal(button.disabled,false);
   let prevented=0;
   const shortcut={key:'H',ctrlKey:true,altKey:true,target:button,preventDefault(){prevented++;}};
   for(const ignore of [{repeat:true},{altKey:false},{isComposing:true},{target:input('binaural.mode')},{target:{isContentEditable:true}}]){
    await configKeydown({...shortcut,...ignore});
   }
   assert.equal(prevented,0);
   await configKeydown(shortcut);
   assert.equal(prevented,1);
   assert.deepEqual(recenterPosts[1],{sessionId:'tracking-one'});
   sessionRates.id='tracking-two';
   sessionRates.headTrackingStatus.recenteredUs=7002;
   await nextPoll();
   assert.match(feedback.textContent,/Tracking is live/,'a new session cannot acknowledge the previous request');
   assert.equal(element('rawConfig').value,raw);
   assert.deepEqual({saves,liveApplies},before);
   delete sessionRates.id;
   delete sessionRates.playback;
   delete sessionRates.headTrackingStatus;
   await nextPoll();
  }
  // Verify inline live tracking bar sits above the collapsed binaural-tracking subdisclosure,
  // Runtime Summary Head tracking row reflects live/waiting/stale/crossfeed/fault states,
  // Crossfeed mode disables Recenter, and typed faultDetail / HTTP 409 errors surface clearly.
  {
   const liveBar=element('fields').querySelector('.tracking-live-bar');
   const button=liveBar.querySelector('[data-recenter]');
   const feedback=liveBar.querySelector('small');
   const trackingDetails=element('fields').querySelector('[data-section="binaural-tracking"]');
   assert.ok(liveBar,'inline #headTrackingLiveBar is rendered');
   assert.ok(trackingDetails,'binaural-tracking subdisclosure is rendered');
   assert.equal(trackingDetails.querySelector('[data-recenter]'),null,'recenter button lives outside binaural-tracking subdisclosure');
   assert.equal(liveBar.parentElement,trackingDetails.parentElement,'inline live bar sits alongside binaural-tracking subdisclosure');
   assert.ok(liveBar.parentElement.children.indexOf(liveBar)<trackingDetails.parentElement.children.indexOf(trackingDetails),'inline live bar appears directly above binaural-tracking subdisclosure');
   const runtimeRow=()=>{
    const items=element('runtimeConfig').querySelectorAll('.runtime-item');
    const match=items.find(row=>row.children[0]?.textContent==='Head tracking'||row.children[0]?.textContent==='头部追踪');
    return match?{label:match.children[0].textContent,value:match.children[1].textContent,tone:match.children[1].dataset.tone??null}:null;
   };
   const active=structuredClone(playback);
   active.binaural.mode='hrtf';
   active.binaural.headTracking={enabled:true,source:'opentrack',port:4242};
   sessionRates.id='tracking-typed';
   sessionRates.playback=active;

   // Live active state
   sessionRates.headTrackingStatus={fresh:true,fault:null,faultDetail:null,recenteredUs:null};
   await nextPoll();
   assert.equal(liveBar.dataset.tone,'live');
   assert.equal(button.disabled,false);
   assert.deepEqual(runtimeRow(),{label:'Head tracking',value:'Active',tone:'online'});

   // Waiting for pose
   sessionRates.headTrackingStatus={fresh:false,fault:'noData',faultDetail:null,recenteredUs:null};
   await nextPoll();
   assert.equal(liveBar.dataset.tone,'');
   assert.equal(button.disabled,true);
   assert.deepEqual(runtimeRow(),{label:'Head tracking',value:'Waiting for data',tone:null});

   // Stale
   sessionRates.headTrackingStatus={fresh:false,fault:'stale',faultDetail:null,recenteredUs:null};
   await nextPoll();
   assert.equal(liveBar.dataset.tone,'warn');
   assert.equal(button.disabled,true);
   assert.deepEqual(runtimeRow(),{label:'Head tracking',value:'Paused (data stale)',tone:'stale'});

   // Typed UDP port conflict fault
   sessionRates.headTrackingStatus={fresh:false,fault:'socket',faultDetail:'udpPortInUse',recenteredUs:null};
   await nextPoll();
   assert.equal(liveBar.dataset.tone,'warn');
   assert.equal(button.disabled,true);
   assert.match(feedback.textContent,/UDP port 4242 is already in use/);
   assert.deepEqual(runtimeRow(),{label:'Head tracking',value:'Fault · UDP port in use',tone:'warn'});

   // Typed MIDI ambiguous device fault
   sessionRates.headTrackingStatus={fresh:false,fault:'device',faultDetail:'midiAmbiguousDevice',recenteredUs:null};
   await nextPoll();
   assert.equal(liveBar.dataset.tone,'warn');
   assert.match(feedback.textContent,/Multiple MIDI inputs matched/);
   assert.deepEqual(runtimeRow(),{label:'Head tracking',value:'Fault · Ambiguous MIDI device',tone:'warn'});

   // Crossfeed mode disables recenter even if tracker reports fresh
   active.binaural.mode='crossfeed';
   sessionRates.headTrackingStatus={fresh:true,fault:null,faultDetail:null,recenteredUs:null};
   await nextPoll();
   assert.equal(liveBar.dataset.tone,'');
   assert.equal(button.disabled,true,'crossfeed mode disables recenter');
   assert.match(feedback.textContent,/Crossfeed stays fixed/);
   assert.deepEqual(runtimeRow(),{label:'Head tracking',value:'Inactive (Crossfeed fixed)',tone:null});
   const postsBeforeCrossfeed=recenterPosts.length;
   await button.onclick();
   assert.equal(recenterPosts.length,postsBeforeCrossfeed,'clicking disabled recenter in crossfeed mode does not POST');

   // Structured HTTP 409 recenter error mapping
   active.binaural.mode='hrtf';
   sessionRates.headTrackingStatus={fresh:true,fault:null,faultDetail:null,recenteredUs:null};
   await nextPoll();
   assert.equal(button.disabled,false);
   recenterErrorResponse={status:409,body:{error:'TrackerFaulted',fault:'socket',faultDetail:'udpPortInUse'}};
   await button.onclick();
   assert.match(feedback.textContent,/UDP port 4242 is already in use/);
   recenterErrorResponse={status:409,body:{error:'TrackerCrossfeedFixed',fault:null,faultDetail:null}};
   await button.onclick();
   assert.match(feedback.textContent,/Crossfeed/);
   recenterErrorResponse=null;

   // Cleanup
   delete sessionRates.id;
   delete sessionRates.playback;
   delete sessionRates.headTrackingStatus;
   await nextPoll();
  }
  const spatialBefore={saves,liveApplies};
  const spatialBanner=element('spatialWarning'),exclusive=element('spatialExclusive');
  const spatialReport=async(format,warning,active=playback)=>{
   sessionRates.spatialAudio={format,doubleSpatialization:warning,maxDynamicObjects:12,countMismatch:false};
   sessionRates.playback=active;
   await nextPoll();
  };
  assert.equal(spatialBanner.hidden,true);
  for(const [format,label] of [
   ['WindowsSonic','Windows Sonic'],['DolbyAtmosForHeadphones','Dolby Atmos for Headphones'],['DTSHeadphoneX','DTS Headphone:X'],
   ['DolbyAtmosForSpeakers','Dolby Atmos for Speakers'],['DolbyAtmosForHomeTheater','Dolby Atmos for Home Theater'],
   ['DTSXUltra','DTS:X Ultra'],['DTSXForHomeTheater','DTS:X for Home Theater'],
  ]){
   await spatialReport(format,true);
   assert.equal(spatialBanner.hidden,false);
   assert.equal(exclusive.disabled,false);
   assert.equal(summary().get('Windows spatial sound'),label);
   assert.ok(element('spatialWarningDetail').textContent.includes(label));
   await spatialReport(format,false,{...playback,wasapi:{...playback.wasapi,mode:'exclusive'}});
   assert.equal(spatialBanner.hidden,true);
   assert.equal(summary().get('Windows spatial sound'),label);
  }
  for(const [format,label] of [['off','Off'],['unknown','Unknown'],['unavailable','Unavailable']]){
   await spatialReport(format,false);
   assert.equal(summary().get('Windows spatial sound'),label);
   assert.equal(spatialBanner.hidden,true);
  }
  await spatialReport('WindowsSonic',true,{...playback,wasapi:{...playback.wasapi,mode:'exclusive'}});
  assert.equal(spatialBanner.hidden,true,'a stale shared warning cannot override exclusive mode');
  await spatialReport('WindowsSonic',true,{...playback,wasapi:{...playback.wasapi,endpointId:'different'}});
  assert.equal(exclusive.disabled,true,'do not overwrite an unrelated endpoint draft');
  await spatialReport('DolbyAtmosForSpeakers',true);
  exclusive.onclick();
  assert.equal(input('wasapi.mode').value,'exclusive');
  assert.equal(element('save').dataset.mode,'restart');
  assert.equal(exclusive.hidden,true);
  assert.equal(spatialBanner.hidden,false,'the running device still needs protection');
  assert.match(element('spatialWarningDetail').textContent,/Save and restart/);
  assert.deepEqual({saves,liveApplies},spatialBefore,'the shortcut edits only the draft');
  delete sessionRates.playback;
  delete sessionRates.spatialAudio;
  await nextPoll();
  await element('reload').onclick();
  assert.equal(spatialBanner.hidden,true,'expired report clears the alert');
  assert.equal(input('wasapi.mode').value,'shared');
  console.log('PASS Windows spatial sound warnings, recovery and explicit WASAPI exclusive draft');
  assert.equal(element('save').disabled,true,'clean form stays disabled');
  assert.equal(element('save').dataset.mode,'live');
  change('binaural.decoder','magls-pc');
  assert.equal(element('save').dataset.mode,'restart','decoder change needs restart');
  assert.equal(element('save').disabled,false);
  change('binaural.decoder','bimagls');
  input('binaural.nearFieldDvf').checked=false;
  input('binaural.nearFieldDvf').listeners.change();
  assert.equal(element('save').dataset.mode,'live','DVF may be updated live');
  assert.equal(element('save').disabled,false);
  await element('save').onclick();
  assert.equal(playback.binaural.nearFieldDvf,false);
  change('sampleRate','96000');
  assert.equal(element('save').dataset.mode,'restart','device rate change needs restart');
  assert.equal(element('save').disabled,false);
  assert.equal(summary().get('Device request'),'Follow Windows mix rate','unapplied edits do not change reported device state');
  sessionRates={...sessionRates,deviceRatePolicy:'exact',requestedDeviceSampleRate:44100,deviceSampleRate:48000,deviceRateMismatch:true};
  await nextPoll();
  assert.equal(summary().get('Reported device rate'),'48,000 Hz (differs from request)');
  sessionRates.deviceSampleRate=0;
  await nextPoll();
  assert.equal(summary().get('Reported device rate'),'Unavailable');
  assert.equal(summary().has('Device buffer'),false);
  sessionRates.deviceSampleRate=96000;
  sessionState='faulted';backendError='WasapiUnsupportedFormat';
  await nextPoll();
  assert.equal(summary().get('Reported device rate'),'Unavailable','stopped session values must not remain active');
  assert.match(element('runtime').textContent,/WASAPI could not open/);
  setLanguage('zh');
  backendError='BinauralInitializationFailed';
  await nextPoll();
  assert.match(element('runtime').textContent,/双耳渲染启动失败/);
  assert.ok(!element('runtime').textContent.includes('faulted'));
  setLanguage('en');
  backendError=null;sessionState='running';sessionRates={};
  change('outputBackend','aoip');
  assert.equal(input('renderer').value,'roar');
  assert.equal(input('sampleRate').value,'48000');
  assert.equal(input('binaural.mode'),undefined);
  assert.equal(input('renderer').children.find(o=>o.value==='binaural').disabled,true);
  console.log('PASS binaural ASIO/WASAPI stereo form, channel migration, FIR/EQ, profile and error attribution');
 }
 {
  // The editor has an unsaved AoIP draft. Only the running session's
  // playback and fresh, explicit measurements can describe the live input.
  const before={saves,liveApplies,playback:structuredClone(playback),draft:input('outputBackend').value};
  const hint=()=>element('inputHealthHint').textContent;
  const summary=()=>new Map(element('runtimeConfig').querySelectorAll('.runtime-item').map(row=>row.children.map(cell=>cell.textContent)));
  const fixed={...playback,outputBackend:'asio',sourcePolicy:'fixed',sourceStream:2,pcmCapture:{enabled:true,routeToOutput:false}};
  const unified={...fixed,sourcePolicy:'unified',sourceStream:0};
  const error={enabled:true,state:'error',exitCode:24};
  const ready={enabled:true,state:'watch-ready',exitCode:0};
  const waiting={enabled:true,state:'waiting',sourceCount:0,ingressErrors:0,capturedFrames:48000};
  const active={...waiting,state:'capturing',sourceCount:1,capturedFrames:0};
  const idle={state:'waiting',receivedFrames:0,writtenFrames:0};
  const frames={state:'running',receivedFrames:4800,writtenFrames:9600};
  const pollHealth=async(health,current=unified)=>{
   sessionRates={playback:current};
   inputHealth=health;
   await nextPoll();
  };
  for(const lang of ['en','zh']){
   setLanguage(lang);
   const zh=lang==='zh';
   const capture=zh?'PCM 捕获':'PCM capture';
   const captured=zh?'PCM 累计捕获帧数':'PCM frames captured (total)';
   const telemetry=zh?'实时遥测':'Live telemetry';
   const modeLabel=zh?'PCM 输入识别结果':'Detected PCM input';
   const counts=zh?'输出端累计接收 / 写入帧数':'Output frames received / written (total)';
   dataState='waiting-or-stale';
   await pollHealth({mediaFoundation:error,pcmCapture:waiting,output:idle},fixed);
   assert.match(hint(),/Media Foundation.*24.*%ProgramData%\\Merula.*MftRuntime/);
   assert.match(hint(),zh?/访问权限/:/access/);
   assert.match(summary().get('Media Foundation'),/24/);
   assert.match(summary().get(capture),zh?/暂无活动音源/:/No active source/);
   assert.equal(summary().get(captured),'48,000','No current binding can coexist with previous capture');
   assert.equal(summary().get(counts),'0 / 0');
   assert.equal(element('faultRecoveryBanner').hidden,true);
   await pollHealth({mediaFoundation:ready,pcmCapture:waiting,output:idle});
   assert.match(summary().get('Media Foundation'),zh?/监听器已就绪/:/Watcher ready/);
   assert.match(hint(),zh?/PCM.*端点.*PID/:/PCM.*endpoint.*PID/);
   await pollHealth({mediaFoundation:ready,pcmCapture:active,output:idle},fixed);
   assert.match(summary().get(capture),zh?/已绑定 1 路/:/1 source bound/);
   assert.match(hint(),zh?/固定源流 2.*选流方式/:/fixed stream 2.*source selection policy/i);
   assert.equal(summary().get(captured),'0','A binding does not imply frames');
   assert.equal(summary().has(modeLabel),false);
   for(const [stereoMode,label] of [
    ['direct',zh?/声明.*2\.0/:/Declared.*2\.0/],
    ['padded',zh?/补零立体声/:/Zero-padded stereo/],
    ['other',zh?/多声道或其他/:/Multichannel or other/],
    ['mixed',zh?/混合输入类型/:/Mixed input types/]
   ]){
    await pollHealth({pcmCapture:{...active,stereoMode},output:frames});
    assert.match(summary().get(modeLabel),label);
   }
   for(const update of [{sourceCount:0},{sourceCount:null},{state:'waiting'},{state:'stale'},{enabled:false},{stereoMode:'unexpected'},{stereoMode:null}]){
    await pollHealth({pcmCapture:{...active,stereoMode:'padded',...update},output:frames});
    assert.equal(summary().has(modeLabel),false,'Only known active modes may appear');
   }
   await pollHealth({pcmCapture:waiting,output:idle},fixed);
   assert.match(hint(),zh?/尚未收到.*固定源流 2/:/no frames.*fixed stream 2/);
   await pollHealth({pcmCapture:active,output:idle},{...fixed,outputBackend:'wasapi',pcmCapture:{enabled:true,routeToOutput:true}});
   assert.equal(hint(),'','Direct WASAPI PCM bypasses the fixed spatial slot');
   await pollHealth({pcmCapture:{...active,capturedFrames:4800},output:frames},fixed);
   assert.equal(hint(),'','Totals are not evidence of audible output or a routing error');
   assert.match(summary().get(telemetry),zh?/状态已过期/:/out of date/);
   assert.equal(summary().get(captured),'4,800','Missing visualization telemetry is not a capture failure');
   assert.equal(summary().get(counts),'4,800 / 9,600');
   dataState='live';
   await pollHealth({pcmCapture:waiting,output:frames},fixed);
   assert.equal(hint(),'','An idle PCM input alone must not imply silent spatial output');
   assert.equal(summary().has(telemetry),false);
   await pollHealth({pcmCapture:{...waiting,state:'ambiguous'},output:idle});
   assert.match(hint(),zh?/多个应用.*PID/:/Multiple apps.*PID/);
   await pollHealth({pcmCapture:{...active,ingressErrors:1},output:idle},fixed);
   assert.match(hint(),zh?/入口 DLL/:/ingress DLL/);
   for(const state of ['unavailable','stopped']){
    await pollHealth({pcmCapture:{enabled:true,state},output:idle});
    assert.match(hint(),zh?/捕获不可用.*采集 DLL/:/capture is unavailable.*capture DLL/);
   }
   await pollHealth({mediaFoundation:error,output:{...idle,state:'faulted'}});
   assert.match(hint(),zh?/输出端报告故障/:/output reported a fault/);
   assert.doesNotMatch(hint(),/24/);
  }
  setLanguage('en');
  for(const state of ['pending','stale','disabled','unknown','unsupported']){
   await pollHealth({mediaFoundation:{...error,state},pcmCapture:{...waiting,state,ingressErrors:1},output:{...idle,state}},fixed);
   assert.equal(hint(),'');
   assert.doesNotMatch([...summary().values()].join(' '),/No active source|Adapter failed|fixed source stream|input error/i);
  }
  for(const health of [null,{}, {mediaFoundation:{...error,enabled:false},pcmCapture:{...waiting,enabled:false}},
   {mediaFoundation:{...error,enabled:null},pcmCapture:{...waiting,sourceCount:null},output:idle},
   {pcmCapture:{...waiting,sourceCount:'0'},output:idle},
   {pcmCapture:waiting,output:{...idle,receivedFrames:null}},
   {pcmCapture:waiting,output:{...idle,receivedFrames:'0'}},
   {pcmCapture:waiting,output:{...idle,state:'stale'}},
   {pcmCapture:waiting,output:{...idle,state:'unsupported'}}]){
   await pollHealth(health);
   assert.equal(hint(),'','Missing or stale measurements must not imply silence');
  }
  for(const state of ['invalid-config','untrusted-controller','unavailable']){
   await pollHealth({mediaFoundation:{...error,state}});
   assert.match(hint(),/Media Foundation/);
   assert.doesNotMatch(hint(),/24|MftRuntime/);
  }
  await pollHealth({mediaFoundation:{...error,exitCode:'24'}});
  assert.doesNotMatch(hint(),/24|MftRuntime/);
  backendError='WasapiUnsupportedFormat';
  await pollHealth({mediaFoundation:error});
  assert.equal(hint(),'');
  assert.match(element('runtime').textContent,/WASAPI could not open/);
  backendError=null;
  sessionState='faulted';
  await pollHealth({mediaFoundation:error,pcmCapture:active,output:idle});
  assert.equal(element('faultRecoveryBanner').hidden,false);
  assert.equal(hint(),'');
  assert.equal(summary().has('Media Foundation'),false);
  sessionState='running';sessionRates={};inputHealth=null;dataState=null;
  await nextPoll();
  assert.deepEqual({saves,liveApplies,playback,draft:input('outputBackend').value},before);
  console.log('PASS read-only EN/ZH input diagnostics, MF adapter errors, PCM binding, fixed stream and stale status guards');
 }
 // Regression: 96 kHz ASIO device still plots EQ response at the fixed 48 kHz DSP sample rate (15 kHz LP Q=0.7 -> -16.01 dB at 20 kHz, auto-expanding to ±24 dB with y=179.4, not 96 kHz -7.27 dB / y~161.5).
 playback={
  renderer:'roar',mode:'olr',outputBackend:'asio',outputLayout:'7.1.4',sourcePolicy:'fixed',sourceStream:0,
  bridgeDll:'D:/bridge.dll',asioDll:'D:/asio.dll',rendererDll:'D:/lira.dll',driver:'asio:{fixture}',
  sampleRate:96000,bufferFrames:256,clockSync:false,prebufferFrames:512,drainTimeoutMs:200,master:1,
  mediaFoundation:{enabled:false},positionMapping:{mode:'scaled',reference:1},
  recording:{rawStreamStats:false,pcm:false,telemetrySnapshots:false},
  outputProcessing:{eq:{enabled:true,preampDb:0,globalBands:[{enabled:true,type:'LP',frequencyHz:15000,gainDb:0,q:0.7}],channelBands:{}}}
 };
 currentRevision='eq-96k-dsp-rate-base';activeConfigurationRevision=currentRevision;pendingConfigurationRevision=null;dspReloadError=null;
 await nextPoll();
 await element('reload').onclick();
 const eqSvg=element('fields').querySelector('.eq-graph-svg');
 assert.ok(eqSvg,'EQ SVG graph renders for 96 kHz ASIO device');
 assert.equal(eqSvg.attrs['data-scale-db'],'24','Curve exceeding ±12 dB auto-expands graph scale to ±24 dB');
 const curvePath=eqSvg.querySelectorAll('path').find(p=>p.attrs['data-eq-curve']==='effective');
 assert.ok(curvePath,'EQ composite curve path renders');
 const curveSegments=curvePath.attrs.d.trim().split(/\s+/);
 const lastCoord=curveSegments[curveSegments.length-1];
 const [lastX,lastY]=lastCoord.split(',').map(Number);
 assert.equal(lastX,900,'Last curve point is at 20 kHz right edge (x=900)');
 assert.ok(Math.abs(lastY-179.4)<=0.2,`20 kHz magnitude for 15 kHz LP Q=0.7 on 96 kHz ASIO device plots at 48 kHz DSP rate (-16.01 dB on ±24 dB scale => y~179.4, got ${lastY})`);
 // Locking ±12 dB clamps the -16.01 dB point to the bottom border (y=212) and shows off-scale feedback until Auto or ±24 dB is selected.
 const scaleAutoBtn=element('fields').querySelectorAll('button').find(b=>b.dataset.eqScale==='auto');
 const scale12Btn=element('fields').querySelectorAll('button').find(b=>b.dataset.eqScale==='12');
 const scale24Btn=element('fields').querySelectorAll('button').find(b=>b.dataset.eqScale==='24');
 assert.ok(scaleAutoBtn,'Auto scale button renders alongside ±12 dB and ±24 dB');
 assert.equal(scaleAutoBtn.attrs['aria-pressed'],'true');
 assert.equal(scale12Btn.attrs['aria-pressed'],'false');
 assert.equal(scale24Btn.attrs['aria-pressed'],'false');
 scale12Btn.listeners.click();
 assert.equal(eqSvg.attrs['data-scale-db'],'12','Explicit ±12 dB lock overrides auto-expansion');
 assert.equal(scaleAutoBtn.attrs['aria-pressed'],'false');
 assert.equal(scale12Btn.attrs['aria-pressed'],'true');
 assert.equal(eqSvg.attrs['data-off-scale'],'bottom','Manual ±12 dB flags bottom off-scale clipping');
 assert.ok(eqSvg.querySelector('[data-eq-off-scale="bottom"]'),'Bottom off-scale indicator renders in SVG');
 const scaleNoticeEl=element('fields').querySelector('[data-eq-scale-notice="true"]');
 assert.ok(scaleNoticeEl&&scaleNoticeEl.hidden===false,'Compact off-scale notice becomes visible when ±12 dB clips');
 const lockedPath=eqSvg.querySelectorAll('path').find(p=>p.attrs['data-eq-curve']==='effective');
 const [,lockedLastY]=lockedPath.attrs.d.trim().split(/\s+/).at(-1).split(',').map(Number);
 assert.equal(lockedLastY,212,'Explicit ±12 dB lock clamps -16.01 dB to bottom border y=212');
 scaleAutoBtn.listeners.click();
 assert.equal(scaleAutoBtn.attrs['aria-pressed'],'true','Clicking Auto restores auto scale mode');
 assert.equal(eqSvg.attrs['data-scale-db'],'24','Auto restores ±24 dB when response exceeds ±12 dB');
 assert.equal(scaleNoticeEl.hidden,true,'Auto hides off-scale clipping notice');
 // Regression: manual and automatic EQ scope switches must preserve unsaved form drafts (e.g. master) and block leaving a scope with a blank EQ field instead of silently reverting it.
 playback={
  renderer:'roar',mode:'olr',outputBackend:'asio',outputLayout:'7.1.4',sourcePolicy:'fixed',sourceStream:0,
  bridgeDll:'D:/bridge.dll',asioDll:'D:/asio.dll',rendererDll:'D:/lira.dll',driver:'asio:{fixture}',
  sampleRate:48000,bufferFrames:256,clockSync:false,prebufferFrames:512,drainTimeoutMs:200,master:1,
  mediaFoundation:{enabled:false},positionMapping:{mode:'scaled',reference:1},
  recording:{rawStreamStats:false,pcm:false,telemetrySnapshots:false},
  outputProcessing:{eq:{enabled:true,preampDb:-3.5,globalBands:[],channelBands:{L:[{enabled:true,type:'PK',frequencyHz:63,gainDb:-6.2,q:4.5}]}}}
 };
 currentRevision='eq-scope-draft-base';activeConfigurationRevision=currentRevision;pendingConfigurationRevision=null;dspReloadError=null;
 await nextPoll();
 await element('reload').onclick();
 eqScopeBtn('L').listeners.click();
 assert.equal(eqScopeBtn('L').attrs['aria-pressed'],'true');
 // Path 1: edit master to 0.734, fire input + change, then manually switch scope L -> R.
 input('master').value='0.734';
 input('master').listeners.input();
 input('master').listeners.change();
 eqScopeBtn('R').listeners.click();
 assert.equal(eqScopeBtn('R').attrs['aria-pressed'],'true','Manual scope switch activates R');
 assert.equal(input('master').value,'0.734','Manual EQ scope switch preserves unsaved master draft');
 await element('configForm').listeners.submit({preventDefault(){}});
 assert.equal(playback.master,0.734,'Save after manual EQ scope switch writes 0.734 instead of reverting to 1');
 // Path 2: reset master to 1 on server, edit master to 0.734, then import Channel: R while on L (automatic scope switch).
 playback.master=1;
 currentRevision='eq-scope-auto-import-base';activeConfigurationRevision=currentRevision;pendingConfigurationRevision=null;dspReloadError=null;
 await nextPoll();
 await element('reload').onclick();
 eqScopeBtn('L').listeners.click();
 input('master').value='0.734';
 input('master').listeners.input();
 input('master').listeners.change();
 eqImport().files=[{text:async()=>'Channel: R\nFilter 1: ON PK Fc 400 Hz Gain 3 dB Q 1\n'}];
 await eqImport().listeners.change();
 assert.equal(element('result').dataset.error,'false');
 assert.equal(eqScopeBtn('R').attrs['aria-pressed'],'true','Automatic Channel: R import switches active scope to R');
 assert.equal(input('master').value,'0.734','Automatic EQ scope switch on import preserves unsaved master draft');
 await element('configForm').listeners.submit({preventDefault(){}});
 assert.equal(playback.master,0.734,'Save after automatic Channel: R import writes 0.734 instead of reverting to 1');
 assert.deepEqual(playback.outputProcessing.eq.channelBands.R,[{enabled:true,type:'PK',frequencyHz:400,gainDb:3,q:1}]);
 // Path 3: blank EQ band field on R must not silently revert to 400 when attempting R -> L (manual or automatic import).
 const rFreqInputs=element('fields').querySelectorAll('input').filter(i=>i.dataset.eqProp==='frequencyHz');
 assert.equal(rFreqInputs.length,1);
 assert.equal(rFreqInputs[0].value,'400');
 rFreqInputs[0].value='';
 rFreqInputs[0].listeners.input();
 assert.equal(rFreqInputs[0].attrs['aria-invalid'],'true');
 eqScopeBtn('L').listeners.click();
 assert.equal(eqScopeBtn('R').attrs['aria-pressed'],'true','Manual R -> L is blocked while R has a blank EQ field');
 assert.equal(eqScopeBtn('L').attrs['aria-pressed'],'false');
 assert.equal(element('result').dataset.error,'true');
 assert.equal(element('fields').querySelectorAll('input').filter(i=>i.dataset.eqProp==='frequencyHz')[0].value,'','Blank EQ field on R is preserved instead of reverting to 400');
 // Automatic import targeting L while R has a blank field is also blocked before mutating L.
 eqImport().files=[{text:async()=>'Channel: L\nFilter 1: ON PK Fc 250 Hz Gain -2 dB Q 1\n'}];
 await eqImport().listeners.change();
 assert.equal(eqScopeBtn('R').attrs['aria-pressed'],'true','Automatic Channel: L import does not leave R while R has a blank EQ field');
 assert.equal(element('result').dataset.error,'true');
 assert.equal(element('fields').querySelectorAll('input').filter(i=>i.dataset.eqProp==='frequencyHz')[0].value,'');
 assert.equal(playback.outputProcessing.eq.channelBands.L[0].frequencyHz,63);
 // Restoring a valid value on R allows switching R -> L cleanly.
 rFreqInputs[0].value='420';
 rFreqInputs[0].listeners.input();
 eqScopeBtn('L').listeners.click();
 assert.equal(eqScopeBtn('L').attrs['aria-pressed'],'true','R -> L succeeds after restoring valid frequency on R');
 assert.equal(element('fields').querySelectorAll('input').filter(i=>i.dataset.eqProp==='frequencyHz')[0].value,'63');
 // Regression: an invalid EQ field and an invalid calibration value together must both stay invalid and block Save / Save & Apply Live until both are fixed.
 unitToggle('gain','db').onclick();
 unitToggle('delay','ms').onclick();
 assert.equal(unitToggle('gain','db').attrs['aria-pressed'],'true');
 assert.equal(unitToggle('delay','ms').attrs['aria-pressed'],'true');
 const combinedEqFreq=element('fields').querySelectorAll('input').filter(i=>i.dataset.eqProp==='frequencyHz')[0];
 const combinedDelay=input('outputProcessing.delayFrames.0');
 combinedDelay.value='1100';combinedDelay.listeners.input();
 combinedEqFreq.value='';combinedEqFreq.listeners.input();
 const savesBeforeCombined=saves;
 const liveAppliesBeforeCombined=liveApplies;
 await element('configForm').listeners.submit({preventDefault(){}});
 assert.equal(saves,savesBeforeCombined,'Save is blocked when both a calibration value and an EQ field are invalid');
 assert.equal(element('result').dataset.error,'true');
 assert.equal(combinedDelay.attrs['aria-invalid'],'true','Invalid calibration delay remains aria-invalid when submitted with an invalid EQ field');
 assert.equal(combinedEqFreq.attrs['aria-invalid'],'true','Invalid EQ frequency remains aria-invalid when submitted with an invalid calibration value');
 await element('save').onclick();
 assert.equal(liveApplies,liveAppliesBeforeCombined,'Apply Live is blocked when both a calibration value and an EQ field are invalid');
 assert.equal(combinedDelay.attrs['aria-invalid'],'true');
 assert.equal(combinedEqFreq.attrs['aria-invalid'],'true');
 // Fixing only the calibration value still blocks Apply Live while the EQ field is invalid.
 combinedDelay.value='2';combinedDelay.listeners.input();
 await element('save').onclick();
 assert.equal(liveApplies,liveAppliesBeforeCombined,'Apply Live remains blocked until the invalid EQ field is also fixed');
 assert.equal(combinedEqFreq.attrs['aria-invalid'],'true');
 // Re-breaking the calibration value and fixing only the EQ field still blocks Apply Live.
 combinedDelay.value='1100';combinedDelay.listeners.input();
 combinedEqFreq.value='90';combinedEqFreq.listeners.input();
 await element('save').onclick();
 assert.equal(liveApplies,liveAppliesBeforeCombined,'Apply Live remains blocked until the invalid calibration value is also fixed');
 assert.equal(combinedDelay.attrs['aria-invalid'],'true');
 // Fixing both persists the converted calibration delay (2 ms -> 96 frames) and updated EQ frequency (90 Hz).
 combinedDelay.value='2';combinedDelay.listeners.input();
 await element('save').onclick();
 assert.equal(liveApplies,liveAppliesBeforeCombined+1,'Save & Apply Live succeeds once both calibration and EQ fields are valid');
 assert.equal(playback.outputProcessing.delayFrames[0],96);
 assert.equal(playback.outputProcessing.eq.channelBands.L[0].frequencyHz,90);

 // Parametric EQ graph: anchored handles with stems, zero-jump delta drag, ±12/±24 dB scale toggle,
 // per-channel dual-curve evaluation, EN/ZH legend, touch-action: none, and pointercancel cleanup.
 {
  const eqCssText=readFileSync(new URL('./eq.css',import.meta.url),'utf8');
  assert.match(eqCssText,/\.eq-graph-svg\s*\{[^}]*touch-action\s*:\s*none/,'eq.css sets touch-action: none on .eq-graph-svg');
  const winListeners=new Map();
  const prevWin=globalThis.window;
  globalThis.window={
   addEventListener(type,fn){
    if(!winListeners.has(type))winListeners.set(type,new Set());
    winListeners.get(type).add(fn);
   },
   removeEventListener(type,fn){
    winListeners.get(type)?.delete(fn);
   }
  };
  const dispatchWindow=(type,event={})=>{
   for(const fn of [...(winListeners.get(type)??[])])fn(event);
  };
  const parseTransform=node=>{
   const match=String(node?.attrs?.transform??'').match(/translate\(\s*([+-]?\d+(?:\.\d+)?)\s*,\s*([+-]?\d+(?:\.\d+)?)\s*\)/);
   assert.ok(match,`Expected translate(x,y) transform, got ${node?.attrs?.transform}`);
   return [Number(match[1]),Number(match[2])];
  };
  const dbToYFor=(db,scale)=>114-(Math.min(scale,Math.max(-scale,db))/scale)*98;
  try{
   playback={
    renderer:'roar',mode:'olr',outputBackend:'asio',outputLayout:'7.1.4',sourcePolicy:'fixed',sourceStream:0,
    bridgeDll:'D:/bridge.dll',asioDll:'D:/asio.dll',rendererDll:'D:/lira.dll',driver:'asio:{fixture}',
    sampleRate:48000,bufferFrames:256,clockSync:false,prebufferFrames:512,drainTimeoutMs:200,master:1,
    mediaFoundation:{enabled:false},positionMapping:{mode:'scaled',reference:1},
    recording:{rawStreamStats:false,pcm:false,telemetrySnapshots:false},
    outputProcessing:{
     eq:{
      enabled:true,
      preampDb:-6,
      globalBands:[
       {enabled:true,type:'PK',frequencyHz:100,gainDb:4,q:1.4},
       {enabled:true,type:'LS',frequencyHz:200,gainDb:3,q:0.71}
      ],
      channelBands:{
       L:[
        {enabled:true,type:'PK',frequencyHz:100,gainDb:3,q:1.4},
        {enabled:true,type:'LS',frequencyHz:80,gainDb:4,q:0.71},
        {enabled:true,type:'HS',frequencyHz:4000,gainDb:-5,q:0.8},
        {enabled:true,type:'AP',frequencyHz:12000,gainDb:0,q:0.71}
       ]
      }
     }
    }
   };
   currentRevision='eq-graph-dual-curve-base';activeConfigurationRevision=currentRevision;pendingConfigurationRevision=null;dspReloadError=null;
   await nextPoll();
   await element('reload').onclick();
   eqScopeBtn('Global').listeners.click();

   // 1. Default Global scope starts at ±12 dB when all values stay within ±12 dB.
   const graphSvg=()=>element('fields').querySelector('.eq-graph-svg');
   const scaleBtn=val=>element('fields').querySelectorAll('button').find(b=>b.dataset.eqScale===String(val));
   const legendItems=()=>element('fields').querySelectorAll('.eq-legend-item');
   assert.equal(graphSvg().attrs['data-scale-db'],'12','Graph defaults to ±12 dB within ±12 dB range');
   assert.equal(scaleBtn('auto').attrs['aria-pressed'],'true');
   assert.equal(scaleBtn(12).attrs['aria-pressed'],'false');
   assert.equal(scaleBtn(24).attrs['aria-pressed'],'false');
   const yLabelTexts12=graphSvg().querySelectorAll('text').map(n=>n.textContent);
   assert.ok(yLabelTexts12.includes('+12')&&yLabelTexts12.includes('−12')&&!yLabelTexts12.includes('+24'),'±12 dB gridlines render ±12, ±6, 0');
   for(const tick of ['20','50','100','200','500','1k','2k','5k','10k','20k Hz']){
    assert.ok(yLabelTexts12.includes(tick),`Frequency ruler includes ${tick}`);
   }
   assert.equal(graphSvg().attrs.role,'group','Interactive handles must not be hidden by a single image role');
   assert.equal(graphSvg().attrs.tabindex,'0','The graph can receive keyboard focus');
   const eqTableToggle=element('fields').querySelector('.eq-table-toggle');
   const eqTableWrap=element('fields').querySelector('.eq-table-wrap');
   assert.equal(eqTableToggle.attrs['aria-controls'],eqTableWrap.id);
   const wasCollapsed=eqTableWrap.hidden;
   eqTableToggle.listeners.click();
   assert.equal(eqTableWrap.hidden,!wasCollapsed);
   assert.equal(eqTableToggle.attrs['aria-expanded'],String(wasCollapsed));
   eqTableToggle.listeners.click();
   assert.equal(eqTableWrap.hidden,wasCollapsed);

   // Switching scope while a filter file is read must not replace the other channel's EQ.
   let finishFilterRead;
   const pendingFilterRead=new Promise(resolve=>{finishFilterRead=resolve;});
   const importControl=element('fields').querySelector('[data-eq-import="true"]');
   eqImport().files=[{text:()=>pendingFilterRead}];
   const delayedImport=eqImport().listeners.change();
   assert.equal(importControl.disabled,true);
   assert.equal(importControl.attrs['aria-busy'],'true');
   eqScopeBtn('L').listeners.click();
   finishFilterRead('Filter 1: ON PK Fc 400 Hz Gain 10 dB Q 2');
   await delayedImport;
   assert.equal(importControl.disabled,false);
   assert.equal(importControl.attrs['aria-busy'],undefined);
   assert.equal(element('fields').querySelector('[data-eq-row="0"][data-eq-prop="frequencyHz"]').value,'100');

   // 2. Channel L: verify solid effective (Preamp + Global + L), dashed isolated L, preamp line, and EN legend.
   const lSvg=graphSvg();
   const effCurve=lSvg.querySelectorAll('path').find(p=>p.attrs['data-eq-curve']==='effective');
   const chCurve=lSvg.querySelectorAll('path').find(p=>p.attrs['data-eq-curve']==='channel');
   const preampLine=lSvg.querySelectorAll('line').find(l=>l.attrs['data-eq-curve']==='preamp');
   assert.ok(effCurve,'Per-channel scope renders solid effective curve');
   assert.equal(effCurve.attrs['stroke-width'],'2','The effective curve uses a two-pixel line');
   assert.equal(effCurve.attrs.fill,'none','Effective curve leaves the neutral analyzer ground intact');
   assert.ok(chCurve&&chCurve.attrs['stroke-dasharray'],'Per-channel scope renders dashed isolated channel curve');
   assert.ok(preampLine&&preampLine.attrs['stroke-dasharray'],'Graph renders dashed preamp baseline');
   assert.ok(Math.abs(Number(preampLine.attrs.y1)-dbToYFor(-6,12))<=0.2,'Preamp baseline sits at -6 dB');

   // Verify 20 Hz first point of effective curve matches evaluateEqMagnitudeDb(global + L, 20, -6, 48000)
   // and isolated channel curve matches evaluateEqMagnitudeDb(L, 20, 0, 48000).
   const expectedEff20=evaluateEqMagnitudeDb(
    [...playback.outputProcessing.eq.globalBands,...playback.outputProcessing.eq.channelBands.L],
    20,-6,48000
   );
   const expectedCh20=evaluateEqMagnitudeDb(playback.outputProcessing.eq.channelBands.L,20,0,48000);
   const effFirstY=Number(effCurve.attrs.d.trim().split(/\s+/)[1].split(',')[1]);
   const chFirstY=Number(chCurve.attrs.d.trim().split(/\s+/)[1].split(',')[1]);
   assert.ok(Math.abs(effFirstY-dbToYFor(expectedEff20,12))<=0.2,`Effective curve at 20 Hz matches cascaded Preamp+Global+L (${expectedEff20.toFixed(2)} dB)`);
   assert.ok(Math.abs(chFirstY-dbToYFor(expectedCh20,12))<=0.2,`Channel curve at 20 Hz matches isolated L bands (${expectedCh20.toFixed(2)} dB)`);

   const enLegendText=legendItems().map(i=>i.querySelectorAll('span')[1].textContent);
   assert.deepEqual(enLegendText,['Effective (Global + L + Preamp)','Channel L bands','Preamp (−6.0 dB)'],'EN per-channel legend renders expected labels');

   // 3. Handle anchoring: PK/LS/HS anchored to individual gainDb, LP anchored to 0 dB with dashed ring, and connector stems present.
   const handles=lSvg.querySelectorAll('.eq-band-handle');
   assert.equal(handles.length,4,'Four channel L handles render');
   const [,pkY]=parseTransform(handles[0]);
   const [,lsY]=parseTransform(handles[1]);
   const [,hsY]=parseTransform(handles[2]);
   const [,lpY]=parseTransform(handles[3]);
   assert.ok(Math.abs(pkY-dbToYFor(3,12))<=0.2,'PK handle anchored to its own +3 dB gainDb');
   assert.ok(Math.abs(lsY-dbToYFor(4,12))<=0.2,'LS handle anchored to its own +4 dB gainDb');
   assert.ok(Math.abs(hsY-dbToYFor(-5,12))<=0.2,'HS handle anchored to its own -5 dB gainDb');
   assert.ok(Math.abs(lpY-dbToYFor(0,12))<=0.2,'LP non-gain handle anchored to 0 dB');
   assert.equal(handles[3].attrs['data-band-uses-gain'],'false');
   assert.ok(handles[3].querySelector('circle').attrs['stroke-dasharray'],'Non-gain handle uses distinct dashed ring style');
   const stems=lSvg.querySelectorAll('.eq-band-stem');
   assert.ok(stems.length>=3,'Vertical connector stems render between offset handles and effective curve');

   // 4. Zero-jump relative delta drag on PK handle with -6 dB preamp + overlapping Global PK at 100 Hz.
   const capturedIds=[];
   const releasedIds=[];
   lSvg.getBoundingClientRect=()=>({left:0,top:0,width:920,height:240});
   lSvg.setPointerCapture=pid=>capturedIds.push(pid);
   lSvg.releasePointerCapture=pid=>releasedIds.push(pid);

   const pkHandle=handles[0];
   const [pkStartX,pkStartY]=parseTransform(pkHandle);
   pkHandle.listeners.focus();
   assert.ok(pkHandle.querySelector('.eq-handle-ring'),'Focusing a handle shows a ring without modifying the band');
   assert.ok(lSvg.querySelector('.eq-drag-readout').querySelector('text').textContent.includes('Q 1.40'),'Focus reveals Q as well as frequency and gain');
   pkHandle.listeners.blur();
   assert.equal(lSvg.querySelector('.eq-drag-readout'),null);
   // Click slightly off-center (2 px below handle center) and verify zero initial jump on 0-delta move, then smooth +3 dB upward delta.
   pkHandle.listeners.pointerdown({clientX:pkStartX,clientY:pkStartY+2,pointerId:7,preventDefault(){}});
   assert.deepEqual(capturedIds,[7],'pointerdown captures pointer on persistent SVG element');
   dispatchWindow('pointermove',{clientX:pkStartX,clientY:pkStartY+2});
   const gainInput0=()=>element('fields').querySelector('[data-eq-row="0"][data-eq-prop="gainDb"]');
   assert.equal(gainInput0().value,'3','Zero-delta pointermove produces zero initial jump in gainDb');
   dispatchWindow('pointermove',{clientX:pkStartX,clientY:pkStartY,pointerId:7});
   assert.equal(gainInput0().value,'3','Pointer motion inside the 3 px dead zone leaves the band untouched');
   // Move up by 3 dB in ±12 dB mode: dy = -(3 / 12) * 98 = -24.5 px.
   dispatchWindow('pointermove',{clientX:pkStartX,clientY:pkStartY+2-24.5});
   assert.equal(gainInput0().value,'6','Upward pointer delta of 3 dB increases gainDb smoothly from +3 to +6 dB');
   dispatchWindow('pointerup',{});
   assert.deepEqual(releasedIds,[7],'pointerup releases pointer capture');
   assert.equal(winListeners.get('pointermove')?.size??0,0,'pointerup removes window pointermove listener');
   assert.equal(winListeners.get('pointerup')?.size??0,0,'pointerup removes window pointerup listener');
   assert.equal(winListeners.get('pointercancel')?.size??0,0,'pointerup removes window pointercancel listener');

   const fineHandle=lSvg.querySelectorAll('.eq-band-handle')[0];
   const [fineX,fineY]=parseTransform(fineHandle);
   fineHandle.listeners.pointerdown({clientX:fineX,clientY:fineY,pointerId:51,preventDefault(){}});
   dispatchWindow('pointermove',{clientX:fineX,clientY:fineY-24.5,pointerId:52});
   assert.equal(gainInput0().value,'6','A second pointer cannot move the captured band');
   dispatchWindow('pointermove',{clientX:fineX,clientY:fineY-24.5,pointerId:51,shiftKey:true});
   assert.equal(gainInput0().value,'6.6','Shift makes a 3 dB drag five times finer');
   dispatchWindow('keydown',{key:'Escape'});
   assert.equal(gainInput0().value,'6','Escape discards the preview');
   assert.equal(lSvg.querySelector('.eq-drag-readout'),null);
   assert.equal(winListeners.get('keydown')?.size??0,0,'Escape releases the gesture keyboard listener');
   assert.equal(winListeners.get('blur')?.size??0,0,'Escape releases the gesture blur listener');
   assert.equal(releasedIds.at(-1),51);

   // 5. Dragging in ±24 dB mode to top/bottom borders reaches +24 dB and -24 dB.
   scaleBtn(24).listeners.click();
   assert.equal(lSvg.attrs['data-scale-db'],'24','Clicking ±24 dB switches vertical range');
   const yLabelTexts24=lSvg.querySelectorAll('text').map(n=>n.textContent);
   assert.ok(yLabelTexts24.includes('+24')&&yLabelTexts24.includes('+18')&&yLabelTexts24.includes('−24'),'±24 dB gridlines render ±24, ±18, ±12, ±6, 0');
   const pkHandle24=lSvg.querySelectorAll('.eq-band-handle')[0];
   const [pk24X,pk24Y]=parseTransform(pkHandle24);
   pkHandle24.listeners.pointerdown({clientX:pk24X,clientY:pk24Y,pointerId:8,preventDefault(){}});
   dispatchWindow('pointermove',{clientX:pk24X,clientY:16});
   assert.equal(gainInput0().value,'24','Dragging to top border (y=16) in ±24 dB mode reaches +24 dB');
   dispatchWindow('pointermove',{clientX:pk24X,clientY:212});
   assert.equal(gainInput0().value,'−24','Dragging to bottom border (y=212) in ±24 dB mode reaches -24 dB');
   // 6. Dispatching pointercancel mid-drag removes all window listeners and invokes updateActionButtons() (enabling save when dirty).
   element('save').disabled=true;
   dispatchWindow('pointercancel',{});
   assert.equal(gainInput0().value,'6','Cancelling a drag does not commit its final point');
   assert.equal(winListeners.get('pointermove')?.size??0,0,'pointercancel removes window pointermove listener');
   assert.equal(winListeners.get('pointerup')?.size??0,0,'pointercancel removes window pointerup listener');
   assert.equal(winListeners.get('pointercancel')?.size??0,0,'pointercancel removes window pointercancel listener');
   assert.equal(lSvg.listeners.lostpointercapture,undefined,'pointercancel removes SVG lostpointercapture listener');
   assert.equal(element('save').disabled,false,'pointercancel triggers updateActionButtons()');

   // 7. Dragging non-gain LP handle updates frequency without changing gainDb, and lostpointercapture cleans up.
   const lpHandle=lSvg.querySelectorAll('.eq-band-handle')[3];
   const [lpX,lpStartY]=parseTransform(lpHandle);
   const lpGainInput=()=>element('fields').querySelector('[data-eq-row="3"][data-eq-prop="gainDb"]');
   const lpFreqInput=()=>element('fields').querySelector('[data-eq-row="3"][data-eq-prop="frequencyHz"]');
   lpHandle.listeners.pointerdown({clientX:lpX,clientY:lpStartY,pointerId:9,preventDefault(){}});
   dispatchWindow('pointermove',{clientX:48,clientY:16});
   assert.equal(lpGainInput().value,'0','Dragging LP handle does not modify gainDb');
   assert.equal(lpFreqInput().value,'20','Dragging LP handle to left plot edge sets 20 Hz');
   lSvg.listeners.lostpointercapture();
   assert.equal(winListeners.get('pointermove')?.size??0,0,'lostpointercapture removes window pointermove listener');
   assert.equal(winListeners.get('pointercancel')?.size??0,0,'lostpointercapture removes window pointercancel listener');

   // 8. Non-920×240 letterboxed SVG drag tests (xMidYMid meet fallback + inverse getScreenCTM) preserving grab offset.
   const freqInput0=()=>element('fields').querySelector('[data-eq-row="0"][data-eq-prop="frequencyHz"]');
   const freqToXFor=hz=>48+852*((Math.log10(Math.min(20000,Math.max(20,hz)))-Math.log10(20))/(Math.log10(20000)-Math.log10(20)));
   // Reset band 0 to 100 Hz, +3 dB and ±12 dB scale.
   freqInput0().value='100';freqInput0().listeners.input();
   gainInput0().value='3';gainInput0().listeners.input();
   scaleBtn(12).listeners.click();
   assert.equal(lSvg.attrs['data-scale-db'],'12');

   // 8a. Wide rendered SVG (1200×210 at left=40, top=120): horizontal letterboxing padding = 197.5 px, scale = 0.875.
   // Purely vertical drag on 100 Hz handle (grabbed off-center by +4 SVG x, +2 SVG y) must keep frequency at 100 Hz
   // instead of jumping to ~176.8 Hz, and apply the exact +3 dB gain delta.
   const wideLeft=40,wideTop=120,wideW=1200,wideH=210;
   const wideScale=Math.min(wideW/920,wideH/240); // 0.875
   const wideOffX=(wideW-920*wideScale)/2; // 197.5
   const wideOffY=(wideH-240*wideScale)/2; // 0
   const wideToClient=(sx,sy)=>({
    clientX:wideLeft+wideOffX+sx*wideScale,
    clientY:wideTop+wideOffY+sy*wideScale
   });
   delete lSvg.getScreenCTM;
   delete lSvg.createSVGPoint;
   lSvg.getBoundingClientRect=()=>({left:wideLeft,top:wideTop,width:wideW,height:wideH});
   const wideHandle0=lSvg.querySelectorAll('.eq-band-handle')[0];
   const [wideStartX,wideStartY]=parseTransform(wideHandle0);
   const wideGrab=wideToClient(wideStartX+4,wideStartY+2);
   wideHandle0.listeners.pointerdown({...wideGrab,pointerId:10,preventDefault(){}});
   // Purely vertical move up by +3 dB in ±12 dB mode: -24.5 SVG units = -21.4375 CSS px.
   dispatchWindow('pointermove',{clientX:wideGrab.clientX,clientY:wideGrab.clientY-24.5*wideScale});
   assert.equal(freqInput0().value,'100','Wide 1200×210 purely vertical drag keeps frequency at 100 Hz');
   assert.equal(gainInput0().value,'6','Wide 1200×210 vertical drag scales gain accurately to +6 dB');
   // Purely horizontal move from 100 Hz to 1000 Hz preserving the +4 SVG px grab offset.
   const wideDxCss=(freqToXFor(1000)-freqToXFor(100))*wideScale;
   dispatchWindow('pointermove',{clientX:wideGrab.clientX+wideDxCss,clientY:wideGrab.clientY-24.5*wideScale});
   assert.equal(freqInput0().value,'1000','Wide 1200×210 horizontal drag maps accurately to 1000 Hz preserving grab offset');
   assert.equal(gainInput0().value,'6','Wide 1200×210 horizontal drag keeps gain at +6 dB');
   dispatchWindow('pointerup',{});

   // 8b. Narrow rendered SVG (460×240 at left=16, top=80): vertical letterboxing padding = 60 px, scale = 0.5.
   // Purely vertical drag must scale by 0.5 (not 1.0), and horizontal drag must preserve grab offset.
   const narrowLeft=16,narrowTop=80,narrowW=460,narrowH=240;
   const narrowScale=Math.min(narrowW/920,narrowH/240); // 0.5
   const narrowOffX=(narrowW-920*narrowScale)/2; // 0
   const narrowOffY=(narrowH-240*narrowScale)/2; // 60
   const narrowToClient=(sx,sy)=>({
    clientX:narrowLeft+narrowOffX+sx*narrowScale,
    clientY:narrowTop+narrowOffY+sy*narrowScale
   });
   lSvg.getBoundingClientRect=()=>({left:narrowLeft,top:narrowTop,width:narrowW,height:narrowH});
   const narrowHandle0=lSvg.querySelectorAll('.eq-band-handle')[0];
   const [narrowStartX,narrowStartY]=parseTransform(narrowHandle0);
   const narrowGrab=narrowToClient(narrowStartX-3,narrowStartY+2);
   narrowHandle0.listeners.pointerdown({...narrowGrab,pointerId:11,preventDefault(){}});
   // Purely vertical move down by -3 dB in ±12 dB mode: +24.5 SVG units = +12.25 CSS px.
   dispatchWindow('pointermove',{clientX:narrowGrab.clientX,clientY:narrowGrab.clientY+24.5*narrowScale});
   assert.equal(freqInput0().value,'1000','Narrow 460×240 purely vertical drag keeps frequency at 1000 Hz');
   assert.equal(gainInput0().value,'3','Narrow 460×240 vertical drag accounts for vertical letterboxing (-3 dB -> +3 dB)');
   // Purely horizontal move from 1000 Hz back to 100 Hz preserving the -3 SVG px grab offset.
   const narrowDxCss=(freqToXFor(100)-freqToXFor(1000))*narrowScale;
   dispatchWindow('pointermove',{clientX:narrowGrab.clientX+narrowDxCss,clientY:narrowGrab.clientY+24.5*narrowScale});
   assert.equal(freqInput0().value,'100','Narrow 460×240 horizontal drag maps accurately back to 100 Hz');
   assert.equal(gainInput0().value,'3','Narrow 460×240 horizontal drag keeps gain at +3 dB');
   dispatchWindow('pointerup',{});

   // 8c. Inverse SVG screen CTM path (getScreenCTM().inverse() + createSVGPoint) with 1200×210 letterboxed matrix.
   let ctmCalls=0;
   lSvg.getBoundingClientRect=()=>({left:0,top:0,width:1,height:1}); // Deliberately wrong rect to prove CTM is preferred.
   lSvg.getScreenCTM=()=>{
    ctmCalls++;
    return {
     a:wideScale,b:0,c:0,d:wideScale,e:wideLeft+wideOffX,f:wideTop+wideOffY,
     inverse(){
      return {
       a:1/wideScale,b:0,c:0,d:1/wideScale,
       e:-(wideLeft+wideOffX)/wideScale,f:-(wideTop+wideOffY)/wideScale
      };
     }
    };
   };
   lSvg.createSVGPoint=()=>({
    x:0,y:0,
    matrixTransform(m){return {x:m.a*this.x+m.c*this.y+m.e,y:m.b*this.x+m.d*this.y+m.f};}
   });
   const ctmHandle0=lSvg.querySelectorAll('.eq-band-handle')[0];
   const [ctmStartX,ctmStartY]=parseTransform(ctmHandle0);
   const ctmGrab=wideToClient(ctmStartX+5,ctmStartY-2);
   ctmHandle0.listeners.pointerdown({...ctmGrab,pointerId:12,preventDefault(){}});
   dispatchWindow('pointermove',{clientX:ctmGrab.clientX,clientY:ctmGrab.clientY-24.5*wideScale});
   assert.ok(ctmCalls>=2,'Both pointerdown and pointermove convert coordinates via getScreenCTM()');
   assert.equal(freqInput0().value,'100','Screen CTM purely vertical drag keeps frequency at 100 Hz');
   assert.equal(gainInput0().value,'6','Screen CTM vertical drag updates gain to +6 dB');
   dispatchWindow('pointermove',{clientX:ctmGrab.clientX+(freqToXFor(500)-freqToXFor(100))*wideScale,clientY:ctmGrab.clientY-24.5*wideScale});
   assert.equal(freqInput0().value,'500','Screen CTM horizontal drag updates frequency to 500 Hz preserving grab offset');
   dispatchWindow('pointerup',{});
   delete lSvg.getScreenCTM;
   delete lSvg.createSVGPoint;

   // 9. Verify Chinese legend & scale labels.
   setLanguage('zh');
   eqScopeBtn('Global').listeners.click();
   eqScopeBtn('L').listeners.click();
   const zhLegendText=legendItems().map(i=>i.querySelectorAll('span')[1].textContent);
   assert.deepEqual(zhLegendText,['生效曲线（全局 + L + 前置增益）','L 声道频段','前置增益 (−6.0 dB)'],'ZH per-channel legend renders localized labels');
   assert.equal(scaleBtn('auto').textContent,'自动','ZH Auto scale button renders localized label');
   setLanguage('en');

   // 10. Off-scale top+bottom indicators during manual ±12 dB scaling and one-click notice actions (±24 dB & Auto).
   const gainIn0=element('fields').querySelector('[data-eq-row="0"][data-eq-prop="gainDb"]');
   const gainIn2=element('fields').querySelector('[data-eq-row="2"][data-eq-prop="gainDb"]');
   gainIn0.value='18';gainIn0.listeners.input();
   gainIn2.value='-18';gainIn2.listeners.input();
   scaleBtn(12).listeners.click();
   assert.equal(lSvg.attrs['data-scale-db'],'12');
   assert.equal(lSvg.attrs['data-off-scale'],'both','Top and bottom clipping detected together');
   assert.ok(lSvg.querySelector('[data-eq-off-scale="top"]'),'Top off-scale SVG indicator renders');
   assert.ok(lSvg.querySelector('[data-eq-off-scale="bottom"]'),'Bottom off-scale SVG indicator renders');
   const notice=element('fields').querySelector('[data-eq-scale-notice="true"]');
   assert.ok(notice&&notice.hidden===false,'Off-scale notice is visible');
   notice.querySelector('[data-eq-scale-action="24"]').listeners.click();
   assert.equal(lSvg.attrs['data-scale-db'],'24','Notice ±24 dB button switches scale to ±24 dB');
   assert.equal(scaleBtn(24).attrs['aria-pressed'],'true');
   assert.equal(notice.hidden,true,'Notice hides after switching to ±24 dB');
   scaleBtn(12).listeners.click();
   assert.equal(notice.hidden,false,'Re-selecting ±12 dB re-shows off-scale notice');
   notice.querySelector('[data-eq-scale-action="auto"]').listeners.click();
   assert.equal(scaleBtn('auto').attrs['aria-pressed'],'true','Notice Auto button restores auto mode');
   assert.equal(lSvg.attrs['data-scale-db'],'24','Auto selects ±24 dB for ±18 dB bands');
   assert.equal(notice.hidden,true,'Notice hides in Auto mode');
   gainIn0.value='3';gainIn0.listeners.input();
   gainIn2.value='-5';gainIn2.listeners.input();

   // 11. Live drag readout pill stays inside plot bounds (plotX0..plotX1, plotY0..plotY1) and clears on pointerup.
   lSvg.getBoundingClientRect=()=>({left:0,top:0,width:920,height:240});
   const dragHandle0=lSvg.querySelectorAll('.eq-band-handle')[0];
   const [dh0X,dh0Y]=parseTransform(dragHandle0);
   dragHandle0.listeners.pointerdown({clientX:dh0X,clientY:dh0Y,pointerId:20,preventDefault(){}});
   dispatchWindow('pointermove',{clientX:48,clientY:16});
   const readoutDuringDrag=lSvg.querySelector('[data-eq-readout="true"]');
   assert.ok(readoutDuringDrag,'Live readout pill renders during pointer drag');
   const readoutRect=readoutDuringDrag.querySelector('rect');
   const rx=Number(readoutRect.attrs.x),ry=Number(readoutRect.attrs.y),rw=Number(readoutRect.attrs.width),rh=Number(readoutRect.attrs.height);
   assert.ok(rx>=48&&rx+rw<=900,`Readout pill x [${rx}, ${rx+rw}] stays within plotX0..plotX1 (48..900)`);
   assert.ok(ry>=16&&ry+rh<=212,`Readout pill y [${ry}, ${ry+rh}] stays within plotY0..plotY1 (16..212)`);
   assert.ok(readoutDuringDrag.querySelector('text').textContent.includes('dB'),'Readout pill shows gain dB for PK band');
   dispatchWindow('pointerup',{});
   assert.equal(lSvg.querySelector('[data-eq-readout="true"]'),null,'Live readout pill clears after pointerup');
   // 12. Dragging an invalid frequency or gain back into range clears aria-invalid, hides .eq-band-error-row, and hides .eq-scope-error-dot.
   freqInput0().value='30000';freqInput0().listeners.input();
   gainInput0().value='30';gainInput0().listeners.input();
   const errRow0=element('fields').querySelectorAll('tr').find(r=>r.dataset.eqErrorRow==='0');
   assert.equal(freqInput0().attrs['aria-invalid'],'true');
   assert.equal(gainInput0().attrs['aria-invalid'],'true');
   assert.equal(errRow0.hidden,false);
   assert.equal(eqScopeBtn('L').querySelector('.eq-scope-error-dot').hidden,false);
   const invalidHandle0=lSvg.querySelectorAll('.eq-band-handle')[0];
   const [invX,invY]=parseTransform(invalidHandle0);
   invalidHandle0.listeners.pointerdown({clientX:invX,clientY:invY,pointerId:21,preventDefault(){}});
   dispatchWindow('pointermove',{clientX:invX-120,clientY:114});
   assert.equal(freqInput0().attrs['aria-invalid'],undefined,'Dragging invalid frequency into range clears aria-invalid');
   assert.equal(gainInput0().attrs['aria-invalid'],undefined,'Dragging invalid gain into range clears aria-invalid');
   assert.equal(errRow0.hidden,true,'Dragging invalid band into range hides .eq-band-error-row');
   assert.equal(eqScopeBtn('L').querySelector('.eq-scope-error-dot').hidden,true,'Dragging invalid band into range hides .eq-scope-error-dot');
   dispatchWindow('pointerup',{});

   // 13. Switching an invalid gain band to LP, HP, NO, or AP disables gain, resets to 0, and clears all error indicators.
   const typeSel0=element('fields').querySelector('[data-eq-row="0"][data-eq-prop="type"]');
   for(const nonGainType of ['LP','HP','NO','AP']){
    typeSel0.value='PK';typeSel0.listeners.change();
    gainInput0().value='30';gainInput0().listeners.input();
    assert.equal(gainInput0().attrs['aria-invalid'],'true',`Precondition: gain invalid before switching to ${nonGainType}`);
    assert.equal(errRow0.hidden,false);
    assert.equal(eqScopeBtn('L').querySelector('.eq-scope-error-dot').hidden,false);
    typeSel0.value=nonGainType;typeSel0.listeners.change();
    assert.equal(gainInput0().disabled,true,`Switching to ${nonGainType} disables gain cell`);
    assert.equal(gainInput0().value,'0',`Switching to ${nonGainType} resets gain to 0`);
    assert.equal(gainInput0().attrs['aria-invalid'],undefined,`Switching to ${nonGainType} clears aria-invalid`);
    assert.equal(errRow0.hidden,true,`Switching to ${nonGainType} hides .eq-band-error-row`);
    assert.equal(eqScopeBtn('L').querySelector('.eq-scope-error-dot').hidden,true,`Switching to ${nonGainType} hides .eq-scope-error-dot`);
   }
   typeSel0.value='PK';typeSel0.listeners.change();
   freqInput0().value='1000';freqInput0().listeners.input();
   gainInput0().value='2';gainInput0().listeners.input();

   // 14. Keyboard handle accessibility: attributes, arrow nudging (+ Shift fine steps), live readout, focus restoration, and announceStatus.
   const kbHandle0=lSvg.querySelectorAll('.eq-band-handle')[0];
   assert.equal(kbHandle0.attrs.tabindex,'0','Band handle is keyboard focusable');
   assert.equal(kbHandle0.attrs.role,'slider','Band handle exposes role="slider"');
   assert.ok(kbHandle0.attrs['aria-label'].includes('Band 1')&&kbHandle0.attrs['aria-label'].includes('PK'),'Band handle has localized aria-label');
   assert.ok(kbHandle0.attrs['aria-valuetext'].includes('1 kHz')&&kbHandle0.attrs['aria-valuetext'].includes('+2.0 dB'),'Band handle exposes frequency and gain in aria-valuetext');
   focusedElement=null;
   kbHandle0.listeners.keydown({key:'ArrowRight',shiftKey:false,preventDefault(){}});
   const freqAfterRight=Number(freqInput0().value);
   assert.ok(freqAfterRight>1000,'ArrowRight increases frequency on log scale');
   assert.ok(focusedElement&&focusedElement.attrs['data-band-index']==='0','Focus is restored to band 0 handle after drawGraph redraw');
   const kbReadout=lSvg.querySelector('[data-eq-readout="true"]');
   assert.ok(kbReadout,'Live readout pill renders during keyboard nudging');
   const liveStatusEl=element('fields').querySelector('[data-eq-live-status="true"]');
   assert.ok(liveStatusEl&&liveStatusEl.attrs.role==='status'&&liveStatusEl.attrs['aria-live']==='polite','EQ live status region uses role="status" and aria-live="polite"');
   assert.ok(liveStatusEl.textContent.includes('Band 1'),'Keyboard nudging announces concise update via announceStatus');

   // Shift+ArrowRight applies a smaller fine step than normal ArrowRight.
   const freqBeforeFine=Number(freqInput0().value);
   lSvg.querySelectorAll('.eq-band-handle')[0].listeners.keydown({key:'ArrowRight',shiftKey:true,preventDefault(){}});
   const fineDelta=Number(freqInput0().value)-freqBeforeFine;
   assert.ok(fineDelta>0&&fineDelta<freqAfterRight-1000,'Shift+ArrowRight applies finer log-frequency step');

   // ArrowUp and Shift+ArrowDown adjust gain by +0.5 dB and -0.1 dB.
   const eqFeedbackSlot=element('fields').querySelector('.eq-feedback');
   assert.ok(eqFeedbackSlot,'Scoped EQ feedback slot from #126 remains mounted');
   eqFeedbackSlot.textContent='Saved live';
   eqFeedbackSlot.dataset.tone='live';
   lSvg.querySelectorAll('.eq-band-handle')[0].listeners.keydown({key:'ArrowUp',shiftKey:false,preventDefault(){}});
   assert.equal(gainInput0().value,'2.5','ArrowUp increases gain by 0.5 dB');
   assert.equal(eqFeedbackSlot.textContent,'','Keyboard arrow adjustment clears stale scoped EQ feedback');
   assert.ok(focusedElement&&focusedElement.attrs['data-band-index']==='0','Focus stays on band 0 handle after ArrowUp');
   lSvg.querySelectorAll('.eq-band-handle')[0].listeners.keydown({key:'ArrowDown',shiftKey:true,preventDefault(){}});
   assert.equal(gainInput0().value,'2.4','Shift+ArrowDown decreases gain by 0.1 dB');
   lSvg.querySelectorAll('.eq-band-handle')[0].listeners.keydown({key:'PageUp',preventDefault(){}});
   assert.equal(gainInput0().value,'5.4','PageUp raises a gain band by 3 dB');
   lSvg.querySelectorAll('.eq-band-handle')[0].listeners.keydown({key:'PageDown',preventDefault(){}});
   assert.equal(gainInput0().value,'2.4','PageDown lowers a gain band by 3 dB');

   // Blurring a gain-enabled handle after keyboard edit clears readout & highlight in place without replacing adjacent handle nodes.
   const handlesBeforeGainBlur=lSvg.querySelectorAll('.eq-band-handle');
   const activeGainHandle=handlesBeforeGainBlur[0];
   assert.equal(activeGainHandle.querySelectorAll('circle').length,2,'Active gain handle renders outer halo circle plus main circle');
   activeGainHandle.listeners.blur();
   const handlesAfterGainBlur=lSvg.querySelectorAll('.eq-band-handle');
   assert.equal(handlesAfterGainBlur.length,handlesBeforeGainBlur.length,'Handle count stays unchanged on blur');
   handlesBeforeGainBlur.forEach((node,index)=>assert.equal(handlesAfterGainBlur[index],node,`Blurring band 0 handle preserves DOM identity of handle ${index}`));
   assert.equal(lSvg.querySelector('[data-eq-readout="true"]'),null,'Blurring gain handle hides keyboard readout pill in place');
   assert.equal(activeGainHandle.querySelectorAll('circle').length,1,'Blurring gain handle removes active halo circle in place');
   assert.equal(activeGainHandle.querySelector('circle').attrs.fill,'var(--eq-node-fill)','Blurring gain handle restores theme-aware fill in place');
   assert.equal(activeGainHandle.querySelector('circle').attrs['stroke-width'],'1.5','Blurring gain handle restores inactive stroke-width in place');
   assert.equal(activeGainHandle.querySelector('text').attrs['font-weight'],'600','Blurring gain handle restores inactive label weight in place');

   // ArrowUp on non-gain AP handle (band 3) does not alter gainDb; ArrowLeft adjusts frequency and updates ZH announcement.
   const apHandle=lSvg.querySelectorAll('.eq-band-handle')[3];
   const apFreqBefore=Number(lpFreqInput().value);
   apHandle.listeners.keydown({key:'ArrowUp',shiftKey:false,preventDefault(){}});
   assert.equal(lpGainInput().value,'0','ArrowUp does not change gain on non-gain AP band');
   setLanguage('zh');
   apHandle.listeners.keydown({key:'ArrowRight',shiftKey:false,preventDefault(){}});
   assert.ok(Number(lpFreqInput().value)>apFreqBefore,'ArrowRight increases frequency on non-gain AP band');
   assert.ok(focusedElement&&focusedElement.attrs['data-band-index']==='3','Focus stays on band 3 handle after ArrowRight');
   assert.ok(liveStatusEl.textContent.includes('第 4 频段')&&liveStatusEl.textContent.includes('AP'),'ZH keyboard announcement localizes non-gain band update');
   const handlesBeforeApBlur=lSvg.querySelectorAll('.eq-band-handle');
   handlesBeforeApBlur[3].listeners.blur();
   const handlesAfterApBlur=lSvg.querySelectorAll('.eq-band-handle');
   handlesBeforeApBlur.forEach((node,index)=>assert.equal(handlesAfterApBlur[index],node,`Blurring non-gain handle preserves DOM identity of handle ${index}`));
   assert.equal(lSvg.querySelector('[data-eq-readout="true"]'),null,'Blurring handle hides keyboard readout pill');
   assert.equal(handlesAfterApBlur[3].querySelectorAll('circle').length,1,'Blurring non-gain handle removes active halo circle in place');
   assert.equal(handlesAfterApBlur[3].querySelector('circle').attrs.stroke,'var(--eq-node-rim)','Blurring non-gain handle restores theme-aware stroke in place');
   setLanguage('en');
   scaleBtn('auto').listeners.click();

   // 15. Persistent layered SVG & handle reuse: dragging without scale/geometry changes triggers
   // zero svg.replaceChildren(), zero legendEl.replaceChildren(), and zero handle listener re-attachments.
   lSvg.getBoundingClientRect=()=>({left:0,top:0,width:920,height:240});
   const legendNode=element('fields').querySelector('[data-eq-legend="true"]');
   const origSvgReplace=lSvg.replaceChildren.bind(lSvg);
   const origLegendReplace=legendNode.replaceChildren.bind(legendNode);
   let svgReplaceCalls=0,legendReplaceCalls=0;
   lSvg.replaceChildren=(...args)=>{svgReplaceCalls++;return origSvgReplace(...args);};
   legendNode.replaceChildren=(...args)=>{legendReplaceCalls++;return origLegendReplace(...args);};
   const persistHandlesBefore=lSvg.querySelectorAll('.eq-band-handle');
   const persistEffCurveBefore=lSvg.querySelector('[data-eq-curve="effective"]');
   const persistChCurveBefore=lSvg.querySelector('[data-eq-curve="channel"]');
   const persistGridChildrenBefore=[...lSvg.querySelector('.eq-grid').children];
   const persistAxesChildrenBefore=[...lSvg.querySelector('.eq-axes').children];
   let handleListenerAdds=0;
   const origHandleAddListeners=persistHandlesBefore.map(h=>{
    const orig=h.addEventListener.bind(h);
    h.addEventListener=(...args)=>{handleListenerAdds++;return orig(...args);};
    return orig;
   });
   try{
    const [pStartX,pStartY]=parseTransform(persistHandlesBefore[0]);
    persistHandlesBefore[0].listeners.pointerdown({clientX:pStartX,clientY:pStartY,pointerId:80,preventDefault(){}});
    dispatchWindow('pointermove',{clientX:pStartX+24,clientY:pStartY-12,pointerId:80});
    dispatchWindow('pointermove',{clientX:pStartX+48,clientY:pStartY-20,pointerId:80});
    assert.equal(svgReplaceCalls,0,'Pointer drag frames must not call svg.replaceChildren()');
    assert.equal(legendReplaceCalls,0,'Pointer drag frames must not call legendEl.replaceChildren()');
    assert.equal(handleListenerAdds,0,'Pointer drag frames must not re-attach handle event listeners');
    const persistHandlesDuring=lSvg.querySelectorAll('.eq-band-handle');
    assert.equal(persistHandlesDuring.length,persistHandlesBefore.length);
    persistHandlesBefore.forEach((node,i)=>assert.equal(persistHandlesDuring[i],node,`Handle ${i} DOM node is reused during drag`));
    assert.equal(lSvg.querySelector('[data-eq-curve="effective"]'),persistEffCurveBefore,'Effective curve path node is mutated in place');
    assert.equal(lSvg.querySelector('[data-eq-curve="channel"]'),persistChCurveBefore,'Channel curve path node is mutated in place');
    assert.deepEqual(lSvg.querySelector('.eq-grid').children,persistGridChildrenBefore,'Static grid layer is not rebuilt during drag');
    assert.deepEqual(lSvg.querySelector('.eq-axes').children,persistAxesChildrenBefore,'Static axes layer is not rebuilt during drag');
    dispatchWindow('pointerup',{pointerId:80});
    assert.equal(svgReplaceCalls,0,'Finishing drag without scale/geometry change does not call svg.replaceChildren()');
    assert.equal(legendReplaceCalls,0,'Finishing drag without legend key change does not call legendEl.replaceChildren()');
   }finally{
    lSvg.replaceChildren=origSvgReplace;
    legendNode.replaceChildren=origLegendReplace;
    persistHandlesBefore.forEach((h,i)=>{h.addEventListener=origHandleAddListeners[i];});
   }

   // 16. requestAnimationFrame coalescing: multiple pointermove events in one frame trigger at most one
   // drawGraph execution, and finishDrag (pointerup, Escape, Ctrl+S, pointercancel) cancels pending frames
   // and commits or reverts the exact final drag coordinates synchronously.
   let rafSeq=0;
   const rafQueue=new Map();
   const cancelledFrames=[];
   globalThis.window.requestAnimationFrame=cb=>{const id=++rafSeq;rafQueue.set(id,cb);return id;};
   globalThis.window.cancelAnimationFrame=id=>{cancelledFrames.push(id);rafQueue.delete(id);};
   const flushNextRaf=()=>{
    const next=rafQueue.entries().next();
    if(next.done)return false;
    const [id,cb]=next.value;
    rafQueue.delete(id);
    cb(16);
    return true;
   };
   try{
    const rafHandle=lSvg.querySelectorAll('.eq-band-handle')[0];
    const [rStartX,rStartY]=parseTransform(rafHandle);
    const effPathEl=lSvg.querySelector('[data-eq-curve="effective"]');
    const origSetAttr=effPathEl.setAttribute.bind(effPathEl);
    let curveUpdates=0;
    effPathEl.setAttribute=(k,v)=>{if(k==='d')curveUpdates++;return origSetAttr(k,v);};
    try{
     // 16a. 4 pointermoves within one frame coalesce into 1 rAF and 1 curve update.
     rafHandle.listeners.pointerdown({clientX:rStartX,clientY:rStartY,pointerId:90,preventDefault(){}});
     const gainBeforeRaf=gainInput0().value;
     dispatchWindow('pointermove',{clientX:rStartX,clientY:rStartY-10,pointerId:90});
     dispatchWindow('pointermove',{clientX:rStartX,clientY:rStartY-16,pointerId:90});
     dispatchWindow('pointermove',{clientX:rStartX,clientY:rStartY-20,pointerId:90});
     dispatchWindow('pointermove',{clientX:rStartX,clientY:rStartY-24.5,pointerId:90});
     assert.equal(rafQueue.size,1,'Multiple pointermove events in one frame schedule only one rAF callback');
     assert.equal(curveUpdates,0,'Curve does not redraw synchronously before rAF fires');
     assert.equal(gainInput0().value,gainBeforeRaf,'Inputs wait for coalesced rAF callback');
     assert.equal(flushNextRaf(),true);
     assert.equal(curveUpdates,1,'Flushing the coalesced rAF executes drawGraph exactly once');
     const expectedAfterFirstRaf=String(Math.round((Number(gainBeforeRaf.replace('−','-'))+3)*10)/10);
     assert.equal(gainInput0().value,expectedAfterFirstRaf,'Coalesced rAF applies the final pointermove position');

     // 16b. pointerup while a rAF is pending cancels the queued frame and commits exact final coordinates synchronously.
     assert.equal(rafQueue.size,0);
     dispatchWindow('pointermove',{clientX:rStartX,clientY:rStartY-24.5-8.1667,pointerId:90});
     assert.equal(rafQueue.size,1,'Subsequent move queues a new rAF');
     const queuedUpId=[...rafQueue.keys()][0];
     dispatchWindow('pointerup',{pointerId:90});
     assert.equal(rafQueue.size,0,'pointerup clears pending rAF queue');
     assert.ok(cancelledFrames.includes(queuedUpId),'pointerup cancels the pending animation frame');
     const expectedCommitted=String(Math.round((Number(expectedAfterFirstRaf.replace('−','-'))+1)*10)/10);
     assert.equal(gainInput0().value,expectedCommitted,'pointerup commits the exact final un-flushed drag coordinate');

     // 16c. Escape while a rAF is pending cancels the queued frame and reverts cleanly.
     const [escX,escY]=parseTransform(rafHandle);
     rafHandle.listeners.pointerdown({clientX:escX,clientY:escY,pointerId:91,preventDefault(){}});
     dispatchWindow('pointermove',{clientX:escX,clientY:escY-24.5,pointerId:91});
     const queuedEscId=[...rafQueue.keys()][0];
     dispatchWindow('keydown',{key:'Escape'});
     assert.ok(cancelledFrames.includes(queuedEscId),'Escape cancels pending animation frame');
     assert.equal(gainInput0().value,expectedCommitted,'Escape discards un-flushed drag preview');

     // 16d. Ctrl+S while a rAF is pending cancels the queued frame and commits exact final coordinates synchronously.
     const [saveX,saveY]=parseTransform(rafHandle);
     rafHandle.listeners.pointerdown({clientX:saveX,clientY:saveY,pointerId:92,preventDefault(){}});
     dispatchWindow('pointermove',{clientX:saveX,clientY:saveY+24.5,pointerId:92});
     const queuedSaveId=[...rafQueue.keys()][0];
     dispatchWindow('keydown',{key:'s',ctrlKey:true});
     assert.ok(cancelledFrames.includes(queuedSaveId),'Ctrl+S cancels pending animation frame');
     const expectedAfterCtrlS=String(Math.round((Number(expectedCommitted.replace('−','-'))-3)*10)/10);
     assert.equal(gainInput0().value,expectedAfterCtrlS,'Ctrl+S commits exact final un-flushed drag coordinate');

     // 16e. pointercancel while a rAF is pending cancels the queued frame and reverts cleanly.
     const [canX,canY]=parseTransform(rafHandle);
     rafHandle.listeners.pointerdown({clientX:canX,clientY:canY,pointerId:93,preventDefault(){}});
     dispatchWindow('pointermove',{clientX:canX,clientY:canY-24.5,pointerId:93});
     const queuedCancelId=[...rafQueue.keys()][0];
     dispatchWindow('pointercancel',{pointerId:93});
     assert.ok(cancelledFrames.includes(queuedCancelId),'pointercancel cancels pending animation frame');
     assert.equal(gainInput0().value,expectedAfterCtrlS,'pointercancel reverts un-flushed drag preview');
    }finally{
     effPathEl.setAttribute=origSetAttr;
    }
   }finally{
    delete globalThis.window.requestAnimationFrame;
    delete globalThis.window.cancelAnimationFrame;
   }
  }finally{
   globalThis.window=prevWin;
  }
 }

 // Parametric EQ range validation, dedicated error slots, scope pill indicators, and hidden-scope auto-switch/focus.
 playback={
  renderer:'roar',mode:'olr',outputBackend:'asio',outputLayout:'7.1.4',sourcePolicy:'fixed',sourceStream:0,
  bridgeDll:'D:/bridge.dll',asioDll:'D:/asio.dll',rendererDll:'D:/lira.dll',driver:'asio:{fixture}',
  sampleRate:48000,bufferFrames:256,clockSync:false,prebufferFrames:512,drainTimeoutMs:200,master:1,
  mediaFoundation:{enabled:false},positionMapping:{mode:'scaled',reference:1},
  recording:{rawStreamStats:false,pcm:false,telemetrySnapshots:false},
  outputProcessing:{eq:{
   enabled:true,
   preampDb:0,
   globalBands:[],
   channelBands:{
    L:[
     {enabled:true,type:'PK',frequencyHz:120,gainDb:3.5,q:1.41},
     {enabled:true,type:'PK',frequencyHz:2000,gainDb:-2,q:2}
    ],
    LFE:[{enabled:true,type:'PK',frequencyHz:60,gainDb:0,q:1.41}]
   }
  }}
 };
 currentRevision='eq-range-validation-base';activeConfigurationRevision=currentRevision;pendingConfigurationRevision=null;dspReloadError=null;
 await nextPoll();
 await element('reload').onclick();
 eqScopeBtn('L').listeners.click();
 assert.equal(eqScopeBtn('L').attrs['aria-pressed'],'true');
 // 1. Out-of-range preamp renders error in #eqPreampErrorSlot below .eq-header (NOT inside .eq-preamp-box).
 const preampBoxEl=eqPreamp().parentElement;
 const preampErrorSlot=element('fields').querySelectorAll('div').find(d=>d.id==='eqPreampErrorSlot');
 assert.ok(preampErrorSlot,'Dedicated #eqPreampErrorSlot container renders');
 eqPreamp().value='-';eqPreamp().listeners.input();
 assert.equal(eqPreamp().value,'-','Intermediate "-" typing is not blocked');
 assert.equal(preampErrorSlot.querySelector('.field-error'),null,'Intermediate "-" does not render alert before blur');
 eqPreamp().value='-30';eqPreamp().listeners.input();
 assert.equal(eqPreamp().attrs['aria-invalid'],'true');
 assert.equal(preampBoxEl.dataset.invalid,'true');
 assert.equal(preampBoxEl.querySelector('.field-error'),null,'Preamp error is NOT appended inside .eq-preamp-box');
 const preampErrEl=preampErrorSlot.querySelector('.field-error');
 assert.ok(preampErrEl,'Preamp error renders in dedicated #eqPreampErrorSlot');
 assert.equal(preampErrEl.attrs.role,'alert');
 assert.equal(eqPreamp().attrs['aria-describedby'],preampErrEl.id);
 assert.ok(preampErrEl.textContent.includes('−24..24')&&preampErrEl.textContent.includes('Parametric EQ'),`Unexpected preamp error copy: ${preampErrEl.textContent}`);
 // Restore valid preamp and verify error slot clears.
 eqPreamp().value='-2';eqPreamp().listeners.input();
 assert.equal(eqPreamp().attrs['aria-invalid'],undefined);
 assert.equal(preampBoxEl.dataset.invalid,undefined);
 assert.equal(preampErrorSlot.querySelector('.field-error'),null);
 // 2. Out-of-range Band 2 frequency (30000 Hz) renders in full-width tr.eq-band-error-row (NOT inside <td>), marks L pill, and blocks switching to R.
 const band2Freq=element('fields').querySelectorAll('input').find(i=>i.dataset.eqField==='outputProcessing.eq.channelBands.L.1.frequencyHz');
 assert.ok(band2Freq,'Band 2 Freq input renders on scope L');
 band2Freq.value='30000';band2Freq.listeners.input();
 assert.equal(band2Freq.attrs['aria-invalid'],'true');
 assert.equal(band2Freq.parentElement.querySelector('.field-error'),null,'Band error is NOT appended inside <td>');
 const band2ErrRow=element('fields').querySelectorAll('tr').find(r=>r.dataset.eqErrorRow==='1');
 assert.ok(band2ErrRow&&band2ErrRow.hidden===false,'Full-width tr.eq-band-error-row becomes visible below Band 2');
 assert.equal(band2ErrRow.querySelector('td').attrs.colspan,'7');
 const band2ErrEl=band2ErrRow.querySelector('.field-error');
 assert.ok(band2ErrEl&&band2ErrEl.attrs.role==='alert');
 assert.equal(band2Freq.attrs['aria-describedby'],band2ErrEl.id);
 assert.ok(band2ErrEl.textContent.includes('L')&&band2ErrEl.textContent.includes('Band 2')&&band2ErrEl.textContent.includes('10..23900'),`Unexpected band freq error: ${band2ErrEl.textContent}`);
 assert.equal(eqScopeBtn('L').dataset.hasError,'true','Scope L pill shows error indicator');
 assert.equal(eqScopeBtn('L').querySelector('.eq-scope-error-dot').hidden,false);
 assert.ok(eqScopeBtn('L').attrs['aria-label'].includes('L'),'Scope L pill exposes accessible error label');
 // Attempting to switch to R keeps scope on L and focuses Band 2 Freq.
 focusedElement=null;
 eqScopeBtn('R').listeners.click();
 assert.equal(eqScopeBtn('L').attrs['aria-pressed'],'true','Out-of-range frequency blocks scope switch to R');
 assert.equal(eqScopeBtn('R').attrs['aria-pressed'],'false');
 assert.equal(focusedElement,band2Freq,'Blocked scope switch focuses failing Band 2 Freq input');
 // Out-of-range Gain and Q also block save.
 band2Freq.value='2000';band2Freq.listeners.input();
 assert.equal(band2ErrRow.hidden,true,'Fixing Band 2 Freq hides error sub-row');
 assert.equal(eqScopeBtn('L').dataset.hasError,undefined,'Fixing Band 2 Freq clears scope L error indicator');
 const band2Gain=element('fields').querySelectorAll('input').find(i=>i.dataset.eqField==='outputProcessing.eq.channelBands.L.1.gainDb');
 band2Gain.value='30';band2Gain.listeners.input();
 const savesBeforeRange=saves;
 await element('configForm').listeners.submit({preventDefault(){}});
 assert.equal(saves,savesBeforeRange,'Out-of-range Gain blocks Save');
 assert.ok(element('result').textContent.includes('−24..24'));
 band2Gain.value='-2';band2Gain.listeners.input();
 // 3. Hidden-scope error on Load (outputProcessing.eq.channelBands.LFE.0.q) auto-switches eqScope to LFE, marks pill, focuses Q, and localizes in EN & ZH.
 playback.outputProcessing.eq.channelBands.LFE=[{enabled:true,type:'PK',frequencyHz:60,gainDb:0,q:45}];
 nextGetValidationDetail={code:'InvalidOutputConfig',field:'outputProcessing.eq.channelBands.LFE.0.q',expected:'0.1..30'};
 currentRevision='eq-hidden-lfe-load';activeConfigurationRevision=currentRevision;
 focusedElement=null;
 await element('reload').onclick();
 assert.equal(eqScopeBtn('LFE').attrs['aria-pressed'],'true','Loading config with invalid LFE Q auto-switches eqScope to LFE');
 assert.equal(eqScopeBtn('LFE').dataset.hasError,'true','LFE scope pill shows error indicator');
 const lfeQInput=element('fields').querySelectorAll('input').find(i=>i.dataset.eqField==='outputProcessing.eq.channelBands.LFE.0.q');
 assert.ok(lfeQInput,'LFE Band 1 Q input is mounted after auto-switch');
 assert.equal(focusedElement,lfeQInput,'Auto-switch focuses failing LFE Band 1 Q input');
 assert.equal(lfeQInput.attrs['aria-invalid'],'true');
 const lfeErrRow=element('fields').querySelectorAll('tr').find(r=>r.dataset.eqErrorRow==='0');
 assert.ok(lfeErrRow&&lfeErrRow.hidden===false);
 assert.ok(element('result').textContent.includes('Parametric EQ')&&element('result').textContent.includes('LFE')&&element('result').textContent.includes('Band 1')&&element('result').textContent.includes('0.1..30'),`Unexpected EN hidden-scope message: ${element('result').textContent}`);
 // 4. Hidden-scope error caught client-side on Save (when active scope is Global and LFE has invalid Q) auto-switches to LFE and blocks Save.
 lfeQInput.value='1.41';lfeQInput.listeners.input();
 eqScopeBtn('Global').listeners.click();
 assert.equal(eqScopeBtn('Global').attrs['aria-pressed'],'true');
 // Inject hidden LFE error via Complete JSON apply, then click Save while still on Global.
 const hiddenErrCfg=structuredClone(playback);
 hiddenErrCfg.outputProcessing.eq.channelBands.LFE=[{enabled:true,type:'PK',frequencyHz:60,gainDb:0,q:0.05}];
 element('rawConfig').value=JSON.stringify(hiddenErrCfg);
 element('rawConfig').listeners.input();
 element('fromJson').onclick();
 assert.equal(eqScopeBtn('Global').attrs['aria-pressed'],'true','Active scope remains Global after applying JSON');
 assert.equal(eqScopeBtn('LFE').dataset.hasError,'true','Hidden LFE pill immediately shows error dot');
 const savesBeforeHidden=saves;
 focusedElement=null;
 await element('configForm').listeners.submit({preventDefault(){}});
 assert.equal(saves,savesBeforeHidden,'Client collect() blocks Save for hidden-scope invalid Q');
 assert.equal(eqScopeBtn('LFE').attrs['aria-pressed'],'true','Save failure auto-switches eqScope from Global to LFE');
 const lfeQAfterSave=element('fields').querySelectorAll('input').find(i=>i.dataset.eqField==='outputProcessing.eq.channelBands.LFE.0.q');
 assert.equal(focusedElement,lfeQAfterSave,'Save failure focuses hidden LFE Band 1 Q input');
 // Verify ZH localization of Parametric EQ error message.
 setLanguage('zh');
 await element('configForm').listeners.submit({preventDefault(){}});
 assert.ok(element('result').textContent.includes('参量均衡器')&&element('result').textContent.includes('LFE')&&element('result').textContent.includes('第 1 频段')&&element('result').textContent.includes('0.1..30'),`Unexpected ZH hidden-scope message: ${element('result').textContent}`);
 setLanguage('en');

 // Inline EQ scope badges, plain localized filter labels, disabled gain explanation, resets, untouched import notice, and single-step undo.
 playback={
  renderer:'roar',mode:'olr',outputBackend:'asio',outputLayout:'7.1.4',sourcePolicy:'fixed',sourceStream:0,
  bridgeDll:'D:/bridge.dll',asioDll:'D:/asio.dll',rendererDll:'D:/lira.dll',driver:'asio:{fixture}',
  sampleRate:48000,bufferFrames:256,clockSync:false,prebufferFrames:512,drainTimeoutMs:200,master:1,
  mediaFoundation:{enabled:false},positionMapping:{mode:'scaled',reference:1},
  recording:{rawStreamStats:false,pcm:false,telemetrySnapshots:false},
  outputProcessing:{
   trim:[0.5,1,1,1,1,1,1,1,1,1,1,1],
   delayFrames:[48,0,0,0,0,0,0,0,0,0,0,0],
   eq:{
    enabled:true,
    preampDb:-2.5,
    globalBands:[{enabled:true,type:'PK',frequencyHz:100,gainDb:-3,q:2}],
    channelBands:{
     L:[{enabled:true,type:'LS',frequencyHz:80,gainDb:2,q:0.71},{enabled:false,type:'HS',frequencyHz:10000,gainDb:-1,q:0.71}]
    }
   }
  }
 };
 currentRevision='eq-ux-base';activeConfigurationRevision=currentRevision;pendingConfigurationRevision=null;dspReloadError=null;
 await nextPoll();
 await element('reload').onclick();

 const scopeBadge=scope=>eqScopeBtn(scope)?.querySelector?.('.eq-scope-badge');
 const eqResetScopeBtn=()=>element('fields').querySelectorAll('button').find(b=>b.dataset.eqResetScope==='true');
 const eqResetAllBtn=()=>element('fields').querySelectorAll('button').find(b=>b.dataset.eqResetAll==='true');
 const calResetBtn=()=>element('fields').querySelectorAll('button').find(b=>b.dataset.calReset==='true');

 // 1. Initial active-band count badges on scope pills (Global=1, L=1 because 2nd band is disabled, R=0 hidden).
 assert.equal(scopeBadge('Global').textContent,'1','Global scope badge shows 1 active band');
 assert.equal(scopeBadge('Global').hidden,false);
 assert.equal(eqScopeBtn('Global').dataset.hasActive,'true');
 assert.equal(scopeBadge('L').textContent,'1','L scope badge counts only enabled bands');
 assert.equal(scopeBadge('L').hidden,false);
 assert.equal(eqScopeBtn('L').dataset.hasActive,'true');
 assert.equal(scopeBadge('R').hidden,true,'Inactive R scope hides badge');
 assert.equal(eqScopeBtn('R').dataset.hasActive,undefined);

 // 2. Plain localized filter names with canonical values preserved (EN) + disabled Gain explanation & handle tooltips.
 eqScopeBtn('Global').listeners.click();
 const typeSelEn=element('fields').querySelectorAll('select').find(s=>s.dataset.eqProp==='type');
 assert.deepEqual(typeSelEn.children.map(o=>o.value),['PK','LS','HS','LP','HP','NO','AP'],'Option values remain canonical two-letter codes');
 assert.equal(typeSelEn.children.find(o=>o.value==='PK').textContent,'Peaking (PK)');
 assert.equal(typeSelEn.children.find(o=>o.value==='LP').textContent,'Low Pass (LP)');
 assert.equal(typeSelEn.children.find(o=>o.value==='NO').textContent,'Notch (NO)');
 const gainInput0=element('fields').querySelectorAll('input').find(i=>i.dataset.eqProp==='gainDb');
 const gainLockNote0=element('fields').querySelectorAll('span').find(s=>s.dataset.eqGainLockNote==='true');
 assert.equal(gainInput0.disabled,false,'PK filter keeps Gain enabled');
 assert.equal(gainLockNote0.hidden,true,'PK filter hides gain lock helper note');
 for(const nonGainType of ['LP','HP','NO','AP']){
  typeSelEn.value=nonGainType;
  typeSelEn.listeners.change();
  assert.equal(gainInput0.disabled,true,`${nonGainType} disables Gain input`);
  assert.equal(gainInput0.dataset.gainLocked,'true',`${nonGainType} marks Gain input as locked`);
  assert.ok(gainInput0.attrs.title&&gainInput0.attrs.title.length>0,`${nonGainType} exposes tooltip title on disabled Gain`);
  assert.equal(gainLockNote0.hidden,false,`${nonGainType} shows inline gain lock note`);
  assert.equal(gainInput0.attrs['aria-describedby'],gainLockNote0.id,`${nonGainType} links Gain input to lock note via aria-describedby`);
  const noGainHandle=element('fields').querySelector('.eq-graph-svg').querySelectorAll('g').find(g=>g.attrs['data-band-index']==='0');
  assert.equal(noGainHandle.attrs['data-band-uses-gain'],'false');
  assert.ok(noGainHandle.attrs['aria-label'].includes('0 dB'),'Non-gain graph handle aria-label explains locked gain');
  assert.ok(noGainHandle.querySelector('title')?.textContent.includes('0 dB'),'Non-gain graph handle SVG title explains locked gain');
 }
 typeSelEn.value='PK';typeSelEn.listeners.change();
 assert.equal(gainInput0.disabled,false,'Switching back to PK re-enables Gain');
 assert.equal(gainLockNote0.hidden,true,'Switching back to PK hides gain lock note');

 // 3. Badge sync on add, toggle off/on, and delete.
 eqAdd().listeners.click();
 assert.equal(scopeBadge('Global').textContent,'2','Adding band increments Global badge to 2');
 const globalCheckboxes=element('fields').querySelectorAll('input').filter(i=>i.dataset.eqProp==='enabled');
 globalCheckboxes[1].checked=false;globalCheckboxes[1].listeners.change();
 assert.equal(scopeBadge('Global').textContent,'1','Disabling band decrements Global badge to 1');
 globalCheckboxes[1].checked=true;globalCheckboxes[1].listeners.change();
 assert.equal(scopeBadge('Global').textContent,'2','Re-enabling band increments Global badge back to 2');
 const globalDelBtns=element('fields').querySelectorAll('button').filter(b=>b.dataset.eqDelete!==undefined);
 globalDelBtns[1].listeners.click();
 assert.equal(scopeBadge('Global').textContent,'1','Deleting band updates Global badge back to 1');

 // 4. Multi-channel import reports untouched active scopes and supports single-step Undo.
 eqImport().files=[{text:async()=>'Channel: R\nFilter 1: ON PK Fc 250 Hz Gain -4 dB Q 2\n'}];
 await eqImport().listeners.change();
 assert.equal(element('result').dataset.error,'false');
 assert.ok(element('result').textContent.includes('Global')&&element('result').textContent.includes('L'),`Multi-channel import reports untouched active scopes (Global, L): ${element('result').textContent}`);
 assert.equal(scopeBadge('R').textContent,'1','Imported R scope shows badge 1');
 assert.equal(element('undoAction').hidden,false,'Inline Undo button appears after EQ import');
 element('undoAction').onclick();
 assert.equal(scopeBadge('R').hidden,true,'Undo after import removes imported R bands and hides R badge');
 assert.equal(scopeBadge('Global').textContent,'1','Undo preserves Global badge');
 assert.equal(eqScopeBtn('Global').attrs['aria-pressed'],'true','Undo restores prior active scope (Global)');
 assert.equal(element('undoAction').hidden,true,'Undo button hides after restoring snapshot');

 // 5. Reset scope clears only active scope; Undo restores it.
 eqScopeBtn('L').listeners.click();
 assert.equal(eqResetScopeBtn().disabled,false);
 eqResetScopeBtn().listeners.click();
 assert.equal(scopeBadge('L').hidden,true,'Reset scope clears L scope bands');
 assert.equal(scopeBadge('Global').textContent,'1','Reset scope preserves Global bands');
 assert.equal(eqResetScopeBtn().disabled,true,'Reset scope button disables when active scope is empty');
 assert.equal(element('undoAction').hidden,false,'Inline Undo button appears after Reset scope');
 element('undoAction').onclick();
 assert.equal(scopeBadge('L').textContent,'1','Undo restores L scope bands and badge');
 assert.equal(element('fields').querySelectorAll('input').filter(i=>i.dataset.eqProp==='frequencyHz').length,2,'Undo restores both enabled and disabled bands on L');

 // 6. Reset all EQ clears all scopes and zeroes preamp; Undo restores everything.
 eqResetAllBtn().listeners.click();
 assert.equal(scopeBadge('Global').hidden,true,'Reset all EQ clears Global');
 assert.equal(scopeBadge('L').hidden,true,'Reset all EQ clears L');
 assert.equal(eqPreamp().value,'0','Reset all EQ zeroes preamp');
 assert.equal(eqResetAllBtn().disabled,true,'Reset all EQ disables when EQ is empty and preamp is 0');
 assert.equal(element('undoAction').hidden,false,'Inline Undo button appears after Reset all EQ');
 element('undoAction').onclick();
 assert.equal(scopeBadge('Global').textContent,'1','Undo after Reset all EQ restores Global badge');
 assert.equal(scopeBadge('L').textContent,'1','Undo after Reset all EQ restores L badge');
 assert.equal(eqPreamp().value,'−2.5','Undo after Reset all EQ restores preamp');

 // 7. Preset activation synchronizes scope badges.
 element('savePresetAs').onclick();
 element('presetNameInput').value='BadgePreset';
 await element('confirmSavePreset').onclick();
 eqResetAllBtn().listeners.click();
 assert.equal(scopeBadge('Global').hidden,true);
 element('presetSelect').value='BadgePreset';element('presetSelect').listeners.change();
 await element('applyPreset').onclick();
 assert.equal(scopeBadge('Global').textContent,'1','Preset activation restores Global active-band badge');
 assert.equal(scopeBadge('L').textContent,'1','Preset activation restores L active-band badge');

 // 8. Channel Calibration Reset trims & delays and Undo (with highlights update).
 const trim0Input=input('outputProcessing.trim.0');
 const delay0Input=input('outputProcessing.delayFrames.0');
 assert.ok(calResetBtn(),'Channel Calibration renders Reset trims & delays button');
 assert.equal(trim0Input.dataset.modified,undefined,'Baseline trim.0 starts unmodified');
 calResetBtn().listeners.click();
 assert.equal(trim0Input._rawValue,1,'Reset trims & delays sets trim.0 raw value to unity (1)');
 assert.equal(delay0Input._rawValue,0,'Reset trims & delays sets delayFrames.0 raw value to 0');
 assert.equal(trim0Input.dataset.modified,'true','Resetting non-unity baseline trim highlights input as modified');
 assert.equal(delay0Input.dataset.modified,'true','Resetting non-zero baseline delay highlights input as modified');
 assert.equal(element('undoAction').hidden,false,'Inline Undo button appears after calibration reset');
 element('undoAction').onclick();
 assert.ok(Math.abs(trim0Input._rawValue-0.5)<1e-6,'Undo restores prior trim.0 raw value (0.5)');
 assert.equal(delay0Input._rawValue,48,'Undo restores prior delayFrames.0 raw value (48)');
 assert.equal(trim0Input.dataset.modified,undefined,'Undo restores trim.0 unmodified highlight state');
 assert.equal(delay0Input.dataset.modified,undefined,'Undo restores delayFrames.0 unmodified highlight state');

 // 8b. Stale undo invalidation on intervening edits:
 // (a) Unrelated preamp edit after Reset scope invalidates Undo and preserves newer preamp value.
 eqScopeBtn('L').listeners.click();
 assert.equal(eqPreamp().value,'−2.5','Fixture starts with preamp -2.5 dB');
 eqResetScopeBtn().listeners.click();
 assert.equal(scopeBadge('L').hidden,true,'Reset scope clears L');
 assert.equal(element('undoAction').hidden,false,'Undo visible immediately after Reset scope');
 const staleScopeResetUndo=element('undoAction').onclick;
 eqPreamp().value='-4';
 eqPreamp().listeners.input();
 assert.equal(element('undoAction').hidden,true,'Editing preamp after Reset scope hides stale Undo');
 assert.equal(element('undoAction').onclick,null,'Editing preamp after Reset scope clears Undo handler');
 staleScopeResetUndo();
 assert.equal(eqPreamp().value,'-4','Invoking stale Reset scope Undo handler does not overwrite newer preamp edit');
 assert.equal(scopeBadge('L').hidden,true,'Stale Reset scope Undo handler is a no-op');

 // (b) Unrelated channel edit after Reset scope invalidates Undo (while pure scope navigation keeps it available).
 await element('reload').onclick();
 eqScopeBtn('L').listeners.click();
 eqResetScopeBtn().listeners.click();
 assert.equal(element('undoAction').hidden,false,'Undo visible after Reset scope on L');
 eqScopeBtn('Global').listeners.click();
 assert.equal(element('undoAction').hidden,false,'Switching scope tab without editing keeps Undo available');
 eqAdd().listeners.click();
 assert.equal(element('undoAction').hidden,true,'Editing another EQ channel invalidates Reset scope Undo');
 assert.equal(element('undoAction').onclick,null,'Editing another EQ channel clears Undo handler');
 assert.equal(scopeBadge('Global').textContent,'2','New Global band edit is preserved');

 // (c) Intervening edit after EQ import invalidates import Undo.
 eqImport().files=[{text:async()=>'Channel: R\nFilter 1: ON PK Fc 250 Hz Gain -4 dB Q 2\n'}];
 await eqImport().listeners.change();
 assert.equal(scopeBadge('R').textContent,'1','Import adds band on R');
 assert.equal(element('undoAction').hidden,false,'Undo visible after EQ import');
 const staleImportUndo=element('undoAction').onclick;
 const rFreqInput=element('fields').querySelectorAll('input').find(i=>i.dataset.eqProp==='frequencyHz');
 rFreqInput.value='315';
 rFreqInput.listeners.input();
 assert.equal(element('undoAction').hidden,true,'Editing imported band invalidates import Undo');
 assert.equal(element('undoAction').onclick,null,'Editing imported band clears Undo handler');
 staleImportUndo();
 assert.equal(rFreqInput.value,'315','Stale import Undo handler does not overwrite newer band edit');

 // (d) Calibration changes (trim edit and mute toggle) invalidate calibration reset Undo, while unit toggle preserves it.
 await element('reload').onclick();
 const trim0Fresh=input('outputProcessing.trim.0');
 const linearBtn=element('fields').querySelectorAll('button').find(b=>b.dataset.unitToggle==='gain'&&b.dataset.unitValue==='linear');
 const dbBtn=element('fields').querySelectorAll('button').find(b=>b.dataset.unitToggle==='gain'&&b.dataset.unitValue==='db');
 calResetBtn().listeners.click();
 assert.equal(element('undoAction').hidden,false,'Undo visible after calibration reset');
 linearBtn.onclick();
 assert.equal(element('undoAction').hidden,false,'Switching display unit does not invalidate calibration Undo');
 dbBtn.onclick();
 const staleCalUndo=element('undoAction').onclick;
 trim0Fresh.value='-3';
 trim0Fresh.listeners.input();
 assert.equal(element('undoAction').hidden,true,'Editing calibration trim after reset hides stale Undo');
 assert.equal(element('undoAction').onclick,null,'Editing calibration trim clears Undo handler');
 staleCalUndo();
 assert.equal(trim0Fresh.value,'-3','Stale calibration Undo handler does not overwrite newer trim edit');
 calResetBtn().listeners.click();
 assert.equal(element('undoAction').hidden,false,'Undo visible after second calibration reset');
 const muteBtn0=element('fields').querySelectorAll('button').find(b=>b.dataset.calToggle==='mute'&&b.dataset.channelIndex==='0');
 muteBtn0.onclick();
 assert.equal(element('undoAction').hidden,true,'Toggling calibration mute after reset invalidates stale Undo');
 assert.equal(element('undoAction').onclick,null,'Toggling calibration mute clears Undo handler');

 // 9. ZH localization for plain EQ filter names and disabled Gain note.
 setLanguage('zh');
 await element('reload').onclick();
 eqScopeBtn('Global').listeners.click();
 const typeSelZh=element('fields').querySelectorAll('select').find(s=>s.dataset.eqProp==='type');
 assert.deepEqual(typeSelZh.children.map(o=>o.value),['PK','LS','HS','LP','HP','NO','AP'],'ZH option values remain canonical two-letter codes');
 assert.equal(typeSelZh.children.find(o=>o.value==='PK').textContent,'峰值滤波 (PK)');
 assert.equal(typeSelZh.children.find(o=>o.value==='LP').textContent,'低通滤波 (LP)');
 typeSelZh.value='NO';typeSelZh.listeners.change();
 const gainLockNoteZh=element('fields').querySelectorAll('span').find(s=>s.dataset.eqGainLockNote==='true');
 assert.equal(gainLockNoteZh.hidden,false,'ZH non-gain filter shows inline gain lock note');
 assert.equal(gainLockNoteZh.textContent,'不适用');
 setLanguage('en');

 // Source trim is in dB before upmixing. It must never affect the master,
 // inherit the output unit selector, or require a restart by itself.
 {
  const path='pcmCapture.stereoGainDb';
  const gain=()=>input(path);
  const padded=()=>input('pcmCapture.allowPaddedStereo');
  const changePadded=enabled=>{padded().checked=enabled;padded().listeners.change();};
  const reset=()=>element('fields').querySelector('[data-reset-stereo-gain]');
  const submit=()=>element('configForm').listeners.submit({preventDefault(){}});
  const key=(key,shiftKey=false)=>gain().listeners.keydown({key,shiftKey,preventDefault(){}});
  const type=value=>{
   gain().listeners.focus();
   gain().value=String(value);
   gain().listeners.input();
   key('Enter');
  };
  const toggle=enabled=>{
   const checkbox=input('pcmCapture.enabled');
   checkbox.checked=enabled;
   checkbox.listeners.change();
  };
  const base={
   renderer:'roar',mode:'olr',outputBackend:'asio',outputLayout:'7.1.4',sourcePolicy:'unified',sourceStream:0,
   bridgeDll:'D:/bridge.dll',asioDll:'D:/asio.dll',rendererDll:'D:/lira.dll',driver:'asio:{fixture}',
   sampleRate:48000,master:0.75,mediaFoundation:{enabled:false},positionMapping:{mode:'scaled',reference:1},
   pcmCapture:{enabled:true,captureDll:'D:/capture.dll',ingressDll:'D:/ingress.dll'}
  };
  answerDialog=()=>true;
  playback=structuredClone(base);
  sessionState='running';currentRevision='stereo-draft-base';activeConfigurationRevision=currentRevision;
  pendingConfigurationRevision=null;dspReloadError=null;liveApplyMode='applied';presetActivateMode='applied';
  for(const sparse of [
   {renderer:'roar',outputBackend:'asio',driver:'asio:{fixture}',sourcePolicy:'unified',pcmCapture:{enabled:true}},
   {renderer:'binaural',outputBackend:'wasapi',wasapi:{endpointId:mockEndpoints[0].id},sourcePolicy:'unified',pcmCapture:{enabled:true}}
  ]){
   playback=structuredClone(sparse);
   currentRevision='sparse-'+sparse.renderer;activeConfigurationRevision=currentRevision;
   await nextPoll();await element('reload').onclick();
   type(-3);
   assert.equal(element('save').dataset.mode,'live',sparse.renderer);
   await submit();
   assert.deepEqual(playback,{...sparse,pcmCapture:{enabled:true,stereoGainDb:-3}});
   input('pcmCapture.captureDll').value='D:/other.dll';
   input('pcmCapture.captureDll').listeners.input();
   assert.equal(element('save').dataset.mode,'restart','Explicitly changing a capture module remains structural');
  }
  playback=structuredClone(base);
  currentRevision='stereo-draft-base';activeConfigurationRevision=currentRevision;
  await nextPoll();
  await element('reload').onclick();
  assert.equal(gain().value,'0');
  assert.equal(gain().attrs.role,'spinbutton');
  assert.equal(gain().attrs['aria-valuemin'],'-60');
  assert.equal(gain().attrs['aria-valuemax'],'0');
  assert.equal(gain().dataset.displayUnit,'dB');
  assert.equal(reset().type,'button');
  assert.equal(reset().disabled,true);
  assert.equal(element('save').disabled,true);
  assert.match(gain().parentElement.querySelector('span').textContent,/FL \+ FR.*spatial objects.*master volume/);
  assert.equal(padded().checked,true);
  assert.equal(padded().disabled,false);
  element('toJson').onclick();
  assert.equal(JSON.parse(element('rawConfig').value).pcmCapture.stereoGainDb,undefined);
  assert.equal(JSON.parse(element('rawConfig').value).pcmCapture.allowPaddedStereo,undefined);
  key('ArrowDown');
  assert.equal(gain().value,'−0.1');
  key('Escape');
  assert.equal(gain().value,'0');
  assert.equal(element('save').disabled,true,'Cancelling a gesture leaves no dirty state');
  key('ArrowDown');key('ArrowDown',true);key('Enter');
  assert.equal(gain().value,'−0.11');
  assert.equal(element('undoAction').hidden,false);
  assert.equal(element('save').dataset.mode,'live','A legacy PCM profile needs no structural edit for the stereo gain');
  element('undoAction').onclick();
  assert.equal(gain().value,'0');
  assert.equal(element('save').disabled,true);
  type(-7.123456789);
  unitToggle('gain','linear').onclick();
  assert.equal(gain().value,'−7.123456789');
  assert.equal(input('master').value,'0.75');
  const before={saves,liveApplies};
  await submit();
  assert.equal(saves,before.saves);
  assert.equal(liveApplies,before.liveApplies+1);
  assert.equal(playback.pcmCapture.stereoGainDb,-7.123456789);
  assert.deepEqual(playback,{...base,pcmCapture:{...base.pcmCapture,stereoGainDb:-7.123456789}},'A single gain edit must not materialize any DSP or routing defaults');
  assert.equal(playback.master,base.master);
  assert.equal(element('save').disabled,true);
  await element('reload').onclick();
  assert.equal(gain().value,'−7.123456789');
  element('savePresetAs').onclick();
  element('presetNameInput').value='Stereo trim';
  await element('confirmSavePreset').onclick();
  assert.equal(presetStore.get('Stereo trim').config.pcmCapture.stereoGainDb,-7.123456789);
  reset().onclick();
  assert.equal(gain().value,'0');
  element('undoAction').onclick();
  assert.equal(gain().value,'−7.123456789');
  gain().listeners.dblclick({preventDefault(){}});
  assert.equal(gain().value,'0');
  await submit();
  assert.equal(playback.pcmCapture.stereoGainDb,0);
  element('presetSelect').value='Stereo trim';element('presetSelect').listeners.change();
  await element('applyPreset').onclick();
  assert.equal(gain().value,'−7.123456789');
  assert.equal(element('dirtyState').dataset.tone,'live');
  assert.equal(playback.master,base.master);
  changePadded(false);
  assert.equal(element('save').dataset.mode,'restart');
  changePadded(true);
  assert.equal(element('save').dataset.mode,'live');
  type(-60);
  key('ArrowDown');key('Enter');
  assert.equal(gain().value,'−60');
  for(const bad of ['−60.1','0.1','NaN','-inf','1e400','']){
   type(bad);
   assert.equal(gain().value,'−60','Invalid typed input must restore the last accepted value');
  }
  changePadded(false);
  toggle(false);
  assert.equal(gain().disabled,true);
  assert.equal(padded().disabled,true);
  assert.equal(reset().disabled,true);
  assert.equal(element('save').dataset.mode,'restart');
  await submit();
  assert.equal(playback.pcmCapture.enabled,false);
  assert.equal(playback.pcmCapture.stereoGainDb,-60);
  assert.equal(playback.pcmCapture.allowPaddedStereo,false);
  await element('reload').onclick();
  toggle(true);
  assert.equal(gain().disabled,false);
  assert.equal(padded().disabled,false);
  assert.equal(padded().checked,false);
  assert.equal(gain().value,'−60');
  unitToggle('gain','db').onclick();
  sessionState='stopped';activeConfigurationRevision=null;
  await nextPoll();
  for(const lang of ['en','zh']){
   setLanguage(lang);
   const zh=lang==='zh';
   playback=structuredClone(base);
   await element('reload').onclick();
   assert.match(gain().parentElement.querySelector('label').textContent,zh?/原始立体声增益/:/Original stereo PCM gain/);
   assert.match(gain().parentElement.querySelector('span').textContent,zh?/上混前.*FL \+ FR.*空间对象.*主音量/:/before upmixing.*FL \+ FR/);
   const explain=gain().parentElement.querySelectorAll('small').find(item=>item.id===padded().attrs['aria-describedby']);
   assert.match(explain.textContent,zh?/2\.0.*5\.1.*7\.1.*数字零.*暂时匹配.*不再匹配/:/2\.0.*5\.1.*7\.1.*digital zero.*multichannel intro.*this stream/i);
   for(const bad of ['true',0,null]){
    const raw=JSON.stringify({...base,pcmCapture:{...base.pcmCapture,allowPaddedStereo:bad}});
    element('rawConfig').value=raw;
    element('rawConfig').listeners.input();element('fromJson').onclick();
    const count=saves;
    await submit();
    assert.equal(saves,count);
    assert.equal(padded().indeterminate,true);
    assert.equal(focusedElement,padded());
    assert.match(element('result').textContent,/true.*false/);
   }
   for(const invalid of [null,'-3',false,1,-61]){
    const raw=JSON.stringify({...base,pcmCapture:{...base.pcmCapture,stereoGainDb:invalid}});
    element('rawConfig').value=raw;
    element('rawConfig').listeners.input();element('fromJson').onclick();
    const priorSaves=saves;
    await submit();
    assert.equal(saves,priorSaves);
    assert.equal(focusedElement,gain());
    assert.match(element('result').textContent,/−60.*0 dB/);
    assert.equal(element('rawConfig').value,raw);
   }
   type(-12);
   for(const error of ['InvalidStereoGainDb','PcmStereoGainUnavailable','PcmStereoGainFailed','PcmStereoGainRollbackFailed']){
    nextPutError={error,field:path};
    await submit();
    assert.equal(focusedElement,gain());
    assert.match(element('result').textContent,zh?/立体声增益/:/stereo (?:PCM )?gain/i);
    assert.ok(!element('result').textContent.includes(error));
   }
   await submit();
   assert.equal(playback.pcmCapture.stereoGainDb,-12);
   changePadded(false);
   await submit();
   assert.equal(playback.pcmCapture.allowPaddedStereo,false);
   sessionState='running';activeConfigurationRevision=currentRevision;
   await nextPoll();await element('reload').onclick();
   assert.equal(padded().checked,false);
   type(-1.25);
   assert.equal(element('save').dataset.mode,'live');
   await submit();
   assert.equal(playback.pcmCapture.allowPaddedStereo,false);
   assert.equal(playback.pcmCapture.stereoGainDb,-1.25);
   sessionState='stopped';activeConfigurationRevision=null;
   await nextPoll();
  }
  setLanguage('en');
  console.log('PASS manual stereo PCM gain, 0.1 dB steps, precision, reset, undo, live apply, presets, disabled draft and bilingual errors');
 }
 console.log('PASS configuration page renders progressive disclosure, ASIO driver names, WASAPI endpoint picker, live WASAPI calibration, runtime summary, structured errors, live DSP, preset switcher bar, backend tab, and EN/ZH localization');
}finally{setLanguage('en');for(const [key,value]of Object.entries(prior))globalThis[key]=value;}

// Offline non-JSON 404 bootstrap recovery contract (e.g. serve.py without Web API Host) in both en and zh.
for(const expected of [
 {locale:'en',hostOffline:'Local Merula service offline',retryLabel:'Retry connection'},
 {locale:'zh',hostOffline:'本地 Merula 服务离线',retryLabel:'重试连接'},
]){
 const previousLanguage=getLanguage();
 setLanguage(expected.locale);
 const offlineElements=new Map();
 const offlineEl=id=>{if(!offlineElements.has(id))offlineElements.set(id,new Element());return offlineElements.get(id);};
 offlineEl('configForm').append(offlineEl('fields'));
 offlineEl('runtime').textContent='Reading';
 let offlineHostUp=false;
 let offlineNextPoll=null;
 let statusPolls=0;
 globalThis.document={getElementById:offlineEl,createElement:tag=>new Element(tag),hidden:false};
 globalThis.window={addEventListener(){}};
 answerDialog=()=>true;
 globalThis.setTimeout=fn=>{offlineNextPoll=fn;return 0;};
 globalThis.clearTimeout=()=>{};
 globalThis.fetch=async(url)=>{
  if(!offlineHostUp){
   return {
    ok:false,
    status:404,
    headers:{get:name=>name.toLowerCase()==='content-type'?'text/html; charset=utf-8':null},
    json:async()=>{throw new SyntaxError('Unexpected token <');},
   };
  }
  const jsonHeaders={get:name=>name.toLowerCase()==='content-type'?'application/json; charset=utf-8':null};
  if(url.endsWith('/bootstrap'))return {ok:true,status:200,headers:jsonHeaders,json:async()=>({token:'recovered-token'})};
  if(url.endsWith('/drivers'))return {ok:true,status:200,headers:jsonHeaders,json:async()=>({drivers:[{name:'Recovered driver',driver:'asio:{recovered}'}]})};
  if(url.endsWith('/endpoints'))return {ok:true,status:200,headers:jsonHeaders,json:async()=>({endpoints:[]})};
  if(url.endsWith('/config/playback'))return {ok:true,status:200,headers:jsonHeaders,json:async()=>({id:'playback',exists:true,path:'D:/fixture.json',revision:'rev-1',config:structuredClone(playback),formDefaults})};
  if(url.endsWith('/presets'))return {ok:true,status:200,headers:jsonHeaders,json:async()=>({presets:[]})};
  if(url.endsWith('/status')){statusPolls++;return {ok:true,status:200,headers:jsonHeaders,json:async()=>({fsa:{known:true,stale:false,message:'ok',endpoint:'ep'},backend:null})};}
  throw Error('Unexpected offline-recovery API '+url);
 };
 try{
  await import(new URL('./configuration.js',import.meta.url).href+`?offline-fixture=${expected.locale}-${Date.now()}`);
  assert.equal(offlineEl('statusDot').dataset.state,'offline',`[${expected.locale}] #statusDot switches to offline on non-JSON 404 bootstrap`);
  assert.equal(offlineEl('runtime').textContent,expected.hostOffline,`[${expected.locale}] #runtime leaves Reading and shows localized host offline text`);
  assert.equal(offlineEl('result').textContent,'',`[${expected.locale}] #result has no duplicate offline error text`);
  assert.equal(offlineEl('runtimeRawDetails').hidden,true,`[${expected.locale}] #runtimeRawDetails hidden while offline`);
  const retryBtn=offlineEl('fields').querySelectorAll('button').find(b=>b.id==='retryBootstrap');
  assert.ok(retryBtn,`[${expected.locale}] #fields renders inline Retry connection button`);
  assert.equal(retryBtn.textContent,expected.retryLabel,`[${expected.locale}] retry button uses localized label`);
  assert.equal(statusPolls,0,`[${expected.locale}] poll() does not run while bootstrap is offline`);
  assert.notEqual(offlineNextPoll,null,`[${expected.locale}] cold-start failure schedules exponential-backoff bootstrap retry`);
  // Offline startup must hide unloaded editor chrome and disable interactive controls.
  assert.equal(offlineEl('configTabs').hidden,true,`[${expected.locale}] #configTabs hidden while offline`);
  assert.equal(offlineEl('presetBar').hidden,true,`[${expected.locale}] #presetBar hidden while offline`);
  assert.equal(offlineEl('configActions').hidden,true,`[${expected.locale}] #configActions hidden while offline`);
  assert.equal(offlineEl('fullJsonDetails').hidden,true,`[${expected.locale}] #fullJsonDetails hidden while offline`);
  assert.equal(offlineEl('editorHeader').hidden,true,`[${expected.locale}] #editorHeader hidden while offline`);
  assert.equal(offlineEl('configEditor').dataset.offline,'true',`[${expected.locale}] #configEditor marked offline`);
  assert.equal(offlineEl('playbackTab').disabled,true,`[${expected.locale}] #playbackTab disabled while offline`);
  assert.equal(offlineEl('backendTab').disabled,true,`[${expected.locale}] #backendTab disabled while offline`);
  assert.equal(offlineEl('toJson').disabled,true,`[${expected.locale}] #toJson disabled while offline`);
  assert.equal(offlineEl('fromJson').disabled,true,`[${expected.locale}] #fromJson disabled while offline`);
  // Programmatic clicks on unloaded controls while offline must be safe no-ops and preserve the offline card.
  offlineEl('rawConfig').value='{"master":0.5}';
  offlineEl('playbackTab').onclick();
  offlineEl('backendTab').onclick();
  offlineEl('savePresetAs').onclick();
  offlineEl('importPreset').onclick();
  await offlineEl('exportPreset').onclick();
  offlineEl('toJson').onclick();
  offlineEl('fromJson').onclick();
  assert.ok(offlineEl('fields').querySelectorAll('button').some(b=>b.id==='retryBootstrap'),`[${expected.locale}] unloaded clicks must not overwrite offline recovery card`);

  // Bring host online and click Retry connection.
  offlineHostUp=true;
  await retryBtn.onclick();
  assert.ok(offlineEl('fields').querySelectorAll('[data-path]').some(el=>el.dataset.path==='outputBackend'),`[${expected.locale}] Retry connection reloads configuration form`);
  assert.notEqual(offlineEl('statusDot').dataset.state,'offline',`[${expected.locale}] #statusDot recovers after Retry connection`);
  assert.ok(statusPolls>=1&&offlineNextPoll!==null,`[${expected.locale}] Retry connection starts status polling`);
  assert.equal(offlineEl('configTabs').hidden,false,`[${expected.locale}] #configTabs restored after Retry connection`);
  assert.equal(offlineEl('presetBar').hidden,false,`[${expected.locale}] #presetBar restored after Retry connection`);
  assert.equal(offlineEl('configActions').hidden,false,`[${expected.locale}] #configActions restored after Retry connection`);
  assert.equal(offlineEl('fullJsonDetails').hidden,false,`[${expected.locale}] #fullJsonDetails restored after Retry connection`);
  assert.equal(offlineEl('editorHeader').hidden,false,`[${expected.locale}] #editorHeader restored after Retry connection`);
  assert.equal(offlineEl('configEditor').dataset.offline,undefined,`[${expected.locale}] #configEditor offline marker cleared`);
  assert.equal(offlineEl('playbackTab').disabled,false,`[${expected.locale}] #playbackTab enabled after Retry connection`);
  assert.equal(offlineEl('backendTab').disabled,false,`[${expected.locale}] #backendTab enabled after Retry connection`);
  assert.equal(offlineEl('toJson').disabled,false,`[${expected.locale}] #toJson enabled after Retry connection`);
  assert.equal(offlineEl('fromJson').disabled,false,`[${expected.locale}] #fromJson enabled after Retry connection`);
 }finally{
  setLanguage(previousLanguage);
  for(const [key,value]of Object.entries(prior))globalThis[key]=value;
 }
}
console.log('PASS configuration page offline non-JSON 404 bootstrap and Retry connection recovery (en & zh)');

// Mid-session host restart token rotation: poll() background refresh, single retry on all 5 write routes,
// RevisionConflict preservation, and localized EN/ZH guidance on persistent 403 WriteAuthorizationRequired.
{
 const previousLanguage=getLanguage();
 setLanguage('en');
 const restartElements=new Map();
 const el=id=>{if(!restartElements.has(id))restartElements.set(id,new Element());return restartElements.get(id);};
 el('configForm').append(el('fields'));
 let restartNextPoll=null;
 let hostOnline=true;
 let serverToken='tok-1';
 let rejectAllWrites=false;
 let bootstrapCalls=0;
 let writeCalls=0;
 let rev='restart-rev-1';
 let cfg={
  renderer:'roar',mode:'olr',outputBackend:'asio',outputLayout:'7.1.4',sourcePolicy:'fixed',sourceStream:0,
  bridgeDll:'D:/bridge.dll',asioDll:'D:/asio.dll',rendererDll:'D:/lira.dll',driver:'asio:{fixture}',
  channelOrder:'olr',sampleRate:48000,master:1,bufferFrames:128,clockSync:true,prebufferFrames:384,drainTimeoutMs:200,
  mediaFoundation:{enabled:false},positionMapping:{mode:'scaled',reference:1},
  recording:{rawStreamStats:false,pcm:false,telemetrySnapshots:false},
  outputProcessing:{bypass:false,trim:Array(12).fill(1),delayFrames:Array(12).fill(0),limiter:{enabled:true,ceiling:0.99,releaseMs:50,lookaheadFrames:48}},
  routing:{physicalChannels:Array.from({length:12},(_,i)=>i)}
 };
 const store=new Map();
 const jsonHeaders={get:name=>name.toLowerCase()==='content-type'?'application/json; charset=utf-8':null};
 globalThis.document={getElementById:el,createElement:tag=>new Element(tag),hidden:false};
 globalThis.window={addEventListener(){}};
 answerDialog=()=>true;
 globalThis.setTimeout=fn=>{restartNextPoll=fn;return 1;};
 globalThis.clearTimeout=()=>{};
 globalThis.fetch=async(url,options={})=>{
  if(!hostOnline){
   throw new TypeError('Failed to fetch');
  }
  const method=options.method??'GET';
  const hdrs=options.headers??{};
  const reqToken=hdrs['X-NSP-Token']??'';
  if(url.endsWith('/bootstrap')){
   bootstrapCalls++;
   return {ok:true,status:200,headers:jsonHeaders,json:async()=>({token:serverToken})};
  }
  if(url.endsWith('/drivers'))return {ok:true,status:200,headers:jsonHeaders,json:async()=>({drivers:[{name:'Fixture driver',driver:'asio:{fixture}'}]})};
  if(url.endsWith('/endpoints'))return {ok:true,status:200,headers:jsonHeaders,json:async()=>({endpoints:[]})};
  if(url.endsWith('/status'))return {ok:true,status:200,headers:jsonHeaders,json:async()=>({fsa:{known:true,stale:false,message:'ok',endpoint:'ep'},backend:{sessionState:'running',config:{version:1,spatialFormat:'WindowsSonic',fullTiming:false},session:{endpoint:'ep',playback:structuredClone(cfg)}},activeConfigurationRevision:rev,pendingConfigurationRevision:null,dspReloadError:null})};
  if(url.endsWith('/presets')&&method==='GET'){
   const list=[...store.entries()].map(([name,entry])=>({name,revision:entry.revision,modifiedMs:1,active:entry.revision===rev,liveCompatible:true,valid:true}));
   return {ok:true,status:200,headers:jsonHeaders,json:async()=>({presets:list,sessionRunning:true,activeRevision:rev})};
  }
  if(url.endsWith('/config/playback')&&method==='GET'){
   return {ok:true,status:200,headers:jsonHeaders,json:async()=>({id:'playback',exists:true,path:'D:/fixture.json',revision:rev,config:structuredClone(cfg),formDefaults})};
  }
  // Enforce X-NSP-Token on all 5 write routes.
  writeCalls++;
  if(rejectAllWrites||reqToken!==serverToken){
   return {ok:false,status:403,headers:jsonHeaders,json:async()=>({error:'WriteAuthorizationRequired'})};
  }
  if(url.endsWith('/config/playback')&&method==='PUT'){
   const body=JSON.parse(options.body);
   if(body.revision!==rev)return {ok:false,status:409,headers:jsonHeaders,json:async()=>({error:'RevisionConflict'})};
   cfg=body.config;
   rev='restart-rev-put-'+writeCalls;
   return {ok:true,status:200,headers:jsonHeaders,json:async()=>({id:'playback',exists:true,path:'D:/fixture.json',revision:rev,config:structuredClone(cfg),formDefaults})};
  }
  if(url.endsWith('/dsp/apply')&&method==='POST'){
   const body=JSON.parse(options.body);
   if(body.revision!==rev)return {ok:false,status:409,headers:jsonHeaders,json:async()=>({error:'RevisionConflict'})};
   cfg=body.config;
   rev='restart-rev-live-'+writeCalls;
   return {ok:true,status:200,headers:jsonHeaders,json:async()=>({id:'playback',exists:true,path:'D:/fixture.json',revision:rev,config:structuredClone(cfg),formDefaults,appliedLive:true,pendingLive:false,activeConfigurationRevision:rev,pendingConfigurationRevision:null,dspReloadError:null})};
  }
  if(url.includes('/presets/')){
   const after=url.slice(url.indexOf('/presets/')+'/presets/'.length);
   const isActivate=after.endsWith('/activate');
   const name=decodeURIComponent(isActivate?after.slice(0,-'/activate'.length):after);
   if(isActivate&&method==='POST'){
    const body=JSON.parse(options.body);
    if(body.revision!==rev)return {ok:false,status:409,headers:jsonHeaders,json:async()=>({error:'RevisionConflict'})};
    const entry=store.get(name);
    cfg=structuredClone(entry.config);
    rev=entry.revision;
    return {ok:true,status:200,headers:jsonHeaders,json:async()=>({id:'playback',preset:name,exists:true,path:'D:/fixture.json',revision:rev,config:structuredClone(cfg),formDefaults,apply:'live-applied',appliedLive:true,pendingLive:false,requiresRestart:false,liveCompatible:true,activeConfigurationRevision:rev,pendingConfigurationRevision:null,dspReloadError:null})};
   }
   if(method==='PUT'){
    const body=JSON.parse(options.body);
    const presetRev='preset-rev-'+writeCalls;
    store.set(name,{config:structuredClone(body.config),revision:presetRev});
    return {ok:true,status:200,headers:jsonHeaders,json:async()=>({name,path:`D:/presets/${name}.json`,revision:presetRev,modifiedMs:1,config:structuredClone(body.config)})};
   }
   if(method==='DELETE'){
    store.delete(name);
    return {ok:true,status:200,headers:jsonHeaders,json:async()=>({deleted:true,name})};
   }
  }
  throw Error(`Unexpected restart-fixture API ${method} ${url}`);
 };
 try{
  await import(new URL('./configuration.js',import.meta.url).href+`?restart-fixture=${Date.now()}`);
  const find=path=>el('fields').querySelectorAll('[data-path]').find(item=>item.dataset.path===path);
  assert.equal(bootstrapCalls,1,'Initial bootstrap called once');
  // Switch gain unit from default dB to linear for exact raw master value assertions below.
  el('fields').querySelectorAll('button').find(item=>item.dataset.unitToggle==='gain'&&item.dataset.unitValue==='linear').onclick();

  // 1. poll() offline-to-online recovery refreshes token in background without resetting working, dirty, or rawDirty.
  find('master').value='0.77';find('master').listeners.input();
  el('rawConfig').value='{"unsaved":true}';el('rawConfig').listeners.input();
  assert.equal(el('dirtyState').dataset.tone,'dirty');
  hostOnline=false;
  await restartNextPoll();
  assert.equal(el('statusDot').dataset.state,'offline');
  // Host restarts with a rotated token.
  serverToken='tok-2';
  hostOnline=true;
  await restartNextPoll();
  assert.equal(bootstrapCalls,2,'poll() refreshes token from /api/web/bootstrap on offline-to-online recovery');
  assert.equal(find('master').value,'0.77','Background token refresh preserves unsaved form input');
  assert.equal(el('dirtyState').dataset.tone,'dirty','Background token refresh preserves dirty state');
  // rawDirty must also still be preserved (submitting fails with applyRawFirst rather than silently saving).
  const writesBeforeRawCheck=writeCalls;
  await el('configForm').listeners.submit({preventDefault(){}});
  assert.equal(writeCalls,writesBeforeRawCheck,'rawDirty remained set across background token refresh');
  // Sync form to JSON to clear rawDirty, then save succeeds on first attempt with tok-2.
  el('toJson').onclick();
  const writesBeforePollSave=writeCalls;
  await el('configForm').listeners.submit({preventDefault(){}});
  assert.equal(writeCalls,writesBeforePollSave+1,'Save succeeded immediately with background-refreshed token');
  assert.equal(cfg.master,0.77);

  // 2. Silent mid-session token rotation (before poll notices): all 5 write routes auto-refresh once and succeed.
  // 2a. PUT /api/web/config/playback (Save Only)
  serverToken='tok-3';
  find('master').value='0.64';find('master').listeners.input();
  const bsBeforePut=bootstrapCalls,wBeforePut=writeCalls;
  await el('configForm').listeners.submit({preventDefault(){}});
  assert.equal(bootstrapCalls,bsBeforePut+1,'Save Only refreshed token once on 403');
  assert.equal(writeCalls,wBeforePut+2,'Save Only retried exact write once');
  assert.equal(cfg.master,0.64,'Save Only preserved unsaved edit across retry');
  assert.equal(el('result').dataset.error,'false');

  // 2b. POST /api/web/dsp/apply (Apply Live)
  serverToken='tok-4';
  find('master').value='0.68';find('master').listeners.input();
  const bsBeforeLive=bootstrapCalls,wBeforeLive=writeCalls;
  await el('save').onclick();
  assert.equal(bootstrapCalls,bsBeforeLive+1,'Save & Apply Live refreshed token once on 403');
  assert.equal(writeCalls,wBeforeLive+2,'Save & Apply Live retried exact write once');
  assert.equal(cfg.master,0.68,'Save & Apply Live preserved unsaved edit across retry');
  assert.equal(el('result').dataset.error,'false');

  // 2c. PUT /api/web/presets/* (Save Preset As)
  serverToken='tok-5';
  el('savePresetAs').onclick();
  el('presetNameInput').value='Rotated Preset';
  const bsBeforePresetPut=bootstrapCalls,wBeforePresetPut=writeCalls;
  await el('confirmSavePreset').onclick();
  assert.equal(bootstrapCalls,bsBeforePresetPut+1,'Preset PUT refreshed token once on 403');
  assert.equal(writeCalls,wBeforePresetPut+2,'Preset PUT retried once');
  assert.equal(store.has('Rotated Preset'),true);

  // 2d. POST /api/web/presets/*/activate (Apply Preset)
  serverToken='tok-6';
  el('presetSelect').value='Rotated Preset';el('presetSelect').listeners.change();
  const bsBeforeActivate=bootstrapCalls,wBeforeActivate=writeCalls;
  await el('applyPreset').onclick();
  assert.equal(bootstrapCalls,bsBeforeActivate+1,'Preset activate refreshed token once on 403');
  assert.equal(writeCalls,wBeforeActivate+2,'Preset activate retried once');
  assert.equal(el('result').dataset.error,'false');

  // 2e. DELETE /api/web/presets/* (Delete Preset)
  serverToken='tok-7';
  const bsBeforeDelete=bootstrapCalls,wBeforeDelete=writeCalls;
  await el('deletePreset').onclick();
  assert.equal(bootstrapCalls,bsBeforeDelete+1,'Preset DELETE refreshed token once on 403');
  assert.equal(writeCalls,wBeforeDelete+2,'Preset DELETE retried once');
  assert.equal(store.has('Rotated Preset'),false);

  // 3. RevisionConflict is preserved when both token rotated and disk revision changed.
  serverToken='tok-8';
  rev='external-disk-change-rev';
  find('master').value='0.55';find('master').listeners.input();
  const bsBeforeConflict=bootstrapCalls,wBeforeConflict=writeCalls;
  await el('configForm').listeners.submit({preventDefault(){}});
  assert.equal(bootstrapCalls,bsBeforeConflict+1,'Token refreshed once before hitting RevisionConflict');
  assert.equal(writeCalls,wBeforeConflict+2,'Retry ran once and surfaced 409 RevisionConflict');
  assert.equal(el('result').dataset.error,'true');
  assert.ok(!el('result').textContent.includes('RevisionConflict'),'Localized RevisionConflict guidance shown');
  assert.ok(el('result').textContent.toLowerCase().includes('reload'),'RevisionConflict prompts user to reload');

  // 4. Persistent 403 WriteAuthorizationRequired stops after one retry and shows localized EN & ZH guidance.
  rejectAllWrites=true;
  for(const [locale,expectedSubstr] of [['en','Merula'],['zh','Merula']]){
   setLanguage(locale);
   const bsBeforeFail=bootstrapCalls,wBeforeFail=writeCalls;
   await el('configForm').listeners.submit({preventDefault(){}});
   assert.equal(bootstrapCalls,bsBeforeFail+1,`[${locale}] Only one bootstrap refresh attempted per write action`);
   assert.equal(writeCalls,wBeforeFail+2,`[${locale}] Only one write retry attempted (no infinite loop)`);
   assert.equal(el('result').dataset.error,'true',`[${locale}] #result marked as error`);
   assert.ok(!el('result').textContent.includes('WriteAuthorizationRequired'),`[${locale}] #result must not show raw WriteAuthorizationRequired`);
   assert.ok(el('result').textContent.includes(expectedSubstr),`[${locale}] #result shows localized Merula recovery guidance`);
  }
 }finally{
  setLanguage(previousLanguage);
  for(const [key,value]of Object.entries(prior))globalThis[key]=value;
 }
}
console.log('PASS configuration page mid-session host restart token refresh, single retry on all 5 write routes, RevisionConflict preservation, and EN/ZH WriteAuthorizationRequired guidance');

// Per-channel Mute (M), Polarity Invert (Ø), and ephemeral Solo (S) auditioning contract tests.
{
 const previousLanguage=getLanguage();
 setLanguage('en');
 const calElements=new Map();
 const el=id=>{if(!calElements.has(id))calElements.set(id,new Element());return calElements.get(id);};
 el('configForm').append(el('fields'));
 el('savePresetInline').hidden=true;
 el('savePresetAs').setAttribute('aria-expanded','false');
 let calRev='cal-rev-1';
 let calActiveRev=calRev;
 let calPendingRev=null;
 let calPendingSlot=null;
 let calDspReloadError=null;
 let calLiveApplyMode='applied';
 let calRunning=true;
 let calNextPoll=null;
 let holdNextCalDsp=null;
 let nextCalDspHttpError=null;
 let nextCalDspReloadError=null;
 const applySoloMaskToPlayback=(cfg,solo)=>{
  const live=structuredClone(cfg);
  if(Array.isArray(solo)&&solo.some(Boolean)){
   if(live.outputBackend==='wasapi'||live.lsac?.enabled){
    live.lsac??={};
    live.lsac.mute=solo.map(flag=>!flag);
   }else{
    live.outputProcessing??={};
    live.outputProcessing.mute=solo.map(flag=>!flag);
   }
  }
  return live;
 };
 const ackCalPendingSlot=()=>{
  if(!calPendingSlot)return;
  activeCalCfg=structuredClone(calPendingSlot.playback);
  calActiveRev=calPendingSlot.revision;
  calPendingSlot=null;
  calPendingRev=null;
  calDspReloadError=null;
 };
 const failCalPendingSlot=(err='NoDspPipelineAvailable')=>{
  calPendingSlot=null;
  calPendingRev=null;
  calDspReloadError=err;
 };
 const dspRequests=[];
 const savedPuts=[];
 const savedPresets=new Map();
 let calCfg={
  renderer:'roar',mode:'olr',outputBackend:'asio',outputLayout:'7.1.4',sourcePolicy:'fixed',sourceStream:0,
  bridgeDll:'D:/bridge.dll',asioDll:'D:/asio.dll',rendererDll:'D:/lira.dll',driver:'asio:{fixture}',
  channelOrder:'olr',sampleRate:48000,master:1,bufferFrames:128,clockSync:true,prebufferFrames:384,drainTimeoutMs:200,
  mediaFoundation:{enabled:false},positionMapping:{mode:'scaled',reference:1},
  recording:{rawStreamStats:false,pcm:false,telemetrySnapshots:false},
  outputProcessing:{
   bypass:false,
   trim:[1,1,0.912,1,1,1,1,1,1,1,1,1],
   delayFrames:Array(12).fill(0),
   mute:Array(12).fill(false),
   invert:Array(12).fill(false),
   limiter:{enabled:true,ceiling:0.99,releaseMs:50,lookaheadFrames:48}
  },
  routing:{physicalChannels:Array.from({length:12},(_,i)=>i)}
 };
 let activeCalCfg=structuredClone(calCfg);
 globalThis.document={getElementById:el,createElement:tag=>new Element(tag),hidden:false};
 globalThis.window={addEventListener(){}};
 answerDialog=()=>true;
 globalThis.setTimeout=fn=>{calNextPoll=fn;return 1;};
 globalThis.clearTimeout=()=>{};
 globalThis.fetch=async(url,options={})=>{
  if(url.endsWith('/bootstrap'))return {ok:true,json:async()=>({token:'cal-tok'})};
  if(url.endsWith('/drivers'))return {ok:true,json:async()=>({drivers:[{name:'Fixture driver',driver:'asio:{fixture}'}]})};
  if(url.endsWith('/endpoints'))return {ok:true,json:async()=>({endpoints:structuredClone(mockEndpoints)})};
  if(url.endsWith('/status'))return {ok:true,json:async()=>({fsa:{known:true,stale:false,message:'ok',endpoint:'fixture'},backend:calRunning?{sessionState:'running',config:{version:1,spatialFormat:'WindowsSonic',fullTiming:false},session:{endpoint:'fixture',playback:structuredClone(activeCalCfg)}}:null,activeConfigurationRevision:calActiveRev,pendingConfigurationRevision:calPendingRev,dspReloadError:calDspReloadError})};
  if(url.endsWith('/config/playback')){
   if(options.method==='PUT'){
    const req=JSON.parse(options.body);
    savedPuts.push(structuredClone(req));
    calCfg=structuredClone(req.config);
    calRev='cal-rev-put-'+savedPuts.length;
   }
   return {ok:true,json:async()=>({id:'playback',exists:true,path:'D:/fixture.json',revision:calRev,config:structuredClone(calCfg),formDefaults})};
  }
  if(url.endsWith('/config/backend')){
   return {ok:true,json:async()=>({id:'backend',exists:true,path:'D:/backend.json',revision:'cal-backend-rev',config:{version:1,spatialFormat:'WindowsSonic',fullTiming:false}})};
  }
  if(url.endsWith('/dsp/apply')){
   const req=JSON.parse(options.body);
   dspRequests.push(structuredClone(req));
   if(holdNextCalDsp){const gate=holdNextCalDsp;holdNextCalDsp=null;await gate;}
   if(nextCalDspHttpError){
    const err=nextCalDspHttpError;nextCalDspHttpError=null;
    return {ok:false,status:err.status??500,json:async()=>({error:err.code??'DspReloadFailed'})};
   }
   if(nextCalDspReloadError){
    const reloadErr=nextCalDspReloadError;nextCalDspReloadError=null;
    return {ok:true,json:async()=>({id:'playback',exists:true,path:'D:/fixture.json',revision:calRev,config:structuredClone(calCfg),formDefaults,appliedLive:false,pendingLive:false,activeConfigurationRevision:calActiveRev,pendingConfigurationRevision:null,dspReloadError:reloadErr})};
   }
   const livePlayback=applySoloMaskToPlayback(req.config,req.solo);
   if(req.persist!==false){
    calCfg=structuredClone(req.config);
    calRev='cal-rev-live-'+dspRequests.length;
    if(calRunning&&calLiveApplyMode==='pending'){
     calPendingSlot={revision:calRev,playback:livePlayback};
     calPendingRev=calRev;
     calDspReloadError=null;
     return {ok:true,json:async()=>({id:'playback',exists:true,path:'D:/fixture.json',revision:calRev,config:structuredClone(calCfg),formDefaults,appliedLive:false,pendingLive:true,activeConfigurationRevision:calActiveRev,pendingConfigurationRevision:calPendingRev,dspReloadError:null})};
    }
    activeCalCfg=livePlayback;
    calActiveRev=calRev;
    calPendingSlot=null;
    calPendingRev=null;
    calDspReloadError=null;
   }else if(calRunning){
    const liveRev=calActiveRev??req.revision;
    if(calLiveApplyMode==='pending'){
     // Real single pending slot semantics: any reload-dsp replaces pending_playback_owner.
     calPendingSlot={revision:liveRev,playback:livePlayback};
     calPendingRev=liveRev;
     calDspReloadError=null;
     return {ok:true,json:async()=>({id:'playback',exists:true,path:'D:/fixture.json',revision:calRev,config:structuredClone(calCfg),formDefaults,appliedLive:false,pendingLive:true,activeConfigurationRevision:calActiveRev,pendingConfigurationRevision:calPendingRev,dspReloadError:null})};
    }
    activeCalCfg=livePlayback;
    calPendingSlot=null;
    calPendingRev=null;
    calDspReloadError=null;
   }
   return {ok:true,json:async()=>({id:'playback',exists:true,path:'D:/fixture.json',revision:calRev,config:structuredClone(calCfg),formDefaults,appliedLive:calRunning,pendingLive:false,activeConfigurationRevision:calActiveRev,pendingConfigurationRevision:calPendingRev,dspReloadError:calDspReloadError})};
  }
  if(url.endsWith('/presets'))return {ok:true,json:async()=>({presets:[...savedPresets.keys()].map(name=>({name,revision:'p-1',modifiedMs:1,active:false,liveCompatible:true,valid:true})),sessionRunning:calRunning,activeRevision:calRev})};
  if(url.includes('/presets/')&&options.method==='PUT'){
   const name=decodeURIComponent(url.slice(url.indexOf('/presets/')+'/presets/'.length));
   const req=JSON.parse(options.body);
   savedPresets.set(name,structuredClone(req.config));
   return {ok:true,json:async()=>({name,path:`D:/presets/${name}.json`,revision:'p-1',modifiedMs:1,config:structuredClone(req.config)})};
  }
  throw Error('Unexpected cal API '+url);
 };
 try{
  await import(new URL('./configuration.js',import.meta.url).href+'?cal-controls='+Date.now());
  const byPath=path=>el('fields').querySelectorAll('[data-path]').find(n=>n.dataset.path===path);
  const soloBtn=index=>el('fields').querySelectorAll('button').find(b=>b.dataset.calToggle==='solo'&&b.dataset.channelIndex===String(index));
  const clearSoloBtn=()=>el('fields').querySelectorAll('button').find(b=>b.dataset.clearSolo==='true');
  const eqToggle=()=>el('fields').querySelectorAll('button').find(b=>b.dataset.eqToggle==='true');
  const eqPreamp=()=>el('fields').querySelectorAll('input').find(i=>i.dataset.eqPreamp==='true');
  const eqAdd=()=>el('fields').querySelectorAll('button').find(b=>b.dataset.eqAddBand==='true');
  const flushAsync=async()=>{for(let k=0;k<12;k++)await Promise.resolve();};
  const trimC=byPath('outputProcessing.trim.2');
  const muteC=byPath('outputProcessing.mute.2');
  const invLfe=byPath('outputProcessing.invert.3');
  assert.ok(muteC,'Mute button rendered for C channel');
  assert.ok(invLfe,'Polarity Invert button rendered for LFE channel');
  assert.ok(soloBtn(3),'Solo button rendered for LFE channel');
  const centerRow=muteC.parentElement.parentElement;
  assert.deepEqual(centerRow.querySelectorAll('.cal-toggle').map(b=>b.textContent),['S','M','Ø']);
  assert.equal(trimC.attrs['aria-labelledby'],'calChannel2 calGainHeader');
  assert.equal(byPath('outputProcessing.delayFrames.2').attrs['aria-labelledby'],'calChannel2 calDelayHeader');
  assert.equal(centerRow.dataset.modified,undefined);
  assert.equal(clearSoloBtn().hidden,true,'Clear Solo pill hidden when no solo active');

  // 1. Non-destructive Mute on C preserves exact trim[2] (0.912) and persists mute[2] = true.
  const trimValueBeforeMute=trimC.value;
  muteC.onclick();
  assert.equal(muteC.attrs['aria-pressed'],'true');
  assert.equal(centerRow.dataset.modified,'true','The channel, not just its edited value, carries the unsaved indicator');
  assert.equal(trimC.value,trimValueBeforeMute,'Muting C preserves displayed trim value');
  invLfe.onclick();
  assert.equal(invLfe.attrs['aria-pressed'],'true');
  await el('configForm').listeners.submit({preventDefault(){}});
  assert.equal(savedPuts.length,0,'Running-session live-applicable submit delegates to applyLive instead of PUT saveConfig');
  assert.equal(dspRequests.length,1);
  assert.notEqual(dspRequests[0].persist,false,'Submit live apply persists calibration changes');
  assert.equal(calCfg.outputProcessing.mute[2],true,'Saved mute[2] is true');
  assert.equal(centerRow.dataset.modified,undefined,'Submit clears the unsaved rail after live apply');
  assert.equal(calCfg.outputProcessing.trim[2],0.912,'Saved trim[2] is preserved losslessly');
  assert.equal(calCfg.outputProcessing.invert[3],true,'Saved invert[3] is true');
  assert.equal(calCfg.outputProcessing.trim[3],1,'Saved trim[3] remains positive');
  assert.equal(calCfg.solo,undefined,'solo is never persisted to playback.json');

  // 2. Ephemeral Solo on LFE sends live-only persist:false without mutating saved mute or marking dirty.
  const revBeforeSolo=calRev;
  soloBtn(3).onclick();
  await flushAsync();
  assert.equal(soloBtn(3).attrs['aria-pressed'],'true');
  assert.equal(clearSoloBtn().hidden,false,'Clear Solo pill visible when solo is active');
  assert.ok(clearSoloBtn().textContent.includes('1'),'Clear Solo pill shows active count');
  assert.equal(soloBtn(3).parentElement.parentElement.dataset.solo,'true','Soloed row marked data-solo=true');
  assert.equal(soloBtn(3).parentElement.parentElement.dataset.modified,undefined,'Session-only solo does not mark a row as unsaved');
  assert.equal(soloBtn(0).parentElement.parentElement.dataset.soloDimmed,'true','Non-soloed row dimmed');
  assert.equal(dspRequests.length,2);
  assert.equal(dspRequests[1].persist,false,'Solo uses ephemeral persist:false live reload');
  assert.equal(dspRequests[1].solo[3],true,'Solo mask marks LFE active');
  assert.equal(dspRequests[1].solo[0],false,'Solo mask leaves L inactive');
  assert.equal(calRev,revBeforeSolo,'Ephemeral solo does not bump persisted revision');
  assert.deepEqual(calCfg.outputProcessing.mute,[false,false,true,false,false,false,false,false,false,false,false,false],'Ephemeral solo does not overwrite saved mute flags');

  // 3. Saving a preset while Solo is active must NOT persist solo into the preset.
  el('savePresetAs').onclick();
  el('presetNameInput').value='CalPreset';
  await el('confirmSavePreset').onclick();
  const presetCfg=savedPresets.get('CalPreset');
  assert.ok(presetCfg,'Preset saved');
  assert.equal(presetCfg.outputProcessing.mute[2],true,'Preset preserves saved mute');
  assert.equal(presetCfg.outputProcessing.invert[3],true,'Preset preserves saved invert');
  assert.equal(presetCfg.outputProcessing.solo,undefined,'Preset never contains solo');
  assert.equal(presetCfg.solo,undefined,'Preset top-level never contains solo');

  // 4. Clear Solo restores normal auditioning via persist:false and hides the pill.
  clearSoloBtn().onclick();
  await flushAsync();
  assert.equal(clearSoloBtn().hidden,true,'Clear Solo pill hidden after clearing');
  assert.equal(soloBtn(3).attrs['aria-pressed'],'false');
  assert.equal(soloBtn(0).parentElement.parentElement.dataset.soloDimmed,undefined);
  assert.equal(dspRequests.length,3);
  assert.equal(dspRequests[2].persist,false);
  assert.equal(dspRequests[2].solo,null);

  // 5. Rapid toggle/clear before awaiting first request serializes and delivers the final cleared mask.
  let releaseRapidGate;
  holdNextCalDsp=new Promise(resolve=>{releaseRapidGate=resolve;});
  const reqsBeforeRapid=dspRequests.length;
  soloBtn(3).onclick();
  clearSoloBtn().onclick();
  releaseRapidGate();
  await flushAsync();
  assert.equal(dspRequests.length,reqsBeforeRapid+2,'Rapid solo + immediate clear sends both first mask and final cleared mask');
  assert.equal(dspRequests[reqsBeforeRapid].persist,false);
  assert.equal(dspRequests[reqsBeforeRapid].solo[3],true);
  assert.equal(dspRequests[reqsBeforeRapid+1].persist,false);
  assert.equal(dspRequests[reqsBeforeRapid+1].solo,null);
  assert.equal(clearSoloBtn().hidden,true);
  assert.equal(soloBtn(3).attrs['aria-pressed'],'false');

  // 5b. Multiple rapid toggles while a request is in flight coalesce to the latest requested mask.
  let releaseCoalesceGate;
  holdNextCalDsp=new Promise(resolve=>{releaseCoalesceGate=resolve;});
  const reqsBeforeCoalesce=dspRequests.length;
  soloBtn(3).onclick();
  soloBtn(4).onclick();
  soloBtn(5).onclick();
  soloBtn(4).onclick();
  releaseCoalesceGate();
  await flushAsync();
  assert.equal(dspRequests.length,reqsBeforeCoalesce+2,'Rapid toggles coalesce intermediate states into a single follow-up request');
  assert.equal(dspRequests[reqsBeforeCoalesce+1].solo[3],true);
  assert.equal(dspRequests[reqsBeforeCoalesce+1].solo[4],false);
  assert.equal(dspRequests[reqsBeforeCoalesce+1].solo[5],true);
  clearSoloBtn().onclick();
  await flushAsync();
  assert.equal(clearSoloBtn().hidden,true);

  // 6. Failed Solo request (HTTP error) reconciles UI back to confirmed (cleared) DSP state.
  nextCalDspHttpError={status:500,code:'DspReloadFailed'};
  soloBtn(3).onclick();
  await flushAsync();
  assert.equal(el('result').dataset.error,'true','Failed solo request reports error');
  assert.equal(soloBtn(3).attrs['aria-pressed'],'false','Failed solo reverts button pressed state');
  assert.equal(clearSoloBtn().hidden,true,'Failed solo keeps Clear Solo hidden');
  assert.equal(soloBtn(0).parentElement.parentElement.dataset.soloDimmed,undefined,'Failed solo does not leave rows dimmed');

  // 6b. Failed Clear Solo request (dspReloadError) reconciles UI back to confirmed soloed state.
  soloBtn(3).onclick();
  await flushAsync();
  assert.equal(soloBtn(3).attrs['aria-pressed'],'true');
  assert.equal(clearSoloBtn().hidden,false);
  nextCalDspReloadError='NoDspPipelineAvailable';
  clearSoloBtn().onclick();
  await flushAsync();
  assert.equal(el('result').dataset.error,'true','Failed Clear Solo reports dspReloadError');
  assert.equal(soloBtn(3).attrs['aria-pressed'],'true','Failed Clear Solo keeps LFE shown as soloed');
  assert.equal(clearSoloBtn().hidden,false,'Failed Clear Solo keeps Clear Solo pill visible');
  assert.equal(soloBtn(0).parentElement.parentElement.dataset.soloDimmed,'true','Failed Clear Solo keeps non-solo rows dimmed');
  // Retry Clear Solo succeeds once backend recovers.
  clearSoloBtn().onclick();
  await flushAsync();
  assert.equal(clearSoloBtn().hidden,true);
  assert.equal(soloBtn(3).attrs['aria-pressed'],'false');

  // 7. Dirty-config isolation: Solo sends active configuration, never unsaved gain/trim/EQ edits from collect().
  const reqsBeforeDirty=dspRequests.length;
  byPath('master').value='-6';byPath('master').listeners.input();
  byPath('outputProcessing.trim.0').value='-3';byPath('outputProcessing.trim.0').listeners.input();
  eqToggle().listeners.click();
  eqPreamp().value='-4';eqPreamp().listeners.input();
  eqAdd().listeners.click();
  assert.equal(el('dirtyState').dataset.tone,'dirty','Form has unsaved gain and EQ edits');
  soloBtn(3).onclick();
  await flushAsync();
  assert.equal(dspRequests.length,reqsBeforeDirty+1);
  assert.equal(dspRequests[reqsBeforeDirty].persist,false);
  assert.equal(dspRequests[reqsBeforeDirty].solo[3],true);
  assert.equal(dspRequests[reqsBeforeDirty].config.master,1,'Solo does not apply unsaved master gain edit');
  assert.equal(dspRequests[reqsBeforeDirty].config.outputProcessing.trim[0],1,'Solo does not apply unsaved trim edit');
  assert.equal(dspRequests[reqsBeforeDirty].config.outputProcessing.eq,undefined,'Solo does not apply unsaved EQ edits');
  assert.equal(byPath('master').value,'-6','Unsaved master edit remains intact in form');
  assert.equal(el('dirtyState').dataset.tone,'dirty','Dirty state remains unsaved after transient solo');
  // Even with an invalid unsaved EQ band field (which would make collect() throw), Clear Solo still succeeds against active config.
  const dirtyEqFreq=el('fields').querySelectorAll('input').find(i=>i.dataset.eqProp==='frequencyHz');
  dirtyEqFreq.value='';dirtyEqFreq.listeners.input();
  clearSoloBtn().onclick();
  await flushAsync();
  assert.equal(dspRequests.length,reqsBeforeDirty+2);
  assert.equal(dspRequests[reqsBeforeDirty+1].solo,null);
  assert.equal(dspRequests[reqsBeforeDirty+1].config.master,1);
  assert.equal(clearSoloBtn().hidden,true);
  // Reload cleanly to discard dirty edits before tab-switch checks.
  await el('reload').onclick();

  // 8. Tab switch while Solo is active clears live mask on backend before/during switching tabs.
  soloBtn(3).onclick();
  await flushAsync();
  assert.equal(soloBtn(3).attrs['aria-pressed'],'true');
  const reqsBeforeTabSwitch=dspRequests.length;
  await el('backendTab').onclick();
  assert.equal(dspRequests.length,reqsBeforeTabSwitch+1,'Switching to Backend tab sends live solo clear');
  assert.equal(dspRequests[reqsBeforeTabSwitch].persist,false);
  assert.equal(dspRequests[reqsBeforeTabSwitch].solo,null);
  assert.equal(dspRequests[reqsBeforeTabSwitch].config.outputBackend,'asio','Tab-switch clear sends against active playback config');
  assert.ok(byPath('fullTiming'),'Backend tab rendered');
  await el('playbackTab').onclick();
  assert.equal(clearSoloBtn().hidden,true,'Returning to Playback tab reflects cleared solo');
  assert.equal(soloBtn(3).attrs['aria-pressed'],'false');

  // 8b. Tab switch while a Solo request is still in flight drains and clears the live mask.
  let releaseTabSoloGate;
  holdNextCalDsp=new Promise(resolve=>{releaseTabSoloGate=resolve;});
  const reqsBeforeInFlightTab=dspRequests.length;
  soloBtn(3).onclick();
  const tabSwitchPromise=el('backendTab').onclick();
  releaseTabSoloGate();
  await tabSwitchPromise;
  assert.equal(dspRequests.length,reqsBeforeInFlightTab+2,'In-flight solo + immediate tab switch sends solo then clear');
  assert.equal(dspRequests[reqsBeforeInFlightTab].solo[3],true);
  assert.equal(dspRequests[reqsBeforeInFlightTab+1].solo,null);
  await el('playbackTab').onclick();
  assert.equal(clearSoloBtn().hidden,true);

  // 8c. If clearing live solo fails during tab switch, returning to Playback tab reconciles UI to still-active DSP solo.
  soloBtn(3).onclick();
  await flushAsync();
  nextCalDspHttpError={status:500,code:'DspReloadFailed'};
  await el('backendTab').onclick();
  assert.ok(byPath('fullTiming'),'Backend tab still opens even if solo clear fails');
  await el('playbackTab').onclick();
  assert.equal(soloBtn(3).attrs['aria-pressed'],'true','Returning to Playback tab reconciles UI to still-active DSP solo');
  assert.equal(clearSoloBtn().hidden,false,'Clear Solo pill remains visible so user can retry');
  clearSoloBtn().onclick();
  await flushAsync();
  assert.equal(clearSoloBtn().hidden,true);

  // 8d. Real single pending slot semantics: defer/coalesce Solo while a persistent DSP apply is pending,
  // then apply the latest mask to the confirmed configuration (and on failed persistent apply, to the prior confirmed baseline).
  const expectedMinus6Linear=10**(-6/20);
  const expectedMinus3Linear=10**(-3/20);
  const persistedMuteBeforePending=[false,false,true,false,false,false,false,false,false,false,false,false];
  assert.equal(activeCalCfg.master,1,'Initial confirmed baseline starts at master=1');
  calLiveApplyMode='pending';
  byPath('master').value='-6';byPath('master').listeners.input();
  await el('save').onclick();
  assert.equal(el('dirtyState').dataset.tone,'pending','Save & Apply returns pendingLive');
  assert.equal(el('sessionRevision').dataset.state,'pending');
  const pendingMinus6Rev=calPendingRev;
  assert.ok(pendingMinus6Rev&&pendingMinus6Rev!==calActiveRev);
  assert.ok(calPendingSlot&&Math.abs(calPendingSlot.playback.master-expectedMinus6Linear)<1e-6,'Pending slot holds -6 dB persistent apply');
  // While still pending, multiple Solo toggles must defer & coalesce without sending reload-dsp or replacing pending_playback_owner.
  await calNextPoll();
  assert.equal(el('sessionRevision').dataset.state,'pending');
  const reqsWhilePending=dspRequests.length;
  soloBtn(3).onclick();
  soloBtn(4).onclick();
  soloBtn(3).onclick();
  await flushAsync();
  assert.equal(dspRequests.length,reqsWhilePending,'Solo requests are deferred while persistent apply is pending');
  assert.ok(calPendingSlot&&Math.abs(calPendingSlot.playback.master-expectedMinus6Linear)<1e-6,'Single pending slot still holds -6 dB persistent apply untouched');
  assert.equal(soloBtn(4).attrs['aria-pressed'],'true','UI reflects latest requested Solo channel while deferred');
  assert.equal(soloBtn(3).attrs['aria-pressed'],'false');
  // Now backend acknowledges the pending -6 dB slot; /status confirms it and flushes the single coalesced Solo mask against -6 dB.
  ackCalPendingSlot();
  assert.equal(calActiveRev,pendingMinus6Rev);
  assert.ok(Math.abs(activeCalCfg.master-expectedMinus6Linear)<1e-6,'Acknowledged persistent apply activates -6 dB master');
  await calNextPoll();
  await flushAsync();
  assert.equal(dspRequests.length,reqsWhilePending+1,'Exactly one coalesced Solo request flushes after persistent confirmation');
  assert.equal(dspRequests[reqsWhilePending].persist,false);
  assert.equal(dspRequests[reqsWhilePending].solo[4],true,'Flushed Solo carries latest coalesced channel 4');
  assert.equal(dspRequests[reqsWhilePending].solo[3],false,'Intermediate channel 3 toggle was coalesced away');
  assert.ok(Math.abs(dspRequests[reqsWhilePending].config.master-expectedMinus6Linear)<1e-6,'Flushed Solo applies against confirmed -6 dB master (~0.501187)');
  assert.deepEqual(dspRequests[reqsWhilePending].config.outputProcessing.mute,persistedMuteBeforePending,'Flushed Solo preserves persisted mute array');
  // Acknowledge the transient Solo pending slot and confirm via /status: master stays -6 dB and solo mask is active.
  ackCalPendingSlot();
  assert.equal(calActiveRev,pendingMinus6Rev,'Transient Solo keeps active revision at confirmed -6 dB revision');
  assert.ok(Math.abs(activeCalCfg.master-expectedMinus6Linear)<1e-6,'Active DSP master stays -6 dB after Solo ack');
  assert.equal(activeCalCfg.outputProcessing.mute[4],false,'Channel 4 is unmuted by Solo');
  assert.equal(activeCalCfg.outputProcessing.mute[0],true,'Non-solo channel 0 is muted by Solo');
  await calNextPoll();
  assert.equal(el('sessionRevision').dataset.state,'synced');
  // Pending -3 dB Save & Apply while Solo is active, followed by Clear Solo while pending:
  // Clear Solo defers until -3 dB confirms, then clears without folding the temporary Solo mask into persisted settings or baseline.
  byPath('master').value='-3';byPath('master').listeners.input();
  await el('save').onclick();
  const pendingMinus3Rev=calPendingRev;
  assert.equal(el('sessionRevision').dataset.state,'pending');
  const reqsBeforeDeferredClear=dspRequests.length;
  clearSoloBtn().onclick();
  await flushAsync();
  assert.equal(dspRequests.length,reqsBeforeDeferredClear,'Clear Solo is deferred while -3 dB persistent apply is pending');
  assert.ok(calPendingSlot&&Math.abs(calPendingSlot.playback.master-expectedMinus3Linear)<1e-6,'Pending slot still holds -3 dB persistent apply');
  ackCalPendingSlot();
  assert.ok(Math.abs(activeCalCfg.master-expectedMinus3Linear)<1e-6);
  assert.equal(activeCalCfg.outputProcessing.mute[4],false,'Confirmed -3 dB initially carries active Solo mask');
  assert.equal(activeCalCfg.outputProcessing.mute[0],true);
  await calNextPoll();
  await flushAsync();
  assert.equal(dspRequests.length,reqsBeforeDeferredClear+1,'Deferred Clear Solo flushes once -3 dB confirms');
  assert.equal(dspRequests[reqsBeforeDeferredClear].persist,false);
  assert.equal(dspRequests[reqsBeforeDeferredClear].solo,null);
  assert.ok(Math.abs(dspRequests[reqsBeforeDeferredClear].config.master-expectedMinus3Linear)<1e-6,'Deferred Clear Solo keeps confirmed -3 dB master');
  assert.deepEqual(dspRequests[reqsBeforeDeferredClear].config.outputProcessing.mute,persistedMuteBeforePending,'Deferred Clear Solo restores persisted mute flags without folding temporary Solo mask');
  assert.deepEqual(calCfg.outputProcessing.mute,persistedMuteBeforePending,'Persisted playback.json mute flags remain unpolluted by Solo');
  assert.equal(calCfg.solo,undefined,'Persisted playback.json never stores solo');
  ackCalPendingSlot();
  assert.ok(Math.abs(activeCalCfg.master-expectedMinus3Linear)<1e-6);
  assert.deepEqual(activeCalCfg.outputProcessing.mute,persistedMuteBeforePending,'Active DSP restores persisted mute flags after Clear Solo ack');
  await calNextPoll();
  assert.equal(el('sessionRevision').dataset.state,'synced');
  // Failed persistent apply (-12 dB) with Solo toggled while pending:
  // Solo defers while -12 dB is pending; once -12 dB fails, Solo flushes against the prior confirmed -3 dB baseline
  // and never promotes the failed -12 dB revision to activeConfigurationRevision.
  byPath('master').value='-12';byPath('master').listeners.input();
  await el('save').onclick();
  const pendingMinus12Rev=calPendingRev;
  assert.equal(el('sessionRevision').dataset.state,'pending');
  assert.notEqual(pendingMinus12Rev,calActiveRev);
  const reqsBeforeFailedPendingSolo=dspRequests.length;
  soloBtn(3).onclick();
  soloBtn(5).onclick();
  await flushAsync();
  assert.equal(dspRequests.length,reqsBeforeFailedPendingSolo,'Solo is deferred while -12 dB persistent apply is pending');
  failCalPendingSlot('NoDspPipelineAvailable');
  await calNextPoll();
  await flushAsync();
  assert.equal(dspRequests.length,reqsBeforeFailedPendingSolo+1,'Deferred Solo flushes after failed persistent apply settles');
  assert.equal(dspRequests[reqsBeforeFailedPendingSolo].persist,false);
  assert.equal(dspRequests[reqsBeforeFailedPendingSolo].solo[3],true);
  assert.equal(dspRequests[reqsBeforeFailedPendingSolo].solo[5],true);
  assert.ok(Math.abs(dspRequests[reqsBeforeFailedPendingSolo].config.master-expectedMinus3Linear)<1e-6,'Solo after failed persistent apply uses prior confirmed -3 dB baseline instead of failed -12 dB');
  ackCalPendingSlot();
  assert.equal(calActiveRev,pendingMinus3Rev,'Transient Solo after failed persistent apply does not promote failed -12 dB revision');
  assert.ok(Math.abs(activeCalCfg.master-expectedMinus3Linear)<1e-6,'Active DSP remains at -3 dB with Solo applied');
  await calNextPoll();
  assert.equal(el('sessionRevision').dataset.state,'drift','Session remains in drift state because failed -12 dB disk revision is not active');
  clearSoloBtn().onclick();
  await flushAsync();
  ackCalPendingSlot();
  await calNextPoll();
  assert.equal(clearSoloBtn().hidden,true);

  // 8e. Edge case 1: While Save & Apply -6 dB is pending, press Solo 3 and Clear (net no-op),
  // ack and poll, then press Solo 4. The equal-mask break must not leave soloSyncPromise stuck.
  byPath('master').value='-6';byPath('master').listeners.input();
  await el('save').onclick();
  assert.equal(el('sessionRevision').dataset.state,'pending');
  const reqsBeforeNoopPending=dspRequests.length;
  soloBtn(3).onclick();
  clearSoloBtn().onclick();
  await flushAsync();
  assert.equal(dspRequests.length,reqsBeforeNoopPending,'Solo 3 + Clear while pending sends no request');
  ackCalPendingSlot();
  await calNextPoll();
  await flushAsync();
  assert.equal(dspRequests.length,reqsBeforeNoopPending,'No-op Solo 3 + Clear after ack sends no redundant request');
  soloBtn(4).onclick();
  await flushAsync();
  assert.equal(dspRequests.length,reqsBeforeNoopPending+1,'Solo 4 after no-op pending drain still dispatches a DSP request');
  assert.equal(dspRequests[reqsBeforeNoopPending].persist,false);
  assert.equal(dspRequests[reqsBeforeNoopPending].solo[4],true);
  assert.ok(Math.abs(dspRequests[reqsBeforeNoopPending].config.master-expectedMinus6Linear)<1e-6);

  // 8f. Edge case 2: Transient Solo returns pendingLive, then fails (NoDspPipelineAvailable) on poll.
  // DSP retains its original mute mask and UI must revert to the last confirmed mask (empty here).
  assert.equal(soloBtn(4).attrs['aria-pressed'],'true');
  assert.deepEqual(activeCalCfg.outputProcessing.mute,persistedMuteBeforePending,'DSP retains original mute mask while transient Solo 4 is pending');
  failCalPendingSlot('NoDspPipelineAvailable');
  await calNextPoll();
  await flushAsync();
  assert.deepEqual(activeCalCfg.outputProcessing.mute,persistedMuteBeforePending,'DSP retains original mute mask after pending Solo 4 fails');
  assert.equal(soloBtn(4).attrs['aria-pressed'],'false','Failed pending transient Solo 4 reverts UI button');
  assert.equal(clearSoloBtn().hidden,true,'Failed pending transient Solo 4 hides Clear Solo pill');
  assert.equal(soloBtn(0).parentElement.parentElement.dataset.soloDimmed,undefined,'Failed pending transient Solo 4 clears row dimming');

  // 8g. Edge case 2b: When a confirmed Solo mask ({3}) exists and a pending update ({3,4}) fails,
  // UI restores {3}; and if a newer user action ({3,4,5}) is in flight, poll preserves it.
  soloBtn(3).onclick();
  await flushAsync();
  ackCalPendingSlot();
  await calNextPoll();
  assert.equal(soloBtn(3).attrs['aria-pressed'],'true');
  soloBtn(4).onclick();
  await flushAsync();
  assert.equal(soloBtn(4).attrs['aria-pressed'],'true');
  failCalPendingSlot('NoDspPipelineAvailable');
  await calNextPoll();
  await flushAsync();
  assert.equal(soloBtn(3).attrs['aria-pressed'],'true','Failed pending Solo 4 restores confirmed Solo 3');
  assert.equal(soloBtn(4).attrs['aria-pressed'],'false','Failed pending Solo 4 clears unconfirmed channel 4');
  assert.equal(clearSoloBtn().hidden,false);
  assert.ok(clearSoloBtn().textContent.includes('1'));
  // Now trigger pending Solo 4, fail it, and issue a newer user action (Solo 5) before poll settles:
  soloBtn(4).onclick();
  await flushAsync();
  failCalPendingSlot('NoDspPipelineAvailable');
  let releaseNewerSoloGate;
  holdNextCalDsp=new Promise(resolve=>{releaseNewerSoloGate=resolve;});
  soloBtn(5).onclick();
  await calNextPoll();
  assert.equal(soloBtn(3).attrs['aria-pressed'],'true','Poll preserves newer user action channel 3');
  assert.equal(soloBtn(4).attrs['aria-pressed'],'true','Poll preserves newer user action channel 4');
  assert.equal(soloBtn(5).attrs['aria-pressed'],'true','Poll preserves newer user action channel 5');
  releaseNewerSoloGate();
  await flushAsync();
  ackCalPendingSlot();
  await calNextPoll();
  assert.equal(soloBtn(3).attrs['aria-pressed'],'true');
  assert.equal(soloBtn(4).attrs['aria-pressed'],'true');
  assert.equal(soloBtn(5).attrs['aria-pressed'],'true');
  assert.equal(activeCalCfg.outputProcessing.mute[5],false,'Newer Solo 5 action applied to DSP');
  clearSoloBtn().onclick();
  await flushAsync();
  ackCalPendingSlot();
  await calNextPoll();
  assert.equal(clearSoloBtn().hidden,true);
  calLiveApplyMode='applied';
  calDspReloadError=null;

  // 8h. FIR Convolution IR swap during Solo, failed reload without changing mask,
  // and restoring the original mute mask when Solo is cleared.
  const convEnableEl=el('fields').querySelectorAll('button').find(n=>n.dataset?.convEnable==='true');
  const convGlobalEl=el('fields').querySelectorAll('input').find(n=>n.dataset?.convField==='outputProcessing.convolution.globalFile');
  assert.ok(convEnableEl&&convGlobalEl,'FIR convolution controls present on ASIO calibration page');
  const origMuteBeforeConvSolo=structuredClone(calCfg.outputProcessing.mute);
  convEnableEl.listeners.click();
  convGlobalEl.value='C:\\room\\ir_a.wav';convGlobalEl.listeners.input();
  await el('save').onclick();
  assert.equal(activeCalCfg.outputProcessing.convolution.globalFile,'C:\\room\\ir_a.wav','Initial IR A applied live');
  // Engage Solo on channel 0 (L).
  soloBtn(0).onclick();
  await flushAsync();
  assert.equal(soloBtn(0).attrs['aria-pressed'],'true');
  assert.equal(activeCalCfg.outputProcessing.mute[0],false,'Solo L keeps ch 0 unmuted');
  assert.equal(activeCalCfg.outputProcessing.mute[1],true,'Solo L mutes ch 1');
  assert.equal(activeCalCfg.outputProcessing.mute[2],true,'Solo L mutes ch 2');
  assert.equal(activeCalCfg.outputProcessing.convolution.globalFile,'C:\\room\\ir_a.wav','Solo preserves active IR A');
  // Swap IR A -> IR B while Solo is active.
  convGlobalEl.value='C:\\room\\ir_b.wav';convGlobalEl.listeners.input();
  await el('save').onclick();
  assert.equal(soloBtn(0).attrs['aria-pressed'],'true','Solo stays pressed across IR swap');
  assert.equal(activeCalCfg.outputProcessing.mute[0],false,'Solo mask preserved on ch 0 during IR swap');
  assert.equal(activeCalCfg.outputProcessing.mute[2],true,'Solo mask preserved on ch 2 during IR swap');
  assert.equal(activeCalCfg.outputProcessing.convolution.globalFile,'C:\\room\\ir_b.wav','IR B applied live during Solo');
  assert.deepEqual(calCfg.outputProcessing.mute,origMuteBeforeConvSolo,'Persisted mute mask unchanged by Solo IR swap');
  // Failed convolution reload during Solo must not change active Solo mask or active IR B.
  nextCalDspReloadError='ConvolutionFileReadFailed';
  convGlobalEl.value='C:\\room\\missing.wav';convGlobalEl.listeners.input();
  await el('save').onclick();
  assert.equal(soloBtn(0).attrs['aria-pressed'],'true','Failed IR reload during Solo keeps Solo button active');
  assert.equal(activeCalCfg.outputProcessing.mute[0],false,'Failed IR reload keeps ch 0 soloed in active DSP');
  assert.equal(activeCalCfg.outputProcessing.mute[2],true,'Failed IR reload keeps ch 2 muted in active DSP');
  assert.equal(activeCalCfg.outputProcessing.convolution.globalFile,'C:\\room\\ir_b.wav','Failed IR reload leaves IR B active in DSP');
  // Clear Solo after failed reload -> restores original mute mask against confirmed IR B baseline (not missing.wav).
  clearSoloBtn().onclick();
  await flushAsync();
  assert.equal(clearSoloBtn().hidden,true,'Clear Solo hides pill');
  assert.deepEqual(activeCalCfg.outputProcessing.mute,origMuteBeforeConvSolo,'Clear Solo restores original persisted mute mask');
  assert.equal(activeCalCfg.outputProcessing.convolution.globalFile,'C:\\room\\ir_b.wav','Clear Solo preserves confirmed IR B instead of failed missing.wav');

  // 9. ZH localization renders localized headers and Clear Solo label.
  setLanguage('zh');
  await el('playbackTab').onclick();
  const headers=el('fields').querySelectorAll('.cal-toggle-col');
  assert.deepEqual(headers.map(h=>[h.textContent,h.title,h.attrs['aria-label']]),[
   ['S','独奏','独奏'],['M','静音','静音'],['Ø','极性','极性']
  ],'Compact headers keep Chinese tooltip and accessible names in S, M, polarity order');
  assert.match(clearSoloBtn().textContent,/清除独奏/);
  assert.match(el('fields').querySelector('.cal-solo-hint').textContent,/批量/);
 }finally{
  setLanguage(previousLanguage);
  for(const [key,value]of Object.entries(prior))globalThis[key]=value;
 }
}
console.log('PASS configuration page per-channel Mute (M), Polarity Invert (Ø), ephemeral Solo (S), Clear Solo, preset isolation, and EN/ZH labels');

// Sticky live-action dock, scoped preset/EQ inline feedback, stale feedback clearing, and Ctrl+S / Cmd+S shortcut.
{
 const previousLanguage=getLanguage();
 setLanguage('en');
 const dockElements=new Map();
 const el=id=>{if(!dockElements.has(id))dockElements.set(id,new Element());return dockElements.get(id);};
 el('configForm').append(el('fields'));
 el('savePresetInline').hidden=true;
 el('savePresetAs').setAttribute('aria-expanded','false');
 const winListeners={};
 globalThis.document={getElementById:el,createElement:tag=>new Element(tag),hidden:false};
 globalThis.window={
  addEventListener(type,fn){
   const prev=winListeners[type];
   winListeners[type]=prev?(...args)=>{prev(...args);return fn(...args);}:fn;
  },
  removeEventListener(){}
 };
 answerDialog=()=>true;
 globalThis.setTimeout=()=>1;
 globalThis.clearTimeout=()=>{};
 let dockRev='dock-rev-1';
 let dockLiveApplies=0;
 let dockPlaybackSaves=0;
 let dockBackendSaves=0;
 let dockPresetActivateMode='applied';
 let holdNextDockLiveApply=null;
 let dockCfg={
  renderer:'roar',mode:'olr',outputBackend:'asio',outputLayout:'7.1.4',sourcePolicy:'fixed',sourceStream:0,
  bridgeDll:'D:/bridge.dll',asioDll:'D:/asio.dll',rendererDll:'D:/lira.dll',driver:'asio:{fixture}',
  channelOrder:'olr',sampleRate:48000,master:1,bufferFrames:128,clockSync:true,prebufferFrames:384,drainTimeoutMs:200,
  mediaFoundation:{enabled:false},positionMapping:{mode:'scaled',reference:1},
  recording:{rawStreamStats:false,pcm:false,telemetrySnapshots:false},
  outputProcessing:{bypass:false,trim:Array(12).fill(1),delayFrames:Array(12).fill(0),limiter:{enabled:true,ceiling:0.99,releaseMs:50,lookaheadFrames:48}},
  routing:{physicalChannels:Array.from({length:12},(_,i)=>i)}
 };
 let dockBackendCfg={version:1,spatialFormat:'WindowsSonic',fullTiming:false};
 const dockPresets=new Map();
 const jsonHeaders={get:name=>name.toLowerCase()==='content-type'?'application/json; charset=utf-8':null};
 globalThis.fetch=async(url,options={})=>{
  const method=options.method??'GET';
  if(url.endsWith('/bootstrap'))return {ok:true,status:200,headers:jsonHeaders,json:async()=>({token:'dock-tok'})};
  if(url.endsWith('/drivers'))return {ok:true,status:200,headers:jsonHeaders,json:async()=>({drivers:[{name:'Fixture driver',driver:'asio:{fixture}'}]})};
  if(url.endsWith('/endpoints'))return {ok:true,status:200,headers:jsonHeaders,json:async()=>({endpoints:[]})};
  if(url.endsWith('/status'))return {ok:true,status:200,headers:jsonHeaders,json:async()=>({fsa:{known:true,stale:false,message:'ok',endpoint:'ep'},backend:{sessionState:'running',config:structuredClone(dockBackendCfg),session:{endpoint:'ep',playback:structuredClone(dockCfg)}},activeConfigurationRevision:dockRev,pendingConfigurationRevision:null,dspReloadError:null})};
  if(url.endsWith('/config/playback')&&method==='GET')return {ok:true,status:200,headers:jsonHeaders,json:async()=>({id:'playback',exists:true,path:'D:/fixture.json',revision:dockRev,config:structuredClone(dockCfg),formDefaults})};
  if(url.endsWith('/config/playback')&&method==='PUT'){
   const body=JSON.parse(options.body);
   dockPlaybackSaves++;
   dockCfg=body.config;
   dockRev='dock-rev-put-'+dockPlaybackSaves;
   return {ok:true,status:200,headers:jsonHeaders,json:async()=>({id:'playback',exists:true,path:'D:/fixture.json',revision:dockRev,config:structuredClone(dockCfg),formDefaults})};
  }
  if(url.endsWith('/config/backend')&&method==='GET')return {ok:true,status:200,headers:jsonHeaders,json:async()=>({id:'backend',exists:true,path:'D:/backend.json',revision:'backend-rev-1',config:structuredClone(dockBackendCfg)})};
  if(url.endsWith('/config/backend')&&method==='PUT'){
   const body=JSON.parse(options.body);
   dockBackendSaves++;
   dockBackendCfg=body.config;
   return {ok:true,status:200,headers:jsonHeaders,json:async()=>({id:'backend',exists:true,path:'D:/backend.json',revision:'backend-rev-'+(dockBackendSaves+1),config:structuredClone(dockBackendCfg)})};
  }
  if(url.endsWith('/dsp/apply')&&method==='POST'){
   const body=JSON.parse(options.body);
   if(holdNextDockLiveApply){const gate=holdNextDockLiveApply;holdNextDockLiveApply=null;await gate;}
   dockLiveApplies++;
   dockCfg=body.config;
   dockRev='dock-rev-live-'+dockLiveApplies;
   return {ok:true,status:200,headers:jsonHeaders,json:async()=>({id:'playback',exists:true,path:'D:/fixture.json',revision:dockRev,config:structuredClone(dockCfg),formDefaults,appliedLive:true,pendingLive:false,activeConfigurationRevision:dockRev,pendingConfigurationRevision:null,dspReloadError:null})};
  }
  if(url.endsWith('/presets')&&method==='GET'){
   const list=[...dockPresets.entries()].map(([name,entry])=>({name,revision:entry.revision,modifiedMs:1,active:entry.revision===dockRev,liveCompatible:!hasStructuralChanges(dockCfg,entry.config),valid:true}));
   return {ok:true,status:200,headers:jsonHeaders,json:async()=>({presets:list,sessionRunning:true,activeRevision:dockRev})};
  }
  if(url.includes('/presets/')){
   const after=url.slice(url.indexOf('/presets/')+'/presets/'.length);
   const isActivate=after.endsWith('/activate');
   const name=decodeURIComponent(isActivate?after.slice(0,-'/activate'.length):after);
   if(isActivate&&method==='POST'){
    const entry=dockPresets.get(name);
    dockCfg=structuredClone(entry.config);
    dockRev=entry.revision;
    if(dockPresetActivateMode==='pending'){
     return {ok:true,status:200,headers:jsonHeaders,json:async()=>({id:'playback',preset:name,exists:true,path:'D:/fixture.json',revision:dockRev,config:structuredClone(dockCfg),formDefaults,apply:'live-pending',appliedLive:false,pendingLive:true,requiresRestart:false,liveCompatible:true,activeConfigurationRevision:dockRev,pendingConfigurationRevision:dockRev,dspReloadError:null})};
    }
    if(dockPresetActivateMode==='restart'){
     return {ok:true,status:200,headers:jsonHeaders,json:async()=>({id:'playback',preset:name,exists:true,path:'D:/fixture.json',revision:dockRev,config:structuredClone(dockCfg),formDefaults,apply:'restart-required',appliedLive:false,pendingLive:false,requiresRestart:true,liveCompatible:false,activeConfigurationRevision:dockRev,pendingConfigurationRevision:null,dspReloadError:null})};
    }
    if(dockPresetActivateMode==='failed'){
     return {ok:true,status:200,headers:jsonHeaders,json:async()=>({id:'playback',preset:name,exists:true,path:'D:/fixture.json',revision:dockRev,config:structuredClone(dockCfg),formDefaults,apply:'live-failed',appliedLive:false,pendingLive:false,requiresRestart:false,liveCompatible:true,activeConfigurationRevision:dockRev,pendingConfigurationRevision:null,dspReloadError:'NoDspPipelineAvailable'})};
    }
    return {ok:true,status:200,headers:jsonHeaders,json:async()=>({id:'playback',preset:name,exists:true,path:'D:/fixture.json',revision:dockRev,config:structuredClone(dockCfg),formDefaults,apply:'live-applied',appliedLive:true,pendingLive:false,requiresRestart:false,liveCompatible:true,activeConfigurationRevision:dockRev,pendingConfigurationRevision:null,dspReloadError:null})};
   }
   if(method==='PUT'){
    const body=JSON.parse(options.body);
    const presetRev='dock-preset-rev-'+(dockPresets.size+1);
    dockPresets.set(name,{config:structuredClone(body.config),revision:presetRev});
    return {ok:true,status:200,headers:jsonHeaders,json:async()=>({name,path:`D:/presets/${name}.json`,revision:presetRev,modifiedMs:1,config:structuredClone(body.config)})};
   }
   if(method==='DELETE'){
    dockPresets.delete(name);
    return {ok:true,status:200,headers:jsonHeaders,json:async()=>({deleted:true,name})};
   }
   const entry=dockPresets.get(name);
   return {ok:true,status:200,headers:jsonHeaders,json:async()=>({name,path:`D:/presets/${name}.json`,revision:entry.revision,modifiedMs:1,config:structuredClone(entry.config)})};
  }
  throw Error(`Unexpected dock-fixture API ${method} ${url}`);
 };
 try{
  await import(new URL('./configuration.js',import.meta.url).href+`?dock-fixture=${Date.now()}`);
  const find=path=>el('fields').querySelectorAll('[data-path]').find(item=>item.dataset.path===path);
  const eqFeedback=()=>el('fields').querySelector('.eq-feedback');
  const eqAddBtn=()=>el('fields').querySelectorAll('button').find(b=>b.dataset.eqAddBand==='true');
  const eqImportFile=()=>el('fields').querySelectorAll('input').find(i=>i.id==='eqImportFile');
  const eqToggle=()=>el('fields').querySelectorAll('button').find(b=>b.id==='eqEnabledToggle');

  // 1. Preset inline feedback mirrors save, activate (live/warn/error), export, and delete without overwriting #presetHint.
  el('savePresetAs').onclick();
  el('presetNameInput').value='   ';
  await el('confirmSavePreset').onclick();
  assert.equal(el('presetFeedback').dataset.tone,'error','Empty preset name shows error tone in #presetFeedback');
  assert.equal(el('presetFeedback').textContent,el('result').textContent,'#presetFeedback mirrors #result on empty preset name');

  // Typing clears stale preset feedback.
  el('presetNameInput').value='Studio Ref';
  el('presetNameInput').listeners.input();
  assert.equal(el('presetFeedback').textContent,'','Typing in #presetNameInput clears stale #presetFeedback');

  await el('confirmSavePreset').onclick();
  assert.equal(el('presetFeedback').dataset.tone,'live','savePreset sets live tone in #presetFeedback');
  assert.equal(el('presetFeedback').textContent,el('result').textContent,'#presetFeedback mirrors #result on savePreset');
  assert.ok(el('presetHint').textContent.length>0,'#presetHint retains static compatibility text');
  const hintTextBeforeActivate=el('presetHint').textContent;

  el('presetSelect').value='Studio Ref';
  el('presetSelect').listeners.change();
  assert.equal(el('presetFeedback').textContent,'','Changing #presetSelect clears stale #presetFeedback');

  dockPresetActivateMode='applied';
  await el('applyPreset').onclick();
  assert.equal(el('presetFeedback').dataset.tone,'live','activatePreset (appliedLive) sets live tone');
  assert.equal(el('presetFeedback').textContent,el('result').textContent,'#presetFeedback mirrors #result on activatePreset');
  assert.equal(el('presetHint').textContent,hintTextBeforeActivate,'activatePreset does not overwrite #presetHint');

  dockPresetActivateMode='pending';
  await el('applyPreset').onclick();
  assert.equal(el('presetFeedback').dataset.tone,'live','activatePreset (pendingLive) sets live tone');
  assert.equal(el('presetFeedback').textContent,el('result').textContent,'#presetFeedback mirrors #result on pending activatePreset');

  dockPresetActivateMode='restart';
  await el('applyPreset').onclick();
  assert.equal(el('presetFeedback').dataset.tone,'warn','activatePreset (restartRequired) sets warn tone');
  assert.equal(el('presetFeedback').textContent,el('result').textContent,'#presetFeedback mirrors #result on restart-required activatePreset');

  dockPresetActivateMode='failed';
  await el('applyPreset').onclick();
  assert.equal(el('presetFeedback').dataset.tone,'error','activatePreset (dspReloadError) sets error tone');
  assert.equal(el('presetFeedback').textContent,el('result').textContent,'#presetFeedback mirrors #result on failed activatePreset');

  await el('exportPreset').onclick();
  assert.equal(el('presetFeedback').dataset.tone,'live','exportSelectedPreset sets live tone');
  assert.equal(el('presetFeedback').textContent,el('result').textContent,'#presetFeedback mirrors #result on exportSelectedPreset');

  await el('deletePreset').onclick();
  assert.equal(el('presetFeedback').dataset.tone,'live','deleteSelectedPreset sets live tone');
  assert.equal(el('presetFeedback').textContent,el('result').textContent,'#presetFeedback mirrors #result on deleteSelectedPreset');

  // 2. Parametric EQ inline feedback mirrors REW/APO imports (clean, warning, rejected) and 16-band limit error.
  assert.ok(eqFeedback(),'Parametric EQ renders dedicated .eq-feedback element');
  assert.equal(eqFeedback().id,'eqFeedback','EQ feedback element has id eqFeedback');
  assert.equal(eqFeedback().attrs.role,undefined,'#eqFeedback omits role="status" to prevent duplicate screen-reader announcements');
  assert.equal(eqFeedback().attrs['aria-live'],undefined,'#eqFeedback omits aria-live to prevent duplicate screen-reader announcements');

  // Clean import -> live tone.
  eqImportFile().files=[{name:'clean.txt',text:async()=>'Preamp: -2.0 dB\nFilter 1: ON PK Fc 100 Hz Gain 3.0 dB Q 1.41\n'}];
  await eqImportFile().listeners.change();
  assert.equal(eqFeedback().dataset.tone,'live','Clean REW/APO import sets live tone in #eqFeedback');
  assert.equal(eqFeedback().textContent,el('result').textContent,'#eqFeedback mirrors #result on clean EQ import');

  // Import with skipped line -> warn tone.
  eqImportFile().files=[{name:'warn.txt',text:async()=>'Filter 1: ON PK Fc 250 Hz Gain -2.0 dB Q 1.2\nFilter 2: ON BADTYPE Fc 500 Hz Gain 1.0 dB Q 1.0\n'}];
  await eqImportFile().listeners.change();
  assert.equal(eqFeedback().dataset.tone,'warn','REW/APO import with skipped lines sets warn tone in #eqFeedback');
  assert.equal(eqFeedback().textContent,el('result').textContent,'#eqFeedback mirrors #result on warning EQ import');

  // Unsupported directive -> error tone.
  eqImportFile().files=[{name:'bad.txt',text:async()=>'Include: other.txt\nFilter 1: ON PK Fc 100 Hz Gain 2 dB Q 1.0\n'}];
  await eqImportFile().listeners.change();
  assert.equal(eqFeedback().dataset.tone,'error','Unsupported REW/APO directive sets error tone in #eqFeedback');
  assert.equal(eqFeedback().textContent,el('result').textContent,'#eqFeedback mirrors #result on rejected EQ import');

  // Editing EQ clears stale #eqFeedback.
  eqToggle().listeners.click();
  assert.equal(eqFeedback().textContent,'','Toggling EQ clears stale #eqFeedback');

  // 16-band limit error -> error tone in both #result and #eqFeedback.
  const sixteenBands=Array.from({length:16},(_,i)=>`Filter ${i+1}: ON PK Fc ${60+i*100} Hz Gain 1.0 dB Q 1.41`).join('\n');
  eqImportFile().files=[{name:'full16.txt',text:async()=>sixteenBands}];
  await eqImportFile().listeners.change();
  assert.equal(eqAddBtn().disabled,true,'Add Band button disabled at 16 bands');
  eqAddBtn().listeners.click();
  assert.equal(eqFeedback().dataset.tone,'error','16-band limit error sets error tone in #eqFeedback');
  assert.equal(eqFeedback().textContent,el('result').textContent,'#eqFeedback mirrors #result on 16-band limit error');

  // 3. Ctrl+S / Cmd+S keyboard shortcut invokes applyLive on playback tab when live-compatible,
  //    updating #result globally without leaking into #presetFeedback or #eqFeedback.
  el('presetSelect').listeners.change();
  eqToggle().listeners.click();
  assert.equal(el('presetFeedback').textContent,'','#presetFeedback cleared before applyLive');
  assert.equal(eqFeedback().textContent,'','#eqFeedback cleared before applyLive');
  let prevented=false;
  const liveBeforeCtrlS=dockLiveApplies;
  document.activeElement=find('master');
  document.activeElement.listeners.focus();
  document.activeElement.value='999';
  document.activeElement.listeners.input();
  await winListeners.keydown({ctrlKey:true,key:'s',preventDefault(){}});
  assert.equal(dockLiveApplies,liveBeforeCtrlS,'Ctrl+S rejects the current numeric draft before sending an apply request');
  assert.notEqual(document.activeElement.value,'999');
  delete document.activeElement;
  await winListeners.keydown({ctrlKey:true,metaKey:false,altKey:false,shiftKey:false,key:'s',preventDefault(){prevented=true;}});
  assert.equal(prevented,true,'Ctrl+S calls preventDefault()');
  assert.equal(dockLiveApplies,liveBeforeCtrlS+1,'Ctrl+S invokes applyLive when Save & Apply Live is enabled');
  assert.equal(el('result').dataset.error,'false','applyLive updates #result with success');
  assert.equal(el('presetFeedback').textContent,'','applyLive does not populate #presetFeedback');
  assert.equal(eqFeedback().textContent,'','applyLive does not populate #eqFeedback');

  // Stale applyLive response when newer edits arrive mid-request preserves dirty state and does not clobber #result or #presetFeedback.
  let releaseDockLiveGate;
  holdNextDockLiveApply=new Promise(resolve=>{releaseDockLiveGate=resolve;});
  const resultBeforeStaleLive=el('result').textContent;
  find('master').value='-1';find('master').listeners.input();
  const staleLivePromise=el('save').onclick();
  find('master').value='-6';find('master').listeners.input();
  assert.equal(el('dirtyState').dataset.tone,'dirty','New edit mid-request marks form dirty');
  releaseDockLiveGate();
  await staleLivePromise;
  assert.equal(el('dirtyState').dataset.tone,'dirty','Stale applyLive response preserves dirty state after newer edit');
  assert.equal(el('result').textContent,resultBeforeStaleLive,'Stale applyLive response does not clobber #result');
  assert.equal(el('presetFeedback').textContent,'','Stale applyLive response does not populate #presetFeedback');

  // Cmd+S also invokes applyLive.
  find('master').value='-3';find('master').listeners.input();
  prevented=false;
  const liveBeforeCmdS=dockLiveApplies;
  await winListeners.keydown({ctrlKey:false,metaKey:true,altKey:false,shiftKey:false,key:'S',preventDefault(){prevented=true;}});
  assert.equal(prevented,true,'Cmd+S calls preventDefault()');
  assert.equal(dockLiveApplies,liveBeforeCmdS+1,'Cmd+S invokes applyLive when Apply Live is enabled');

  // When structural change switches primary button to Save for Next Restart, Ctrl+S saves via PUT config/playback.
  find('sampleRate').value='96000';find('sampleRate').listeners.input();find('sampleRate').listeners.change();
  assert.equal(el('save').dataset.mode,'restart','Structural change switches #save to Save for Next Restart');
  assert.equal(el('save').disabled,false,'Structural change enables #save in Save for Next Restart mode');
  const savesBeforeStructuralCtrlS=dockPlaybackSaves;
  const liveBeforeStructuralCtrlS=dockLiveApplies;
  await winListeners.keydown({ctrlKey:true,metaKey:false,altKey:false,shiftKey:false,key:'s',preventDefault(){}});
  assert.equal(dockLiveApplies,liveBeforeStructuralCtrlS,'Ctrl+S does not invoke applyLive on structural changes');
  assert.equal(dockPlaybackSaves,savesBeforeStructuralCtrlS+1,'Ctrl+S invokes saveConfig on structural changes');

  // 4. Switching tabs clears stale inline preset/EQ feedback and Ctrl+S saves backend tab once dirty.
  await el('exportPreset').onclick();
  assert.ok(el('presetFeedback').textContent.length>0,'#presetFeedback populated before tab switch');
  await el('backendTab').onclick();
  assert.equal(el('presetFeedback').textContent,'','Switching to backend tab clears stale #presetFeedback');
  assert.equal(el('save').disabled,true,'Clean backend tab disables #save');
  const backendSavesBeforeCtrlS=dockBackendSaves;
  await winListeners.keydown({ctrlKey:true,metaKey:false,altKey:false,shiftKey:false,key:'s',preventDefault(){}});
  assert.equal(dockBackendSaves,backendSavesBeforeCtrlS,'Ctrl+S does nothing on clean backend tab');
  find('fullTiming').checked=true;find('fullTiming').listeners.change();
  assert.equal(el('save').disabled,false,'Dirty backend tab enables #save');
  await winListeners.keydown({ctrlKey:true,metaKey:false,altKey:false,shiftKey:false,key:'s',preventDefault(){}});
  assert.equal(dockBackendSaves,backendSavesBeforeCtrlS+1,'Ctrl+S saves dirty backend tab via Save for Next Restart');
 }finally{
  setLanguage(previousLanguage);
  for(const [key,value]of Object.entries(prior))globalThis[key]=value;
 }
}
console.log('PASS sticky dock, scoped preset/EQ inline feedback, stale feedback clearing, and Ctrl+S/Cmd+S shortcut');

// Dedicated contract test for Live Speaker Test Generator toolbar, inline row buttons, session gating, live calibration coexistence, and 403 token-refresh retry.
{
 const previousLanguage=getLanguage();
 setLanguage('en');
 const tsEls=new Map();
 const el=id=>{if(!tsEls.has(id))tsEls.set(id,new Element());return tsEls.get(id);};
 el('configForm').append(el('fields'));
 el('savePresetInline').hidden=true;
 el('savePresetAs').setAttribute('aria-expanded','false');
 let tsNextPoll=null;
 let sessionRunning=false,backendNull=false,failStopMode=null,failStatusMode=null,pendingSoloMode=false,pendingRev=null,failDspReloadError=null;
 let serverToken='ts-tok-1';
 let bootstrapCalls=0;
 let startCalls=[],stopCalls=0,statusCalls=0,liveApplyCalls=0,soloApplyCalls=[],holdNextTestStatus=null;
 let rev='ts-rev-1';
 let testState={active:false,waveform:'pink',channel:0,levelDb:-20,frequencyHz:1000,remainingSec:0};
 let cfg={
  renderer:'roar',mode:'olr',outputBackend:'asio',outputLayout:'7.1.4',sourcePolicy:'fixed',sourceStream:0,
  bridgeDll:'D:/bridge.dll',asioDll:'D:/asio.dll',rendererDll:'D:/lira.dll',driver:'asio:{fixture}',
  channelOrder:'olr',sampleRate:48000,master:1,bufferFrames:128,clockSync:true,prebufferFrames:384,drainTimeoutMs:200,
  mediaFoundation:{enabled:false},positionMapping:{mode:'scaled',reference:1},
  recording:{rawStreamStats:false,pcm:false,telemetrySnapshots:false},
  outputProcessing:{bypass:false,trim:Array(12).fill(1),delayFrames:Array(12).fill(0),limiter:{enabled:true,ceiling:0.99,releaseMs:50,lookaheadFrames:48}},
  routing:{physicalChannels:Array.from({length:12},(_,i)=>i)}
 };
 const jsonHeaders={get:name=>name.toLowerCase()==='content-type'?'application/json; charset=utf-8':null};
 globalThis.document={getElementById:el,createElement:tag=>new Element(tag),hidden:false};
 globalThis.window={addEventListener(){}};
 answerDialog=()=>true;
 globalThis.setTimeout=fn=>{tsNextPoll=fn;return 1;};
 globalThis.clearTimeout=()=>{};
 globalThis.fetch=async(url,options={})=>{
  const method=options.method??'GET';
  const hdrs=options.headers??{};
  const reqToken=hdrs['X-NSP-Token']??'';
  if(url.endsWith('/bootstrap')){
   bootstrapCalls++;
   return {ok:true,status:200,headers:jsonHeaders,json:async()=>({token:serverToken})};
  }
  if(url.endsWith('/drivers'))return {ok:true,status:200,headers:jsonHeaders,json:async()=>({drivers:[{name:'Fixture driver',driver:'asio:{fixture}'}]})};
  if(url.endsWith('/endpoints'))return {ok:true,status:200,headers:jsonHeaders,json:async()=>({endpoints:[]})};
  if(url.endsWith('/test-signal/status')&&method==='GET'){
   statusCalls++;
   if(reqToken!==serverToken)return {ok:false,status:403,headers:jsonHeaders,json:async()=>({error:'WriteAuthorizationRequired'})};
   if(failStatusMode==='503')return {ok:false,status:503,headers:jsonHeaders,json:async()=>({error:'TestSignalUnavailable'})};
   if(failStatusMode==='network')throw Error('socket reset');
   const reading={...testState};
   if(holdNextTestStatus){const hold=holdNextTestStatus;holdNextTestStatus=null;await hold();}
   return {ok:true,status:200,headers:jsonHeaders,json:async()=>reading};
  }
  if(url.endsWith('/status'))return {ok:true,status:200,headers:jsonHeaders,json:async()=>({
   fsa:{known:true,stale:false,message:'ok',endpoint:'ep'},
   backend:backendNull?null:(sessionRunning?{sessionState:'running',config:{version:1,spatialFormat:'WindowsSonic',fullTiming:false},session:{endpoint:'ep',playback:structuredClone(cfg)}}:{sessionState:'idle',config:{version:1,spatialFormat:'WindowsSonic',fullTiming:false},session:null}),
   activeConfigurationRevision:sessionRunning?rev:null,pendingConfigurationRevision:sessionRunning?pendingRev:null,dspReloadError:null
  })};
  if(url.endsWith('/presets')&&method==='GET')return {ok:true,status:200,headers:jsonHeaders,json:async()=>({presets:[],sessionRunning,activeRevision:sessionRunning?rev:null})};
  if(url.endsWith('/config/playback')&&method==='GET')return {ok:true,status:200,headers:jsonHeaders,json:async()=>({id:'playback',exists:true,path:'D:/fixture.json',revision:rev,config:structuredClone(cfg),formDefaults})};
  if(url.endsWith('/test-signal/start')&&method==='POST'){
   if(reqToken!==serverToken)return {ok:false,status:403,headers:jsonHeaders,json:async()=>({error:'WriteAuthorizationRequired'})};
   const body=JSON.parse(options.body);
   startCalls.push(body);
   testState={running:true,active:true,waveform:body.waveform,channel:body.channel,levelDbfs:body.levelDbfs,frequencyHz:body.frequencyHz??1000,remainingSeconds:60};
   return {ok:true,status:200,headers:jsonHeaders,json:async()=>({...testState})};
  }
  if(url.endsWith('/test-signal/stop')&&method==='POST'){
   if(reqToken!==serverToken)return {ok:false,status:403,headers:jsonHeaders,json:async()=>({error:'WriteAuthorizationRequired'})};
   stopCalls++;
   if(failStopMode==='503')return {ok:false,status:503,headers:jsonHeaders,json:async()=>({error:'TestSignalStopFailed'})};
   if(failStopMode==='pending'){
    testState={...testState,active:true,stopPending:true,error:null};
    return {ok:true,status:200,headers:jsonHeaders,json:async()=>({...testState})};
   }
   if(failStopMode==='network-applied'){
    testState={...testState,active:false,stopPending:false,remainingSeconds:0,error:null};
    throw Error('connection dropped after stop');
   }
   testState={...testState,active:false,stopPending:false,remainingSeconds:0,error:null};
   return {ok:true,status:200,headers:jsonHeaders,json:async()=>({...testState})};
  }
  if(url.endsWith('/dsp/apply')&&method==='POST'){
   if(reqToken!==serverToken)return {ok:false,status:403,headers:jsonHeaders,json:async()=>({error:'WriteAuthorizationRequired'})};
   const body=JSON.parse(options.body);
   liveApplyCalls++;
   if(body.persist===false){
    soloApplyCalls.push(body);
    if(pendingSoloMode){
     pendingRev='ts-rev-solo-pending-'+liveApplyCalls;
     return {ok:true,status:200,headers:jsonHeaders,json:async()=>({id:'playback',exists:true,path:'D:/fixture.json',revision:rev,config:structuredClone(cfg),formDefaults,appliedLive:false,pendingLive:true,activeConfigurationRevision:rev,pendingConfigurationRevision:pendingRev,dspReloadError:null})};
    }
    return {ok:true,status:200,headers:jsonHeaders,json:async()=>({id:'playback',exists:true,path:'D:/fixture.json',revision:rev,config:structuredClone(cfg),formDefaults,appliedLive:true,pendingLive:false,activeConfigurationRevision:rev,pendingConfigurationRevision:null,dspReloadError:null})};
   }
   if(failDspReloadError){
    const errCode=failDspReloadError;
    const savedRev='ts-rev-failed-'+liveApplyCalls;
    return {ok:true,status:200,headers:jsonHeaders,json:async()=>({id:'playback',exists:true,path:'D:/fixture.json',revision:savedRev,config:structuredClone(body.config),formDefaults,appliedLive:false,pendingLive:false,activeConfigurationRevision:rev,pendingConfigurationRevision:null,dspReloadError:errCode})};
   }
   cfg=body.config;
   rev='ts-rev-live-'+liveApplyCalls;
   return {ok:true,status:200,headers:jsonHeaders,json:async()=>({id:'playback',exists:true,path:'D:/fixture.json',revision:rev,config:structuredClone(cfg),formDefaults,appliedLive:true,pendingLive:false,activeConfigurationRevision:rev,pendingConfigurationRevision:null,dspReloadError:null})};
  }
  throw Error(`Unexpected test-signal fixture API ${method} ${url}`);
 };
 try{
  await import(new URL('./configuration.js',import.meta.url).href+`?test-signal-fixture=${Date.now()}`);
  const root=el('fields');
  const findToolbar=()=>root.querySelector('.test-signal-toolbar');
  const findRowTestBtns=()=>root.querySelectorAll('.row-test-btn');
  const findWaveBtn=wave=>findToolbar().querySelectorAll('button').find(b=>b.dataset.testWaveform===wave);
  const findStopBtn=()=>findToolbar().querySelector('.test-signal-stop-btn');
  const findHint=()=>root.querySelector('.test-signal-hint');

  // 1. Toolbar renders with Pink/White/Sine, default -20.0 dBFS, hidden Sine frequency, disabled Stop, and 24 row Test buttons (12 calibration + 12 ASIO routing).
  assert.ok(findToolbar(),'Test Signal toolbar rendered');
  assert.equal(findWaveBtn('pink').attrs['aria-pressed'],'true');
  assert.equal(findWaveBtn('white').attrs['aria-pressed'],'false');
  assert.equal(findWaveBtn('sine').attrs['aria-pressed'],'false');
  assert.equal(findToolbar().querySelector('.test-signal-freq').hidden,true,'Sine frequency hidden for pink noise');
  assert.equal(findToolbar().querySelector('.test-signal-level').querySelector('input').value,'−20.0');
  assert.equal(findStopBtn().disabled,true,'Stop button disabled when idle');
  assert.equal(findToolbar().querySelector('.test-signal-countdown').attrs['aria-live'],'off','Countdown changes do not repeat the live announcement');
  assert.equal(findToolbar().querySelector('.test-signal-indicator').children[1].attrs.role,'status');
  assert.equal(findToolbar().querySelector('.test-signal-level').querySelector('input').attrs['aria-describedby'],'testSignalCeiling');
  const rowBtnsIdle=findRowTestBtns();
  assert.equal(rowBtnsIdle.length,24,'12 calibration + 12 ASIO routing inline Test buttons');
  assert.ok(rowBtnsIdle.every(b=>b.disabled),'All row Test buttons disabled when session is not running');
  assert.equal(findHint().hidden,false,'Offline session hint visible when no session is running');

  // 2. Session becomes running -> row Test buttons enabled, hint hidden.
  sessionRunning=true;
  await tsNextPoll();
  assert.equal(findHint().hidden,true,'Hint hidden when session is running');
  assert.ok(findRowTestBtns().every(b=>!b.disabled),'All row Test buttons enabled when session is running');

  // 3. Click Test on channel 2 (C) in Channel Calibration table -> starts pink noise at -20 dBFS, highlights row in BOTH tables, enables Stop.
  const calCh2Btn=findRowTestBtns().find(b=>b.dataset.testChannel==='2');
  const speakerGlyph=calCh2Btn.querySelector('path').attrs.d;
  assert.ok(speakerGlyph);
  assert.equal(calCh2Btn.querySelector('svg').attrs['aria-hidden'],'true');
  assert.equal(calCh2Btn.querySelector('span').textContent,'Test');
  assert.match(calCh2Btn.attrs['aria-label'],/Test C/);
  await calCh2Btn.onclick();
  assert.equal(startCalls.length,1);
  assert.deepEqual(startCalls[0],{waveform:'pink',channel:2,levelDbfs:-20,frequencyHz:1000});
  const activeRows=root.querySelectorAll('tr').filter(tr=>tr.dataset.testing==='true');
  assert.equal(activeRows.length,2,'Channel 2 highlighted in both Calibration and ASIO Routing tables');
  assert.equal(findStopBtn().disabled,false,'Stop button enabled while testing');
  assert.notEqual(calCh2Btn.querySelector('path').attrs.d,speakerGlyph);
  assert.equal(calCh2Btn.querySelector('span').textContent,'Stop');
  assert.match(calCh2Btn.attrs['aria-label'],/Stop testing C/);
  assert.ok(findToolbar().querySelector('.test-signal-indicator').children[1].textContent.includes('C'));

  // 4. Click Test on channel 4 (SL) in ASIO Device Routing table (second match for channel 4) -> immediate channel switch without Stop.
  const routingCh4Btn=findRowTestBtns().filter(b=>b.dataset.testChannel==='4')[1];
  await routingCh4Btn.onclick();
  assert.equal(startCalls.length,2);
  assert.equal(startCalls[1].channel,4);
  assert.equal(root.querySelectorAll('tr').filter(tr=>tr.dataset.testing==='true').length,2);

  // 5. Switch waveform to Sine -> reveals frequency input and updates active test signal.
  await findWaveBtn('sine').onclick();
  assert.equal(findToolbar().querySelector('.test-signal-freq').hidden,false,'Sine frequency input visible for sine');
  assert.equal(startCalls.length,3);
  assert.equal(startCalls[2].waveform,'sine');

  // 6. Reject bad text without raising the tone to a different, louder level.
  const levelInput=findToolbar().querySelector('.test-signal-level').querySelector('input');
  for(const invalid of ['-3','-61','','-24abc','0x10']){
   levelInput.value=invalid;
   await levelInput.listeners.change();
   assert.equal(startCalls.length,3,'Invalid text must not restart the test signal');
   assert.equal(levelInput.value,'−20.0','The last accepted level is restored');
  }
  levelInput.value='−6';
  await levelInput.listeners.change();
  assert.equal(startCalls.length,4);
  assert.equal(startCalls[3].levelDbfs,-6,'The exact safety ceiling remains available');
  assert.equal(levelInput.value,'−6.0');
  levelInput.value='-18';
  await levelInput.listeners.change();
  assert.equal(startCalls.length,5);
  assert.equal(startCalls[4].levelDbfs,-18);
  document.activeElement=levelInput;
  levelInput.listeners.focus();
  levelInput.value='-9';levelInput.listeners.input();
  await tsNextPoll();
  assert.equal(levelInput.value,'-9','Status refresh leaves the active, uncommitted editor alone');
  levelInput.listeners.keydown({key:'Escape',preventDefault(){}});
  delete document.activeElement;
  assert.equal(levelInput.value,'−18.0');
  assert.equal(startCalls.length,5,'Neither a transient preview nor its cancellation should play a tone');
  let releaseStatus;
  const statusStarted=new Promise(resolve=>{
   holdNextTestStatus=()=>new Promise(release=>{releaseStatus=release;resolve();});
  });
  const delayedStatus=tsNextPoll();
  await statusStarted;
  levelInput.value='−24';await levelInput.listeners.change();
  releaseStatus();
  await delayedStatus;
  assert.equal(levelInput.value,'−24.0','A status sample older than the accepted command cannot overwrite its level');
  assert.equal(startCalls.at(-1).levelDbfs,-24);

  // 7. Live calibration edit & Save & Apply Live works while test signal is running, and persisted playback config has zero test-signal fields.
  const trimInput=root.querySelectorAll('[data-path]').find(item=>item.dataset.path==='outputProcessing.trim.4');
  trimInput.value='-3';
  trimInput.listeners.input();
  await el('save').onclick();
  assert.equal(liveApplyCalls,1,'Save & Apply Live succeeded while test signal active');
  assert.equal('testSignal' in cfg,false,'playback.json must not contain testSignal');
  assert.equal('test_signal' in cfg,false,'playback.json must not contain test_signal');

  // 8. Mid-session token rotation -> 403 triggers single bootstrap refresh and retry on status & stop.
  serverToken='ts-tok-2';
  const bsBeforeStatus=bootstrapCalls;
  await tsNextPoll();
  assert.equal(bootstrapCalls,bsBeforeStatus+1,'test-signal/status refreshed token once on 403');
  assert.ok(statusCalls>=2,'test-signal/status retried with refreshed token');

  // 9. Stop IPC failure (503) must NOT confirm silence or disable Stop; retry after recovery confirms stop.
  failStopMode='503';
  failStatusMode='503';
  const stopBeforeFail=stopCalls;
  await findStopBtn().onclick();
  assert.equal(stopCalls,stopBeforeFail+1,'stop request attempted');
  assert.equal(findStopBtn().disabled,false,'Stop button MUST remain enabled for retry after 503 stop failure');
  assert.equal(root.querySelectorAll('tr').filter(tr=>tr.dataset.testing==='true').length,2,'Active row highlights preserved when stop is unconfirmed');
  assert.equal(el('result').dataset.error,'true','Stop failure surfaced as error');
  // Even if /status returns backend:null during a transient backend IPC outage, poll must NOT falsely clear active state or disable Stop.
  backendNull=true;
  await tsNextPoll();
  assert.equal(findStopBtn().disabled,false,'Stop button remains enabled while backend status is unconfirmed');
  assert.equal(root.querySelectorAll('tr').filter(tr=>tr.dataset.testing==='true').length,2,'Active state preserved during backend IPC outage');
  // Backend status recovers and confirms tone is still playing -> Stop stays enabled and no keepalive start is sent after failed stop.
  backendNull=false;
  failStatusMode=null;
  const startsBeforeReconcile=startCalls.length;
  await tsNextPoll();
  assert.equal(startCalls.length,startsBeforeReconcile,'Failed stop must not auto-extend lease on poll');
  assert.equal(findStopBtn().disabled,false,'Stop button stays enabled when reconciled status is still active');
  // Retry Stop after backend recovers (with mid-session token rotation) -> confirmed silence.
  failStopMode=null;
  serverToken='ts-tok-3';
  const bsBeforeStop=bootstrapCalls;
  await findStopBtn().onclick();
  assert.equal(bootstrapCalls,bsBeforeStop+1,'test-signal/stop refreshed token once on 403');
  assert.equal(stopCalls,stopBeforeFail+2,'Retry Stop succeeded');
  assert.equal(findStopBtn().disabled,true,'Stop button disabled after verified stop');
  assert.equal(root.querySelectorAll('tr').filter(tr=>tr.dataset.testing==='true').length,0,'Row highlights cleared after verified stop');
  assert.equal(calCh2Btn.querySelector('path').attrs.d,speakerGlyph);
  assert.equal(calCh2Btn.querySelector('span').textContent,'Test');

  // 10. Transport failure after stop actually took effect on server -> immediate status reconciliation confirms silence.
  await calCh2Btn.onclick();
  assert.equal(findStopBtn().disabled,false);
  failStopMode='network-applied';
  await findStopBtn().onclick();
  failStopMode=null;
  assert.equal(findStopBtn().disabled,true,'Status reconciliation after transport drop confirmed server-side stop');
  assert.equal(root.querySelectorAll('tr').filter(tr=>tr.dataset.testing==='true').length,0,'Row highlights cleared after reconciled stop');

  // 11. Confirmed absent session (backend.sessionState === 'idle') clears active state and disables Stop.
  await calCh2Btn.onclick();
  assert.equal(findStopBtn().disabled,false);
  sessionRunning=false;
  testState={...testState,running:false,active:false,stopPending:false,remainingSeconds:0,error:null};
  await tsNextPoll();
  assert.equal(findStopBtn().disabled,true,'Stop button disabled when session is confirmed idle');
  assert.equal(root.querySelectorAll('tr').filter(tr=>tr.dataset.testing==='true').length,0);

  // 12. Delayed host acknowledgement after successful stop request write keeps Stop retryable until host confirms silence.
  sessionRunning=true;
  await tsNextPoll();
  await calCh2Btn.onclick();
  assert.equal(findStopBtn().disabled,false);
  failStopMode='pending';
  await findStopBtn().onclick();
  assert.equal(findStopBtn().disabled,false,'Stop button MUST stay enabled while stopPending awaits host confirmation');
  assert.equal(calCh2Btn.disabled,false,'Active row Stop button stays enabled while stopPending');
  assert.equal(root.querySelectorAll('tr').filter(tr=>tr.dataset.testing==='true').length,2,'Active row highlights preserved while stopPending');
  const startsDuringPending=startCalls.length;
  await tsNextPoll();
  assert.equal(startCalls.length,startsDuringPending,'Pending stop must not send keepalive start');
  assert.equal(findStopBtn().disabled,false,'Stop stays enabled until host status confirms inactive');
  testState={...testState,active:false,stopPending:true};
  await tsNextPoll();
  assert.equal(findToolbar().querySelector('.test-signal-indicator').children[1].textContent,'Checking test signal…','A pending stop is not a confirmed silent state');
  assert.equal(findStopBtn().disabled,false,'An unconfirmed stop remains retryable');
  assert.equal(findWaveBtn('white').disabled,true,'Changing waveform cannot start a new tone before confirmation');
  assert.ok(findRowTestBtns().every(b=>b.disabled));
  await findWaveBtn('white').onclick();
  await calCh2Btn.onclick();
  assert.equal(startCalls.length,startsDuringPending,'Pending stop cannot accidentally start a new test');
  testState={...testState,active:false,stopPending:false,remainingSeconds:0,error:null};
  await tsNextPoll();
  assert.equal(findStopBtn().disabled,true,'Stop button disabled once delayed host acknowledgement confirms inactive');
  assert.equal(findWaveBtn('white').disabled,false,'Waveform changes re-enabled after acknowledgement');
  assert.equal(root.querySelectorAll('tr').filter(tr=>tr.dataset.testing==='true').length,0);

  // 13. Host apply failure after successful stop request write preserves active state, surfaces error, and allows Retry Stop.
  await calCh2Btn.onclick();
  assert.equal(findStopBtn().disabled,false);
  failStopMode='pending';
  await findStopBtn().onclick();
  assert.equal(findStopBtn().disabled,false);
  testState={...testState,active:true,stopPending:false,remainingSeconds:55,error:'TestSignalUpdateFailed'};
  await tsNextPoll();
  assert.equal(findStopBtn().disabled,false,'Stop button stays enabled after host apply failure');
  assert.equal(calCh2Btn.disabled,false,'Active row Stop button stays enabled after host apply failure');
  assert.equal(root.querySelectorAll('tr').filter(tr=>tr.dataset.testing==='true').length,2,'Active row highlights preserved after host apply failure');
  assert.equal(el('result').dataset.error,'true','Host stop apply failure surfaced as error');
  const startsAfterHostFail=startCalls.length;
  await tsNextPoll();
  assert.equal(startCalls.length,startsAfterHostFail,'Host apply failure must not trigger keepalive lease extension');
  failStopMode=null;
  await findStopBtn().onclick();
  assert.equal(findStopBtn().disabled,true,'Retry Stop disables Stop button after host confirms silence');
  assert.equal(root.querySelectorAll('tr').filter(tr=>tr.dataset.testing==='true').length,0);

  // 14. Reconcile speaker test controls with per-channel Mute/Invert/Solo, shared calibration row bindings, pending Solo updates, and Stop reachability.
  const calToggleBtn=(kind,ch)=>root.querySelectorAll('button').find(b=>b.dataset.calToggle===kind&&b.dataset.channelIndex===String(ch));
  const calCh3Btn=findRowTestBtns()[3];
  const ch2Row=calCh2Btn.parentElement.parentElement;
  const ch3Row=calCh3Btn.parentElement.parentElement;
  assert.equal(calToggleBtn('solo',2).parentElement.parentElement,ch2Row,'Solo toggle and Test button share the same calibration row');
  assert.equal(calToggleBtn('mute',2).parentElement.parentElement,ch2Row,'Mute toggle and Test button share the same calibration row');
  assert.equal(calToggleBtn('invert',2).parentElement.parentElement,ch2Row,'Invert toggle and Test button share the same calibration row');

  // Pending Solo on ch 3 (LFE) while testing non-soloed ch 2 (C): shared row attributes coexist, silence hint shown, Stop remains reachable.
  pendingSoloMode=true;
  calToggleBtn('solo',3).onclick();
  await Promise.resolve();await Promise.resolve();
  assert.equal(ch3Row.dataset.solo,'true','Soloed row has data-solo=true');
  assert.equal(ch2Row.dataset.soloDimmed,'true','Non-soloed row has data-solo-dimmed=true');
  await calCh2Btn.onclick();
  assert.equal(ch2Row.dataset.testing,'true','Shared row keeps data-testing=true alongside data-solo-dimmed=true');
  assert.equal(ch2Row.dataset.soloDimmed,'true','Starting test signal preserves data-solo-dimmed on shared row');
  assert.equal(findHint().hidden,false,'Testing a solo-muted channel surfaces silenced-by-Solo hint');
  assert.match(findHint().textContent,/Solo/i);
  assert.equal(findStopBtn().disabled,false,'Toolbar Stop remains reachable while Solo is pending');
  assert.equal(calCh2Btn.disabled,false,'Active row Stop remains reachable on a solo-dimmed row');
  // Confirm pending Solo revision via poll: pending Solo settles cleanly and Stop stays reachable.
  pendingRev=null;
  pendingSoloMode=false;
  await tsNextPoll();
  assert.equal(calToggleBtn('solo',3).attrs['aria-pressed'],'true','Pending Solo settles as confirmed without disruption from test signal');
  assert.equal(findStopBtn().disabled,false,'Toolbar Stop remains reachable after Solo confirms');
  assert.equal(calCh2Btn.disabled,false,'Row Stop remains reachable after Solo confirms');

  // Switching test signal to the soloed channel (ch 3) clears the silence hint and keeps both data-solo and data-testing.
  await calCh3Btn.onclick();
  assert.equal(ch3Row.dataset.solo,'true','Soloed row retains data-solo=true while testing');
  assert.equal(ch3Row.dataset.testing,'true','Soloed row sets data-testing=true while testing');
  assert.equal(findHint().hidden,true,'Testing a soloed channel hides the silence hint');
  assert.equal(findStopBtn().disabled,false);
  assert.equal(calCh3Btn.disabled,false);

  // Clear Solo, apply live Mute + Polarity Invert on ch 2, and verify Mute hint & Stop reachability.
  const clearSoloBtn=root.querySelector('.cal-clear-solo');
  assert.ok(clearSoloBtn,'Clear Solo button rendered in calibration toolbar');
  clearSoloBtn.onclick();
  for(let k=0;k<8;k++)await Promise.resolve();
  assert.equal(ch2Row.dataset.soloDimmed,undefined,'Clearing Solo removes data-solo-dimmed');
  calToggleBtn('mute',2).onclick();
  calToggleBtn('invert',2).onclick();
  await el('save').onclick();
  assert.equal(cfg.outputProcessing.mute[2],true,'Live Mute applied to active config');
  assert.equal(cfg.outputProcessing.invert[2],true,'Live Polarity Invert applied to active config');
  await calCh2Btn.onclick();
  assert.equal(findHint().hidden,false,'Testing a muted channel surfaces silenced-by-Mute hint');
  assert.match(findHint().textContent,/Mute/i);
  assert.equal(findStopBtn().disabled,false,'Toolbar Stop remains reachable on a muted channel');
  assert.equal(calCh2Btn.disabled,false,'Row Stop remains reachable on a muted channel');
  // Unmuting ch 2 while keeping Polarity Invert clears the silence hint; row Stop stops cleanly.
  calToggleBtn('mute',2).onclick();
  await el('save').onclick();
  assert.equal(findHint().hidden,true,'Inverted unmuted channel hides silence hint');
  await calCh2Btn.onclick();
  assert.equal(findStopBtn().disabled,true,'Row Stop cleanly stops active test signal');
  assert.equal(ch2Row.dataset.testing,undefined);

  // 15. Global DSP bypass blocks new test playback, prevents false Mute/Solo silence hints,
  //     and handles entering bypass mid-tone without claiming silence until host confirms.
  const bypassCheckbox=root.querySelectorAll('input').find(i=>i.dataset.path==='outputProcessing.bypass');
  assert.ok(bypassCheckbox,'Global DSP bypass checkbox rendered');
  // Mute ch 2 and start testing ch 2 (under bypass=false -> Mute silence hint shown).
  calToggleBtn('mute',2).onclick();
  await el('save').onclick();
  await calCh2Btn.onclick();
  assert.equal(findHint().hidden,false);
  assert.match(findHint().textContent,/Mute/i,'Muted channel under bypass=false shows Mute silence hint');
  // Enter global DSP bypass mid-tone while host still reports active=true (unconfirmed silence):
  bypassCheckbox.checked=true;
  bypassCheckbox.listeners.change?.();
  await el('save').onclick();
  assert.equal(cfg.outputProcessing.bypass,true,'Global DSP bypass applied live');
  assert.equal(findHint().hidden,false,'Bypass stopping hint shown while awaiting host confirmation');
  assert.match(findHint().textContent,/Bypass/i,'Hint reflects Global DSP Bypass instead of Mute silence');
  assert.doesNotMatch(findHint().textContent,/silenced by channel Mute/i,'Must not claim muted silence while global DSP bypass is active');
  assert.equal(findStopBtn().disabled,false,'Toolbar Stop remains enabled until host confirms silence after bypass entry');
  assert.equal(calCh2Btn.disabled,false,'Active row Stop remains enabled until host confirms silence');
  assert.equal(calCh3Btn.disabled,true,'Inactive row Test buttons are disabled while global DSP bypass is active');
  // Once host confirms active=false after bypass entry, UI settles to blocked-by-bypass state.
  testState={...testState,active:false,stopPending:false,remainingSeconds:0,error:null};
  await tsNextPoll();
  assert.equal(findStopBtn().disabled,true,'Toolbar Stop disables once host confirms silence');
  assert.equal(calCh2Btn.disabled,true,'Row Test button disabled while global DSP bypass is active');
  assert.equal(findHint().hidden,false);
  assert.match(findHint().textContent,/disable bypass/i,'Idle bypass hint instructs disabling Global DSP Bypass');
  // Clicking a disabled/blocked start does not issue POST /test-signal/start while bypass is active.
  const startsWhileBypassed=startCalls.length;
  await calCh2Btn.onclick();
  assert.equal(startCalls.length,startsWhileBypassed,'No test-signal/start sent while global DSP bypass is active');
  // Disable global DSP bypass and unmute ch 2 -> Test controls re-enable cleanly.
  bypassCheckbox.checked=false;
  bypassCheckbox.listeners.change?.();
  calToggleBtn('mute',2).onclick();
  await el('save').onclick();
  assert.equal(cfg.outputProcessing.bypass,false);
  assert.equal(calCh2Btn.disabled,false,'Row Test button re-enables once global DSP bypass is disabled');
  assert.equal(findHint().hidden,true,'Bypass hint clears once global DSP bypass is disabled');

  // 16. Live speaker test with loaded FIR Convolution IR, live EQ edit while playing,
  //     and failed IR+bypass reload must keep the tone active and Stop reachable.
  const convEnableBtn=root.querySelectorAll('button').find(b=>b.dataset?.convEnable==='true');
  const convGlobalInput=root.querySelectorAll('input').find(i=>i.dataset?.convField==='outputProcessing.convolution.globalFile');
  assert.ok(convEnableBtn&&convGlobalInput,'FIR Convolution controls coexist with speaker test toolbar on ASIO');
  convEnableBtn.listeners.click?.();
  convGlobalInput.value='C:\\IR\\room.wav';
  convGlobalInput.listeners.input?.();
  await el('save').onclick();
  assert.equal(cfg.outputProcessing.convolution?.enabled,true,'FIR Convolution enabled live');
  assert.equal(cfg.outputProcessing.convolution?.globalFile,'C:\\IR\\room.wav');

  // Start test tone on ch 2 with loaded IR active.
  await findRowTestBtns()[2].onclick();
  assert.equal(findStopBtn().disabled,false,'Toolbar Stop reachable with loaded IR');
  assert.equal(findRowTestBtns()[2].disabled,false,'Row Stop reachable with loaded IR');
  assert.equal(findRowTestBtns()[2].parentElement.parentElement.dataset.testing,'true');

  // Change EQ live while playing test tone with loaded IR -> tone remains active and Stop remains reachable.
  const eqToggleBtn=root.querySelectorAll('button').find(b=>b.id==='eqEnabledToggle');
  assert.ok(eqToggleBtn,'Parametric EQ enable control present');
  eqToggleBtn.listeners.click?.();
  await el('save').onclick();
  assert.equal(cfg.outputProcessing.eq?.enabled,true,'EQ applied live while test tone playing');
  assert.equal(findStopBtn().disabled,false,'Toolbar Stop remains reachable after live EQ edit');
  assert.equal(findRowTestBtns()[2].disabled,false,'Row Stop remains reachable after live EQ edit');
  assert.equal(findRowTestBtns()[2].parentElement.parentElement.dataset.testing,'true','Test tone remains active after live EQ edit');

  // Failed IR + bypass reload (ConvolutionFileReadFailed) must not mark the tone stopped or disable Stop.
  failDspReloadError='ConvolutionFileReadFailed';
  const bypassInput16=root.querySelectorAll('input').find(i=>i.dataset.path==='outputProcessing.bypass');
  const convGlobal16=root.querySelectorAll('input').find(i=>i.dataset?.convField==='outputProcessing.convolution.globalFile');
  bypassInput16.checked=true;
  bypassInput16.listeners.change?.();
  convGlobal16.value='C:\\IR\\missing.wav';
  convGlobal16.listeners.input?.();
  await el('save').onclick();
  failDspReloadError=null;
  assert.equal(cfg.outputProcessing.bypass,false,'Failed IR+bypass reload did not commit bypass to active baseline');
  assert.equal(el('result').dataset.error,'true','Failed IR reload surfaced error feedback');
  assert.match(el('result').textContent,/ConvolutionFileReadFailed/);
  assert.equal(findStopBtn().disabled,false,'Toolbar Stop remains reachable after failed IR+bypass reload');
  assert.equal(findRowTestBtns()[2].disabled,false,'Row Stop remains reachable after failed IR+bypass reload');
  assert.equal(findRowTestBtns()[2].parentElement.parentElement.dataset.testing,'true','Failed IR+bypass reload must not mark playing tone stopped');

  // Explicit Stop still stops the playing tone cleanly.
  await findStopBtn().onclick();
  assert.equal(findStopBtn().disabled,true,'Toolbar Stop cleanly stops tone after failed IR reload');
  assert.equal(findRowTestBtns()[2].parentElement.parentElement.dataset.testing,undefined);
 }finally{
  setLanguage(previousLanguage);
  for(const [key,value]of Object.entries(prior))globalThis[key]=value;
 }
}
console.log('PASS configuration page live speaker test generator toolbar, inline row buttons, session gating, live apply coexistence, and 403 retry');

// Lossless numeric round-trip safe mode (repairError), DuplicateField guidance, and raw JSON guards.
{
 const previousLanguage=getLanguage();
 setLanguage('en');
 const safeElements=new Map();
 const el=id=>{if(!safeElements.has(id))safeElements.set(id,new Element());return safeElements.get(id);};
 el('configForm').append(el('fields'));
 el('savePresetInline').hidden=true;
 el('savePresetAs').setAttribute('aria-expanded','false');
 const base={outputBackend:'asio',driver:'asio:{fixture}',bridgeDll:'C:/b.dll',asioDll:'C:/a.dll',sampleRate:48000,sourceStream:0,master:1};
 const lossy='{"outputBackend":"asio","driver":"asio:{fixture}","aoip":{"future":9007199254740993}}';
 const dupRaw='{"outputBackend":"asio","driver":"asio:{fixture}","aoip":{"port":0,"p\\u006frt":5004}}';
 const ordinary='{"outputBackend":"asio","driver":"asio:{fixture}","master":0.1,"sampleRate":48000.0,"sourceStream":1e0}';
 const jsonHeaders={get:name=>name.toLowerCase()==='content-type'?'application/json; charset=utf-8':null};
 let nextGetReply={id:'playback',exists:true,path:'D:/fixture.json',revision:'precise-rev',config:JSON.parse(lossy),raw:lossy,validationError:null,validationErrorDetail:null,formDefaults:{pcmCapture:{},wasapiUpmix:{}}};
 let nextPutReply=null;
 const putRequests=[];
 globalThis.document={getElementById:el,createElement:tag=>new Element(tag),hidden:false};
 globalThis.window={addEventListener(){}};
 globalThis.setTimeout=(fn)=>0;
 globalThis.clearTimeout=()=>{};
 globalThis.fetch=async(url,options={})=>{
  const method=(options.method||'GET').toUpperCase();
  if(url==='/api/web/bootstrap')return {ok:true,status:200,headers:jsonHeaders,json:async()=>({token:'safe-tok',language:'en',control:false,pid:1,ownerPid:0,elevated:false,configs:['playback','backend']})};
  if(url==='/api/web/drivers')return {ok:true,status:200,headers:jsonHeaders,json:async()=>({drivers:[]})};
  if(url==='/api/web/endpoints')return {ok:true,status:200,headers:jsonHeaders,json:async()=>({endpoints:[]})};
  if(url==='/api/web/status')return {ok:true,status:200,headers:jsonHeaders,json:async()=>({control:false,fsa:{known:false,stale:true},backend:null})};
  if(url==='/api/web/presets')return {ok:true,status:200,headers:jsonHeaders,json:async()=>({presets:[],sessionRunning:false,activeRevision:null})};
  if(url==='/api/web/test-signal/status')return {ok:true,status:200,headers:jsonHeaders,json:async()=>({active:false,running:false,stopPending:false})};
  if(url==='/api/web/config/playback'&&method==='GET'){
   return {ok:true,status:200,headers:jsonHeaders,json:async()=>structuredClone(nextGetReply)};
  }
  if(url==='/api/web/config/playback'&&method==='PUT'){
   const body=JSON.parse(options.body);
   putRequests.push(body);
   const reply=nextPutReply??{id:'playback',exists:true,path:'D:/fixture.json',revision:'saved-rev-'+putRequests.length,config:body.config,raw:JSON.stringify(body.config),validationError:null,validationErrorDetail:null,formDefaults:{pcmCapture:{},wasapiUpmix:{}}};
   nextPutReply=null;
   return {ok:true,status:200,headers:jsonHeaders,json:async()=>structuredClone(reply)};
  }
  throw Error(`Unexpected safe-mode API ${method} ${url}`);
 };
 try{
  await import(new URL('./configuration.js',import.meta.url).href+`?lossless-safety=${Date.now()}`);
  // 1. Lossy raw number on initial GET enters repairError safe mode.
  assert.equal(el('save').disabled,true,'Save must be disabled in repairError safe mode');
  assert.equal(el('rawConfig').value,lossy,'Exact raw file preserved for repair');
  assert.equal(el('fullJsonDetails').open,true,'Full JSON disclosure opens automatically for repair');
  assert.match(el('result').textContent,/precision|无损/i);
  await el('configForm').listeners.submit({preventDefault(){}});
  assert.equal(putRequests.length,0,'Cannot save while in repairError safe mode');

  // 2. Applying lossy or duplicate-key JSON via #fromJson fails without clearing repairError.
  el('rawConfig').value='{"sourceStream":1.00000000000000001}';
  el('fromJson').onclick();
  assert.equal(el('save').disabled,true,'Lossy raw apply keeps Save disabled');
  assert.match(el('result').textContent,/precision|无损/i);
  el('rawConfig').value=dupRaw;
  el('fromJson').onclick();
  assert.equal(el('save').disabled,true,'Duplicate-key raw apply keeps Save disabled');
  assert.match(el('result').textContent,/duplicate|重复/i);
  await el('configForm').listeners.submit({preventDefault(){}});
  assert.equal(putRequests.length,0);

  // 3. Applying repaired JSON clears repairError and saves against the preserved revision.
  el('rawConfig').value=JSON.stringify(base);
  el('fromJson').onclick();
  assert.equal(el('save').disabled,false,'Valid repaired JSON re-enables Save');
  await el('configForm').listeners.submit({preventDefault(){}});
  assert.equal(putRequests.length,1);
  assert.equal(putRequests[0].revision,'precise-rev','Repaired save preserves original disk revision');

  // 4. Typing an imprecise number into a form input is rejected before PUT.
  const srcInput=el('fields').querySelectorAll('[data-path]').find(item=>item.dataset.path==='sourceStream');
  assert.ok(srcInput,'sourceStream field rendered');
  srcInput.value='1.00000000000000001';srcInput.listeners.input();
  await el('configForm').listeners.submit({preventDefault(){}});
  assert.equal(putRequests.length,1,'Imprecise form input blocked before PUT');
  assert.match(el('result').textContent,/precision|无损/i);

  // 5. Ordinary lossless raw config pretty-prints, stays disabled while clean, and enables once edited.
  nextGetReply={id:'playback',exists:true,path:'D:/fixture.json',revision:'ordinary-rev',config:JSON.parse(ordinary),raw:ordinary,validationError:null,validationErrorDetail:null,formDefaults:{pcmCapture:{},wasapiUpmix:{}}};
  await el('reload').onclick();
  assert.equal(el('save').disabled,true,'Clean ordinary lossless config keeps Save disabled until edited');
  assert.equal(el('rawConfig').value,JSON.stringify(JSON.parse(el('rawConfig').value),null,2),'Valid lossless config renders formatted JSON');
  const ordinarySrcInput=el('fields').querySelectorAll('[data-path]').find(item=>item.dataset.path==='sourceStream');
  ordinarySrcInput.value='1';ordinarySrcInput.listeners.input();
  assert.equal(el('save').disabled,false,'Edited ordinary lossless config enables Save');

  // 6. Post-save response with lossy raw enters safe mode immediately.
  nextPutReply={id:'playback',exists:true,path:'D:/fixture.json',revision:'post-save-rev',config:JSON.parse(lossy),raw:lossy,validationError:null,validationErrorDetail:null,formDefaults:{pcmCapture:{},wasapiUpmix:{}}};
  await el('configForm').listeners.submit({preventDefault(){}});
  assert.equal(putRequests.length,2);
  assert.equal(el('save').disabled,true,'Post-save lossy raw disables Save');
  assert.equal(el('rawConfig').value,lossy);

  // 7. Server-side DuplicateField response shows localized EN/ZH guidance and keeps raw text for repair.
  for(const [locale,pattern] of [['en',/duplicate/i],['zh',/重复/]]){
   setLanguage(locale);
   nextGetReply={id:'playback',exists:true,path:'D:/fixture.json',revision:'dup-rev',config:null,raw:dupRaw,validationError:'DuplicateField',validationErrorDetail:{code:'DuplicateField',field:null,expected:'Unique keys in every JSON object'},formDefaults:{pcmCapture:{},wasapiUpmix:{}}};
   await el('reload').onclick();
   assert.equal(el('save').disabled,true,`[${locale}] DuplicateField disables Save`);
   assert.equal(el('rawConfig').value,dupRaw,`[${locale}] DuplicateField preserves raw text`);
   assert.match(el('result').textContent,pattern,`[${locale}] DuplicateField shows localized guidance`);
   assert.ok(!el('result').textContent.includes('DuplicateField'),`[${locale}] DuplicateField guidance must not leak raw error code`);
  }
 }finally{
  setLanguage(previousLanguage);
  for(const [key,value]of Object.entries(prior))globalThis[key]=value;
 }
}
console.log('PASS configuration page lossless numeric repairError safe mode, DuplicateField EN/ZH guidance, and raw JSON duplicate-key/precision guards');

{
 // First-run guided setup checklist, inline output selector, ?setup=output redirect, and localStorage persistence.
 const previousLanguage=getLanguage();
 const priorLocation=globalThis.location;
 try{
  setLanguage('en');
  const setupStorage=new Map();
  const setupElements=new Map();
  const el=id=>{if(!setupElements.has(id))setupElements.set(id,new Element());return setupElements.get(id);};
  el('configForm').append(el('firstRunSetup'),el('fields'));
  el('savePresetInline').hidden=true;
  el('savePresetAs').setAttribute('aria-expanded','false');
  let setupPlayback={renderer:'roar',outputBackend:'asio',driver:'',master:1};
  let setupExists=false;
  let setupRevision='setup-rev-0';
  let setupBackend=null;
  const setupField=path=>el('fields').querySelector('[data-path="'+path+'"]');
  // A real disabled select ignores focus(), unlike the generic mock.
  const device=el('firstRunDevice');
  device.focus=()=>{if(!device.disabled)focusedElement=device;};
  const setupPuts=[];
  globalThis.localStorage={getItem:k=>setupStorage.has(k)?setupStorage.get(k):null,setItem:(k,v)=>setupStorage.set(k,String(v)),removeItem:k=>setupStorage.delete(k),clear:()=>setupStorage.clear()};
  globalThis.document={getElementById:el,createElement:tag=>new Element(tag),hidden:false};
  globalThis.window={addEventListener(){}};
  globalThis.location={search:'?setup=output'};
  globalThis.setTimeout=()=>1;
  globalThis.clearTimeout=()=>{};
  globalThis.fetch=async(url,options={})=>{
   if(url.endsWith('/bootstrap'))return {ok:true,status:200,json:async()=>({token:'setup-tok'})};
   if(url.endsWith('/drivers'))return {ok:true,status:200,json:async()=>({drivers:[{name:'Focusrite USB ASIO',driver:'asio:{focusrite}'},{name:'ASIO4ALL v2',driver:'asio:{asio4all}'}]})};
   if(url.endsWith('/endpoints'))return {ok:true,status:200,json:async()=>({endpoints:structuredClone(mockEndpoints)})};
   if(url.endsWith('/status'))return {ok:true,status:200,json:async()=>({fsa:{known:true,stale:false,message:'',endpoint:''},backend:setupBackend,activeConfigurationRevision:null,pendingConfigurationRevision:null,dspReloadError:null})};
   if(url.endsWith('/presets'))return {ok:true,status:200,json:async()=>({presets:[],sessionRunning:false,activeRevision:null})};
   if(url.endsWith('/config/playback')){
    if(options.method==='PUT'){
     const req=JSON.parse(options.body);
     setupPuts.push(req);
     setupPlayback=req.config;
     setupExists=true;
     setupRevision='setup-rev-'+setupPuts.length;
    }
    return {ok:true,status:200,json:async()=>({id:'playback',exists:setupExists,path:'D:/playback.json',revision:setupRevision,config:structuredClone(setupPlayback),formDefaults,validationError:null,validationErrorDetail:null})};
   }
   throw Error('Unexpected setup fixture URL '+url);
  };
  await import('./configuration.js?first-run-setup-test');

  // 1. Unconfigured first-run with ?setup=output shows checklist, notice, Setup needed status, and focuses device selector.
  assert.equal(el('firstRunSetup').hidden,false,'First-run setup checklist visible when playback.json is missing');
  assert.equal(el('firstRunRedirectNotice').hidden,false,'Redirect notice shown for ?setup=output');
  assert.equal(el('firstRunProgress').textContent,'1 of 3 complete');
  assert.equal(el('firstRunStep2').dataset.state,'active');
  assert.equal(el('firstRunSave').disabled,true,'Save output disabled before ASIO driver is selected');
  assert.equal(el('sessionFormat').textContent,'Setup needed · No output');
  assert.equal(el('statusDot').dataset.state,'setup');
  assert.equal(focusedElement,el('firstRunDevice'),'?setup=output focuses inline device selector');

  // 2. Inline output choices must preserve the headphone renderer and per-device rate drafts.
  setupField('renderer').value='binaural';
  setupField('renderer').listeners.change();
  setupField('sampleRate').value='96000';
  setupField('sampleRate').listeners.change();
  el('firstRunBackendWasapi').onclick();
  assert.equal(setupField('renderer').value,'binaural');
  assert.equal(setupField('sampleRate').value,'96000');
  el('firstRunDevice').value=mockEndpoints[0].id;
  el('firstRunDevice').listeners.change();
  assert.equal(setupField('wasapi.endpointId').value,mockEndpoints[0].id);
  setupField('sampleRate').value='44100';
  setupField('sampleRate').listeners.change();
  assert.equal(el('firstRunBackendWasapi').attrs['aria-pressed'],'true');
  assert.equal(el('firstRunSave').disabled,false,'WASAPI enables Save output immediately');

  // 3. Switching back to ASIO, picking a driver, and clicking Save output completes Step 2 and persists localStorage.
  el('firstRunBackendAsio').onclick();
  assert.equal(el('firstRunSave').disabled,true,'ASIO disables Save output while driver is empty');
  el('firstRunDevice').value='asio:{focusrite}';
  el('firstRunDevice').listeners.change();
  assert.equal(el('firstRunSave').disabled,false,'Selecting ASIO driver enables Save output');
  await el('firstRunSave').onclick();
  assert.equal(setupPuts.length,1,'Save output writes playback.json');
  assert.equal(setupPuts[0].config.driver,'asio:{focusrite}');
  assert.equal(setupPuts[0].config.renderer,'binaural');
  assert.equal(setupPuts[0].config.sampleRate,96000);
  assert.equal(setupPuts[0].config.binaural.decoder,'bimagls');
  assert.equal(setupPuts[0].config.binaural.nearFieldDvf,true);
  assert.equal(setupPuts[0].config.binaural.sofaFile,null);
  assert.equal(setupStorage.get('merula.config.firstRunComplete'),'1','Completion flag persisted in localStorage');
  assert.equal(el('firstRunStep2').dataset.state,'done');
  assert.equal(el('firstRunProgress').textContent,'2 of 3 complete');
  assert.equal(el('firstRunRedirectNotice').hidden,true);
  assert.notEqual(el('sessionFormat').textContent,'Setup needed · No output');
  assert.doesNotMatch(el('sessionFormat').textContent,/kHz/,'A saved rate is not a device reading');
  assert.equal(el('statusDot').dataset.state,'idle','Saving the first output clears setup immediately');

  // 4. Jump to test opens calibration disclosure.
  el('firstRunJumpTest').onclick();
  const calPanel=el('fields').querySelectorAll('[data-section="calibration"]')[0];
  assert.ok(calPanel&&calPanel.open,'Jump to test opens calibration panel');

  // 5. Dismiss hides checklist and persists dismissal flag.
  el('firstRunDismiss').onclick();
  assert.equal(el('firstRunSetup').hidden,true);
  assert.equal(setupStorage.get('merula.config.firstRunDismissed'),'1');

  // 6. Existing users with playback.json bypass checklist on reload without ?setup=output.
  globalThis.location={search:''};
  setupStorage.clear();
  setupExists=true;
  await import('./configuration.js?first-run-existing-user-test');
  assert.equal(el('firstRunSetup').hidden,true,'Existing users with playback.json bypass checklist');

  // 7. An incomplete output can coexist with a startup fault. Keep recovery visible.
  setupExists=false;
  setupBackend={sessionState:'faulted',fault:{category:'device_unavailable'}};
  await import('./configuration.js?first-run-fault-test');
  assert.equal(el('firstRunSetup').hidden,false);
  assert.equal(el('faultRecoveryBanner').hidden,false);
  assert.equal(el('statusDot').dataset.state,'error');
  assert.match(el('sessionFormat').textContent,/Faulted/);
 }finally{
  setLanguage(previousLanguage);
  globalThis.location=priorLocation;
  for(const [key,value]of Object.entries(prior))globalThis[key]=value;
 }
}
console.log('PASS configuration page First-Run Setup checklist, inline output selector, ?setup=output redirect, and localStorage persistence');

// Fault taxonomy localization, red status dot, and one-click recovery banner tests
{
 const previousLanguage=getLanguage();
 const prior={document:globalThis.document,window:globalThis.window,fetch:globalThis.fetch,setTimeout:globalThis.setTimeout,clearTimeout:globalThis.clearTimeout,setInterval:globalThis.setInterval,clearInterval:globalThis.clearInterval,localStorage:globalThis.localStorage};
 const localStore=new Map();
 const dom=new Map();
 const el=key=>{if(!dom.has(key))dom.set(key,new Element());return dom.get(key);};
 el('configForm').append(el('fields'));
 el('savePresetInline').hidden=true;
 el('savePresetAs').setAttribute('aria-expanded','false');
 el('faultRecoveryBanner').hidden=true;
 globalThis.localStorage={getItem:k=>localStore.has(k)?localStore.get(k):null,setItem:(k,v)=>localStore.set(k,String(v)),removeItem:k=>localStore.delete(k),clear:()=>localStore.clear()};
 globalThis.document={getElementById:el,createElement:tag=>new Element(tag),hidden:false};
 globalThis.window={addEventListener(){}};
 let scheduledPoll=null;
 globalThis.setTimeout=fn=>{scheduledPoll=fn;return 1;};
 globalThis.clearTimeout=()=>{};

 const base={version:1,renderer:'roar',outputBackend:'wasapi',outputLayout:'7.1.4',sampleRate:48000,wasapi:{endpointId:'{0.0.0.00000000}.{77b2c5f3-cf42-4d93-8770-8528e102135e}',mode:'shared',periodFrames:480},master:1};
 let mockSessionState='faulted';
 let mockFault={code:'HookActivationFailed',category:'hook_activation',summary:'Audio hook activation failed',detail:'hook-status.ini reported exit code 20',recoverable:true,logPath:'C:/Users/Test/Merula/session-1/observed/start-error.json',occurredAt:'2026-12-27T10:00:00Z'};
 let mockRecovery={available:true,canRecover:true,canOpenLog:true};
 let sessionFields={};
 let recoverMode='blocked';
 const recoverCalls=[];
 const openLogCalls=[];

 globalThis.fetch=async(url,options={})=>{
  if(url.endsWith('/bootstrap'))return {ok:true,status:200,json:async()=>({token:'fault-token',control:false,recoveryControl:true,fault:mockFault})};
  if(url.endsWith('/drivers'))return {ok:true,status:200,json:async()=>({drivers:[]})};
  if(url.endsWith('/endpoints'))return {ok:true,status:200,json:async()=>({endpoints:[{id:'{0.0.0.00000000}.{77b2c5f3-cf42-4d93-8770-8528e102135e}',name:'Speakers',isDefault:true}]})};
  if(url.endsWith('/presets'))return {ok:true,status:200,json:async()=>({presets:[],sessionRunning:false,activeRevision:'fault-rev'})};
  if(url.endsWith('/config/playback'))return {ok:true,status:200,json:async()=>({id:'playback',exists:true,path:'D:/fixture.json',revision:'fault-rev',config:structuredClone(base),raw:JSON.stringify(base),validationError:null,validationErrorDetail:null,formDefaults:{pcmCapture:{},wasapiUpmix:{}}})};
  if(url.endsWith('/status'))return {ok:true,status:200,json:async()=>({
   control:false,
   fsa:{known:true,stale:false,message:'',endpoint:'Speakers'},
   backend:{sessionState:mockSessionState,error:mockFault?'WasapiUnsupportedFormat':null,fault:mockFault,session:{endpoint:'Speakers',playback:structuredClone(base),...sessionFields}},
   fault:mockFault,
   recovery:mockRecovery,
   activeConfigurationRevision:null,
   pendingConfigurationRevision:null,
   dspReloadError:null
  })};
  if(url.endsWith('/session/open-log')&&options.method==='POST'){
   openLogCalls.push({token:options.headers?.['X-NSP-Token']});
   return {ok:true,status:200,json:async()=>({opened:true,logPath:mockFault.logPath})};
  }
  if(url.endsWith('/session/recover')&&options.method==='POST'){
   recoverCalls.push({token:options.headers?.['X-NSP-Token']});
   if(recoverMode==='blocked'){
    return {ok:false,status:409,json:async()=>({error:'StopEvidenceRequired',fault:mockFault})};
   }
   if(recoverMode==='desktop-only'){
    return {ok:false,status:403,json:async()=>({error:'DesktopControlRequired',recovered:false,requiresDesktopControl:true,fault:mockFault})};
   }
   mockSessionState='stopped';
   mockFault=null;
   mockRecovery={available:false,canRecover:false,canOpenLog:false};
   return {ok:true,status:200,json:async()=>({recovered:true,sessionState:'stopped'})};
  }
  throw Error(`Unexpected fault test fetch: ${url}`);
 };

 try{
  setLanguage('en');
  await import(new URL('./configuration.js',import.meta.url).href+`?fault-recovery=${Date.now()}`);

  // 1. Faulted state in EN: red status dot, localized session state, visible banner, no raw enum strings.
  assert.equal(el('statusDot').dataset.state,'error','statusDot must enter red error state during fault');
  assert.equal(el('sessionDetails').dataset.fault,'true','sessionDetails marks fault state');
  assert.equal(el('faultRecoveryBanner').hidden,false,'Fault Recovery banner is visible');
  assert.ok(el('sessionFormat').textContent.includes('Faulted'),'sessionFormat localizes faulted in EN');
  assert.ok(!el('sessionFormat').textContent.includes('faulted'),'sessionFormat must not leak raw faulted enum');
  assert.match(el('faultRecoveryTitle').textContent,/Session faulted.*Audio hook activation failed/);
  assert.ok(!el('faultRecoveryTitle').textContent.includes('hook_activation'),'Banner must not leak raw category');
  assert.equal(el('faultRecoverBtn').disabled,false);
  assert.equal(el('faultOpenLogBtn').disabled,false);

  // 2. Open Log sends authenticated POST with X-NSP-Token and reports log path.
  await el('faultOpenLogBtn').onclick();
  assert.equal(openLogCalls.length,1);
  assert.equal(openLogCalls[0].token,'fault-token');
  assert.ok(el('faultRecoveryFeedback').textContent.includes('start-error.json'));

  // 3. Blocked Stop & Recover (409 StopEvidenceRequired) shows localized reason and keeps Open Log enabled.
  await el('faultRecoverBtn').onclick();
  assert.equal(recoverCalls.length,1);
  assert.equal(recoverCalls[0].token,'fault-token');
  assert.equal(el('faultRecoveryBanner').hidden,false,'Banner remains visible when recovery is blocked');
  assert.match(el('faultRecoveryFeedback').textContent,/blocked/i);
  assert.ok(!el('faultRecoveryFeedback').textContent.includes('StopEvidenceRequired'),'Must not leak raw StopEvidenceRequired code');
  assert.equal(el('faultOpenLogBtn').disabled,false,'Open Log stays enabled when recovery is blocked');

  // The current structured error takes precedence over the legacy backend string.
  mockFault={...mockFault,category:'device_unavailable',code:'AsioSampleRateUnsupported'};
  await scheduledPoll();
  assert.match(el('runtime').textContent,/ASIO driver/);
  assert.doesNotMatch(el('runtime').textContent,/WASAPI could not open|AsioSampleRateUnsupported/);
  assert.equal(el('faultRecoveryBanner').hidden,false);

  // 4. recovery-required in ZH localizes both session state and banner without raw enums.
  setLanguage('zh');
  mockSessionState='recovery-required';
  mockFault={code:'RecoveryRequired',category:'recovery_required',summary:'Previous session requires recovery',detail:'unclosed prior session',recoverable:true,logPath:'C:/Users/Test/Merula/last-error.json',occurredAt:'2026-12-27T10:05:00Z'};
  await scheduledPoll();
  assert.equal(el('statusDot').dataset.state,'error');
  assert.ok(el('sessionFormat').textContent.includes('需要恢复'),'sessionFormat localizes recovery-required in ZH');
  assert.ok(!el('sessionFormat').textContent.includes('recovery-required'),'sessionFormat must not leak raw recovery-required');
  assert.match(el('faultRecoveryTitle').textContent,/需要恢复/);

  // 5. Successful Stop & Recover clears lock, hides banner, and clears red dot state.
  recoverMode='ok';
  await el('faultRecoverBtn').onclick();
  assert.equal(recoverCalls.length,2);
  assert.equal(el('faultRecoveryBanner').hidden,true,'Banner hides once session transitions to stopped');
  assert.equal(el('sessionDetails').dataset.fault,undefined,'sessionDetails fault attribute cleared');
  assert.notEqual(el('statusDot').dataset.state,'error','statusDot leaves error state after recovery');
  assert.ok(el('sessionFormat').textContent.includes('已停止'),'sessionFormat updates to stopped in ZH');

  // 6. De-elevated web host isolation (#202): requiresDesktopControl disables Stop & Recover, keeps Open Log enabled, and displays localized tray guidance.
  setLanguage('en');
  mockSessionState='faulted';
  mockFault={code:'AoipOutputFault',category:'aoip_output',summary:'AoIP output stream fault',detail:'transport failed',recoverable:true,logPath:'C:/Users/Test/Merula/backend.log',occurredAt:'2026-12-27T10:10:00Z'};
  mockRecovery={available:true,canRecover:false,requiresDesktopControl:true,canOpenLog:true};
  await scheduledPoll();
  assert.equal(el('faultRecoveryBanner').hidden,false,'Banner is visible for de-elevated web host fault');
  assert.equal(el('faultRecoverBtn').disabled,true,'Stop & Recover is disabled when desktop control is required');
  assert.equal(el('faultOpenLogBtn').disabled,false,'Open Log remains enabled when desktop control is required');
  assert.match(el('faultRecoveryFeedback').textContent,/tray icon/i,'Displays EN desktop tray guidance');
  assert.ok(!el('faultRecoveryFeedback').textContent.includes('DesktopControlRequired'),'Must not leak raw DesktopControlRequired code');

  recoverMode='desktop-only';
  await el('faultRecoverBtn').onclick();
  assert.equal(recoverCalls.length,3);
  assert.match(el('faultRecoveryFeedback').textContent,/desktop tray/i,'403 DesktopControlRequired renders localized blocked reason');
  assert.ok(!el('faultRecoveryFeedback').textContent.includes('DesktopControlRequired'),'403 feedback must not leak raw DesktopControlRequired');

  setLanguage('zh');
  mockFault={code:'AoipOutputFault',category:'aoip_output',summary:'AoIP output stream fault',detail:'transport failed',recoverable:true,logPath:'C:/Users/Test/Merula/backend.log',occurredAt:'2026-12-27T10:11:00Z'};
  await scheduledPoll();
  assert.match(el('faultRecoveryFeedback').textContent,/托盘/,'Displays ZH desktop tray guidance');

  // 7. Fault descriptions must never direct people to a disabled recovery button.
  const bannerCopy=()=>['faultRecoveryTitle','faultRecoveryDetail','faultRecoveryFeedback'].map(id=>el(id).textContent).join(' ');
  for(const language of ['en','zh']){
   setLanguage(language);
   sessionFields={};
   const zh=language==='zh';
   const action=zh?/停止并恢复/:/stop (?:&|and) recover/i;
   const logMenu=zh?/高级.*查看日志/:/Advanced.*View log/i;
   const tray=zh?/托盘/:/tray icon/i;
   for(const category of ['hook_activation','aoip_output','device_unavailable','config_invalid','stop_timeout','unclean_exit','recovery_required','launch_failed','process_lock','unknown']){
    mockFault={category,code:'FixtureFault',recoverable:category!=='process_lock'};
    for(const [canRecover,requiresDesktopControl] of [[false,false],[false,true],[true,true]]){
     mockRecovery={available:true,canRecover,requiresDesktopControl,canOpenLog:false};
     await scheduledPoll();
     assert.equal(el('faultRecoverBtn').disabled,true,category);
     assert.equal(el('faultOpenLogBtn').disabled,true,category);
     assert.doesNotMatch(bannerCopy(),action,category);
     assert.doesNotMatch(bannerCopy(),/PID|config\.fault\./,category);
     assert.match(bannerCopy(),requiresDesktopControl&&mockFault.recoverable?tray:logMenu,category);
    }
   }

   // Only the session host's explicit numeric zero merits the unregistered-PID message.
   mockFault={category:'launch_failed',code:'LaunchFailed',recoverable:true};
   mockRecovery={available:true,canRecover:false,requiresDesktopControl:true,canOpenLog:false};
   for(const orchestratorPid of [undefined,null,false,'0',1234]){
    sessionFields=orchestratorPid===undefined?{}:{orchestratorPid};
    await scheduledPoll();
    assert.doesNotMatch(bannerCopy(),/PID|安装包|installation package/i);
    assert.match(bannerCopy(),tray);
   }
   sessionFields={orchestratorPid:0};
   await scheduledPoll();
   assert.match(bannerCopy(),zh?/宿主.*PID.*未登记/:/host.*PID.*not registered/i);
   assert.match(bannerCopy(),zh?/无法.*确认.*停止/:/does not confirm.*stopped/i);
   assert.match(bannerCopy(),zh?/安装包.*桌面日志/:/installation package.*desktop log/i);
   assert.match(bannerCopy(),logMenu);
   assert.match(bannerCopy(),zh?/不要反复.*停止.*删除.*锁/:/do not.*repeatedly.*stop.*delete.*lock/i);
   assert.doesNotMatch(bannerCopy(),action);
   assert.equal(el('faultRecoverBtn').disabled,true);
   assert.equal(el('faultOpenLogBtn').disabled,true);

   // A missing installation needs repair, even if the host PID also reads zero.
   mockFault={category:'installation_incomplete',code:'MissingRuntimeDependency',recoverable:false};
   await scheduledPoll();
   assert.match(el('faultRecoveryTitle').textContent,zh?/安装不完整/:/installation.*incomplete/i);
   assert.match(el('faultRecoveryDetail').textContent,zh?/修复安装.*重试/:/repair.*installation.*try again/i);
   assert.match(el('faultRecoveryDetail').textContent,zh?/文件.*权限/:/file permissions/i);
   assert.doesNotMatch(bannerCopy(),/recover|stop merula|PID|恢复|停止|installation_incomplete/i);
   assert.equal(el('faultRecoverBtn').disabled,true);
   assert.match(el('runtime').textContent,zh?/安装不完整/:/installation.*incomplete/i);

   for(const code of ['LsacFilterInvalid','LsacFilterUnavailable']){
    mockFault={category:'config_invalid',code,recoverable:true};
    await scheduledPoll();
    assert.match(el('faultRecoveryDetail').textContent,code==='LsacFilterInvalid'?/NSPNBF01.*WAV/:zh?/读取权限/:/read permissions/);
    assert.doesNotMatch(bannerCopy(),/LsacFilter|PID/);
    assert.equal(el('faultRecoverBtn').disabled,true);
   }

   // Keep the generic web recovery path for eligible faults. A different
   // category with the same PID must never inherit the launch guidance.
   mockFault={category:'device_unavailable',code:'NoAudioHost',recoverable:true};
   mockRecovery={available:true,canRecover:true,canOpenLog:true};
   await scheduledPoll();
   assert.equal(el('faultRecoverBtn').disabled,false);
   assert.match(bannerCopy(),action);
   assert.doesNotMatch(bannerCopy(),/PID|安装包|installation package/i);
  }
  assert.equal(recoverCalls.length,3,'Rendering or polling a fault must never request recovery');
  assert.equal(openLogCalls.length,1,'Rendering or polling a fault must never open a log');
 }finally{
  setLanguage(previousLanguage);
  for(const [key,value]of Object.entries(prior))globalThis[key]=value;
 }
}
console.log('PASS configuration page fault taxonomy localization, red status dot, and one-click recovery banner');

// Cold-start exponential backoff (1s -> 2s -> 4s -> 8s -> 15s cap), hidden-tab pause & visibilitychange reset,
// deduplicated offline UI, hidden #runtimeRawDetails, automatic recovery into poll(), and mid-session disconnect guard.
{
 const previousLanguage=getLanguage();
 setLanguage('en');
 const els=new Map();
 const el=id=>{if(!els.has(id))els.set(id,new Element());return els.get(id);};
 el('configForm').append(el('reconnectBanner'),el('fields'));
 el('runtimeRawDetails').hidden=true;
 el('reconnectBanner').hidden=true;
 const docListeners={};
 const timers=[];
 let timerIdSeq=0;
 let hostUp=false;
 let statusCalls=0;
 let bootstrapCalls=0;
 let configGetCalls=0;
 let writeCalls=0;
 const dspApplyCalls=[];
 let serverToken='tok-auto-1';
 let rev='auto-rev-1';
 let cfg={
  renderer:'roar',mode:'olr',outputBackend:'asio',outputLayout:'7.1.4',sourcePolicy:'fixed',sourceStream:0,
  bridgeDll:'D:/bridge.dll',asioDll:'D:/asio.dll',rendererDll:'D:/lira.dll',driver:'asio:{fixture}',
  channelOrder:'olr',sampleRate:48000,master:1,bufferFrames:128,clockSync:true,prebufferFrames:384,drainTimeoutMs:200,
  mediaFoundation:{enabled:false},positionMapping:{mode:'scaled',reference:1},
  recording:{rawStreamStats:false,pcm:false,telemetrySnapshots:false},
  outputProcessing:{bypass:false,trim:Array(12).fill(1),delayFrames:Array(12).fill(0),limiter:{enabled:true,ceiling:0.99,releaseMs:50,lookaheadFrames:48}},
  routing:{physicalChannels:Array.from({length:12},(_,i)=>i)}
 };
 const presetEntries=[{name:'Studio',revision:'preset-studio',modifiedMs:1,active:false,liveCompatible:true,valid:true}];
 const jsonHeaders={get:name=>name.toLowerCase()==='content-type'?'application/json; charset=utf-8':null};
 globalThis.document={
  getElementById:el,
  createElement:tag=>new Element(tag),
  hidden:false,
  addEventListener(type,fn){(docListeners[type]??=[]).push(fn);},
  dispatch(type){for(const fn of docListeners[type]??[])fn();}
 };
 globalThis.window={addEventListener(){}};
 answerDialog=()=>true;
 globalThis.setTimeout=(fn,delay=0)=>{const id=++timerIdSeq;timers.push({id,fn,delay,cleared:false});return id;};
 globalThis.clearTimeout=id=>{const t=timers.find(item=>item.id===id);if(t)t.cleared=true;};
 let reconnectIntervalSeq=0;
 globalThis.setInterval=()=>++reconnectIntervalSeq;
 globalThis.clearInterval=()=>{};
 const latestActiveTimer=()=>[...timers].reverse().find(t=>!t.cleared)??null;
 globalThis.fetch=async(url,options={})=>{
  if(!hostUp)throw new TypeError('Failed to fetch');
  const method=options.method??'GET';
  if(url.endsWith('/bootstrap')){bootstrapCalls++;return {ok:true,status:200,headers:jsonHeaders,json:async()=>({token:serverToken})};}
  if(url.endsWith('/drivers'))return {ok:true,status:200,headers:jsonHeaders,json:async()=>({drivers:[{name:'Fixture driver',driver:'asio:{fixture}'}]})};
  if(url.endsWith('/endpoints'))return {ok:true,status:200,headers:jsonHeaders,json:async()=>({endpoints:[]})};
  if(url.endsWith('/config/playback')&&method==='GET'){configGetCalls++;return {ok:true,status:200,headers:jsonHeaders,json:async()=>({id:'playback',exists:true,path:'D:/fixture.json',revision:rev,config:structuredClone(cfg),formDefaults})};}
  if(url.endsWith('/config/backend')&&method==='GET'){configGetCalls++;return {ok:true,status:200,headers:jsonHeaders,json:async()=>({id:'backend',exists:true,path:'D:/backend.json',revision:'backend-rev-1',config:{version:1,spatialFormat:'WindowsSonic',fullTiming:false},formDefaults})};}
  if(url.endsWith('/presets')&&method==='GET')return {ok:true,status:200,headers:jsonHeaders,json:async()=>({presets:structuredClone(presetEntries),sessionRunning:true,activeRevision:rev})};
  if(url.endsWith('/status')){
   statusCalls++;
   return {ok:true,status:200,headers:jsonHeaders,json:async()=>({
    fsa:{known:true,stale:false,message:'ok',endpoint:'ep'},
    backend:{sessionState:'running',config:{version:1,spatialFormat:'WindowsSonic',fullTiming:false},session:{endpoint:'ep',playback:structuredClone(cfg)}},
    activeConfigurationRevision:rev,pendingConfigurationRevision:null,dspReloadError:null
   })};
  }
  writeCalls++;
  if((options.headers?.['X-NSP-Token']??'')!==serverToken)return {ok:false,status:403,headers:jsonHeaders,json:async()=>({error:'WriteAuthorizationRequired'})};
  if(url.endsWith('/dsp/apply')&&method==='POST'){
   const body=JSON.parse(options.body);
   dspApplyCalls.push({token:options.headers?.['X-NSP-Token']??'',body});
   if(body.persist!==false&&body.config){cfg=body.config;rev='auto-rev-live-'+writeCalls;}
   return {ok:true,status:200,headers:jsonHeaders,json:async()=>({id:'playback',exists:true,path:'D:/fixture.json',revision:rev,config:structuredClone(cfg),appliedLive:true,activeConfigurationRevision:rev,formDefaults})};
  }
  if(url.endsWith('/config/playback')&&method==='PUT'){
   const body=JSON.parse(options.body);
   cfg=body.config;
   rev='auto-rev-put-'+writeCalls;
   return {ok:true,status:200,headers:jsonHeaders,json:async()=>({id:'playback',exists:true,path:'D:/fixture.json',revision:rev,config:structuredClone(cfg),formDefaults})};
  }
  throw Error(`Unexpected API ${method} ${url}`);
 };
 try{
  await import(new URL('./configuration.js',import.meta.url).href+`?reconnect-guard=${Date.now()}`);
  // 1. Deduplicated offline UI and hidden #runtimeRawDetails on cold-start failure.
  assert.equal(el('result').textContent,'','Cold-start offline leaves #result empty (no duplicate error text)');
  assert.equal(el('runtimeRawDetails').hidden,true,'#runtimeRawDetails is hidden while cold-start offline');
  assert.equal(el('reconnectBanner').hidden,true,'#reconnectBanner stays hidden during cold-start offline card');
  assert.equal(statusCalls,0,'poll() has not started during cold-start offline');
  const statusText=()=>el('fields').querySelectorAll('p').find(p=>p.id==='offlineBackoffStatus')?.textContent??'';
  assert.match(statusText(),/retrying in 1s \(attempt 1\)/,'Recovery card shows live backoff countdown');

  // 2. Exponential backoff sequence: 1000 -> 2000 -> 4000 -> 8000 -> 15000 -> 15000 cap.
  const expectedDelays=[1000,2000,4000,8000,15000,15000];
  for(let i=0;i<expectedDelays.length;i++){
   const t=latestActiveTimer();
   assert.ok(t,`Backoff timer scheduled for attempt ${i+1}`);
   assert.equal(t.delay,expectedDelays[i],`Backoff delay #${i+1} is ${expectedDelays[i]}ms`);
   if(i<expectedDelays.length-1){
    t.cleared=true;
    await t.fn();
   }
  }

  // 3. Manual Retry connection resets backoff back to 1000ms.
  const retryBtn=el('fields').querySelectorAll('button').find(b=>b.id==='retryBootstrap');
  assert.ok(retryBtn,'Retry connection button exists');
  await retryBtn.onclick();
  assert.equal(latestActiveTimer().delay,1000,'Manual Retry connection resets backoff to 1000ms');

  // 4. Hidden tab pauses backoff; returning to tab resets and retries immediately.
  globalThis.document.hidden=true;
  globalThis.document.dispatch('visibilitychange');
  assert.equal(latestActiveTimer(),null,'Hiding tab cancels pending cold-start retry timer');
  assert.match(statusText(),/paused while tab is hidden/i,'Offline card reports paused status when tab is hidden');

  // Bring host online and unhide tab -> automatic recovery into poll().
  hostUp=true;
  globalThis.document.hidden=false;
  globalThis.document.dispatch('visibilitychange');
  await new Promise(r=>setImmediate(r));
  await new Promise(r=>setImmediate(r));
  assert.ok(el('fields').querySelectorAll('[data-path]').some(item=>item.dataset.path==='outputBackend'),'Returning to tab auto-recovers configuration form');
  assert.ok(statusCalls>=1,'Auto-recovery transitions into poll()');
  assert.equal(el('runtimeRawDetails').hidden,false,'#runtimeRawDetails is shown once host is connected and runtime payload exists');
  assert.equal(el('reconnectBanner').hidden,true,'#reconnectBanner stays hidden while connected');

  // 5. Mid-session disconnect: show reconnect banner, hide #runtimeRawDetails, lock all write controls, preserve unsaved edits.
  const find=path=>el('fields').querySelectorAll('[data-path]').find(item=>item.dataset.path===path);
  el('fields').querySelectorAll('button').find(item=>item.dataset.unitToggle==='gain'&&item.dataset.unitValue==='linear').onclick();
  find('master').value='0.55';
  find('master').listeners.input();
  assert.equal(el('dirtyState').dataset.tone,'dirty','Local edit marks form dirty');
  el('runtimeRawDetails').open=true;

  hostUp=false;
  const pollTimer1=latestActiveTimer();
  assert.ok(pollTimer1,'Poll timer scheduled');
  pollTimer1.cleared=true;
  await pollTimer1.fn();

  assert.equal(el('reconnectBanner').hidden,false,'#reconnectBanner appears on mid-session disconnect');
  assert.match(el('reconnectBannerStatus').textContent,/preserved locally/i,'Reconnect banner explains unsaved edits are preserved');
  assert.equal(el('runtimeRawDetails').hidden,true,'#runtimeRawDetails hides on mid-session disconnect');
  assert.equal(el('runtimeRawDetails').open,false,'#runtimeRawDetails collapses on mid-session disconnect');
  assert.equal(find('master').value,'0.55','Unsaved form value preserved across mid-session disconnect');
  assert.equal(el('dirtyState').dataset.tone,'dirty','Dirty state preserved across mid-session disconnect');
  assert.equal(el('save').disabled,true,'#save disabled while disconnected');
  assert.equal(el('reload').disabled,true,'#reload disabled while disconnected');
  assert.equal(el('playbackTab').disabled,true,'#playbackTab disabled while disconnected');
  assert.equal(el('backendTab').disabled,true,'#backendTab disabled while disconnected');
  assert.equal(el('applyPreset').disabled,true,'#applyPreset disabled while disconnected');
  assert.equal(el('abTogglePreset').disabled,true,'#abTogglePreset disabled while disconnected');
  assert.equal(el('savePresetAs').disabled,true,'#savePresetAs disabled while disconnected');
  assert.equal(el('confirmSavePreset').disabled,true,'#confirmSavePreset disabled while disconnected');
  assert.equal(el('overwritePreset').disabled,true,'#overwritePreset disabled while disconnected');
  assert.equal(el('importPreset').disabled,true,'#importPreset disabled while disconnected');
  assert.equal(el('deletePreset').disabled,true,'#deletePreset disabled while disconnected');
  const rowTestBtn=el('fields').querySelectorAll('button').find(b=>b.className==='row-test-btn');
  assert.ok(rowTestBtn,'Test signal row button rendered');
  assert.equal(rowTestBtn.disabled,true,'Test signal row button disabled while disconnected');
  const waveBtn=el('fields').querySelectorAll('button').find(b=>b.className==='test-signal-wave-btn');
  assert.ok(waveBtn,'Test signal waveform button rendered');
  assert.equal(waveBtn.disabled,true,'Test signal waveform button disabled while disconnected');

  // Programmatic tab clicks while disconnected must not issue config GETs or pollute #result.
  const configGetsBeforeBlocked=configGetCalls;
  const resultBeforeTabClick=el('result').textContent;
  const resultErrorBeforeTabClick=el('result').dataset.error;
  await el('playbackTab').onclick();
  await el('backendTab').onclick();
  assert.equal(configGetCalls,configGetsBeforeBlocked,'Disconnected tab clicks do not issue GET /api/web/config/...');
  assert.equal(el('result').textContent,resultBeforeTabClick,'Disconnected tab clicks do not pollute #result');
  assert.equal(el('result').dataset.error,resultErrorBeforeTabClick,'Disconnected tab clicks do not change #result error state');

  // Queuing solo sync while disconnected must not issue dsp/apply before token refresh.
  const soloBtn=el('fields').querySelectorAll('button').find(b=>b.dataset?.calToggle==='solo');
  assert.ok(soloBtn,'Solo toggle button rendered');
  const dspAppliesBeforeSolo=dspApplyCalls.length;
  soloBtn.onclick();
  await new Promise(r=>setImmediate(r));
  assert.equal(dspApplyCalls.length,dspAppliesBeforeSolo,'Disconnected solo toggle queues sync without issuing POST /api/web/dsp/apply');

  // Programmatic write attempts while disconnected must be blocked without issuing HTTP writes.
  const writesBeforeBlocked=writeCalls;
  await el('configForm').listeners.submit({preventDefault(){}});
  await el('save').onclick();
  assert.equal(writeCalls,writesBeforeBlocked,'Disconnected write attempts do not call fetch');

  // 6. Restart host with rotated token and click Retry now -> refreshes token, hides banner, restores controls, flushes queued solo sync, and saves unsaved edit.
  serverToken='tok-auto-2';
  hostUp=true;
  const bootstrapBeforeRecover=bootstrapCalls;
  await el('retryNow').onclick();
  await new Promise(r=>setImmediate(r));
  assert.equal(bootstrapCalls,bootstrapBeforeRecover+1,'Retry now refreshes write token via /api/web/bootstrap');
  assert.equal(dspApplyCalls.length,dspAppliesBeforeSolo+1,'Queued solo sync flushes automatically after token refresh');
  assert.equal(dspApplyCalls[0].token,'tok-auto-2','Flushed solo sync uses refreshed write token');
  assert.equal(dspApplyCalls[0].body.persist,false,'Flushed solo sync remains transient (persist:false)');
  assert.equal(dspApplyCalls[0].body.solo?.[0],true,'Flushed solo sync carries queued channel mask');
  assert.equal(el('reconnectBanner').hidden,true,'#reconnectBanner hides after reconnect');
  assert.equal(el('runtimeRawDetails').hidden,false,'#runtimeRawDetails restored after reconnect');
  assert.equal(el('save').disabled,false,'#save re-enabled after reconnect');
  assert.equal(el('reload').disabled,false,'#reload re-enabled after reconnect');
  assert.equal(el('playbackTab').disabled,false,'#playbackTab re-enabled after reconnect');
  assert.equal(el('backendTab').disabled,false,'#backendTab re-enabled after reconnect');
  assert.equal(el('applyPreset').disabled,false,'#applyPreset re-enabled after reconnect');
  assert.equal(el('savePresetAs').disabled,false,'#savePresetAs re-enabled after reconnect');
  assert.equal(rowTestBtn.disabled,false,'Test signal row button re-enabled after reconnect');
  assert.equal(find('master').value,'0.55','Unsaved edit still intact after reconnect');

  await el('configForm').listeners.submit({preventDefault(){}});
  assert.equal(cfg.master,0.55,'Saving preserved edit succeeds immediately with refreshed token');
 }finally{
  setLanguage(previousLanguage);
  for(const [key,value]of Object.entries(prior))globalThis[key]=value;
 }
}
console.log('PASS cold-start exponential backoff, deduplicated offline UI, hidden #runtimeRawDetails, and mid-session disconnect guard');

// Dedicated contract test for single context-aware save bar, concurrent save warning, Chinese manual-save restart guidance, and preset overwrite confirmation.
{
 const previousLanguage=getLanguage();
 setLanguage('en');
 const map=new Map();
 const el=id=>{if(!map.has(id))map.set(id,new Element());return map.get(id);};
 el('configForm').append(el('fields'));
 el('savePresetInline').hidden=true;
 el('savePresetAs').setAttribute('aria-expanded','false');
 let nextTimer=null,tSeq=0;
 const timers=new Map();
 const jsonHeaders={get:k=>k.toLowerCase()==='content-type'?'application/json':null};
 let curRev='rev-42';
 let activeRev='rev-42';
 let curSessionState='running';
 let putCalls=0,dspCalls=0,presetPutCalls=0;
 let holdNextPut=null;
 let cfg={
  renderer:'roar',mode:'olr',outputBackend:'asio',outputLayout:'7.1.4',sourcePolicy:'fixed',sourceStream:0,
  bridgeDll:'D:/bridge.dll',asioDll:'D:/asio.dll',rendererDll:'D:/lira.dll',driver:'asio:{fixture}',
  sampleRate:48000,bufferFrames:256,clockSync:false,prebufferFrames:512,drainTimeoutMs:200,master:1,
  mediaFoundation:{enabled:false},positionMapping:{mode:'scaled',reference:1},
  recording:{rawStreamStats:false,pcm:false,telemetrySnapshots:false},
  outputProcessing:{bypass:false,trim:Array(12).fill(1),delayFrames:Array(12).fill(0),limiter:{enabled:false,ceiling:1,releaseMs:50,lookaheadFrames:0}}
 };
 let backendCfg={version:1,spatialFormat:'WindowsSonic',fullTiming:false};
 const priorConfirm=answerDialog;
 globalThis.document={getElementById:el,createElement:tag=>new Element(tag),hidden:false};
 globalThis.window={addEventListener(){}};
 globalThis.setTimeout=(fn,delay=0)=>{const tid=++tSeq;timers.set(tid,{fn,delay});nextTimer=()=>{timers.delete(tid);return fn();};return tid;};
 globalThis.clearTimeout=tid=>{timers.delete(tid);};
 globalThis.fetch=async(url,options={})=>{
  const method=(options.method??'GET').toUpperCase();
  if(url.endsWith('/bootstrap'))return {ok:true,status:200,headers:jsonHeaders,json:async()=>({token:'tok-savebar'})};
  if(url.endsWith('/drivers'))return {ok:true,status:200,headers:jsonHeaders,json:async()=>({drivers:[{name:'Fixture ASIO',driver:'asio:{fixture}'}]})};
  if(url.endsWith('/endpoints'))return {ok:true,status:200,headers:jsonHeaders,json:async()=>({endpoints:[]})};
  if(url.endsWith('/status'))return {ok:true,status:200,headers:jsonHeaders,json:async()=>({
   fsa:{known:true,stale:false,message:'ok',endpoint:'ep'},
   backend:{sessionState:curSessionState,config:structuredClone(backendCfg),session:{endpoint:'ep',playback:structuredClone(cfg)}},
   activeConfigurationRevision:activeRev,pendingConfigurationRevision:null,dspReloadError:null
  })};
  if(url.endsWith('/presets')&&method==='GET')return {ok:true,status:200,headers:jsonHeaders,json:async()=>({presets:[{name:'Studio Reference',active:true,valid:true,liveCompatible:true}]})};
  if(url.includes('/presets/')&&method==='PUT'){
   presetPutCalls++;
   const body=JSON.parse(options.body);
   return {ok:true,status:200,headers:jsonHeaders,json:async()=>({name:'Studio Reference',config:body.config})};
  }
  if(url.endsWith('/config/playback')&&method==='GET')return {ok:true,status:200,headers:jsonHeaders,json:async()=>({id:'playback',exists:true,path:'D:/playback.json',revision:curRev,config:structuredClone(cfg),raw:JSON.stringify(cfg),validationError:null,validationErrorDetail:null,formDefaults:{pcmCapture:{},wasapiUpmix:{}}})};
  if(url.endsWith('/config/backend')&&method==='GET')return {ok:true,status:200,headers:jsonHeaders,json:async()=>({id:'backend',exists:true,path:'D:/backend.json',revision:'backend-rev-1',config:structuredClone(backendCfg),raw:JSON.stringify(backendCfg),validationError:null,validationErrorDetail:null})};
  if(url.endsWith('/dsp/apply')&&method==='POST'){
   dspCalls++;
   const body=JSON.parse(options.body);
   cfg=body.config;
   curRev='rev-live-'+dspCalls;
   activeRev=curRev;
   return {ok:true,status:200,headers:jsonHeaders,json:async()=>({id:'playback',exists:true,path:'D:/playback.json',revision:curRev,config:structuredClone(cfg),appliedLive:true,pendingLive:false,activeConfigurationRevision:activeRev})};
  }
  if(url.endsWith('/config/playback')&&method==='PUT'){
   putCalls++;
   const body=JSON.parse(options.body);
   if(holdNextPut){const gate=holdNextPut;holdNextPut=null;await gate;}
   cfg=body.config;
   curRev='rev-put-'+putCalls;
   return {ok:true,status:200,headers:jsonHeaders,json:async()=>({id:'playback',exists:true,path:'D:/playback.json',revision:curRev,config:structuredClone(cfg)})};
  }
  if(url.endsWith('/config/backend')&&method==='PUT'){
   putCalls++;
   const body=JSON.parse(options.body);
   backendCfg=body.config;
   return {ok:true,status:200,headers:jsonHeaders,json:async()=>({id:'backend',exists:true,path:'D:/backend.json',revision:'backend-rev-2',config:structuredClone(backendCfg)})};
  }
  throw Error(`Unexpected savebar API ${method} ${url}`);
 };
 try{
  await import(new URL('./configuration.js',import.meta.url).href+`?context-savebar=${Date.now()}`);
  const byPath=p=>el('fields').querySelectorAll('[data-path]').find(n=>n.dataset.path===p);

  // 1. Clean form disables primary save button on both Playback and DSP and Backend defaults.
  assert.equal(el('save').disabled,true,'Clean Playback and DSP form disables #save');
  assert.equal(el('save').textContent,'Apply Live');
  await el('backendTab').onclick();
  assert.equal(el('save').disabled,true,'Clean Backend defaults form disables #save');
  assert.equal(el('save').textContent,'Save for Next Restart');
  await el('playbackTab').onclick();
  assert.equal(el('save').disabled,true,'Returning to clean Playback and DSP keeps #save disabled');

  // 2. Live DSP edit during running session enables Apply Live and posts via POST dsp/apply.
  byPath('master').value='-3';byPath('master').listeners.input();
  assert.equal(el('save').disabled,false,'Dirty live DSP field enables #save');
  assert.equal(el('save').textContent,'Apply Live');
  await el('save').onclick();
  assert.equal(dspCalls,1,'Apply Live invokes POST dsp/apply');
  assert.equal(el('save').disabled,true,'#save returns to disabled after live apply');

  // 3. Structural edit during running session switches to Save for Next Restart with inline notice and saves via PUT config/playback.
  byPath('outputLayout').value='5.1';byPath('outputLayout').listeners.change();
  assert.equal(el('save').disabled,false,'Structural edit enables #save');
  assert.equal(el('save').textContent,'Save for Next Restart');
  assert.equal(el('save').attrs.title,undefined,'Structural reason must not rely on hover-only title');
  assert.equal(el('dirtyState').dataset.tone,'warn');
  assert.equal(el('dirtyState').textContent,'Structural changes apply on next session restart');
  await el('save').onclick();
  assert.equal(putCalls,1,'Save for Next Restart invokes PUT config/playback');
  assert.equal(el('save').disabled,true,'#save returns to disabled after manual save');
  assert.equal(el('dirtyState').textContent,'Saved. Restart the session to apply.');

  // 4. Manual save in Chinese displays localized restart instruction equivalent to English.
  setLanguage('zh');
  byPath('sampleRate').value='96000';byPath('sampleRate').listeners.input();byPath('sampleRate').listeners.change();
  assert.equal(el('save').textContent,'保存供下次重启');
  assert.equal(el('dirtyState').textContent,'结构性变更将在下次重启会话后生效');
  await el('save').onclick();
  assert.equal(putCalls,2);
  assert.equal(el('dirtyState').textContent,'已保存，请重启会话以应用更改。','Chinese manual save instructs user to restart session');

  // 5. Concurrent session/revision change during in-flight saveConfig() displays warning notice and schedules a status poll.
  setLanguage('en');
  byPath('sampleRate').value='48000';byPath('sampleRate').listeners.input();byPath('sampleRate').listeners.change();
  let releasePutGate;
  holdNextPut=new Promise(resolve=>{releasePutGate=resolve;});
  const inFlightSave=el('save').onclick();
  // Background poll observes a different active session revision while PUT is in flight.
  activeRev='rev-external-99';
  await nextTimer();
  timers.clear();
  releasePutGate();
  await inFlightSave;
  assert.equal(timers.size,1,'Concurrent save schedules a status refresh poll');
  assert.equal(el('dirtyState').dataset.tone,'warn','Concurrent save sets warning tone on #dirtyState');
  assert.match(el('dirtyState').textContent,/Session state changed while saving/i);
  assert.equal(el('result').dataset.tone,'warn','Concurrent save sets warning tone on #result');
  assert.match(el('result').textContent,/Session state or active revision changed while saving/i);

  // 6. Preset Overwrite opens #confirmAction with selected preset name, cancels on dismiss, overwrites on accept.
  let promptSeen='';
  answerDialog=text=>{promptSeen=text;return false;};
  const putsBeforeDismiss=presetPutCalls;
  await el('overwritePreset').onclick();
  assert.ok(promptSeen.includes('Studio Reference'),'Overwrite confirmation includes selected preset name');
  assert.equal(presetPutCalls,putsBeforeDismiss,'Dismissing overwrite dialog cancels PUT presets/<name>');
  answerDialog=text=>{promptSeen=text;return true;};
  await el('overwritePreset').onclick();
  assert.equal(presetPutCalls,putsBeforeDismiss+1,'Accepting overwrite dialog calls PUT presets/<name>');

  // 7. configForm submit aligns with #save / Ctrl+S: respects clean-state disabled guard, settles focused numeric inputs, and delegates to applyLive or saveConfig.
  activeRev=curRev;
  await nextTimer();
  await el('reload').onclick();
  const putsBeforeSubmit=putCalls,dspBeforeSubmit=dspCalls;
  await el('configForm').listeners.submit({preventDefault(){}});
  assert.equal(putCalls,putsBeforeSubmit,'Clean form submit does not send PUT');
  assert.equal(dspCalls,dspBeforeSubmit,'Clean form submit does not send POST dsp/apply');
  const masterInput=byPath('master');
  masterInput.value='0.5';masterInput.listeners.input();
  await el('configForm').listeners.submit({preventDefault(){}});
  assert.equal(dspCalls,dspBeforeSubmit+1,'Running-session live-applicable submit delegates to applyLive');
  assert.equal(putCalls,putsBeforeSubmit,'Running-session live-applicable submit does not bypass applyLive with PUT');
  const trimInput=byPath('outputProcessing.trim.0');
  masterInput.value='0.6';masterInput.listeners.input();
  globalThis.document.activeElement=trimInput;
  trimInput.listeners.focus();
  trimInput.value='invalid-num';trimInput.listeners.input();
  await el('configForm').listeners.submit({preventDefault(){}});
  assert.equal(dspCalls,dspBeforeSubmit+1,'Submit settles focused numeric input and aborts on invalid draft');
  assert.equal(putCalls,putsBeforeSubmit,'Invalid focused numeric draft blocks submit before PUT');
  delete globalThis.document.activeElement;
  byPath('outputLayout').value='7.1.4';byPath('outputLayout').listeners.change();
  await el('configForm').listeners.submit({preventDefault(){}});
  assert.equal(putCalls,putsBeforeSubmit+1,'Running-session structural submit delegates to saveConfig PUT');
  assert.equal(dspCalls,dspBeforeSubmit+1,'Running-session structural submit does not invoke applyLive');
 }finally{
  answerDialog=priorConfirm;
  setLanguage(previousLanguage);
  for(const [key,value]of Object.entries(prior))globalThis[key]=value;
 }
}
console.log('PASS context-aware save bar, inline structural guidance, Chinese restart copy, concurrent save warning, and preset overwrite confirmation');

// Parallel startup GET concurrency (verified deterministically via deferred() gates) and per-route failure semantics.
{
 const previousLanguage=getLanguage();
 setLanguage('en');
 const deferred=()=>{let resolve,reject;const promise=new Promise((res,rej)=>{resolve=res;reject=rej;});return {promise,resolve,reject};};
 const flushTurns=async(turns=20)=>{for(let i=0;i<turns;i++)await new Promise(resolve=>setImmediate(resolve));};
 const jsonHeaders={get:name=>name.toLowerCase()==='content-type'?'application/json; charset=utf-8':null};
 const startupRoutes=[
  '/api/web/bootstrap',
  '/api/web/drivers',
  '/api/web/endpoints',
  '/api/web/config/playback',
  '/api/web/presets',
  '/api/web/status',
 ];
 const makeStartupReply=(url)=>{
  if(url==='/api/web/bootstrap')return {ok:true,status:200,headers:jsonHeaders,json:async()=>({token:'parallel-tok',language:'en',control:false,pid:1,ownerPid:0,elevated:false,configs:['playback','backend']})};
  if(url==='/api/web/drivers')return {ok:true,status:200,headers:jsonHeaders,json:async()=>({drivers:[{name:'Parallel ASIO',driver:'asio:{parallel}'}]})};
  if(url==='/api/web/endpoints')return {ok:true,status:200,headers:jsonHeaders,json:async()=>({endpoints:structuredClone(mockEndpoints)})};
  if(url==='/api/web/config/playback')return {ok:true,status:200,headers:jsonHeaders,json:async()=>({id:'playback',exists:true,path:'D:/fixture.json',revision:'parallel-rev',config:structuredClone(playback),formDefaults,validationError:null,validationErrorDetail:null})};
  if(url==='/api/web/presets')return {ok:true,status:200,headers:jsonHeaders,json:async()=>({presets:[{name:'Studio',revision:'parallel-rev',modifiedMs:1700000000001,active:true,liveCompatible:null,valid:true}],sessionRunning:false,activeRevision:'parallel-rev'})};
  if(url==='/api/web/status')return {ok:true,status:200,headers:jsonHeaders,json:async()=>({fsa:{known:true,stale:false,message:'ok',endpoint:'ep'},backend:null,activeConfigurationRevision:null,pendingConfigurationRevision:null,dspReloadError:null})};
  throw Error(`Unexpected parallel-startup API ${url}`);
 };
 try{
  // 1. Deterministic deferred()-gate concurrency check for all six startup GET routes.
  const gates=Object.fromEntries(startupRoutes.map(route=>[route,deferred()]));
  const parElements=new Map();
  const parEl=id=>{if(!parElements.has(id))parElements.set(id,new Element());return parElements.get(id);};
  parEl('configForm').append(parEl('fields'));
  parEl('savePresetInline').hidden=true;
  parEl('savePresetAs').setAttribute('aria-expanded','false');
  let parInFlight=0,parMaxInFlight=0,bootstrapCalls=0;
  const seenRoutes=new Set();
  globalThis.document={getElementById:parEl,createElement:tag=>new Element(tag),hidden:false};
  globalThis.window={addEventListener(){}};
  let parIntervalSeq=0;
  globalThis.setTimeout=()=>0;
  globalThis.clearTimeout=()=>{};
  globalThis.setInterval=()=>++parIntervalSeq;
  globalThis.clearInterval=()=>{};
  globalThis.fetch=async(url)=>{
   if(url==='/api/web/bootstrap')bootstrapCalls++;
   seenRoutes.add(url);
   parInFlight++;
   parMaxInFlight=Math.max(parMaxInFlight,parInFlight);
   try{
    if(url in gates)await gates[url].promise;
    return makeStartupReply(url);
   }finally{
    parInFlight--;
   }
  };
  const importPromise=import(new URL('./configuration.js',import.meta.url).href+`?parallel-startup=${Date.now()}`);
  try{
   await flushTurns();
   assert.equal(seenRoutes.size,6,'bootstrap() requests all six startup GET routes before any resolves');
   for(const route of startupRoutes)assert.ok(seenRoutes.has(route),`bootstrap() requested ${route}`);
   assert.equal(parInFlight,6,'bootstrap() holds all six startup GET requests in flight simultaneously');
   assert.equal(parMaxInFlight,6,'bootstrap() dispatches all six startup GET requests concurrently before awaiting completion');
   for(const route of startupRoutes)gates[route].resolve();
   await importPromise;
  }finally{
   for(const route of startupRoutes)gates[route].resolve();
  }
  assert.equal(parInFlight,0,'bootstrap() settles all six startup GET requests');
  assert.equal(bootstrapCalls,1,'Initial poll() does not trigger a redundant refreshWriteToken() /bootstrap call');
  assert.equal(parEl('asioDrivers').children.length,1,'ASIO drivers populated before form render');
  assert.ok(parEl('fields').querySelectorAll('[data-path]').some(item=>item.dataset.path==='outputBackend'),'Playback form rendered');
  assert.equal(parEl('presetSelect').value,'Studio','Preset bar populated from prefetched presets');
  assert.notEqual(parEl('statusDot').dataset.state,'offline','Initial status applied cleanly');

  // 2. Per-route startup failure semantics.
  const runFailureCase=async(tag,failRoute,failResponse)=>{
   const els=new Map();
   const el=id=>{if(!els.has(id))els.set(id,new Element());return els.get(id);};
   el('configForm').append(el('fields'));
   el('savePresetInline').hidden=true;
   el('savePresetAs').setAttribute('aria-expanded','false');
   let scheduledPoll=false;
   const scheduledDelays=[];
   const scheduledIntervals=[];
   const clearedIntervals=[];
   globalThis.document={getElementById:el,createElement:tag=>new Element(tag),hidden:false};
   globalThis.window={addEventListener(){}};
   globalThis.setTimeout=(_fn,delay=0)=>{scheduledDelays.push(delay);if(delay===2000)scheduledPoll=true;return scheduledDelays.length;};
   globalThis.clearTimeout=()=>{};
   globalThis.setInterval=(fn,delay=0)=>{const id=scheduledIntervals.length+1;scheduledIntervals.push({id,fn,delay});return id;};
   globalThis.clearInterval=id=>{clearedIntervals.push(id);};
   globalThis.fetch=async(url)=>{
    if(url===failRoute)return failResponse();
    return makeStartupReply(url);
   };
   await import(new URL('./configuration.js',import.meta.url).href+`?parallel-fail-${tag}-${Date.now()}`);
   return {el,scheduledPoll,scheduledDelays,scheduledIntervals,clearedIntervals};
  };

  // endpoints failure -> empty fallback without aborting startup.
  {
   const {el,scheduledPoll}=await runFailureCase('endpoints','/api/web/endpoints',()=>({ok:false,status:500,headers:jsonHeaders,json:async()=>({error:'EndpointsUnavailable'})}));
   assert.ok(el('fields').querySelectorAll('[data-path]').some(item=>item.dataset.path==='outputBackend'),'endpoints failure does not abort startup');
   assert.equal(el('fields').querySelectorAll('button').some(b=>b.id==='retryBootstrap'),false,'endpoints failure does not trigger offline recovery');
   assert.equal(scheduledPoll,true,'endpoints failure still starts polling');
  }
  // presets failure -> updates #presetHint without aborting startup.
  {
   const hintUpdates=[];
   const els=new Map();
   const el=id=>{if(!els.has(id))els.set(id,new Element());return els.get(id);};
   el('configForm').append(el('fields'));
   el('savePresetInline').hidden=true;
   el('savePresetAs').setAttribute('aria-expanded','false');
   const hintEl=el('presetHint');
   let hintText='';
   Object.defineProperty(hintEl,'textContent',{
    get(){return hintText;},
    set(v){hintText=String(v);hintUpdates.push({text:hintText,tone:hintEl.dataset.tone});},
    configurable:true,
   });
   globalThis.document={getElementById:el,createElement:tag=>new Element(tag),hidden:false};
   globalThis.window={addEventListener(){}};
   let presetsIntervalSeq=0;
   globalThis.setTimeout=()=>0;
   globalThis.clearTimeout=()=>{};
   globalThis.setInterval=()=>++presetsIntervalSeq;
   globalThis.clearInterval=()=>{};
   globalThis.fetch=async(url)=>{
    if(url==='/api/web/presets')return {ok:false,status:500,headers:jsonHeaders,json:async()=>({error:'PresetsReadFailed'})};
    return makeStartupReply(url);
   };
   await import(new URL('./configuration.js',import.meta.url).href+`?parallel-fail-presets-${Date.now()}`);
   assert.ok(el('fields').querySelectorAll('[data-path]').some(item=>item.dataset.path==='outputBackend'),'presets failure does not abort startup');
   assert.ok(hintUpdates.some(u=>u.tone==='error'&&/PresetsReadFailed/.test(u.text)),'presets failure reports error in #presetHint');
  }
  // status failure (non-offline) -> reports status fetch error without aborting startup.
  {
   const {el,scheduledPoll}=await runFailureCase('status','/api/web/status',()=>({ok:false,status:500,headers:jsonHeaders,json:async()=>({error:'StatusBackendBusy'})}));
   assert.ok(el('fields').querySelectorAll('[data-path]').some(item=>item.dataset.path==='outputBackend'),'status failure does not abort startup');
   assert.match(el('runtime').textContent,/StatusBackendBusy/,'status failure reports error in #runtime');
   assert.equal(scheduledPoll,true,'status failure still schedules next poll');
  }
  // drivers failure -> triggers offline recovery without starting poll.
  {
   const {el,scheduledPoll,scheduledDelays,scheduledIntervals,clearedIntervals}=await runFailureCase('drivers','/api/web/drivers',()=>({ok:false,status:500,headers:jsonHeaders,json:async()=>({error:'DriversFailed'})}));
   assert.equal(el('statusDot').dataset.state,'offline','drivers failure triggers offline status');
   assert.ok(el('fields').querySelectorAll('button').some(b=>b.id==='retryBootstrap'),'drivers failure renders offline recovery');
   assert.equal(scheduledPoll,false,'drivers failure does not schedule polling');
   assert.ok(scheduledDelays.includes(1000),'drivers failure schedules cold-start backoff retry');
   const countdown=scheduledIntervals.find(item=>item.delay===250);
   assert.ok(countdown,'drivers failure captures 250ms countdown interval via mocked setInterval');
   const savedDocument=globalThis.document;
   try{
    globalThis.document=undefined;
    assert.doesNotThrow(()=>countdown.fn(),'drivers countdown callback tolerates torn-down document');
    assert.ok(clearedIntervals.includes(countdown.id),'drivers countdown callback clears its interval when document is missing');
   }finally{
    globalThis.document=savedDocument;
   }
  }
  // config/playback failure -> triggers offline recovery without starting poll.
  {
   const {el,scheduledPoll,scheduledDelays,scheduledIntervals,clearedIntervals}=await runFailureCase('config','/api/web/config/playback',()=>({ok:false,status:500,headers:jsonHeaders,json:async()=>({error:'ConfigReadFailed'})}));
   assert.equal(el('statusDot').dataset.state,'offline','config/playback failure triggers offline status');
   assert.ok(el('fields').querySelectorAll('button').some(b=>b.id==='retryBootstrap'),'config/playback failure renders offline recovery');
   assert.equal(scheduledPoll,false,'config/playback failure does not schedule polling');
   assert.ok(scheduledDelays.includes(1000),'config/playback failure schedules cold-start backoff retry');
   const countdown=scheduledIntervals.find(item=>item.delay===250);
   assert.ok(countdown,'config/playback failure captures 250ms countdown interval via mocked setInterval');
   const savedDocument=globalThis.document;
   try{
    globalThis.document=undefined;
    assert.doesNotThrow(()=>countdown.fn(),'config/playback countdown callback tolerates torn-down document');
    assert.ok(clearedIntervals.includes(countdown.id),'config/playback countdown callback clears its interval when document is missing');
   }finally{
    globalThis.document=savedDocument;
   }
  }

  console.log('PASS configuration page parallel startup (6 concurrent GETs verified via deferred gates) and per-route failure semantics');
 }finally{
  setLanguage(previousLanguage);
  for(const [key,value]of Object.entries(prior))globalThis[key]=value;
 }
}

// Plain-language validation errors, localized dropdowns, runtime summary, and locale-neutral frame unit key (en & zh).
{
 const previousLanguage=getLanguage();
 const prior={document:globalThis.document,window:globalThis.window,fetch:globalThis.fetch,localStorage:globalThis.localStorage,setTimeout:globalThis.setTimeout,clearTimeout:globalThis.clearTimeout,setInterval:globalThis.setInterval,clearInterval:globalThis.clearInterval};
 try{
  for(const locale of ['en','zh']){
   setLanguage(locale);
   const els=new Map();
   const el=id=>{if(!els.has(id))els.set(id,new Element());return els.get(id);};
   el('configForm').append(el('fields'));
   const storage=new Map();
   globalThis.localStorage={getItem:k=>storage.get(k)??null,setItem:(k,v)=>storage.set(k,String(v))};
   globalThis.document={getElementById:el,createElement:tag=>new Element(tag),hidden:false};
   globalThis.window={addEventListener(){}};
   let plainIntervalSeq=0;
   globalThis.setTimeout=()=>0;
   globalThis.clearTimeout=()=>{};
   globalThis.setInterval=()=>++plainIntervalSeq;
   globalThis.clearInterval=()=>{};
   let nextError=null;
   const aoipPlayback={renderer:'roar',outputBackend:'aoip',outputLayout:'7.1.4',sampleRate:48000,bridgeDll:'D:/bridge.dll',asioDll:'D:/asio.dll',rendererDll:'D:/lira.dll',driver:'asio:{fixture}',master:1,aoip:{interfaceIp:'192.168.1.10',masterIp:'',mac:'001122334455',name:'Merula',txLatencyUs:4000,framesPerPacket:32,prebufferFrames:960},positionMapping:{mode:'scaled',reference:1}};
   const backendCfg={version:1,spatialFormat:'DolbyAtmosForHomeTheater',fullTiming:false};
   const jsonHeaders={get:name=>name.toLowerCase()==='content-type'?'application/json; charset=utf-8':null};
   globalThis.fetch=async(url,opts={})=>{
    if(url.endsWith('/bootstrap'))return {ok:true,status:200,headers:jsonHeaders,json:async()=>({token:'plain-token'})};
    if(url.endsWith('/drivers'))return {ok:true,status:200,headers:jsonHeaders,json:async()=>({drivers:[]})};
    if(url.endsWith('/endpoints'))return {ok:true,status:200,headers:jsonHeaders,json:async()=>({endpoints:[]})};
    if(url.endsWith('/presets'))return {ok:true,status:200,headers:jsonHeaders,json:async()=>({presets:[]})};
    if(url.endsWith('/status'))return {ok:true,status:200,headers:jsonHeaders,json:async()=>({fsa:{known:true,stale:false,message:'ok',endpoint:'ep'},backend:{sessionState:'running',session:{playback:aoipPlayback,endpoint:'ep'}}})};
    if(url.endsWith('/config/playback')&&(opts.method??'GET')==='GET'){
     if(nextError)return {ok:true,status:200,headers:jsonHeaders,json:async()=>({id:'playback',exists:true,path:'D:/fixture.json',revision:'rev-err',config:structuredClone(aoipPlayback),validationError:nextError.code,validationErrorDetail:nextError,formDefaults:{pcmCapture:{},wasapiUpmix:{}}})};
     return {ok:true,status:200,headers:jsonHeaders,json:async()=>({id:'playback',exists:true,path:'D:/fixture.json',revision:'rev-1',config:structuredClone(aoipPlayback),formDefaults:{pcmCapture:{},wasapiUpmix:{}}})};
    }
    if(url.endsWith('/config/backend')&&(opts.method??'GET')==='GET'){
     return {ok:true,status:200,headers:jsonHeaders,json:async()=>({id:'backend',exists:true,path:'D:/backend.json',revision:'rev-b1',config:structuredClone(backendCfg)})};
    }
    throw Error('Unexpected plain-language fixture API '+url);
   };
   await import(new URL('./configuration.js',import.meta.url).href+`?plain-language=${locale}-${Date.now()}`);
   const byPath=path=>el('fields').querySelectorAll('[data-path]').find(item=>item.dataset.path===path);

   // 1. Session summary uses localized backend label without Inferno AoIP codename.
   assert.ok(!el('sessionFormat').textContent.includes('Inferno AoIP'),`[${locale}] #sessionFormat must not expose Inferno AoIP`);
   assert.ok(el('sessionFormat').textContent.includes(locale==='en'?'Native AoIP network output':'原生 AoIP 网络输出'),`[${locale}] #sessionFormat must use localized backend label`);

   // 2. Renderer and positionMapping.mode options show localized labels while keeping wire values.
   const rendererSel=byPath('renderer');
   const roarOpt=rendererSel.children.find(o=>o.value==='roar');
   const liraOpt=rendererSel.children.find(o=>o.value==='lira');
   assert.equal(roarOpt.textContent,locale==='en'?'ROAR spatial renderer':'ROAR 空间渲染器');
   assert.equal(liraOpt.textContent,locale==='en'?'LIRA spatial renderer':'LIRA 空间渲染器');
   const posSel=byPath('positionMapping.mode');
   const scaledOpt=posSel.children.find(o=>o.value==='scaled');
   const dirOpt=posSel.children.find(o=>o.value==='direction');
   assert.equal(scaledOpt.textContent,locale==='en'?'Scaled radius':'按参考值缩放半径');
   assert.equal(dirOpt.textContent,locale==='en'?'Unit direction only':'仅保留单位方向');

   // 3. Delay frames unit sets locale-neutral data-unit-key="frames" and localized data-compact-unit.
   const framesBtn=el('fields').querySelectorAll('button').find(b=>b.dataset.unitToggle==='delay'&&b.dataset.unitValue==='frames');
   assert.ok(framesBtn,`[${locale}] frames unit toggle button rendered`);
   framesBtn.onclick();
   const delayInput=byPath('outputProcessing.delayFrames.0');
   assert.equal(delayInput.parentElement.dataset.unitKey,'frames',`[${locale}] delay wrapper sets locale-neutral data-unit-key="frames"`);
   assert.equal(delayInput.parentElement.dataset.compactUnit,locale==='en'?'f':'帧',`[${locale}] delay wrapper sets localized data-compact-unit`);

   // 4. Mapped validation errors omit raw backend expected strings; unmapped errors retain expected.
   nextError={code:'UpmixRequiresUnifiedPcm714',field:'wasapiUpmix.enabled',expected:'sourcePolicy=unified, pcmCapture.enabled=true, outputLayout=7.1.4'};
   await el('reload').onclick();
   assert.ok(!el('result').textContent.includes('sourcePolicy=unified'),`[${locale}] mapped UpmixRequiresUnifiedPcm714 omits raw schema expected string`);
   nextError={code:'InvalidRendererMode',field:'renderer',expected:'roar | lira | binaural'};
   await el('reload').onclick();
   assert.ok(!el('result').textContent.includes('roar | lira | binaural'),`[${locale}] mapped InvalidRendererMode omits raw schema expected string`);
   nextError={code:'UnmappedFutureError',field:null,expected:'1..42'};
   await el('reload').onclick();
   assert.ok(el('result').textContent.includes('1..42'),`[${locale}] unmapped fallback error retains expected suffix`);

   // 5. Backend defaults spatialFormat dropdown renders localized labels while preserving wire values.
   nextError=null;
   await el('backendTab').onclick();
   const formatSel=byPath('spatialFormat');
   const atmosOpt=formatSel.children.find(o=>o.value==='DolbyAtmosForHomeTheater');
   assert.equal(atmosOpt.textContent,locale==='en'?'Dolby Atmos for Home Theater':'Dolby Atmos（家庭影院）');
   assert.equal(formatSel.value,'DolbyAtmosForHomeTheater');

   // 6. Session details popover renders Active endpoint once (inside #runtimeConfig) and does not duplicate #endpointInfo or live-edit copy.
   const endpointLabel=locale==='en'?'Active endpoint':'活动端点';
   const endpointRows=el('runtimeConfig').querySelectorAll('.runtime-item').filter(row=>row.children[0]?.textContent===endpointLabel);
   assert.equal(endpointRows.length,1,`[${locale}] #runtimeConfig renders Active endpoint exactly once`);
   assert.equal(endpointRows[0].children[1]?.textContent,'ep',`[${locale}] #runtimeConfig Active endpoint shows active endpoint value`);
   assert.equal(els.has('endpointInfo'),false,`[${locale}] configuration.js must not touch removed #endpointInfo element`);
   await el('playbackTab').onclick();
   const liveSentence=t('config.applyInfo.playback',{},locale).split(/[。.]/)[0].trim();
   assert.ok(el('applyInfo').textContent.includes(liveSentence),`[${locale}] #applyInfo keeps live-edit rule`);
   assert.ok(!t('config.intro',{},locale).includes(liveSentence),`[${locale}] config.intro does not repeat #applyInfo live-edit rule`);
  }
  const configHtmlSource=readFileSync(new URL('./configuration.html',import.meta.url),'utf8');
  assert.ok(!configHtmlSource.includes('id="endpointInfo"'),'configuration.html must not contain duplicate #endpointInfo element');
 }finally{
  setLanguage(previousLanguage);
  for(const [key,value]of Object.entries(prior))globalThis[key]=value;
 }
}
console.log('PASS plain-language validation errors, localized dropdowns, runtime summary, and locale-neutral frame unit key (en & zh)');

// Mobile popover grid reset, 44px touch targets, and jump bar horizontal overflow edge fades.
{
 const {createConfigNavigator}=await import('./configuration-nav.js');
 const previousLanguage=getLanguage();
 const prior={document:globalThis.document,window:globalThis.window,matchMedia:globalThis.matchMedia,requestAnimationFrame:globalThis.requestAnimationFrame,innerHeight:globalThis.innerHeight};
 try{
  for(const locale of ['en','zh']){
   setLanguage(locale);
   const rail=new Element('aside');
   rail.offsetHeight=52;
   const map=new Element('figure');
   const nav=new Element('nav');
   nav.clientWidth=370;
   nav.scrollWidth=locale==='en'?1227:884;
   nav.scrollLeft=0;
   rail.append(map,nav);
   const fields=new Element('div');
   const formWrap=new Element('form');
   formWrap.append(fields);
   const makeSection=(key,top,bottom)=>{
    const sec=new Element('details');
    sec.dataset.section=key;
    sec.getBoundingClientRect=()=>({top,bottom});
    sec.contains=()=>false;
    const sum=new Element('summary');
    sec.append(sum);
    return sec;
   };
   const eqSec=makeSection('eq',96,420);
   const calSec=makeSection('calibration',440,860);
   const routeSec=makeSection('routing',880,1260);
   const jsonSec=makeSection('json',1280,1520);
   fields.append(eqSec,calSec,routeSec);
   const winListeners=new Map();
   const mqlListeners=[];
   const desktopMql={matches:false,addEventListener(_type,fn){mqlListeners.push(fn);}};
   globalThis.window={addEventListener(type,fn){winListeners.set(type,fn);}};
   globalThis.matchMedia=query=>query==='(min-width: 1260px)'?desktopMql:{matches:false};
   globalThis.requestAnimationFrame=fn=>{fn();return 1;};
   globalThis.innerHeight=844;
   let btnIdx=0;
   const makeNavNode=tag=>{
    const node=new Element(tag);
    node.append=(...children)=>{
     for(const child of children){
      if(child&&typeof child==='object'){child.parentElement=node;node.children.push(child);}
      else node.textContent=(node.textContent??'')+String(child);
     }
    };
    return node;
   };
   globalThis.document={
    createElement:tag=>{
     const node=makeNavNode(tag);
     if(tag==='button'){node.offsetLeft=btnIdx*140;node.offsetWidth=120;btnIdx++;}
     return node;
    },
    createElementNS:(_ns,tag)=>makeNavNode(tag),
    getElementById:id=>id==='fullJsonDetails'?jsonSec:null,
    querySelector:sel=>sel==='.merula-topbar'?{getBoundingClientRect:()=>({bottom:44})}:null,
   };

   const updateNav=createConfigNavigator(rail,fields);
   updateNav('7.1.4',['L','R','C','LFE','Ls','Rs','Lrs','Rrs','Ltf','Rtf','Ltr','Rtr']);
   assert.equal(rail.attrs['data-overflow-start'],undefined,`[${locale}] start fade hidden at scrollLeft=0`);
   assert.equal(rail.attrs['data-overflow-end'],'true',`[${locale}] end fade visible when jump bar overflows`);

   nav.scrollLeft=120;
   nav.listeners.scroll();
   assert.equal(rail.attrs['data-overflow-start'],'true',`[${locale}] start fade visible after scrolling right`);
   assert.equal(rail.attrs['data-overflow-end'],'true',`[${locale}] end fade stays visible in middle of scroll range`);

   nav.scrollLeft=nav.scrollWidth-nav.clientWidth;
   nav.listeners.scroll();
   assert.equal(rail.attrs['data-overflow-start'],'true',`[${locale}] start fade stays visible at scroll end`);
   assert.equal(rail.attrs['data-overflow-end'],undefined,`[${locale}] end fade clears at scroll end`);

   nav.clientWidth=nav.scrollWidth+40;
   winListeners.get('resize')?.();
   assert.equal(rail.attrs['data-overflow-start'],undefined,`[${locale}] start fade clears when resized to fit`);
   assert.equal(rail.attrs['data-overflow-end'],undefined,`[${locale}] end fade clears when resized to fit`);

   nav.clientWidth=370;
   nav.scrollLeft=0;
   winListeners.get('resize')?.();
   assert.equal(rail.attrs['data-overflow-start'],undefined,`[${locale}] start fade hidden after resize back to mobile at scrollLeft=0`);
   assert.equal(rail.attrs['data-overflow-end'],'true',`[${locale}] end fade returns after resize back to mobile`);

   desktopMql.matches=true;
   for(const fn of mqlListeners)fn({matches:true});
   assert.equal(rail.attrs['data-overflow-start'],undefined,`[${locale}] start fade cleared on desktop breakpoint`);
   assert.equal(rail.attrs['data-overflow-end'],undefined,`[${locale}] end fade cleared on desktop breakpoint`);

   desktopMql.matches=false;
   nav.scrollLeft=0;
   for(const fn of mqlListeners)fn({matches:false});
   assert.equal(rail.attrs['data-overflow-end'],'true',`[${locale}] end fade restored when returning to mobile breakpoint`);

   updateNav(null);
   assert.equal(rail.hidden,true,`[${locale}] navigator hides when layout cleared`);
   assert.equal(rail.attrs['data-overflow-start'],undefined,`[${locale}] start fade cleared when navigator hidden`);
   assert.equal(rail.attrs['data-overflow-end'],undefined,`[${locale}] end fade cleared when navigator hidden`);

   // Binaural + WASAPI sections: headphone-calibration and loudness jump buttons, labels, icons, details expansion, and scroll-spy.
   const makeRichSection=(tag,key,top,bottom)=>{
    const sec=new Element(tag);
    sec.dataset.section=key;
    let rect={top,bottom};
    sec.setRect=(nextTop,nextBottom)=>{rect={top:nextTop,bottom:nextBottom};};
    sec.getBoundingClientRect=()=>rect;
    const heading=new Element(tag==='details'?'summary':'legend');
    let focusOpts=null;
    heading.focus=opts=>{heading.focused=true;focusOpts=opts;globalThis.document.activeElement=heading;};
    sec.heading=heading;
    sec.getFocusOpts=()=>focusOpts;
    sec.scrolledTo=null;
    sec.scrollIntoView=opts=>{sec.scrolledTo=opts;};
    sec.querySelector=sel=>(sel.includes('summary')||sel.includes('legend'))?heading:null;
    sec.contains=node=>node===heading;
    sec.append(heading);
    return sec;
   };
   const binauralFields=new Element('div');
   formWrap.replaceChildren(binauralFields);
   const eqBin=makeRichSection('fieldset','eq',96,360);
   const calBin=makeRichSection('details','calibration',380,540);
   const profilesBin=makeRichSection('fieldset','profiles',560,620);
   const hpCalBin=makeRichSection('fieldset','headphone-calibration',640,940);
   const loudnessBin=makeRichSection('details','loudness',960,1220);
   const advBin=makeRichSection('details','advanced-audio',1240,1480);
   binauralFields.append(eqBin,calBin,profilesBin,hpCalBin,loudnessBin,advBin);
   desktopMql.matches=true;
   globalThis.document.activeElement=null;
   const updateBinauralNav=createConfigNavigator(rail,binauralFields);
   updateBinauralNav('7.1.4',['L','R','C','LFE','Ls','Rs','Lrs','Rrs','Ltf','Rtf','Ltr','Rtr']);
   assert.deepEqual(
    nav.children.map(btn=>btn.dataset.jump),
    ['eq','calibration','profiles','headphone-calibration','loudness','advanced-audio','json'],
    `[${locale}] binaural WASAPI navigator registers headphone-calibration and loudness in DOM order`,
   );
   const hpCalBtn=nav.children.find(btn=>btn.dataset.jump==='headphone-calibration');
   const loudnessBtn=nav.children.find(btn=>btn.dataset.jump==='loudness');
   assert.equal(hpCalBtn.textContent,t('config.binaural.calibrationGroup'),`[${locale}] headphone-calibration button uses localized label`);
   assert.equal(loudnessBtn.textContent,t('config.loudness.title'),`[${locale}] loudness button uses localized label`);
   assert.equal(hpCalBtn.querySelector('use')?.attrs.href,'assets/controls.svg#nav-headphone-calibration',`[${locale}] headphone-calibration icon references #nav-headphone-calibration`);
   assert.equal(loudnessBtn.querySelector('use')?.attrs.href,'assets/controls.svg#nav-loudness',`[${locale}] loudness icon references #nav-loudness`);
   assert.equal(hpCalBtn.attrs['aria-controls'],'config-headphone-calibration',`[${locale}] headphone-calibration aria-controls matches section id`);
   assert.equal(loudnessBtn.attrs['aria-controls'],'config-loudness',`[${locale}] loudness aria-controls matches section id`);

   // Clicking loudness expands its <details>, focuses <summary> without scrolling, and marks aria-current="location".
   assert.equal(loudnessBin.open,false,`[${locale}] loudness details starts collapsed`);
   loudnessBtn.listeners.click();
   assert.equal(loudnessBin.open,true,`[${locale}] clicking loudness jump button opens <details>`);
   assert.equal(loudnessBin.heading.focused,true,`[${locale}] clicking loudness jump button focuses <summary>`);
   assert.deepEqual(loudnessBin.getFocusOpts(),{preventScroll:true},`[${locale}] loudness summary focus uses preventScroll`);
   assert.deepEqual(loudnessBin.scrolledTo,{block:'start',inline:'nearest'},`[${locale}] loudness click scrolls section into view`);
   assert.equal(loudnessBtn.attrs['aria-current'],'location',`[${locale}] loudness button marked aria-current="location" on click`);

   // Scroll-spy highlights headphone-calibration and loudness accurately as each enters the top band.
   globalThis.document.activeElement=null;
   eqBin.setRect(-1200,-920);
   calBin.setRect(-900,-620);
   profilesBin.setRect(-600,-340);
   hpCalBin.setRect(80,380);
   loudnessBin.setRect(400,660);
   advBin.setRect(680,920);
   winListeners.get('scroll')?.();
   assert.equal(hpCalBtn.attrs['aria-current'],'location',`[${locale}] scroll-spy highlights headphone-calibration`);
   assert.equal(loudnessBtn.attrs['aria-current'],undefined,`[${locale}] scroll-spy clears loudness when headphone-calibration is active`);

   hpCalBin.setRect(-260,40);
   loudnessBin.setRect(60,320);
   advBin.setRect(340,580);
   winListeners.get('scroll')?.();
   assert.equal(loudnessBtn.attrs['aria-current'],'location',`[${locale}] scroll-spy highlights loudness`);
   assert.equal(hpCalBtn.attrs['aria-current'],undefined,`[${locale}] scroll-spy clears headphone-calibration when loudness is active`);

   // Speaker ASIO mode omits both headphone-calibration and loudness when those sections are not mounted.
   const speakerAsioFields=new Element('div');
   formWrap.replaceChildren(speakerAsioFields);
   speakerAsioFields.append(
    makeRichSection('fieldset','eq',96,360),
    makeRichSection('details','calibration',380,540),
    makeRichSection('fieldset','layout',560,720),
    makeRichSection('details','routing',740,980),
   );
   const updateSpeakerNav=createConfigNavigator(rail,speakerAsioFields);
   updateSpeakerNav('7.1.4',['L','R','C','LFE','Ls','Rs','Lrs','Rrs','Ltf','Rtf','Ltr','Rtr']);
   assert.deepEqual(
    nav.children.map(btn=>btn.dataset.jump),
    ['eq','calibration','layout','routing','json'],
    `[${locale}] speaker ASIO navigator omits unmounted headphone-calibration and loudness buttons`,
   );
  }

  const controlsSvg=readFileSync(new URL('./assets/controls.svg',import.meta.url),'utf8');
  assert.match(controlsSvg,/<symbol\s+id="nav-headphone-calibration"\s+viewBox="0 0 20 20">[\s\S]*?<\/symbol>/,'assets/controls.svg defines #nav-headphone-calibration symbol');
  assert.match(controlsSvg,/<symbol\s+id="nav-loudness"\s+viewBox="0 0 20 20">[\s\S]*?<\/symbol>/,'assets/controls.svg defines #nav-loudness symbol');

  const shellCss=readFileSync(new URL('./shell.css',import.meta.url),'utf8');
  assert.match(shellCss,/@media\s*\(max-width:\s*767px\)[\s\S]*?\.shell-actions\s*\{[^}]*grid-column:\s*auto;/,'shell.css resets mobile .shell-actions grid-column to auto');

  const configCss=readFileSync(new URL('./configuration.css',import.meta.url),'utf8');
  assert.match(configCss,/@media\s*\(max-width:\s*767px\)[\s\S]*?\.config-dock\s+\.config-actions-buttons\s+button\s*\{[^}]*min-height:\s*var\(--ctl-h\);/,'configuration.css uses var(--ctl-h) on mobile dock buttons');
  assert.match(configCss,/@media\s*\(max-width:\s*767px\)[\s\S]*?\.config-dock\s+\.choose-output\s*\{[^}]*min-height:\s*var\(--ctl-h\);/,'configuration.css uses var(--ctl-h) on mobile .choose-output');
  assert.match(configCss,/@media\s*\(max-width:\s*767px\)[\s\S]*?\.config-dock\s+\.result-undo-btn\s*\{[^}]*min-height:\s*var\(--ctl-h\);/,'configuration.css uses var(--ctl-h) on mobile .result-undo-btn');

  const navCss=readFileSync(new URL('./configuration-nav.css',import.meta.url),'utf8');
  assert.match(navCss,/--config-jump-h:\s*52px;/,'configuration-nav.css raises mobile --config-jump-h to 52px');
  assert.match(navCss,/\.config-navigator\s+nav\s+button\s*\{[^}]*min-height:\s*max\(36px,\s*var\(--ctl-h\)\);/,'configuration-nav.css uses max(36px, var(--ctl-h)) on jump pills');
  assert.match(navCss,/\.config-navigator\[data-overflow-start="true"\]::before,\s*\.config-navigator\[data-overflow-end="true"\]::after\s*\{[^}]*opacity:\s*1;/,'configuration-nav.css renders start/end overflow fade overlays');
  assert.match(navCss,/@media\s*\(forced-colors:\s*active\)[\s\S]*?\.config-navigator::before,\s*\.config-navigator::after\s*\{\s*display:\s*none;\s*\}/,'configuration-nav.css disables translucent edge fades under forced-colors: active');
 }finally{
  setLanguage(previousLanguage);
  for(const [key,value]of Object.entries(prior)){
   if(value===undefined)delete globalThis[key];
   else globalThis[key]=value;
  }
 }
}
console.log('PASS mobile popover grid reset, 44px touch targets, and jump bar overflow edge fades');

// Dedicated contract test for decoupled draft collection vs strict write validation during active playback.
{
 const previousLanguage=getLanguage();
 setLanguage('en');
 const jsonHeaders={get:k=>k.toLowerCase()==='content-type'?'application/json':null};

 const runScenario=async(initialCfg,callback)=>{
  const map=new Map();
  const el=id=>{if(!map.has(id))map.set(id,new Element());return map.get(id);};
  el('configForm').append(el('fields'));
  el('savePresetInline').hidden=true;
  el('savePresetAs').setAttribute('aria-expanded','false');
  let curCfg=structuredClone(initialCfg);
  const rev='draft-diff-rev-1';
  let putCalls=0,dspCalls=0;
  let lastFocused=null;
  const origFocus=Element.prototype.focus;
  Element.prototype.focus=function(...args){lastFocused=this;return origFocus.apply(this,args);};
  globalThis.document={getElementById:el,createElement:tag=>new Element(tag),hidden:false};
  globalThis.window={addEventListener(){}};
  globalThis.setTimeout=()=>0;
  globalThis.clearTimeout=()=>{};
  globalThis.setInterval=()=>0;
  globalThis.clearInterval=()=>{};
  globalThis.fetch=async(url,options={})=>{
   const method=(options.method??'GET').toUpperCase();
   if(url.endsWith('/bootstrap'))return {ok:true,status:200,headers:jsonHeaders,json:async()=>({token:'tok-draft'})};
   if(url.endsWith('/drivers'))return {ok:true,status:200,headers:jsonHeaders,json:async()=>({drivers:[{name:'Fixture ASIO',driver:'asio:{fixture}'}]})};
   if(url.endsWith('/endpoints'))return {ok:true,status:200,headers:jsonHeaders,json:async()=>({endpoints:[{id:'ep-1',name:'Speakers'}]})};
   if(url.endsWith('/status'))return {ok:true,status:200,headers:jsonHeaders,json:async()=>({
    fsa:{known:true,stale:false,message:'ok',endpoint:'ep-1'},
    backend:{sessionState:'running',config:{version:1,spatialFormat:'WindowsSonic',fullTiming:false},session:{endpoint:'ep-1',playback:structuredClone(curCfg)}},
    activeConfigurationRevision:rev,pendingConfigurationRevision:null,dspReloadError:null
   })};
   if(url.endsWith('/presets')&&method==='GET')return {ok:true,status:200,headers:jsonHeaders,json:async()=>({presets:[]})};
   if(url.endsWith('/config/playback')&&method==='GET')return {ok:true,status:200,headers:jsonHeaders,json:async()=>({
    id:'playback',exists:true,path:'D:/playback.json',revision:rev,config:structuredClone(curCfg),raw:JSON.stringify(curCfg),
    validationError:null,validationErrorDetail:null,formDefaults
   })};
   if(url.endsWith('/dsp/apply')&&method==='POST'){
    dspCalls++;
    const body=JSON.parse(options.body);
    curCfg=body.config;
    return {ok:true,status:200,headers:jsonHeaders,json:async()=>({id:'playback',exists:true,path:'D:/playback.json',revision:rev,config:structuredClone(curCfg),appliedLive:true,pendingLive:false,activeConfigurationRevision:rev})};
   }
   if(url.endsWith('/config/playback')&&method==='PUT'){
    putCalls++;
    const body=JSON.parse(options.body);
    curCfg=body.config;
    return {ok:true,status:200,headers:jsonHeaders,json:async()=>({id:'playback',exists:true,path:'D:/playback.json',revision:rev,config:structuredClone(curCfg)})};
   }
   throw Error(`Unexpected draft-diff API ${method} ${url}`);
  };
  try{
   await import(new URL('./configuration.js',import.meta.url).href+`?draft-diff=${Date.now()}-${Math.random()}`);
   const byPath=p=>el('fields').querySelectorAll('[data-path]').find(n=>n.dataset.path===p);
   const byEqField=p=>el('fields').querySelectorAll('[data-eq-field]').find(n=>n.dataset.eqField===p);
   await callback({
    el,byPath,byEqField,
    counts:()=>({putCalls,dspCalls}),
    getFocused:()=>lastFocused,
    clearFocused:()=>{lastFocused=null;},
   });
  }finally{
   Element.prototype.focus=origFocus;
   for(const [key,value]of Object.entries(prior))globalThis[key]=value;
  }
 };

 try{
  // 1. Binaural head tracking: switching to USB-MIDI (empty midiDevice) or USB-CDC (empty serialPort)
  // keeps Save for Next Restart, restart warning banner, and saveConfig handler that focuses the invalid field.
  await runScenario({
   renderer:'binaural',outputBackend:'asio',outputLayout:'7.1.4',sourcePolicy:'fixed',sourceStream:0,
   bridgeDll:'D:/bridge.dll',asioDll:'D:/asio.dll',rendererDll:'D:/lira.dll',driver:'asio:{fixture}',
   sampleRate:48000,bufferFrames:256,clockSync:false,prebufferFrames:512,drainTimeoutMs:200,master:1,
   binaural:{enabled:true,mode:'hybrid',headTracking:{enabled:true,source:'osc',port:4242,oscPath:'/SceneRotator/quaternions'}},
   outputProcessing:{bypass:false,trim:[1,1],delayFrames:[0,0],limiter:{enabled:true,ceiling:0.89,releaseMs:50,lookaheadFrames:48}}
  },async({el,byPath,counts,getFocused,clearFocused})=>{
   assert.equal(el('save').dataset.mode,'live');
   assert.equal(el('save').textContent,'Apply Live');

   // Switch to Supperware USB-MIDI with empty midiDevice.
   const sourceSel=byPath('binaural.headTracking.source');
   sourceSel.value='midi';
   sourceSel.listeners.change();
   assert.equal(el('save').dataset.mode,'restart','USB-MIDI with empty midiDevice keeps mode=restart');
   assert.equal(el('save').textContent,'Save for Next Restart','USB-MIDI with empty midiDevice keeps Save for Next Restart label');
   assert.equal(el('dirtyState').dataset.tone,'warn','USB-MIDI with empty midiDevice keeps warn tone');
   assert.equal(el('dirtyState').textContent,'Structural changes apply on next session restart');
   assert.equal(el('save').disabled,false);

   // Clicking Save for Next Restart must block persistence and focus the visible MIDI inputs dropdown
   // (raw midiDevice input stays hidden until Custom device ID... is chosen).
   clearFocused();
   await el('save').onclick();
   assert.deepEqual(counts(),{putCalls:0,dspCalls:0},'Empty midiDevice blocks both PUT and POST dsp/apply');
   assert.equal(getFocused(),el('fields').querySelector('[data-midi-inputs]'),'Validation error focuses visible MIDI inputs dropdown');

   // Switch to USB-CDC (usb-imu) with empty serialPort.
   const sourceSel2=byPath('binaural.headTracking.source');
   sourceSel2.value='usb-imu';
   sourceSel2.listeners.change();
   assert.equal(el('save').dataset.mode,'restart','USB-CDC with empty serialPort keeps mode=restart');
   assert.equal(el('save').textContent,'Save for Next Restart','USB-CDC with empty serialPort keeps Save for Next Restart label');
   assert.equal(el('dirtyState').dataset.tone,'warn');
   assert.equal(el('dirtyState').textContent,'Structural changes apply on next session restart');

   clearFocused();
   await el('save').onclick();
   assert.deepEqual(counts(),{putCalls:0,dspCalls:0},'Empty serialPort blocks both PUT and POST dsp/apply');
   assert.equal(getFocused(),byPath('binaural.headTracking.serialPort'),'Validation error focuses serialPort input');
  });

  // 2. ASIO numeric structural fields + EQ live-DSP isolation + combined structural + invalid live-DSP.
  await runScenario({
   renderer:'roar',mode:'olr',outputBackend:'asio',outputLayout:'7.1.4',sourcePolicy:'fixed',sourceStream:0,
   bridgeDll:'D:/bridge.dll',asioDll:'D:/asio.dll',rendererDll:'D:/lira.dll',driver:'asio:{fixture}',
   sampleRate:48000,bufferFrames:256,clockSync:false,prebufferFrames:512,drainTimeoutMs:200,master:1,
   pcmCapture:{enabled:true,sourcePid:1234,stereoGainDb:0,allowPaddedStereo:true,routeToOutput:false,inputEndpointId:formDefaults.pcmCapture.inputEndpointId},
   mediaFoundation:{enabled:false},positionMapping:{mode:'scaled',reference:1},
   recording:{rawStreamStats:false,pcm:false,telemetrySnapshots:false},
   outputProcessing:{
    bypass:false,trim:Array(12).fill(1),delayFrames:Array(12).fill(0),
    limiter:{enabled:false,ceiling:1,releaseMs:50,lookaheadFrames:0},
    eq:{enabled:true,preampDb:0,globalBands:[{enabled:true,type:'PK',frequencyHz:100,gainDb:3,q:1.4}],channelBands:{}}
   }
  },async({el,byPath,byEqField,counts,getFocused,clearFocused})=>{
   assert.equal(el('save').dataset.mode,'live','Clean ASIO playback starts in mode=live');
   const checkNumericStructural=async(path)=>{
    const input=byPath(path);
    assert.ok(input,`Expected structural input ${path}`);
    const baseline=input.value;
    input.value='';
    input.listeners.input();
    assert.equal(el('save').dataset.mode,'restart',`Clearing ${path} keeps mode=restart`);
    assert.equal(el('save').textContent,'Save for Next Restart',`Clearing ${path} keeps Save for Next Restart label`);
    assert.equal(el('dirtyState').dataset.tone,'warn',`Clearing ${path} keeps warn tone`);
    assert.equal(el('dirtyState').textContent,'Structural changes apply on next session restart',`Clearing ${path} keeps restart banner`);

    clearFocused();
    await el('save').onclick();
    assert.deepEqual(counts(),{putCalls:0,dspCalls:0},`Empty ${path} blocks persistence`);
    assert.equal(getFocused(),input,`Empty ${path} focuses invalid field on save`);

    input.value=baseline;
    input.listeners.input();
    assert.equal(el('save').dataset.mode,'live',`Restoring ${path} returns to mode=live`);
    assert.equal(el('save').textContent,'Apply Live',`Restoring ${path} returns to Apply Live`);
   };

   for(const path of ['bufferFrames','routing.physicalChannels.0','prebufferFrames','drainTimeoutMs','sourceStream','pcmCapture.sourcePid']){
    await checkNumericStructural(path);
   }

   // 3. Clearing an EQ input with no structural edits keeps Apply Live and still blocks on strict validation.
   const eqGain=byEqField('outputProcessing.eq.globalBands.0.gainDb');
   assert.ok(eqGain,'Expected EQ band gainDb input');
   const eqBaseline=eqGain.value;
   eqGain.value='';
   eqGain.listeners.input();
   assert.equal(el('save').dataset.mode,'live','Clearing EQ gainDb alone keeps mode=live');
   assert.equal(el('save').textContent,'Apply Live','Clearing EQ gainDb alone keeps Apply Live label');
   clearFocused();
   await el('save').onclick();
   assert.deepEqual(counts(),{putCalls:0,dspCalls:0},'Invalid EQ gainDb blocks Apply Live');
   assert.equal(getFocused(),eqGain,'Invalid EQ gainDb focuses the EQ input');

   // 4. Combining a structural change with an invalid live-DSP input keeps Save for Next Restart.
   const bufInput=byPath('bufferFrames');
   const bufBaseline=bufInput.value;
   bufInput.value='512';
   bufInput.listeners.input();
   assert.equal(el('save').dataset.mode,'restart','Structural edit + invalid EQ input keeps mode=restart');
   assert.equal(el('save').textContent,'Save for Next Restart','Structural edit + invalid EQ input keeps Save for Next Restart');
   assert.equal(el('dirtyState').textContent,'Structural changes apply on next session restart');

   // Reverting structural edit while EQ input remains invalid returns to Apply Live.
   bufInput.value=bufBaseline;
   bufInput.listeners.input();
   assert.equal(el('save').dataset.mode,'live','Reverting structural edit with invalid EQ returns to mode=live');
   assert.equal(el('save').textContent,'Apply Live');
   eqGain.value=eqBaseline;
   eqGain.listeners.input();
  });

  // 5. WASAPI periodFrames numeric structural field (enabled in exclusive mode).
  await runScenario({
   renderer:'roar',mode:'olr',outputBackend:'wasapi',outputLayout:'7.1.4',sourcePolicy:'fixed',sourceStream:0,
   bridgeDll:'D:/bridge.dll',asioDll:'D:/asio.dll',rendererDll:'D:/lira.dll',
   sampleRate:48000,bufferFrames:256,clockSync:false,prebufferFrames:512,drainTimeoutMs:200,master:1,
   wasapi:{endpointId:'ep-1',mode:'exclusive',periodFrames:480},
   lsac:{enabled:true,filterFile:'C:/f.nbf',trim:[1,1],delayFrames:[0,0]},
   outputProcessing:{bypass:false,trim:[1,1],delayFrames:[0,0]}
  },async({el,byPath})=>{
   assert.equal(el('save').dataset.mode,'live','Clean WASAPI exclusive playback starts in mode=live');
   const period=byPath('wasapi.periodFrames');
   assert.ok(period&&!period.disabled,'Expected enabled wasapi.periodFrames input');
   const baseline=period.value;
   period.value='';
   period.listeners.input();
   assert.equal(el('save').dataset.mode,'restart','Clearing wasapi.periodFrames keeps mode=restart');
   assert.equal(el('save').textContent,'Save for Next Restart');
   assert.equal(el('dirtyState').textContent,'Structural changes apply on next session restart');
   period.value=baseline;
   period.listeners.input();
   assert.equal(el('save').dataset.mode,'live','Restoring wasapi.periodFrames returns to mode=live');
   assert.equal(el('save').textContent,'Apply Live');
  });

  // 6. AoIP timing numeric structural fields (txLatencyUs, framesPerPacket, prebufferFrames).
  await runScenario({
   renderer:'roar',mode:'olr',outputBackend:'aoip',outputLayout:'7.1.4',sourcePolicy:'fixed',sourceStream:0,
   bridgeDll:'D:/bridge.dll',asioDll:'D:/asio.dll',rendererDll:'D:/lira.dll',
   sampleRate:48000,bufferFrames:256,clockSync:false,prebufferFrames:512,drainTimeoutMs:200,master:1,
   aoip:{interfaceIp:'10.0.0.1',masterIp:'10.0.0.2',mac:'00:11:22:33:44:55',name:'Merula AoIP',txLatencyUs:4000,framesPerPacket:32,prebufferFrames:960},
   outputProcessing:{bypass:false,trim:Array(12).fill(1),delayFrames:Array(12).fill(0)}
  },async({el,byPath})=>{
   for(const path of ['aoip.txLatencyUs','aoip.framesPerPacket','aoip.prebufferFrames']){
    const input=byPath(path);
    assert.ok(input,`Expected ${path} input`);
    const baseline=input.value;
    input.value='';
    input.listeners.input();
    assert.equal(el('save').dataset.mode,'restart',`Clearing ${path} keeps mode=restart`);
    assert.equal(el('save').textContent,'Save for Next Restart');
    assert.equal(el('dirtyState').textContent,'Structural changes apply on next session restart');
    input.value=baseline;
    input.listeners.input();
    assert.equal(el('save').dataset.mode,'live',`Restoring ${path} returns to mode=live`);
    assert.equal(el('save').textContent,'Apply Live');
   }
  });
 }finally{
  setLanguage(previousLanguage);
 }
}
console.log('PASS decoupled draft collection preserves Save for Next Restart on incomplete structural edits and Apply Live on invalid live-DSP edits');

// Dedicated contract test for SOFA quick-pick sync, disabled-library filtering, BRIR panel mounting, and cross-mode write guards.
{
 const previousLanguage=getLanguage();
 setLanguage('en');
 const jsonHeaders={get:k=>k.toLowerCase()==='content-type'?'application/json':null};
 const flush=()=>new Promise(resolve=>prior.setTimeout(resolve,0));
 const optionValues=select=>select.children.map(option=>option.value).filter(Boolean);
 const libraryOptionPaths=select=>optionValues(select).map(value=>JSON.parse(value).path);

 const map=new Map();
 const el=id=>{if(!map.has(id))map.set(id,new Element());return map.get(id);};
 el('configForm').append(el('fields'));
 el('savePresetInline').hidden=true;
 el('savePresetAs').setAttribute('aria-expanded','false');

 let libraries=[
  {
   id:'lib-enabled',
   name:'Enabled Pack',
   revision:'rev-1',
   enabled:true,
   results:[
    {path:'D:/sofa/head-a.sofa',role:'human_hrtf',duplicate:false},
    {path:'D:/sofa/room-a.sofa',role:'room_brir',duplicate:false},
   ],
  },
  {
   id:'lib-disabled',
   name:'Disabled Pack',
   revision:'rev-2',
   enabled:false,
   results:[
    {path:'D:/sofa/head-disabled.sofa',role:'human_hrtf',duplicate:false},
    {path:'D:/sofa/room-disabled.sofa',role:'room_brir',duplicate:false},
   ],
  },
 ];
 let catalogPoll=0;
 let curCfg={
  renderer:'binaural',mode:'olr',outputBackend:'wasapi',outputLayout:'2.0',sourcePolicy:'fixed',sourceStream:0,
  bridgeDll:'D:/bridge.dll',asioDll:'D:/asio.dll',rendererDll:'D:/lira.dll',
  sampleRate:48000,bufferFrames:256,clockSync:false,prebufferFrames:512,drainTimeoutMs:200,master:1,
  wasapi:{endpointId:'ep-1',mode:'shared',periodFrames:480},
  binaural:{mode:'hybrid',equalLoudnessMatch:true,externalization:0.7,rt60MidS:0.4,lfeGainDb:0,decoder:'bimagls',sofaFile:'D:/sofa/head-a.sofa',brirFile:'D:/sofa/existing-room.sofa',sofaLibrary:[{path:'D:/sofa/head-a.sofa',role:'listener'}]},
  outputProcessing:{bypass:false,trim:[1,1],delayFrames:[0,0]},
 };

 globalThis.document={getElementById:el,createElement:tag=>new Element(tag),hidden:false,documentElement:{lang:'en',dataset:{theme:'dark'}},baseURI:'http://127.0.0.1/'};
 globalThis.window={addEventListener(){}};
 const timers=new Set();
 globalThis.setTimeout=(fn,delay)=>{
  if(delay>1000)return 0;
  const id=prior.setTimeout(()=>{timers.delete(id);fn();},0);
  timers.add(id);
  return id;
 };
 globalThis.clearTimeout=id=>{timers.delete(id);prior.clearTimeout(id);};
 globalThis.setInterval=()=>0;
 globalThis.clearInterval=()=>{};
 globalThis.fetch=async(url,options={})=>{
  const method=(options.method??'GET').toUpperCase();
  if(url.endsWith('/bootstrap'))return {ok:true,status:200,headers:jsonHeaders,json:async()=>({token:'tok-sofa'})};
  if(url.endsWith('/drivers'))return {ok:true,status:200,headers:jsonHeaders,json:async()=>({drivers:[{name:'Fixture ASIO',driver:'asio:{fixture}'}]})};
  if(url.endsWith('/endpoints'))return {ok:true,status:200,headers:jsonHeaders,json:async()=>({endpoints:[{id:'ep-1',name:'Headphones'}]})};
  if(url.endsWith('/status'))return {ok:true,status:200,headers:jsonHeaders,json:async()=>({fsa:{known:true,stale:false,message:'ok',endpoint:'ep-1'},backend:null,activeConfigurationRevision:null,pendingConfigurationRevision:null,dspReloadError:null})};
  if(url.endsWith('/presets')&&method==='GET')return {ok:true,status:200,headers:jsonHeaders,json:async()=>({presets:[]})};
  if(url.endsWith('/config/playback')&&method==='GET')return {ok:true,status:200,headers:jsonHeaders,json:async()=>({id:'playback',exists:true,path:'D:/playback.json',revision:'sofa-rev-1',config:structuredClone(curCfg),raw:JSON.stringify(curCfg),validationError:null,validationErrorDetail:null,formDefaults})};
  if(url.endsWith('/binaural/libraries')&&method==='GET')return {ok:true,status:200,headers:jsonHeaders,json:async()=>({libraries:structuredClone(libraries)})};
  if(url.endsWith('/binaural/catalog')&&method==='GET')return {ok:true,status:200,headers:jsonHeaders,json:async()=>({defaultRoot:'D:/sofa-catalog',packs:[{id:'pack-room',name:'Room Pack',subjectCount:2,sampleRateHz:48000,approxSizeMb:12,region:'Global',license:'CC0',commercialSafe:true}]})};
  if(url.endsWith('/binaural/catalog/download')&&method==='POST'){
   catalogPoll=0;
   return {ok:true,status:200,headers:jsonHeaders,json:async()=>({downloadId:'dl-1',status:'downloading'})};
  }
  if(url.endsWith('/binaural/catalog/download/dl-1')&&method==='GET'){
   catalogPoll++;
   if(catalogPoll===1)return {ok:true,status:200,headers:jsonHeaders,json:async()=>({downloadId:'dl-1',status:'downloading',completed:1,total:2})};
   libraries=[...libraries,{id:'lib-catalog',name:'Room Pack',revision:'rev-cat',enabled:true,results:[{path:'D:/sofa/room-catalog.sofa',role:'room_brir',duplicate:false}]}];
   return {ok:true,status:200,headers:jsonHeaders,json:async()=>({downloadId:'dl-1',status:'complete',completed:2,total:2})};
  }
  if(url.endsWith('/binaural/libraries/scan')&&method==='POST'){
   const body=JSON.parse(options.body);
   const created={id:'lib-scanned',name:body.name||'Scanned',revision:'rev-scan',enabled:true,results:[{path:'D:/sofa/head-b.sofa',role:'human_hrtf',duplicate:false},{path:'D:/sofa/room-b.sofa',role:'room_brir',duplicate:false}]};
   libraries=[...libraries.filter(l=>l.id!==created.id),created];
   return {ok:true,status:200,headers:jsonHeaders,json:async()=>({library:structuredClone(created)})};
  }
  if(url.includes('/binaural/libraries/')&&url.endsWith('/rescan')&&method==='POST'){
   const id=decodeURIComponent(url.slice(url.indexOf('/binaural/libraries/')+'/binaural/libraries/'.length,-'/rescan'.length));
   libraries=libraries.map(lib=>lib.id===id?{...lib,revision:'rev-rescanned',results:[...lib.results,{path:'D:/sofa/room-rescanned.sofa',role:'room_brir',duplicate:false}]}:lib);
   return {ok:true,status:200,headers:jsonHeaders,json:async()=>({ok:true})};
  }
  if(url.includes('/binaural/libraries/')&&method==='PATCH'){
   const id=decodeURIComponent(url.slice(url.indexOf('/binaural/libraries/')+'/binaural/libraries/'.length));
   const patch=JSON.parse(options.body);
   libraries=libraries.map(lib=>lib.id===id?{...lib,enabled:patch.enabled,revision:`${lib.revision}-t`}:lib);
   return {ok:true,status:200,headers:jsonHeaders,json:async()=>({ok:true})};
  }
  if(url.includes('/binaural/libraries/')&&method==='DELETE'){
   const id=decodeURIComponent(url.slice(url.indexOf('/binaural/libraries/')+'/binaural/libraries/'.length));
   libraries=libraries.filter(lib=>lib.id!==id);
   return {ok:true,status:200,headers:jsonHeaders,json:async()=>({ok:true})};
  }
  throw Error(`Unexpected sofa-sync API ${method} ${url}`);
 };

 try{
  await import(new URL('./configuration.js',import.meta.url).href+`?sofa-sync=${Date.now()}-${Math.random()}`);
  await flush();await flush();
  const byPath=p=>el('fields').querySelectorAll('[data-path]').find(n=>n.dataset.path===p);
  const quickPick=r=>el('fields').querySelector(`[data-sofa-quick-pick="${r}"]`);
  const panelEl=()=>el('fields').querySelector('[data-section="sofa-library"]');

  // 1. Hybrid mode initial render: disabled library excluded from head & library quick-picks, active head selection preserved.
  assert.ok(panelEl(),'SofaLibraryPanel mounts in hybrid mode');
  assert.ok(el('fields').querySelector('[data-section="ear-selection-wizard"]'),'Ear selection wizard host mounts in hybrid mode');
  assert.ok(panelEl().querySelector('[data-sofa-library-action="wizard"]'),'Wizard trigger button renders in hybrid mode');
  assert.deepEqual(optionValues(quickPick('head')),['D:/sofa/head-a.sofa']);
  assert.equal(quickPick('head').value,'D:/sofa/head-a.sofa','Initial head quick-pick preserves active sofaFile');
  assert.deepEqual(libraryOptionPaths(quickPick('library')),['D:/sofa/head-a.sofa','D:/sofa/room-a.sofa']);

  // 2. Hybrid mode cross-mode guard: clicking Use profile on a room entry does not mutate brirFile or dirty the form.
  const dirtyBeforeRoomClick=el('dirtyState').textContent;
  const hybridRoomUse=panelEl().querySelectorAll('[data-sofa-library-action="use"]').find(btn=>btn.dataset.sofaEntryRole==='room');
  assert.ok(hybridRoomUse,'Room Use profile button renders in panel');
  assert.equal(hybridRoomUse.disabled,true,'Room Use profile button is disabled in hybrid mode');
  assert.equal(hybridRoomUse.attrs.title,t('config.sofaLibrary.roomRequiresBrir'));
  hybridRoomUse.listeners.click();
  el('toJson').onclick();
  assert.equal(JSON.parse(el('rawConfig').value).binaural.brirFile,'D:/sofa/existing-room.sofa','Room click in hybrid mode does not mutate hidden brirFile');
  assert.equal(el('dirtyState').textContent,dirtyBeforeRoomClick,'Room click in hybrid mode does not mark form dirty');

  // 3. Scanning a new library in hybrid mode immediately updates head and library quick-picks while preserving active head selection.
  const pathInput=panelEl().querySelector('[data-sofa-library-input="path"]');
  const form=panelEl().querySelector('[data-sofa-library-form="true"]');
  pathInput.value='D:/sofa/new-pack';
  pathInput.listeners.input();
  await form.listeners.submit({preventDefault(){}});
  await flush();
  assert.deepEqual(optionValues(quickPick('head')),['D:/sofa/head-a.sofa','D:/sofa/head-b.sofa']);
  assert.equal(quickPick('head').value,'D:/sofa/head-a.sofa','Head quick-pick preserves active selection after scan');
  assert.deepEqual(libraryOptionPaths(quickPick('library')),['D:/sofa/head-a.sofa','D:/sofa/room-a.sofa','D:/sofa/head-b.sofa','D:/sofa/room-b.sofa']);

  // 4. Disabling lib-enabled removes its entries from quick-picks without clearing existing custom binaural.sofaFile.
  const enabledRow=panelEl().querySelectorAll('[data-library-id="lib-enabled"]')[0];
  await enabledRow.querySelector('[data-sofa-library-action="toggle"]').listeners.click();
  await flush();
  assert.deepEqual(optionValues(quickPick('head')),['D:/sofa/head-b.sofa']);
  assert.equal(quickPick('head').value,'','Disabled entry is deselected in quick-pick dropdown');
  assert.equal(byPath('binaural.sofaFile').value,'D:/sofa/head-a.sofa','Disabling library does not clear existing custom sofaFile path');

  // Re-enable lib-enabled before switching to BRIR mode.
  const reenableRow=panelEl().querySelectorAll('[data-library-id="lib-enabled"]')[0];
  await reenableRow.querySelector('[data-sofa-library-action="toggle"]').listeners.click();
  await flush();

  // 5. Switch to crossfeed mode: SofaLibraryPanel must NOT mount.
  const modeSelect=byPath('binaural.mode');
  modeSelect.value='crossfeed';
  modeSelect.listeners.change();
  await flush();
  assert.equal(panelEl(),null,'crossfeed mode does not mount SofaLibraryPanel');

  // 6. Switch to BRIR mode: SofaLibraryPanel mounts without Ear Selection Wizard, disabled libraries excluded from room quick-pick.
  byPath('binaural.mode').value='brir';
  byPath('binaural.mode').listeners.change();
  await flush();await flush();
  assert.ok(panelEl(),'SofaLibraryPanel mounts in BRIR mode');
  assert.equal(el('fields').querySelector('[data-section="ear-selection-wizard"]'),null,'Ear selection wizard host is omitted in BRIR mode');
  assert.equal(panelEl().querySelector('[data-sofa-library-action="wizard"]'),null,'Wizard trigger button is omitted in BRIR mode');
  assert.deepEqual(optionValues(quickPick('room')),['D:/sofa/room-a.sofa','D:/sofa/room-b.sofa']);

  // 7. BRIR mode cross-mode guard: clicking Use profile on a head entry does not mutate sofaFile or call markDirty.
  el('dirtyState').textContent='clean-sentinel';
  const brirHeadUse=panelEl().querySelectorAll('[data-sofa-library-action="use"]').find(btn=>btn.dataset.sofaEntryRole==='head');
  assert.ok(brirHeadUse,'Head Use profile button renders in BRIR panel');
  assert.equal(brirHeadUse.disabled,true,'Head Use profile button is disabled in BRIR mode');
  assert.equal(brirHeadUse.attrs.title,t('config.sofaLibrary.headRequiresHybrid'));
  brirHeadUse.listeners.click();
  el('toJson').onclick();
  assert.equal(JSON.parse(el('rawConfig').value).binaural.sofaFile,'D:/sofa/head-a.sofa','Head click in BRIR mode does not mutate hidden sofaFile');
  assert.equal(el('dirtyState').textContent,'clean-sentinel','Head click in BRIR mode does not call markDirty');

  // 8. Rescanning, catalog downloading, and removing in BRIR mode immediately update the room quick-pick.
  const brirRow=panelEl().querySelectorAll('[data-library-id="lib-enabled"]')[0];
  await brirRow.querySelector('[data-sofa-library-action="rescan"]').listeners.click();
  await flush();
  assert.ok(optionValues(quickPick('room')).includes('D:/sofa/room-rescanned.sofa'),'Rescan updates room quick-pick immediately');

  const packBox=panelEl().querySelector('[data-sofa-catalog-pack="pack-room"]');
  const ackBox=panelEl().querySelector('[data-sofa-catalog-ack="true"]');
  packBox.checked=true;packBox.listeners.change();
  ackBox.checked=true;ackBox.listeners.change();
  await panelEl().querySelector('[data-sofa-catalog-action="download"]').listeners.click();
  for(let i=0;i<6;i++)await flush();
  assert.ok(optionValues(quickPick('room')).includes('D:/sofa/room-catalog.sofa'),'Catalog download updates room quick-pick immediately');

  // Clicking Use profile on a room entry in BRIR mode populates binaural.brirFile and marks dirty.
  const brirRoomUse=panelEl().querySelectorAll('[data-sofa-library-action="use"]').find(btn=>btn.dataset.sofaEntryRole==='room');
  assert.equal(brirRoomUse.disabled,false,'Room Use profile button is enabled in BRIR mode');
  brirRoomUse.listeners.click();
  assert.equal(byPath('binaural.brirFile').value,'D:/sofa/room-a.sofa','Room Use profile populates binaural.brirFile in BRIR mode');
  assert.notEqual(el('dirtyState').textContent,'clean-sentinel','Room Use profile marks form dirty in BRIR mode');

  // Removing lib-scanned updates room quick-pick immediately while keeping active room-a.sofa selected.
  const scannedRow=panelEl().querySelectorAll('[data-library-id="lib-scanned"]')[0];
  await scannedRow.querySelector('[data-sofa-library-action="remove"]').listeners.click();
  const confirmRow=panelEl().querySelectorAll('[data-library-id="lib-scanned"]')[0];
  await confirmRow.querySelector('[data-sofa-library-action="confirm-remove"]').listeners.click();
  await flush();
  assert.equal(optionValues(quickPick('room')).includes('D:/sofa/room-b.sofa'),false,'Removed library entries disappear from room quick-pick');
  assert.equal(quickPick('room').value,'D:/sofa/room-a.sofa','Active room quick-pick selection is preserved after removing another library');
 }finally{
  for(const id of timers)prior.clearTimeout(id);
  timers.clear();
  setLanguage(previousLanguage);
  for(const [key,value]of Object.entries(prior)){
   if(value===undefined)delete globalThis[key];
   else globalThis[key]=value;
  }
 }
}
console.log('PASS SOFA quick-pick sync, disabled-library filtering, BRIR panel mounting, and cross-mode profile write guards');

// Dedicated regression test for configuration.js ear-selection popup teardown (beforeunload/pagehide keepalive + await-before-close).
{
 const previousLanguage=getLanguage();
 setLanguage('en');
 const savedGlobals={
  document:globalThis.document,
  window:globalThis.window,
  fetch:globalThis.fetch,
  setTimeout:globalThis.setTimeout,
  clearTimeout:globalThis.clearTimeout,
  setInterval:globalThis.setInterval,
  clearInterval:globalThis.clearInterval,
 };
 const jsonHeaders={get:k=>k.toLowerCase()==='content-type'?'application/json':null};
 const map=new Map();
 const el=id=>{if(!map.has(id))map.set(id,new Element());return map.get(id);};
 el('configForm').append(el('fields'));
 el('savePresetInline').hidden=true;
 el('savePresetAs').setAttribute('aria-expanded','false');
 const curCfg={
  renderer:'binaural',outputBackend:'asio',outputLayout:'7.1.4',sourcePolicy:'fixed',sourceStream:0,
  bridgeDll:'D:/bridge.dll',asioDll:'D:/asio.dll',rendererDll:'D:/lira.dll',driver:'asio:{fixture}',
  sampleRate:48000,bufferFrames:256,clockSync:false,prebufferFrames:512,drainTimeoutMs:200,master:1,
  binaural:{enabled:true,mode:'hybrid',decoder:'bimagls',sofaFile:null,headTracking:{enabled:false,source:'none'}},
  outputProcessing:{bypass:false,trim:[1,1],delayFrames:[0,0],limiter:{enabled:true,ceiling:0.89,releaseMs:50,lookaheadFrames:48}}
 };
 const rev='popup-teardown-rev-1';
 const openedPopups=[];
 const previewRequests=[];
 let deferPreview=false;
 let releasePreview=null;
 let deferRestore=false;
 let releaseRestore=null;
 const createPopupWindow=()=>{
  const popupHost=new Element('main');
  popupHost.id='earSelectionPopup';
  popupHost.setAttribute('id','earSelectionPopup');
  const popupListeners=new Map();
  const popup={
   closed:false,
   onbeforeunload:null,
   onpagehide:null,
   focus(){},
   close(){this.closed=true;},
   addEventListener(type,fn){popupListeners.set(type,fn);},
   removeEventListener(type,fn){if(popupListeners.get(type)===fn)popupListeners.delete(type);},
   document:{
    defaultView:null,
    open(){},
    write(){},
    close(){},
    querySelector(sel){return sel==='#earSelectionPopup'?popupHost:null;},
   },
   _host:popupHost,
  };
  popup.document.defaultView=popup;
  popupHost.ownerDocument=popup.document;
  openedPopups.push(popup);
  return popup;
 };
 globalThis.document={
  baseURI:'http://127.0.0.1:8867/configuration.html',
  documentElement:{lang:'en',dataset:{theme:'dark'}},
  getElementById:el,
  createElement:tag=>new Element(tag),
  hidden:false,
 };
 globalThis.window={
  addEventListener(){},
  open:()=>createPopupWindow(),
 };
 globalThis.setTimeout=()=>0;
 globalThis.clearTimeout=()=>{};
 globalThis.setInterval=()=>0;
 globalThis.clearInterval=()=>{};
 globalThis.fetch=(url,options={})=>{
  const method=(options.method??'GET').toUpperCase();
  if(url.endsWith('/bootstrap'))return Promise.resolve({ok:true,status:200,headers:jsonHeaders,json:async()=>({token:'tok-popup'})});
  if(url.endsWith('/drivers'))return Promise.resolve({ok:true,status:200,headers:jsonHeaders,json:async()=>({drivers:[{name:'Fixture ASIO',driver:'asio:{fixture}'}]})});
  if(url.endsWith('/endpoints'))return Promise.resolve({ok:true,status:200,headers:jsonHeaders,json:async()=>({endpoints:[{id:'ep-1',name:'Speakers'}]})});
  if(url.endsWith('/status'))return Promise.resolve({ok:true,status:200,headers:jsonHeaders,json:async()=>({
   fsa:{known:true,stale:false,message:'ok',endpoint:'ep-1'},
   backend:{sessionState:'running',config:{version:1,spatialFormat:'WindowsSonic',fullTiming:false},session:{endpoint:'ep-1',playback:structuredClone(curCfg)}},
   activeConfigurationRevision:rev,pendingConfigurationRevision:null,dspReloadError:null
  })});
  if(url.endsWith('/presets')&&method==='GET')return Promise.resolve({ok:true,status:200,headers:jsonHeaders,json:async()=>({presets:[]})});
  if(url.endsWith('/config/playback')&&method==='GET')return Promise.resolve({ok:true,status:200,headers:jsonHeaders,json:async()=>({
   id:'playback',exists:true,path:'D:/playback.json',revision:rev,config:structuredClone(curCfg),raw:JSON.stringify(curCfg),
   validationError:null,validationErrorDetail:null,formDefaults
  })});
  if(url.endsWith('/binaural/libraries'))return Promise.resolve({ok:true,status:200,headers:jsonHeaders,json:async()=>({
   libraries:[{id:'lib-1',name:'Head Set',enabled:true,revision:'1',results:[
    {path:'D:/hrtf/a.sofa',role:'human_hrtf',status:'accepted'},
    {path:'D:/hrtf/b.sofa',role:'human_hrtf',status:'accepted'},
   ]}]
  })});
  if(url.endsWith('/binaural/catalog'))return Promise.resolve({ok:true,status:200,headers:jsonHeaders,json:async()=>({packs:[]})});
  if(url.endsWith('/binaural/selection/candidates'))return Promise.resolve({ok:true,status:200,headers:jsonHeaders,json:async()=>({
   candidates:[
    {clusterId:'c0',sofaPath:'D:/hrtf/a.sofa'},
    {clusterId:'c1',sofaPath:'D:/hrtf/b.sofa'},
   ],
   control:{clusterId:'control',sofaPath:'D:/hrtf/current.sofa'},
  })});
  if(url.endsWith('/binaural/selection/preview')){
   const body=JSON.parse(options.body||'{}');
   previewRequests.push({url,options,body});
   if(body.action==='preview'&&deferPreview){
    return new Promise(resolve=>{releasePreview=()=>resolve({ok:true,status:200,headers:jsonHeaders,json:async()=>({ok:true,previewId:body.previewId})});});
   }
   if(body.action==='restore'&&deferRestore){
    return new Promise(resolve=>{releaseRestore=()=>resolve({ok:true,status:200,headers:jsonHeaders,json:async()=>({ok:true})});});
   }
   return Promise.resolve({ok:true,status:200,headers:jsonHeaders,json:async()=>({ok:true,previewId:body.previewId})});
  }
  return Promise.resolve({ok:true,status:200,headers:jsonHeaders,json:async()=>({ok:true})});
 };
 try{
  await import(new URL('./configuration.js',import.meta.url).href+`?popup-teardown=${Date.now()}-${Math.random()}`);
  for(let i=0;i<6;i++)await new Promise(r=>setImmediate(r));
  const startWizardBtn=el('fields').querySelectorAll('button').find(b=>b.dataset?.sofaLibraryAction==='wizard');
  assert.ok(startWizardBtn,'Start ear-selection wizard button rendered in binaural SOFA library panel');

  // 1. Popup OS close via beforeunload synchronously dispatches keepalive restorePreview without awaiting Promises.
  startWizardBtn.listeners.click();
  assert.equal(openedPopups.length,1,'Clicking Start wizard opens popup window');
  const popup1=openedPopups[0];
  assert.equal(typeof popup1.onbeforeunload,'function','Popup registers onbeforeunload handler');
  assert.equal(typeof popup1.onpagehide,'function','Popup registers onpagehide handler');
  const modeSel1=popup1._host.querySelectorAll('select').find(s=>s.dataset?.earWizardMode==='true');
  assert.ok(modeSel1,'Popup wizard setup renders auditionMode select');
  modeSel1.value='live-preview';
  const form1=popup1._host.querySelector('form');
  form1.listeners.submit({preventDefault(){}});
  for(let i=0;i<6;i++)await new Promise(r=>setImmediate(r));
  const previewStart1=previewRequests.find(r=>r.body.action==='preview');
  assert.ok(previewStart1,'Live preview session started in popup');

  const savedPagehide1=popup1.onpagehide;
  deferRestore=true;
  // Fire beforeunload synchronously WITHOUT awaiting any returned Promise.
  popup1.onbeforeunload();
  const restores1=previewRequests.filter(r=>r.body.action==='restore');
  assert.equal(restores1.length,1,'popup.onbeforeunload synchronously dispatches restorePreview fetch');
  assert.equal(restores1[0].options.keepalive,true,'popup.onbeforeunload restorePreview fetch sets keepalive: true');
  assert.equal(restores1[0].options.headers['X-NSP-Token'],'tok-popup','keepalive restorePreview preserves X-NSP-Token');
  assert.equal(restores1[0].body.previewId,previewStart1.body.previewId,'restorePreview targets active previewId');
  assert.equal(popup1.onbeforeunload,null,'onbeforeunload clears itself on teardown');
  assert.equal(popup1.onpagehide,null,'onbeforeunload clears onpagehide on teardown');
  // Even if pagehide fires immediately after beforeunload, restorePreview must not duplicate.
  savedPagehide1();
  assert.equal(previewRequests.filter(r=>r.body.action==='restore').length,1,'pagehide after beforeunload does not duplicate restorePreview');
  releaseRestore?.();
  await new Promise(r=>setImmediate(r));

  // 2. Controlled close via Close button awaits restorePreview BEFORE closing popup and clearing unload handlers.
  previewRequests.length=0;
  deferRestore=true;
  releaseRestore=null;
  startWizardBtn.listeners.click();
  assert.equal(openedPopups.length,2,'Second Start wizard opens fresh popup');
  const popup2=openedPopups[1];
  const modeSel2=popup2._host.querySelectorAll('select').find(s=>s.dataset?.earWizardMode==='true');
  modeSel2.value='live-preview';
  popup2._host.querySelector('form').listeners.submit({preventDefault(){}});
  for(let i=0;i<6;i++)await new Promise(r=>setImmediate(r));
  const cancelBtn2=popup2._host.querySelectorAll('button').find(b=>b.dataset?.earWizardAction==='cancel');
  assert.ok(cancelBtn2,'Popup round view renders Close button');
  cancelBtn2.listeners.click();
  await new Promise(r=>setImmediate(r));
  assert.equal(popup2.closed,false,'Controlled close waits for restorePreview before calling popup.close()');
  assert.equal(previewRequests.filter(r=>r.body.action==='restore').length,1,'Controlled close dispatches restorePreview');
  assert.equal(previewRequests.find(r=>r.body.action==='restore').options.keepalive,true,'Controlled close restorePreview also sets keepalive: true');
  releaseRestore?.();
  for(let i=0;i<4;i++)await new Promise(r=>setImmediate(r));
  assert.equal(popup2.closed,true,'Controlled close closes popup after restorePreview resolves');
  assert.equal(popup2.onbeforeunload,null,'closeWizardWindow clears onbeforeunload');
  assert.equal(popup2.onpagehide,null,'closeWizardWindow clears onpagehide');
  assert.equal(previewRequests.filter(r=>r.body.action==='restore').length,1,'Controlled close sends restorePreview exactly once');

  // 3. Pending-start + popup-close race: closing popup while previewProfile is still in flight synchronously
  // restores the pending previewId and prevents the stale start() from rendering a round view after unmount.
  previewRequests.length=0;
  deferPreview=true;
  releasePreview=null;
  deferRestore=false;
  releaseRestore=null;
  startWizardBtn.listeners.click();
  assert.equal(openedPopups.length,3,'Third Start wizard opens fresh popup');
  const popup3=openedPopups[2];
  const modeSel3=popup3._host.querySelectorAll('select').find(s=>s.dataset?.earWizardMode==='true');
  modeSel3.value='live-preview';
  popup3._host.querySelector('form').listeners.submit({preventDefault(){}});
  for(let i=0;i<6;i++)await new Promise(r=>setImmediate(r));
  const pendingPreview3=previewRequests.find(r=>r.body.action==='preview');
  assert.ok(pendingPreview3,'Pending live preview request dispatched in popup');
  assert.equal(previewRequests.filter(r=>r.body.action==='restore').length,0,'No restore sent before popup closes');
  // Fire beforeunload synchronously while previewProfile is still pending.
  popup3.onbeforeunload();
  const pendingRestores3=previewRequests.filter(r=>r.body.action==='restore');
  assert.equal(pendingRestores3.length,1,'beforeunload during pending start synchronously dispatches restorePreview');
  assert.equal(pendingRestores3[0].options.keepalive,true,'pending-start restorePreview uses keepalive: true');
  assert.equal(pendingRestores3[0].options.headers['X-NSP-Token'],'tok-popup','pending-start restorePreview preserves X-NSP-Token');
  assert.equal(pendingRestores3[0].body.previewId,pendingPreview3.body.previewId,'pending-start restorePreview targets pending previewId');
  assert.equal(popup3.onbeforeunload,null,'onbeforeunload clears itself on pending-start teardown');
  assert.equal(popup3.onpagehide,null,'onbeforeunload clears onpagehide on pending-start teardown');
  // Resolve the in-flight previewProfile after popup unload and verify no round view renders.
  releasePreview?.();
  for(let i=0;i<6;i++)await new Promise(r=>setImmediate(r));
  assert.equal(popup3._host.querySelectorAll('button').some(b=>b.dataset?.earWizardSlot!==undefined),false,'Stale pending start must not render round controls after popup unload');
  assert.equal(previewRequests.filter(r=>r.body.action==='restore').length,1,'Pending-start teardown sends restorePreview exactly once');

  // 4. Popup Apply in live-preview mode restores preview with keepalive before closing, stages winner, marks dirty, and shows notice.
  previewRequests.length=0;
  deferPreview=false;
  releasePreview=null;
  deferRestore=true;
  releaseRestore=null;
  startWizardBtn.listeners.click();
  assert.equal(openedPopups.length,4,'Fourth Start wizard opens fresh popup');
  const popup4=openedPopups[3];
  const modeSel4=popup4._host.querySelectorAll('select').find(s=>s.dataset?.earWizardMode==='true');
  modeSel4.value='live-preview';
  const roundsSel4=popup4._host.querySelectorAll('select').find(s=>s.dataset?.earWizardRounds==='true');
  roundsSel4.value='6';
  popup4._host.querySelector('form').listeners.submit({preventDefault(){}});
  for(let i=0;i<6;i++)await new Promise(r=>setImmediate(r));
  const previewStart4=previewRequests.find(r=>r.body.action==='preview');
  assert.ok(previewStart4,'Live preview session started in popup 4');
  // Complete all 6 rounds by auditioning slot A and always selecting D:/hrtf/a.sofa when present.
  for(let roundIdx=0;roundIdx<6;roundIdx++){
   const playA=popup4._host.querySelectorAll('button').find(b=>String(b.dataset?.earWizardSlot)==='0');
   assert.ok(playA,`Round ${roundIdx+1} renders Play A button`);
   playA.listeners.click();
   for(let i=0;i<4;i++)await new Promise(r=>setImmediate(r));
   const lastPreview=previewRequests.filter(r=>r.body.action==='preview').at(-1);
   const chooseSel=popup4._host.querySelectorAll('select').find(s=>s.dataset?.earWizardAnswer==='true');
   chooseSel.value=lastPreview?.body?.sofaPath==='D:/hrtf/a.sofa'?'0':'1';
   const submitBtn=popup4._host.querySelectorAll('button').find(b=>b.dataset?.earWizardAction==='submit');
   submitBtn.listeners.click();
   await new Promise(r=>setImmediate(r));
  }
  const applyBtn4=popup4._host.querySelectorAll('button').find(b=>b.dataset?.earWizardAction==='apply');
  assert.ok(applyBtn4&&!applyBtn4.disabled,'Reveal screen enables Apply button when candidate wins');
  applyBtn4.listeners.click();
  // Duplicate click while restore is pending must be ignored.
  applyBtn4.listeners.click();
  await new Promise(r=>setImmediate(r));
  assert.equal(applyBtn4.disabled,true,'Apply button disables while restorePreview is pending');
  assert.equal(popup4.closed,false,'Popup stays open until restorePreview resolves');
  const restores4=previewRequests.filter(r=>r.body.action==='restore');
  assert.equal(restores4.length,1,'Apply dispatches restorePreview once');
  assert.equal(restores4[0].options.keepalive,true,'Apply restorePreview uses keepalive: true');
  assert.equal(restores4[0].body.previewId,previewStart4.body.previewId,'Apply restorePreview targets active previewId');
  releaseRestore?.();
  for(let i=0;i<6;i++)await new Promise(r=>setImmediate(r));
  assert.equal(popup4.closed,true,'Popup closes after restorePreview resolves');
  assert.equal(el('dirtyState').dataset.tone,'dirty','Configuration form is marked dirty after wizard Apply');
  assert.ok(el('result').textContent.includes('Apply Live')&&el('result').textContent.includes('Save'),'Status notice instructs user to click Apply Live or Save');
  assert.equal(el('result').dataset.error,'false','Status notice is non-error');
  const sofaField4=el('fields').querySelectorAll('input').find(i=>i.dataset?.path==='binaural.sofaFile');
  assert.equal(sofaField4?.value,'D:/hrtf/a.sofa','Draft binaural.sofaFile field is staged to winner path');
 }finally{
  setLanguage(previousLanguage);
  for(const [key,value]of Object.entries(savedGlobals)){
   if(value===undefined)delete globalThis[key];
   else globalThis[key]=value;
  }
 }
}
console.log('PASS configuration.js ear-selection popup beforeunload/pagehide keepalive teardown and controlled await-before-close');
