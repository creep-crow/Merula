// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
import {assert, createValidator} from "./data.js";
import {outputLayouts,deviceLayouts} from './layout-presets.js';
import {mapPosition,referenceScale,cloudDepthStyle,burstOffset,staticBedDirection} from './visual-space.js';
import {updateCloudEnvelope} from './cloud-field.js';
import {SPECTRUM_POINT_COUNT,getSpectrumField,evaluateSpectrumField,spectrumLayoutSignature,spectrumFrameSignature} from './spectrum-field.js';
import {gridFlowOpacity,gridJunctionOpacity} from './ground-grid.js';
import {Replay} from "./replay.js";
import {Navigation,VisualHeading,rotation,apply,unit,norm,direction,rad} from './navigation.js';
import {NavigationForecast} from './navigation-forecast.js';
import {SpatialPattern} from './spatial-pattern.js';
import {updateWeakField,selectWeakAnchors,buildWeakNetwork,weakNetworkBlocks,weakBlockFlash,weakConnectionBrightness,weakFilamentBrightness,WeakInertia,growWeakFilaments,exploreWeakConnection,swimWeakPointsInPlace,createWeakEcho,sampleWeakEcho,emitWeakMembraneBetween,emitWeakMembraneFromFilaments} from './weak-field.js';
import {isVoiceCategory,visualLayer,voiceArcVisible,voiceArcRadius,voiceArcSegments} from './voice-visual.js';
import {createVoiceOverlay} from './voice-labels.js';
import {listenerLines,listenerFaces,listenerConeFaces,listenerCore} from './assets/toilet-wire.js';
import {ListenerFollow,listenerBoundsCenter,listenerTransform} from './listener-follow.js';
import {prepareListenerOccluders,coveredListenerLine} from './listener-occlusion.js';
import {createViewProjector,projectViewPoint,namedView,dragView,keyboardOrbitView,keyboardZoomView} from './view-camera.js';
import {scenarios,scenarioObjects,metricScenario} from './navigation-scenarios.js';
import {FrontendDiagnostics} from './diagnostics.js';
import {uiReady,t} from './i18n.js';
import {syncToggleButton,syncToggleGroup,announceStatus} from './a11y.js';
await uiReady;
import {meterOnset,selectVisibleOnsets} from './transient-visual.js';
let diagnosticStorage=null;try{diagnosticStorage=localStorage;}catch{}
const diagnostics=new FrontendDiagnostics({storage:diagnosticStorage});
function diagnostic(kind,message,details={}){const event=diagnostics.record(kind,message,details);if(event)console.info('[Merula frontend]',JSON.stringify(event));}
const baseline=new URLSearchParams(location.search).get('navigation')==='off';
const navigation=new Navigation(),heading=new VisualHeading(),forecast=new NavigationForecast(),pattern=new SpatialPattern(),weakInertia=new WeakInertia(),listenerFollow=new ListenerFollow(),listenerCenter=listenerBoundsCenter(listenerLines);
let demoTick=0,spaceScale=null;
let scenario='turn',manualUntil=0,lastNavigation=0,gridOffset=[0,0,0],lastHeadingYaw=0,lastHeadingPitch=0,lastRollSeq=-1;
let listenerHidden=[],lastListenerOcclusion=-Infinity;
const lastOcclusion={yaw:NaN,tilt:NaN,zoom:NaN,aspect:NaN,followYaw:NaN,followPitch:NaN,followRoll:NaN,listenerHeight:NaN};
const navDomCache={headingStatusText:undefined,flowStatusText:undefined,flowResult:null,flowCoop:undefined,flowScene:undefined,flowObserver:undefined,flowConf:undefined,flowPred:undefined,flowDataset:undefined,energyStatusText:undefined,energyStatusTitle:undefined,patternHidden:undefined,patternStatusText:undefined,patternResult:null,patternVisible:undefined,patternDataset:undefined,headingNoteText:undefined,relocations:undefined,estimateResult:null,estimateYaw:NaN,estimatePitch:NaN,predNull:undefined,predPose:undefined,predFlow:undefined,predActive:undefined,predExitAfterMs:undefined,predFadeOutMs:undefined,predPoseAgeMs:undefined,predFlowAgeMs:undefined,estimateDataset:undefined};
const stats={estimate:[],cpu:[],gpu:[]},record=(name,value)=>{stats[name].push(value);if(stats[name].length>600)stats[name].shift();};
const $ = id => document.getElementById(id);
let channelIds = ['FL','FR','C','LFE','SL','SR','BL','BR','TFL','TFR','TBL','TBR'];
const channelDomById = new Map();
const fixtureRoot = '/contracts/visualization/v0/';
const qualityLabel = q => t(`app.quality.${q}`);
const keyOf = k => {const sid=String(k.sessionId);return `${sid.length}:${sid}:${k.streamEpoch}:${k.slot}:${k.generation}`;};
const clamp = (x,a=0,b=1) => Math.max(a,Math.min(b,x));
const dbText = x => x == null ? '—' : x.toFixed(1);
const signedDbText = x => x == null ? '—' : `${x > 0 ? '+' : ''}${x.toFixed(1)}`;
const upmixDirections = Object.fromEntries(Object.entries({FL:-30,FR:30,C:0,SL:-90,SR:90,BL:-150,BR:150}).map(([channel,az])=>[
  channel,[1.12*Math.sin(az*rad),0,-1.12*Math.cos(az*rad)]
]));
const savedListenerHeight=()=>{try{const raw=localStorage.getItem('merula.listenerHeight')??localStorage.getItem('merula.toiletHeight');const value=Number(raw);return raw!==null&&Number.isFinite(value)?clamp(value,-.2,.55):.2;}catch{return .2;}};
const readDefaultView=()=>{try{const value=JSON.parse(localStorage.getItem('merula.defaultView'));
  const height=value?.listenerHeight??value?.toiletHeight;
  if(value&&Number.isFinite(value.yaw)&&Number.isFinite(value.tilt)&&Number.isFinite(value.zoom)&&Number.isFinite(height))
    return {yaw:value.yaw,tilt:clamp(value.tilt,-Math.PI/2,Math.PI/2),zoom:clamp(value.zoom,.05,1.8),listenerHeight:clamp(height,-.2,.55)};
}catch{}return {yaw:-.28,tilt:.36,zoom:1,listenerHeight:savedListenerHeight()};};
const readCanvasShortcuts=()=>{try{return localStorage.getItem('merula.canvasShortcuts')!=='false';}catch{return true;}};
let defaultView=namedView('oblique',readDefaultView(),[],1);
const state = {mode:'navigation', source:'socket', connectionState:'connecting', paused:false, reduced:matchMedia('(prefers-reduced-motion: reduce)').matches, canvasShortcuts:readCanvasShortcuts(),
  snapshot:null, layout:null, selected:null, window:0, history:null, received:0, events:new Map(), objects:new Map(), weakEchoes:new Map(), transientUntil:new Map(), onsetHistory:new Map(), channelLatches:new Map(), scope:'', ...defaultView, error:''};
const objectKeyBySlot = new Map(), weakEchoKeyBySlot = new Map();
function setObjectEntry(key,entry){
  const slot=entry.object.objectKey.slot,prev=objectKeyBySlot.get(slot);
  if(prev!==undefined&&prev!==key){state.objects.delete(prev);state.transientUntil.delete(prev);}
  state.objects.set(key,entry);objectKeyBySlot.set(slot,key);
}
function deleteObjectEntry(key){
  const entry=state.objects.get(key);
  if(!entry)return false;
  state.objects.delete(key);
  const slot=entry.object.objectKey.slot;
  if(objectKeyBySlot.get(slot)===key)objectKeyBySlot.delete(slot);
  return true;
}
function evictObjectSlot(slot,keepKey){
  const prev=objectKeyBySlot.get(slot);
  if(prev!==undefined&&prev!==keepKey){state.objects.delete(prev);state.transientUntil.delete(prev);objectKeyBySlot.delete(slot);}
}
function clearObjects(){state.objects.clear();objectKeyBySlot.clear();}
function setWeakEcho(key,echo){
  const prev=weakEchoKeyBySlot.get(echo.slot);
  if(prev!==undefined&&prev!==key)state.weakEchoes.delete(prev);
  state.weakEchoes.set(key,echo);weakEchoKeyBySlot.set(echo.slot,key);
}
function deleteWeakEcho(key){
  const echo=state.weakEchoes.get(key);
  if(!echo)return false;
  state.weakEchoes.delete(key);
  if(weakEchoKeyBySlot.get(echo.slot)===key)weakEchoKeyBySlot.delete(echo.slot);
  return true;
}
function evictWeakEchoSlot(slot,keepKey){
  const prev=weakEchoKeyBySlot.get(slot);
  if(prev!==undefined&&prev!==keepKey){state.weakEchoes.delete(prev);weakEchoKeyBySlot.delete(slot);}
}
function clearWeakEchoes(){state.weakEchoes.clear();weakEchoKeyBySlot.clear();}
let schema, validate, seed, demoStart=performance.now(), lastDemo=0, lastDraw=0, lastStatus=0, socket=null, socketGeneration=0, historyGeneration=0, negotiated=false, selectorSignature='';
let replay=null,replayGeneration=0,replayManifest=null,hiddenReplayPlaying=false;
let replayScrubbing=false,replayResumeAfterScrub=false;
const notice = text => { announceStatus($('notice'), text); };
window.addEventListener('error',e=>diagnostic('runtime-error',e.message,{file:e.filename,line:e.lineno,stack:e.error?.stack}));
window.addEventListener('unhandledrejection',e=>diagnostic('unhandled-rejection',e.reason?.message||String(e.reason),{stack:e.reason?.stack}));
diagnostic('page-open','Frontend loaded');
const identityText = k => t('app.object.identity',{slot:k.slot,generation:k.generation});
function meter(peak,n=4800){const mean=peak*peak/2;return {sampleCount:n,sumSquares:mean*n,meanSquare:mean,samplePeak:peak,rmsDbfs:peak?10*Math.log10(mean):null,peakDbfs:peak?20*Math.log10(peak):null,silent:peak===0,overFullScale:peak>1};}
function spatial(p){const r=Math.hypot(...p)||1;return {position:p,positionValid:true,coordinateSystem:'listener-relative-x-right-y-up-z-back',provenance:'raw',units:'source-unverified',rendererPosition:[p[0]/r,-p[2]/r,p[1]/r],rendererTransform:'normalize-x-negz-y'};}
function simulate(now){
  const step=demoTick++,t=step/10,m=structuredClone(seed);
  if(state.snapshot&&state.snapshot.telemetrySeq>=step)return;
  m.telemetrySeq=step;m.sourceSequenceRange={start:step*10,endExclusive:(step+1)*10};m.audioSampleRange={start:step*4800,endExclusive:(step+1)*4800};
  m.sourceTimeUs=(step+1)*100000;m.publishedTimeUs=m.sourceTimeUs+1000;m.meterRevision='linear-v1-demo-ignored';
  for(const name of Object.keys(m.taps)){const tap=m.taps[name];tap.coverage={expectedSamples:4800,validSamples:4800,ratio:1};m.coverage[name]={...tap.coverage};}
  m.taps['decoded-input'].objects=[];
  for(const o of scenarioObjects(scenario,t)){
    m.taps['decoded-input'].objects.push({objectKey:{sessionId:m.sessionId,streamEpoch:0,slot:o.slot,generation:o.generation},sourceIdent:100+o.slot,kind:'dynamic',staticType:null,
      spatial:spatial(o.p),meter:meter(o.peak*(.8+.2*Math.sin(t+o.slot))),activeDurationUs:Math.floor(t*1e6),applicationName:null,sourceCategory:null});
  }
  for(let i=0;i<12;i++){
    const peak=10**((-38+24*(.5+.5*Math.sin(t*.8+i*.7)))/20);
    m.taps['render-ready'].channels[i].meter=meter(peak);m.taps['render-ready'].channels[i].validDurationUs=100000;
  }
  if(step%9===0){const o=m.taps['decoded-input'].objects[Math.floor(step/9)%m.taps['decoded-input'].objects.length];m.events=[{eventId:`demo-${step}`,objectKey:o.objectKey,kind:'onset',sourceTimeUs:m.sourceTimeUs,
    expiresTimeUs:m.sourceTimeUs+600000,spatial:o.spatial,strength:.8,risePerSecond:20,endReason:null,exactEosSample:null}];}
  if(scenario==='gap'&&step%40>20)return;
  accept(m);
}
function visibleOnsets(sourceNow){
  return selectVisibleOnsets(state.events.values(),sourceNow,spaceScale);
}
function historyMatchesSnapshot(history,snapshot){
  return Boolean(history&&snapshot&&['routeId','sessionId','streamEpoch','layoutRevision','meterRevision'].every(k=>history[k]===snapshot[k]));
}
function historyMatchesScope(history,snapshot){
  return Boolean(history&&snapshot&&['routeId','sessionId','streamEpoch'].every(k=>history[k]===snapshot[k]));
}
function invalidateHistory(){
  historyGeneration++;
  state.history=null;
  state.window=0;
  syncHistoryWindow(0);
}
function accept(m,{validated=false}={}){
  if(!validated)validate(m);
  if(m.messageType==='layout'){state.layout=m;updateUI();return;}
  if(m.messageType==='history'){if(state.source==='socket'&&state.snapshot&&!historyMatchesSnapshot(m,state.snapshot))return;state.history=m;updateUI();return;}
  if(m.messageType==='negotiated'){negotiated=true;$('frameLabel').textContent=t('app.scene.frameRate',{rate:m.publishRateHz});return;}
  if(m.messageType!=='snapshot')return;
  if(state.source==='socket')assert(negotiated,t('app.error.negotiatedFirst'));
  const scope=JSON.stringify([m.routeId,m.sessionId,m.streamEpoch]);
  if(state.scope===scope&&state.snapshot){assert(m.telemetrySeq>state.snapshot.telemetrySeq&&m.sourceSequenceRange.start>=state.snapshot.sourceSequenceRange.endExclusive,t('app.error.duplicateSnapshot'));}
  if(state.scope!==scope){
    const historyIncompatible=state.history&&!(state.source==='socket'?historyMatchesSnapshot(state.history,m):historyMatchesScope(state.history,m));
    if(state.scope!==''||historyIncompatible||(state.window&&!state.history))invalidateHistory();
    lastSpectrumSignature=null;state.events.clear();clearObjects();clearWeakEchoes();state.transientUntil.clear();state.onsetHistory.clear();state.channelLatches.clear();state.selected=null;state.scope=scope;spaceScale=null;navigation.reset();heading.reset();weakInertia.reset();listenerFollow.reset();lastHeadingYaw=lastHeadingPitch=0;lastRollSeq=-1;forecast.reset();pattern.reset();gridOffset=[0,0,0];
  }else if(state.source==='socket'&&(state.window||state.history)&&((state.snapshot&&(state.snapshot.meterRevision!==m.meterRevision||state.snapshot.layoutRevision!==m.layoutRevision))||(state.history&&!historyMatchesSnapshot(state.history,m)))){
    invalidateHistory();
  }
  for(const ch of m.taps['render-ready'].channels)observeChannelMeter(ch.channelId,ch.meter);
  if(state.snapshot&&state.snapshot.meterRevision!==m.meterRevision){heading.reset();weakInertia.reset();listenerFollow.reset();lastHeadingYaw=lastHeadingPitch=0;lastRollSeq=-1;forecast.reset();pattern.reset();gridOffset=[0,0,0];}
  if(state.snapshot&&(m.sourceTimeUs<=state.snapshot.sourceTimeUs||m.sourceTimeUs-state.snapshot.sourceTimeUs>550000))forecast.reset();
  const estimateStart=performance.now();if(!baseline){navigation.ingest(m,{stableScale:state.source==='demo'&&metricScenario(scenario),sourceSpace:state.source==='replay'||state.source==='socket'&&m.dataOrigin==='measured'});pattern.ingest(m);}record('estimate',performance.now()-estimateStart);
  const sourceContinuous=state.snapshot&&m.sourceTimeUs>state.snapshot.sourceTimeUs&&m.sourceTimeUs-state.snapshot.sourceTimeUs<=250000&&state.snapshot.sourceSequenceRange.endExclusive===m.sourceSequenceRange.start;
  const previousSourceTimeUs=state.snapshot?.sourceTimeUs;
  const interval=state.snapshot?Math.min(250,Math.max(10,(m.sourceTimeUs-state.snapshot.sourceTimeUs)/1000)):100;
  state.snapshot=m;state.received=performance.now();state.error='';
  if(!baseline)forecast.observe(navigation,state.received);
  // Classify the onset halos that the UI actually displays. The telemetry
  // contains many onset candidates that never receive a halo.
  const serverOnsets=new Set();
  for(const e of m.events){if(!state.events.has(e.eventId))state.events.set(e.eventId,e);
    if(e.kind==='onset'){const key=keyOf(e.objectKey);serverOnsets.add(key);state.onsetHistory.set(key,e.sourceTimeUs);}}
  const tap=m.taps['decoded-input'];
  if(state.source==='socket'&&m.dataOrigin==='measured'&&sourceContinuous&&tap.quality==='live'&&tap.snapshotComplete){
    for(const o of tap.objects){const key=keyOf(o.objectKey);if(serverOnsets.has(key))continue;
      const previous=state.objects.get(key)?.object;
      const inferred=meterOnset(previous,o,m.sourceTimeUs-previousSourceTimeUs,state.onsetHistory.get(key)??-Infinity,m.sourceTimeUs);
      if(inferred){inferred.eventId=`visual-${m.telemetrySeq}-${key}`;state.events.set(inferred.eventId,inferred);state.onsetHistory.set(key,m.sourceTimeUs);}}
  }
  for(const [id,e]of state.events)if(e.expiresTimeUs<=m.sourceTimeUs)state.events.delete(id);
  while(state.events.size>256)state.events.delete(state.events.keys().next().value);
  for(const e of visibleOnsets(m.sourceTimeUs))if(e.objectKey){
    const k=keyOf(e.objectKey);
    state.transientUntil.set(k,Math.max(state.transientUntil.get(k)||0,e.expiresTimeUs+200000));
    deleteWeakEcho(k);
  }
  for(const [k,until] of state.transientUntil)if(until<=m.sourceTimeUs)state.transientUntil.delete(k);
  const seen=new Set();
  const windowMs=1000*(m.audioSampleRange.endExclusive-m.audioSampleRange.start)/m.sampleRate;
  if(spaceScale===null)spaceScale=referenceScale(tap.objects);
  for(const o of tap.objects){const k=keyOf(o.objectKey);seen.add(k);
    evictWeakEchoSlot(o.objectKey.slot,k);
    evictObjectSlot(o.objectKey.slot,k);
    const previous=state.objects.get(k),trail=previous?.trail||[];
    if(o.spatial.positionValid&&o.spatial.position&&Math.hypot(o.spatial.position[0],o.spatial.position[1],o.spatial.position[2])){const r=Math.hypot(o.spatial.position[0],o.spatial.position[1],o.spatial.position[2]);trail.push([o.spatial.position[0]/r,o.spatial.position[1]/r,o.spatial.position[2]/r]);if(trail.length>10)trail.shift();}
    const continuous=previous&&sourceContinuous&&tap.quality==='live'&&tap.snapshotComplete;
    const activityInterval=continuous?interval:Math.min(interval,windowMs);
    const sustained=o.meter.rmsDbfs!==null&&o.meter.rmsDbfs>-42?(continuous?(previous.sustained||0)+activityInterval:activityInterval):0;
    const targetEnergy=clamp(((o.meter.rmsDbfs??-60)+60)/60),priorEnergy=continuous?(previous.visualEnergy||0):0;
    const visualEnergy=priorEnergy+(targetEnergy-priorEnergy)*(1-Math.exp(-interval/(targetEnergy>priorEnergy?80:450)));
    const transient=(state.transientUntil.get(k)||0)>m.sourceTimeUs;
    const cloud=updateCloudEnvelope(previous,o.meter.rmsDbfs,activityInterval,continuous,sustained,transient);
    const weakField=updateWeakField(previous,o,interval,continuous,spaceScale,transient);
    if(weakField.active)deleteWeakEcho(k);
    else if(!transient&&continuous&&previous?.weakField?.active&&(o.meter.rmsDbfs===null||o.meter.rmsDbfs<-64||!o.spatial.positionValid)){
      const p=mapPosition(previous.object.spatial.position,spaceScale),from=previous.from?mapPosition(previous.from,spaceScale):null;
      const echo=createWeakEcho({p,from,intervalMs:previous.interval,weakField:previous.weakField,slot:o.objectKey.slot,startUs:m.sourceTimeUs});
      if(echo)setWeakEcho(k,echo);
    }
    setObjectEntry(k,{object:o,seen:state.received,trail,from:continuous?previous.object.spatial.position:o.spatial.position,interval,sustained,visualEnergy,weakField,cloud,cloudFrom:continuous?previous.cloud?.mix||0:0});}
  if(tap.snapshotComplete&&tap.quality==='live')for(const [k,v] of state.objects)if(!seen.has(k)){
    const p=v.object.spatial.positionValid?mapPosition(v.object.spatial.position,spaceScale):null;
    const from=v.from?mapPosition(v.from,spaceScale):null;
    const echo=state.received-v.seen<=300&&(state.transientUntil.get(k)||0)<=m.sourceTimeUs?createWeakEcho({p,from,intervalMs:v.interval,weakField:v.weakField,slot:v.object.objectKey.slot,startUs:m.sourceTimeUs}):null;
    if(echo)setWeakEcho(k,echo);
    deleteObjectEntry(k);
  }
  while(state.weakEchoes.size>32)deleteWeakEcho(state.weakEchoes.keys().next().value);
  for(const [k,v]of state.objects)if(state.received-v.seen>2000)deleteObjectEntry(k);
  if(!state.paused)updateUI();
}
function observeChannelMeter(channelId,meter){
  const prev=state.channelLatches.get(channelId)||{peakHoldDbfs:null,clipped:false,clipSnapshots:0};
  const next={...prev};
  if(meter.sampleCount>0&&!meter.silent&&meter.peakDbfs!=null){
    next.peakHoldDbfs=next.peakHoldDbfs==null?meter.peakDbfs:Math.max(next.peakHoldDbfs,meter.peakDbfs);
  }
  if(meter.overFullScale){
    next.clipped=true;
    next.clipSnapshots+=1;
  }
  state.channelLatches.set(channelId,next);
}
function quality(name){if(!state.snapshot)return 'disconnected';if(state.source==='socket'&&(!socket||socket.readyState!==WebSocket.OPEN))return 'disconnected';if(state.source==='socket'&&performance.now()-state.received>1500)return 'stale';return state.snapshot.taps[name].quality;}
const displayedChannels=()=>state.window&&state.history?state.history.channels.map(c=>{const peak=c.samplePeak,peakDbfs=peak!=null&&peak>0?20*Math.log10(peak):null;return {...c,band:'all',meter:{meanSquare:c.meanSquare,rmsDbfs:c.meanSquare?10*Math.log10(c.meanSquare):null,samplePeak:peak,peakDbfs,silent:c.validSamples>0&&c.sumSquares===0,overFullScale:peak!=null&&peak>1,sampleCount:c.validSamples}};}):state.snapshot?.taps['render-ready'].channels||[];
function channelLatchState(channelId,meter){
  const isHistory=Boolean(state.window&&state.history);
  if(isHistory){
    const peakHoldDbfs=meter.sampleCount>0&&!meter.silent&&meter.peakDbfs!=null?meter.peakDbfs:null;
    const clipped=Boolean(meter.overFullScale);
    const clipSnapshots=clipped?'≥1':(meter.sampleCount>0&&meter.samplePeak!=null?'0':t('common.unavailable'));
    return {peakHoldDbfs,clipped,clipSnapshots,isHistory:true};
  }
  const latch=state.channelLatches.get(channelId);
  return {peakHoldDbfs:latch?.peakHoldDbfs??null,clipped:Boolean(latch?.clipped),clipSnapshots:String(latch?.clipSnapshots??0),isHistory:false};
}
function displayedUpmix(){
  if(state.mode!=='navigation'||state.source==='socket'&&!hasLiveSnapshot())return [];
  return state.snapshot?.pcmUpmixedBed||[];
}
function hasLiveSnapshot(){return socket?.readyState===WebSocket.OPEN&&state.snapshot&&performance.now()-state.received<=1500;}
let upmixAvailable=false,upmixActivity='';
function rows(target,items){target.replaceChildren();for(const [a,b,tone]of items){const row=document.createElement('div');row.className='status-row';const span=document.createElement('span'),strong=document.createElement('b');span.textContent=a;strong.textContent=b;if(tone)strong.className=`tone-${tone}`;row.append(span,strong);target.append(row);}}
function updateUpmixPanel(){
  const bed=displayedUpmix();
  if(state.source==='socket'&&bed.length)upmixAvailable=true;
  const panel=$('pcmUpmixedBed');
  panel.hidden=state.mode!=='navigation'||!(bed.length||state.source==='socket'&&upmixAvailable);
  if(panel.hidden)return;
  $('pcmUpmixedBedStatus').textContent=bed.length?t('app.aside.upmixActive'):!hasLiveSnapshot()?t('common.waitingData'):upmixActivity||t('app.aside.upmixNone');
  const meters=$('pcmUpmixedBedRows');
  meters.hidden=!bed.length;
  if(bed.length&&panel.open)rows(meters,bed.map(({channelId,meter})=>[
    channelId,meter.silent?t('common.silent'):`${dbText(meter.rmsDbfs)} dBFS`
  ]));
}
$('pcmUpmixedBed').addEventListener('toggle',()=>{if($('pcmUpmixedBed').open)updateUpmixPanel();});
function updateLiveBar(){
  const bar=$('liveBar');
  const overlay=$('offlineOverlay');
  const isSocket=state.source==='socket';
  const connected=isSocket&&socket?.readyState===WebSocket.OPEN;
  if(overlay)overlay.hidden=!(isSocket&&!state.snapshot&&!connected);
  if(!bar)return;
  const endpoint=$('endpoint').value.trim();
  const retrying=isSocket&&!connected&&liveWanted&&(reconnectTimer!==null||retryingInFlight);
  const connecting=isSocket&&state.connectionState==='connecting'&&!connected&&!retrying;
  bar.classList.toggle('connected',connected);
  bar.classList.toggle('offline',isSocket&&!connected&&!connecting);
  $('liveEndpoint').textContent=endpoint;
  $('liveEndpoint').hidden=!isSocket;
  $('liveBarSep').hidden=!isSocket;
  if(isSocket){
    $('liveStatus').textContent=connected?t('app.liveBar.connected'):connecting?t('app.liveBar.connecting'):t('app.liveBar.disconnected');
    const baseError=state.error||t('app.error.backendNotRunning');
    let detailText='';
    if(connecting)detailText=t('app.liveBar.connectingDetail');
    else if(!connected){
      if(retryingInFlight)detailText=t('app.liveBar.retryingDetail',{error:baseError,attempt:Math.min(reconnectAttempts,MAX_RECONNECT_ATTEMPTS),max:MAX_RECONNECT_ATTEMPTS});
      else if(retrying&&reconnectCountdownSec>0)detailText=t('app.liveBar.countdownDetail',{error:baseError,seconds:reconnectCountdownSec,attempt:Math.min(reconnectAttempts+1,MAX_RECONNECT_ATTEMPTS),max:MAX_RECONNECT_ATTEMPTS});
      else if(reconnectPaused)detailText=t('app.liveBar.pausedDetail',{error:baseError,max:MAX_RECONNECT_ATTEMPTS});
      else detailText=state.error||t('app.liveBar.offlineFallback');
    }
    $('liveDetail').textContent=detailText;
    $('liveDetail').hidden=!detailText;
    $('liveReconnect').hidden=connected;
    $('liveReconnect').textContent=t('app.liveBar.retryNow');
    const canStop=connected||(liveWanted&&!reconnectPaused);
    $('liveDisconnect').hidden=!canStop;
    $('liveDisconnect').textContent=connected?t('app.liveBar.disconnect'):t('app.liveBar.stopRetrying');
    $('liveEditEndpoint').hidden=connected;
    $('liveSwitchDemo').hidden=false;
    $('liveConnectLive').hidden=true;
  }else if(state.source==='demo'){
    $('liveStatus').textContent=t('app.source.demo');
    $('liveDetail').hidden=true;
    $('liveReconnect').hidden=true;
    $('liveDisconnect').hidden=true;
    $('liveEditEndpoint').hidden=true;
    $('liveSwitchDemo').hidden=true;
    $('liveConnectLive').hidden=false;
  }else{
    $('liveStatus').textContent=state.source==='replay'?t('app.source.replay'):t('app.source.offlineRecord');
    $('liveDetail').hidden=true;
    $('liveReconnect').hidden=true;
    $('liveDisconnect').hidden=true;
    $('liveEditEndpoint').hidden=true;
    $('liveSwitchDemo').hidden=false;
    $('liveConnectLive').hidden=false;
  }
  syncConnectButton();
}
function updateUI(){
  updateLiveBar();
  const ids=state.layout?.channels.map(c=>c.channelId);
  if(ids&&ids.join(',')!==channelIds.join(','))buildChannelButtons(ids);
  $('channelCaption').textContent=t('app.channel.caption',{count:channelIds.length});

  const m=state.snapshot||state.history;
  if(!m){
    const connected=state.source==='socket'&&socket?.readyState===WebSocket.OPEN;
    $('sourceLabel').textContent=state.source==='socket'?t('app.source.liveTelemetry'):state.source==='replay'?t('app.source.replay'):state.source==='import'?t('app.source.offlineRecord'):t('app.source.demo');
    document.querySelector('.source-tag').classList.toggle('measured',connected);
    document.querySelector('.live-dot')?.classList.toggle('measured',connected);
    $('quality').textContent=state.source==='socket'?(connected?t('app.liveBar.connected'):state.connectionState==='connecting'?t('app.liveBar.connecting'):t('app.liveBar.disconnected')):t('common.waitingData');
    $('inputQuality').textContent=qualityLabel(quality('decoded-input'));
    $('outputQuality').textContent=qualityLabel(quality('render-ready'));
    $('objectCount').textContent='—';
    $('coverage').textContent='—';
    $('drops').textContent='—';
    $('footerState').textContent=t('app.footer.state',{source:state.source==='socket'?t('app.source.liveTelemetry'):t('app.source.demo')});
    for(const id of channelIds){
      const dom=channelDomById.get(id);if(!dom)continue;
      dom.meterFill.style.height='0%';
      dom.peakBar.hidden=true;
      dom.value.textContent='—';
      dom.peakValue.textContent='Pk —';
      dom.node.classList.remove('clipped');
      dom.clipBadge.hidden=true;
      dom.roleTag.hidden=false;
      syncToggleButton(dom.node,state.selected===id,'selected');
    }
    if($('clipSummary')){$('clipSummary').hidden=true;$('clipSummary').textContent='';}
    if($('resetClip'))$('resetClip').disabled=true;
    updateUpmixPanel();
    updateInspector();
    return;
  }
  const simulated=m.dataOrigin==='simulated';
  const liveMeasured=!simulated&&state.source==='socket'&&socket?.readyState===WebSocket.OPEN;
  $('sourceLabel').textContent=state.source==='replay'?t('app.source.replay'):simulated?(state.source==='import'?t('app.source.importSimulated'):t('app.source.demo')):(state.source==='import'?t('app.source.importMeasured'):t('app.source.liveTelemetry'));
  document.querySelector('.source-tag').classList.toggle('measured',!simulated);
  document.querySelector('.live-dot')?.classList.toggle('measured',liveMeasured);
  const q=quality(state.mode==='navigation'?'decoded-input':'render-ready');$('quality').textContent=t(simulated?'app.quality.prefixSimulated':'app.quality.prefixMeasured',{quality:qualityLabel(q)});
  $('inputQuality').textContent=qualityLabel(quality('decoded-input'));$('outputQuality').textContent=qualityLabel(quality('render-ready'));
  $('objectCount').textContent=m.taps?.['decoded-input'].objects.length??'—';
  const c=state.window&&state.history?state.history.coverage:m.taps[state.mode==='navigation'?'decoded-input':'render-ready'].coverage;
  $('coverage').textContent=`${(c.ratio*100).toFixed(c.ratio===1?0:1)}%`;
  $('drops').textContent=m.droppedBlocks?`${m.droppedBlocks['decoded-input']+m.droppedBlocks['render-ready']} / ${m.eventOverflow}`:'—';
  const sameLayout=state.layout?.layoutRevision===m.layoutRevision&&state.layout?.routeId===m.routeId;
  const layoutName=[...outputLayouts,...deviceLayouts].find(p=>'ideal'+p.id.replaceAll('.','')+'-v1'===state.layout?.layoutRevision)?.id;
  $('layoutLabel').textContent=sameLayout?t('app.aside.layoutIdeal',{layout:layoutName??t('app.aside.layoutUnknownName')}):t('app.aside.layoutUnknown');
  $('footerState').textContent=t('app.footer.state',{source:m.routeId});
  if(!state.error)notice(state.source==='replay'?(state.window?t('app.notice.replayHistory'):t('app.notice.replayLive')):state.source==='socket'?(simulated?t('app.notice.socketSimulated'):t('app.notice.socketMeasured')):state.source==='import'?t('app.notice.import'):state.window?t('app.notice.demoHistory'):t('app.notice.demoLive'));
  const sig=[...state.objects.keys()].join('|');if(sig!==selectorSignature){selectorSignature=sig;const empty=document.createElement('option');empty.value='';empty.textContent=t('app.aside.selectObjectOption');$('objectSelect').replaceChildren(empty);for(const [k,{object:o}]of state.objects){const option=document.createElement('option');option.value=k;option.textContent=identityText(o.objectKey)+(o.kind==='static'?t('app.object.staticSuffix'):!o.spatial.positionValid?t('app.object.unpositionedSuffix'):'');$('objectSelect').append(option);}}
  $('objectSelect').value=state.objects.has(state.selected)?state.selected:'';
  const channels=displayedChannels();
  updateUpmixPanel();
  const isHistory=Boolean(state.window&&state.history);
  let clippedCount=0,hasAnyPeakHold=false;
  for(const c of channels){const dom=channelDomById.get(c.channelId);if(!dom)continue;const meter=c.meter;
    const {peakHoldDbfs,clipped}=channelLatchState(c.channelId,meter);
    if(clipped)clippedCount++;
    if(peakHoldDbfs!=null)hasAnyPeakHold=true;
    dom.meterFill.style.height=`${meter.rmsDbfs==null?0:clamp((meter.rmsDbfs+60)/60)*100}%`;
    const showPeak=meter.sampleCount>0&&!meter.silent&&meter.peakDbfs!=null;
    dom.peakBar.hidden=!showPeak;
    if(showPeak)dom.peakBar.style.bottom=`${clamp((meter.peakDbfs+60)/60)*100}%`;
    dom.value.textContent=meter.sampleCount===0?t('common.noData'):meter.silent?t('common.silent'):`${dbText(meter.rmsDbfs)} dB`;
    dom.peakValue.textContent=peakHoldDbfs!=null?`Pk ${signedDbText(peakHoldDbfs)} dB`:'Pk —';
    dom.node.classList.toggle('clipped',clipped);
    dom.clipBadge.hidden=!clipped;
    dom.roleTag.hidden=clipped;
    syncToggleButton(dom.node,state.selected===c.channelId,'selected');
  }
  const clipSummary=$('clipSummary');
  if(clipSummary){
    clipSummary.hidden=clippedCount===0;
    clipSummary.textContent=clippedCount>0?t('app.channel.clipSummary',{count:clippedCount}):'';
  }
  const resetClip=$('resetClip');
  if(resetClip)resetClip.disabled=isHistory||(clippedCount===0&&!hasAnyPeakHold);
  $('historyNote').textContent=state.window?(state.history?t('app.channel.historyCoverage',{percent:(state.history.coverage.ratio*100).toFixed(2),seconds:1}):t('app.channel.historyLoading')):t('app.channel.historyRmsNote');
  updateInspector();
}
function updateInspector(){
  const target=$('inspector');target.classList.toggle('empty',!state.selected);
  if(!state.selected){target.textContent=t('app.aside.inspectorEmpty');return;}
  if(channelIds.includes(state.selected)){
    const c=displayedChannels().find(c=>c.channelId===state.selected);if(!c)return;
    const {peakHoldDbfs,clipped,clipSnapshots}=channelLatchState(c.channelId,c.meter);
    const samplePeakDbfs=c.meter.peakDbfs??(c.meter.samplePeak!=null&&c.meter.samplePeak>0?20*Math.log10(c.meter.samplePeak):null);
    const samplePeakClipped=Boolean(c.meter.overFullScale);
    $('selectionTitle').textContent=t('app.inspector.channelTitle',{channel:c.channelId});
    rows(target,[
      ['RMS',`${dbText(c.meter.rmsDbfs)} dBFS`],
      ['Sample peak',c.meter.samplePeak==null?t('common.unknown'):`${signedDbText(samplePeakDbfs)} dBFS`,samplePeakClipped?'clip':''],
      [t('app.inspector.peakHold'),`${signedDbText(peakHoldDbfs)} dBFS`,clipped?'clip':''],
      [t('app.inspector.clippingStatus'),clipped?t('app.inspector.clippingOver'):t('app.inspector.clippingOk'),clipped?'clip':''],
      [t('app.inspector.clipSnapshots'),clipSnapshots],
      [t('app.inspector.spatialPosition'),c.channelId==='LFE'?t('app.inspector.nonDirectional'):t('app.inspector.idealDirection')],
      [t('app.inspector.tap'),'render-ready'],
    ]);return;
  }
  const o=state.objects.get(state.selected)?.object;
  if(!o){$('selectionTitle').textContent=t('app.object.endedTitle');target.textContent=t('app.object.endedBody');return;}
  $('selectionTitle').textContent=identityText(o.objectKey);
  rows(target,[[t('app.inspector.type'),o.kind==='static'?t('app.inspector.staticBed'):t('app.inspector.dynamicObject')],['RMS',`${dbText(o.meter.rmsDbfs)} dBFS`],[t('app.inspector.rawCoords'),o.spatial.position?.map(v=>v.toFixed(2)).join(', ')||t('common.unknown')],[t('app.inspector.sourceCategory'),o.sourceCategory==='speech-candidate'?t('app.inspector.voiceCandidate'):isVoiceCategory(o.sourceCategory)?t('app.inspector.voiceLabeled'):o.sourceCategory||t('app.inspector.unclassified')],[t('app.inspector.appOwner'),o.applicationName||t('common.unknown')],['gain',state.snapshot.taps['decoded-input'].gainMode],[t('app.inspector.positionUnits'),t('app.inspector.sourceUnitsUnverified')]]);
}
function buildChannelButtons(ids){
 channelIds=[...ids];channelDomById.clear();$('channels').replaceChildren();
for(const name of channelIds){const b=document.createElement('button');b.className='channel'+(name==='LFE'?' lfe':'');b.dataset.channel=name;b.title=t('app.channel.tooltip',{channel:name});syncToggleButton(b,state.selected===name,'selected');
  const head=document.createElement('div');head.className='channel-name';head.textContent=name;
  const label=document.createElement('span');label.className='channel-role';label.textContent=name==='LFE'?'LOW':name.startsWith('T')?'TOP':'BED';
  const clipBadge=document.createElement('span');clipBadge.className='clip-badge';clipBadge.textContent='CLIP';clipBadge.hidden=true;
  head.append(label,clipBadge);
  const track=document.createElement('div');track.className='meter-track';
  const zeroLine=document.createElement('div');zeroLine.className='meter-zero-line';zeroLine.title='0 dBFS';
  const fill=document.createElement('div');fill.className='meter-fill';
  const peak=document.createElement('div');peak.className='meter-peak';peak.hidden=true;
  track.append(zeroLine,fill,peak);
  const value=document.createElement('div');value.className='value';value.textContent='—';
  const peakValue=document.createElement('div');peakValue.className='peak-value';peakValue.textContent='Pk —';
  b.append(head,track,value,peakValue);b.onclick=()=>{state.selected=name;updateUI();};$('channels').append(b);
  channelDomById.set(name,{node:b,meterFill:fill,peakBar:peak,value,peakValue,clipBadge,roleTag:label});}

}
buildChannelButtons(channelIds);

// Small WebGL2 renderer: shared buffers, one line pass and one point pass.
const canvas=$('scene'),gl=canvas.getContext('webgl2',{alpha:true,antialias:true});
let program,buffer,pointMode,cloudTime,vertexCount=0,picks=[],lastSpectrumSignature=null;
const vertices=new Float32Array(20000*7),spectrumDb=new Float64Array(SPECTRUM_POINT_COUNT),spectrumPoint=[0,0,0];
const gpuTimer=gl?.getExtension('EXT_disjoint_timer_query_webgl2'),gpuPending=[];
if(gl){
  function shader(type,source){const s=gl.createShader(type);gl.shaderSource(s,source);gl.compileShader(s);assert(gl.getShaderParameter(s,gl.COMPILE_STATUS),gl.getShaderInfoLog(s));return s;}
  program=gl.createProgram();gl.attachShader(program,shader(gl.VERTEX_SHADER,`#version 300 es
  in vec2 p;in vec4 color;in float size;out vec4 c;void main(){gl_Position=vec4(p,0.,1.);gl_PointSize=size;c=color;}`));
  gl.attachShader(program,shader(gl.FRAGMENT_SHADER,`#version 300 es
  precision highp float;in vec4 c;uniform int points;uniform float clock;out vec4 outColor;
  float hash(vec2 p){return fract(sin(dot(p,vec2(127.1,311.7)))*43758.5453);}
  float noise(vec2 p){vec2 i=floor(p),f=fract(p);f=f*f*(3.-2.*f);return mix(mix(hash(i),hash(i+vec2(1,0)),f.x),mix(hash(i+vec2(0,1)),hash(i+vec2(1,1)),f.x),f.y);}
  void main(){float a=1.;if(points>0){vec2 p=(gl_PointCoord-.5)*2.;float r=length(p);if(r>1.)discard;
    if(points==2){vec2 uv=p*3.+vec2(clock*.055,-clock*.035);float n=.55*noise(uv)+.3*noise(uv*2.1)+.15*noise(uv*4.3);a=exp(-r*r*3.6)*(1.-smoothstep(.65,1.,r))*(.35+.9*n);}else a=pow(1.-r,1.3);}
    outColor=vec4(c.rgb,c.a*a);}`));
  gl.linkProgram(program);assert(gl.getProgramParameter(program,gl.LINK_STATUS),gl.getProgramInfoLog(program));gl.useProgram(program);buffer=gl.createBuffer();gl.bindBuffer(gl.ARRAY_BUFFER,buffer);gl.bufferData(gl.ARRAY_BUFFER,vertices.byteLength,gl.DYNAMIC_DRAW);
  for(const [name,size,offset]of [['p',2,0],['color',4,2],['size',1,6]]){const loc=gl.getAttribLocation(program,name);gl.enableVertexAttribArray(loc);gl.vertexAttribPointer(loc,size,gl.FLOAT,false,28,offset*4);}
  pointMode=gl.getUniformLocation(program,'points');cloudTime=gl.getUniformLocation(program,'clock');gl.enable(gl.BLEND);gl.blendFunc(gl.SRC_ALPHA,gl.ONE_MINUS_SRC_ALPHA);
}else $('fallback').hidden=false;
let frameProject=null,camCy=1,camSy=0,camCx=1,camSx=0,camScale=.69,camScaleX=.69;
const tintScratch=[0,0,0],ringPrev=[0,0,0],ringCurr=[0,0,0],sparkPoint=[0,0,0],burstPoint=[0,0,0];
const cloudPuffPool=Array.from({length:192},()=>({x:0,y:0,depth:0,energy:0,size:0,opacity:0,r:0,g:0,b:0}));
function project(p){return frameProject?frameProject(p):projectViewPoint(p,state,canvas.width/canvas.height);}
function vertexXYZ(x,y,z,r,g,b,a,size=1){const i=vertexCount*7;if(i+7>vertices.length)return;const xx=x*camCy+z*camSy,zz=-x*camSy+z*camCy,yy=y*camCx-zz*camSx,depth=-y*camSx-zz*camCx,persp=3.9/Math.max(.5,3.9+depth);vertices[i]=xx*camScaleX*persp;vertices[i+1]=yy*camScale*persp;vertices[i+2]=r;vertices[i+3]=g;vertices[i+4]=b;vertices[i+5]=a;vertices[i+6]=size;vertexCount++;}
function vertex(p,r,g,b,a,size=1){vertexXYZ(p[0],p[1],p[2],r,g,b,a,size);}
let weakMembraneBuf=new Float32Array(2048*4),weakStrokeBuf=new Float32Array(2048*10),weakMembraneLen=0,weakStrokeLen=0;
function pushWeakStroke(a,b,r,g,bl,al){
  const needed=weakStrokeLen+10;
  if(needed>weakStrokeBuf.length){let cap=weakStrokeBuf.length;while(cap<needed)cap*=2;const next=new Float32Array(cap);next.set(weakStrokeBuf);weakStrokeBuf=next;}
  const o=weakStrokeLen;
  weakStrokeBuf[o]=a[0];weakStrokeBuf[o+1]=a[1];weakStrokeBuf[o+2]=a[2];
  weakStrokeBuf[o+3]=b[0];weakStrokeBuf[o+4]=b[1];weakStrokeBuf[o+5]=b[2];
  weakStrokeBuf[o+6]=r;weakStrokeBuf[o+7]=g;weakStrokeBuf[o+8]=bl;weakStrokeBuf[o+9]=al;
  weakStrokeLen=needed;
}
function pushWeakMembraneTriangle(x0,y0,z0,a0,x1,y1,z1,a1,x2,y2,z2,a2,weight){
  const needed=weakMembraneLen+12;
  if(needed>weakMembraneBuf.length){let cap=weakMembraneBuf.length;while(cap<needed)cap*=2;const next=new Float32Array(cap);next.set(weakMembraneBuf);weakMembraneBuf=next;}
  const o=weakMembraneLen;
  weakMembraneBuf[o]=x0;weakMembraneBuf[o+1]=y0;weakMembraneBuf[o+2]=z0;weakMembraneBuf[o+3]=a0*weight;
  weakMembraneBuf[o+4]=x1;weakMembraneBuf[o+5]=y1;weakMembraneBuf[o+6]=z1;weakMembraneBuf[o+7]=a1*weight;
  weakMembraneBuf[o+8]=x2;weakMembraneBuf[o+9]=y2;weakMembraneBuf[o+10]=z2;weakMembraneBuf[o+11]=a2*weight;
  weakMembraneLen=needed;
}
function vertexScreen(x,y,r,g,b,a,size=1){const i=vertexCount*7;if(i+7>vertices.length)return;vertices[i]=x;vertices[i+1]=y;vertices[i+2]=r;vertices[i+3]=g;vertices[i+4]=b;vertices[i+5]=a;vertices[i+6]=size;vertexCount++;}
function vertexPick(p,r,g,b,a,size=1){const i=vertexCount*7;if(i+7>vertices.length)return;const x=p[0],y=p[1],z=p[2],xx=x*camCy+z*camSy,zz=-x*camSy+z*camCy,yy=y*camCx-zz*camSx,depth=-y*camSx-zz*camCx,persp=3.9/Math.max(.5,3.9+depth),sx=xx*camScaleX*persp,sy=yy*camScale*persp;vertices[i]=sx;vertices[i+1]=sy;vertices[i+2]=r;vertices[i+3]=g;vertices[i+4]=b;vertices[i+5]=a;vertices[i+6]=size;vertexCount++;return [sx,sy,depth];}
function line(a,b,r,g,bCol,alpha){vertex(a,r,g,bCol,alpha);vertex(b,r,g,bCol,alpha);}
function flush(points){gl.uniform1i(pointMode,points==='cloud'?2:points===true?1:0);gl.bufferSubData(gl.ARRAY_BUFFER,0,vertices.subarray(0,vertexCount*7));gl.drawArrays(points==='triangles'?gl.TRIANGLES:points?gl.POINTS:gl.LINES,0,vertexCount);vertexCount=0;}
function tintInto(db,out){const t=clamp((db+60)/60),low=t<.6,f=low?t/.6:(t-.6)/.4;const ar=low?.08:.16,ag=low?.22:.64,ab=low?.29:.60,br=low?.16:.94,bg=low?.64:.82,bb=low?.60:.52;out[0]=ar+(br-ar)*f;out[1]=ag+(bg-ag)*f;out[2]=ab+(bb-ab)*f;}
function positionAt(v,now){const p=v.object.spatial.position;if(!p)return null;const f=clamp((now-v.seen)/v.interval);return mapPosition(v.from?v.from.map((x,i)=>x+(p[i]-x)*f):p,spaceScale);}
function ring(p,r,alpha,cr=.32,cg=.83,cb=.72){const n=norm(p)>1e-6?unit(p):[-Math.sin(state.yaw)*Math.cos(state.tilt),Math.sin(state.tilt),Math.cos(state.yaw)*Math.cos(state.tilt)],u=unit(Math.abs(n[1])<.9?[n[2],0,-n[0]]:[1,0,0]),v=[n[1]*u[2]-n[2]*u[1],n[2]*u[0]-n[0]*u[2],n[0]*u[1]-n[1]*u[0]];const px=p[0],py=p[1],pz=p[2];ringPrev[0]=px+r*u[0];ringPrev[1]=py+r*u[1];ringPrev[2]=pz+r*u[2];for(let i=1;i<=24;i++){const a=i*Math.PI/12,ca=Math.cos(a),sa=Math.sin(a);ringCurr[0]=px+r*(ca*u[0]+sa*v[0]);ringCurr[1]=py+r*(ca*u[1]+sa*v[1]);ringCurr[2]=pz+r*(ca*u[2]+sa*v[2]);line(ringPrev,ringCurr,cr,cg,cb,alpha);ringPrev[0]=ringCurr[0];ringPrev[1]=ringCurr[1];ringPrev[2]=ringCurr[2];}}
function drawWeakField(now,dpr,alpha,haloKeys){
  const candidates=[];
  for(const [key,v] of state.objects.entries()){
    if(v.object.kind!=='dynamic'||visualLayer(v.object)==='voice'||(v.weakField?.mix||0)<.12||!v.object.spatial.positionValid||state.weakEchoes.has(key)||haloKeys.has(key)||(state.transientUntil.get(key)||0)>state.snapshot.sourceTimeUs)continue;
    const p=positionAt(v,now);if(p)candidates.push({p,mix:v.weakField.mix,dwell:v.weakField.dwell,outer:v.weakField.outer,slot:v.object.objectKey.slot});
  }
  const snapshotUs=state.snapshot?.sourceTimeUs||0;
  const advancing=!state.paused&&(state.source!=='replay'||!!replay?.playing);
  const visualUs=snapshotUs+(advancing?Math.min(state.source==='replay'?100:1200,Math.max(0,now-state.received))*1000:0);
  for(const [key,echo] of state.weakEchoes){
    const candidate=sampleWeakEcho(echo,visualUs);
    if(candidate?.mix>=.12)candidates.push(candidate);
    else if(!candidate)deleteWeakEcho(key);
  }
  const anchors=selectWeakAnchors(candidates);
  const time=state.reduced?0:now/1000;
  const flicker=slot=>state.reduced?1:.84+.10*Math.sin(time*.54+slot*1.7)+.06*Math.sin(time*1.1+slot*.31);
  const strands=[],incident=new Map();
  weakMembraneLen=0;weakStrokeLen=0;
  let membraneWeight=1;
  const emitMembrane=(x0,y0,z0,a0,x1,y1,z1,a1,x2,y2,z2,a2)=>pushWeakMembraneTriangle(x0,y0,z0,a0,x1,y1,z1,a1,x2,y2,z2,a2,membraneWeight);
  for(const a of anchors){
    const growth=a.echo?a.reach:clamp((a.dwell-650)/1150),breath=a.echo||state.reduced?1:.90+.10*Math.sin(time*.42+a.slot*.63);
    const maturity=state.reduced?0:clamp((a.dwell-950)/850),roots=[a.p];
    const peripheralGain=1-.30*clamp((a.outer-.4)/.6);
    const glow=a.mix*flicker(a.slot)*alpha*peripheralGain,paths=growWeakFilaments(a.p,a.slot,growth*breath,time);
    const apx=a.p[0],apy=a.p[1],apz=a.p[2];
    for(const path of paths){
      const points=swimWeakPointsInPlace(path.points,roots,time,a.outer,maturity,weakInertia);
      for(let i=0;i<points.length-1;i++){
        const p0=points[i],p1=points[i+1];
        const distance=Math.hypot((p0[0]+p1[0])*.5-apx,(p0[1]+p1[1])*.5-apy,(p0[2]+p1[2])*.5-apz);
        pushWeakStroke(p0,p1,.30,.73,.77,weakFilamentBrightness(distance,path)*glow);
      }
      if(!path.branch&&!path.outward)strands.push({points,glow});
    }
    const membraneGrowth=clamp((a.dwell-1700)/300);
    if(membraneGrowth>0){membraneWeight=glow;emitWeakMembraneFromFilaments(paths,a.outer,membraneGrowth,emitMembrane);}
  }
  for(const {i:ia,j:ib,block,component} of weakNetworkBlocks(anchors,buildWeakNetwork(anchors))){
    const a=anchors[ia],b=anchors[ib],reach=clamp(Math.min(a.reach??1,b.reach??1,(Math.min(a.dwell,b.dwell)-650)/1050));
    const flash=state.reduced?0:weakBlockFlash(block,component,time);
    const outer=Math.min(a.outer,b.outer);
    const peripheralGain=1-.30*clamp((outer-.4)/.6);
    const weight=Math.min(a.mix,b.mix)*Math.min(flicker(a.slot),flicker(b.slot))*alpha*peripheralGain;
    const raw=exploreWeakConnection(a.p,b.p,a.slot*37+b.slot*19,reach,time);
    const maturity=state.reduced?0:clamp((Math.min(a.dwell,b.dwell)-950)/850);
    const points=swimWeakPointsInPlace(raw.points,[a.p,b.p],time,outer,maturity,weakInertia);
    const pulseAt=raw.connected&&!state.reduced?(time*.18+(a.slot*3+b.slot)*.071)%1:null;
    const cr=.39+.12*flash,cg=.84+.10*flash,cb=.83+.08*flash,denom=points.length-1;
    for(let i=0;i<raw.left.length-1;i++){
      const brightness=weakConnectionBrightness((i+.5)/denom,flash,pulseAt);
      pushWeakStroke(raw.left[i],raw.left[i+1],cr,cg,cb,brightness*weight);
    }
    const rightOffset=points.length-raw.right.length;
    for(let i=0;i<raw.right.length-1;i++){
      const brightness=weakConnectionBrightness((rightOffset+i+.5)/denom,flash,pulseAt);
      pushWeakStroke(raw.right[i],raw.right[i+1],cr,cg,cb,brightness*weight);
    }
    if(raw.connected){
      strands.push({points,glow:weight*.30,bridge:true});
      if(outer>=.5){
        if(!incident.has(ia))incident.set(ia,[]);
        incident.get(ia).push({points,outer,weight,flash});
        if(!incident.has(ib))incident.set(ib,[]);
        incident.get(ib).push({points:[...points].reverse(),outer,weight,flash});
      }
    }
  }
  for(const paths of incident.values())for(let i=0;i<paths.length;i++)for(let j=i+1;j<paths.length;j++){
    const a=paths[i],b=paths[j];
    membraneWeight=Math.min(a.weight,b.weight)*(.72+.28*Math.max(a.flash,b.flash));
    emitWeakMembraneBetween(a.points,b.points,Math.min(a.outer,b.outer),emitMembrane);
  }
  for(let i=0;i<weakMembraneLen;i+=4)vertexXYZ(weakMembraneBuf[i],weakMembraneBuf[i+1],weakMembraneBuf[i+2],.19,.60,.63,weakMembraneBuf[i+3]);
  flush('triangles');
  for(let i=0;i<weakStrokeLen;i+=10){
    const r=weakStrokeBuf[i+6],g=weakStrokeBuf[i+7],bl=weakStrokeBuf[i+8],al=weakStrokeBuf[i+9];
    vertexXYZ(weakStrokeBuf[i],weakStrokeBuf[i+1],weakStrokeBuf[i+2],r,g,bl,al);
    vertexXYZ(weakStrokeBuf[i+3],weakStrokeBuf[i+4],weakStrokeBuf[i+5],r,g,bl,al);
  }
  flush(false);
  gl.uniform1f(cloudTime,time%1000);
  for(const strand of strands)for(const fraction of [.24,.5]){
    const point=strand.points[Math.min(strand.points.length-1,Math.floor(fraction*(strand.points.length-1)))];
    const gradient=strand.bridge?(.18+.82*Math.abs(2*fraction-1)):(1-fraction)*(1-fraction);
    vertex(point,.12,.43,.49,.06*strand.glow*gradient,(34-8*fraction)*dpr);
  }
  flush('cloud');
  for(const a of anchors)vertex(a.p,.32,.72,.66,.21*a.mix*flicker(a.slot)*alpha,(4+5*a.mix)*dpr);
  flush(true);
}
function drawCloud(now,dpr,alpha,haloKeys){
  const time=state.reduced?0:now/1000,anchors=[],puffs=[];
  for(const [key,v] of state.objects.entries()){
    if(v.object.kind!=='dynamic'||visualLayer(v.object)==='voice'||!v.cloud?.visible||!v.object.spatial.positionValid||haloKeys.has(key)||(state.transientUntil.get(key)||0)>state.snapshot.sourceTimeUs)continue;
    const p=positionAt(v,now),energy=(v.visualEnergy||0)*(1-.9*(v.weakField?.mix||0));
    if(!p||energy<.08)continue;
    const f=clamp((now-v.seen)/v.interval),envelope=v.cloudFrom+(v.cloud.mix-v.cloudFrom)*f;
    if(envelope<.02)continue;
    anchors.push({p,energy,envelope,slot:v.object.objectKey.slot,sustain:clamp(v.sustained/700),depth:cloudDepthStyle(Math.hypot(...p))});
  }
  anchors.sort((a,b)=>b.energy*b.envelope-a.energy*a.envelope);anchors.length=Math.min(48,anchors.length);
  let puffIndex=0;
  for(const a of anchors)for(let i=0;i<4;i++){
    const phase=a.slot*2.39996+i*1.7,spread=(.08+i*.065)*a.depth.spread;
    const px=a.p[0]+Math.sin(phase+time*.16)*spread,py=a.p[1]+Math.sin(phase+2.1+time*.16)*spread,pz=a.p[2]+Math.sin(phase+4.2+time*.16)*spread;
    const xx=px*camCy+pz*camSy,zz=-px*camSy+pz*camCy,yy=py*camCx-zz*camSx,depth=-py*camSx-zz*camCx,persp=3.9/Math.max(.5,3.9+depth);
    const puff=cloudPuffPool[puffIndex++],odd=i%2;
    puff.x=xx*camScaleX*persp;puff.y=yy*camScale*persp;puff.depth=depth;
    puff.energy=a.energy*(.55+.45*a.sustain);puff.size=(115+70*a.energy+15*i)*a.depth.size*(.82+.18*a.envelope);puff.opacity=.36*a.depth.opacity*a.envelope;
    puff.r=.25;puff.g=odd?.52:.66;puff.b=odd?.66:.55;
    puffs.push(puff);
  }
  puffs.sort((a,b)=>b.depth-a.depth);
  gl.uniform1f(cloudTime,time%1000);
  for(const p of puffs){const perspective=clamp(3.9/Math.max(.5,3.9+p.depth),.45,1.7);vertexScreen(p.x,p.y,p.r,p.g,p.b,p.opacity*p.energy*alpha,Math.min(240,p.size*perspective)*dpr);}
  flush('cloud');
}
function drawVoiceArcs(now,alpha){
  const voices=[];
  for(const v of state.objects.values()){
    if(!voiceArcVisible(v.object,v.visualEnergy)||!v.object.spatial.positionValid)continue;
    const p=positionAt(v,now);if(p)voices.push({p,object:v.object,energy:v.visualEnergy||0});
  }
  voices.sort((a,b)=>b.energy-a.energy);
  const normal=[-Math.sin(state.yaw)*Math.cos(state.tilt),Math.sin(state.tilt),Math.cos(state.yaw)*Math.cos(state.tilt)];
  for(const v of voices.slice(0,8)){
    const phase=state.reduced?0:now/700+v.object.objectKey.slot*.9;
    const opacity=(.22+.24*v.energy)*alpha;
    for(const s of voiceArcSegments(v.p,voiceArcRadius(-60+60*v.energy),phase,normal))
      line(s.a,s.b,.71,.81,.97,opacity*s.opacity);
  }
  flush(false);
}
function navigationStep(now){
  const dt=Math.min(.1,(now-lastNavigation)/1000||.05);lastNavigation=now;
  const advancing=state.source!=='replay'||replay?.playing;
  const displayNav=!baseline?forecast.step(navigation,now,{allow:advancing}):navigation;
  const prediction=displayNav.result.prediction;
  const fresh=(now-state.received<350||prediction?.active)&&advancing;
  const manual=!!drag||now<manualUntil;
  heading.step(displayNav,dt,{manual,reduced:state.reduced,fresh,idleForwardSpeed:state.mode==='navigation'&&!baseline ? .025 : 0});
  const rollFresh=state.snapshot?.telemetrySeq!==lastRollSeq;
  if(rollFresh)lastRollSeq=state.snapshot?.telemetrySeq;
  const motionEnabled=state.mode==='navigation'&&!baseline&&!manual&&!state.reduced&&fresh&&!heading.phase&&
    !displayNav.result.stationaryLock?.active&&(displayNav.result.navigationCandidate?.valid||prediction?.active||heading.idleForward>1e-5);
  // Return-to-center and forecast reconciliation are camera presentation,
  // not new measured angular motion. Never feed them back into prop inertia.
  const observationDt=Math.max(.05,(state.snapshot?.sourceSequenceRange.endExclusive-state.snapshot?.sourceSequenceRange.start)*.01||.1);
  const angular=[
    rollFresh&&navigation.result.valid?navigation.result.sceneDelta[1]/observationDt:displayNav.result.visualAngularVelocity?.[0]||0,
    rollFresh&&navigation.result.valid?navigation.result.sceneDelta[0]/observationDt:displayNav.result.visualAngularVelocity?.[1]||0,
    rollFresh&&navigation.result.valid&&navigation.result.confidence>=.7?navigation.result.sceneDelta[2]/observationDt:0
  ];
  weakInertia.step(heading.flow,angular,dt,{enabled:motionEnabled});
  listenerFollow.step(heading.flow.map(value=>-value),-angular[1],dt,{enabled:motionEnabled});
  lastHeadingYaw=heading.yaw;lastHeadingPitch=heading.pitch;
  for(let i=0;i<3;i++)gridOffset[i]=(gridOffset[i]+heading.flow[i]*dt)% .5;
  const r=navigation.result,translation=r.translation,turn=Math.abs(r.sceneDelta[0])>.0003?(r.sceneDelta[0]>0?t('app.nav.turnLeft'):t('app.nav.turnRight')):t('app.nav.turnStable');
  const headingStatusEl=$('headingStatus'),flowStatusEl=$('flowStatus'),energyStatusEl=$('energyStatus'),patternStatusEl=$('patternStatus'),headingNoteEl=$('headingNote');
  const headingStatusText=baseline?t('app.nav.baseline'):!fresh?t('app.nav.paused'):r.stationaryLock?.active?t('app.nav.stationaryLock'):prediction?.pose==='holding'?t('app.nav.holding'):prediction?.pose==='predicted'?t('app.nav.predicted'):prediction?.pose==='reconciling'?t('app.nav.reconciling'):r.valid?t('app.nav.valid',{turn,percent:Math.round(r.confidence*100)}):r.reason;
  if(headingStatusText!==navDomCache.headingStatusText){navDomCache.headingStatusText=headingStatusText;headingStatusEl.textContent=headingStatusText;}
  const flowStatusText=prediction?.flow==='predicted'?t('app.nav.flowPredicted',{direction:direction(displayNav.result.visualFlow||[0,0,0],.04)}):prediction?.flow==='reconciling'?t('app.nav.flowReconciling',{direction:direction(displayNav.result.visualFlow||[0,0,0],.04)}):r.cooperativeFlow?.valid?t('app.nav.flowCooperative',{scene:direction(r.cooperativeFlow.scene,.04),observer:direction(r.cooperativeFlow.observer,.04)}):translation?state.source==='replay'?t('app.nav.flowReplay',{direction:direction(translation,.04)}):t('app.nav.flowDemo',{direction:direction(translation)}):t('app.nav.flowInsufficient');
  if(flowStatusText!==navDomCache.flowStatusText){navDomCache.flowStatusText=flowStatusText;flowStatusEl.textContent=flowStatusText;}
  const flowCoop=r.cooperativeFlow?.valid||false,flowScene=r.cooperativeFlow?.scene||translation||null,flowObserver=r.cooperativeFlow?.observer||null,flowConf=r.cooperativeFlow?.confidence||0,flowPred=prediction?.flow||'none';
  if(r!==navDomCache.flowResult||flowCoop!==navDomCache.flowCoop||flowScene!==navDomCache.flowScene||flowObserver!==navDomCache.flowObserver||flowConf!==navDomCache.flowConf||flowPred!==navDomCache.flowPred){
    navDomCache.flowResult=r;navDomCache.flowCoop=flowCoop;navDomCache.flowScene=flowScene;navDomCache.flowObserver=flowObserver;navDomCache.flowConf=flowConf;navDomCache.flowPred=flowPred;
    const flowDataset=JSON.stringify({cooperative:flowCoop,scene:flowScene,observer:flowObserver,confidence:flowConf,prediction:flowPred});
    if(flowDataset!==navDomCache.flowDataset){navDomCache.flowDataset=flowDataset;flowStatusEl.dataset.flow=flowDataset;}
  }
  const energyStatusText=t('app.nav.energyFlow',{direction:r.energyAvailable?direction(r.energyFlow):t('app.nav.energyInsufficient')});
  if(energyStatusText!==navDomCache.energyStatusText){navDomCache.energyStatusText=energyStatusText;energyStatusEl.textContent=energyStatusText;}
  const energyStatusTitle=r.flowAvailable?t('app.nav.energyTooltipAvailable',{direction:direction(r.dominantFlow)}):t('app.nav.energyTooltipUnavailable');
  if(energyStatusTitle!==navDomCache.energyStatusTitle){navDomCache.energyStatusTitle=energyStatusTitle;energyStatusEl.title=energyStatusTitle;}
  const shape=pattern.result,shapeVisible=!baseline&&shape.valid&&(state.source!=='socket'||now-state.received<350);
  const patternHidden=!shapeVisible;
  if(patternHidden!==navDomCache.patternHidden){navDomCache.patternHidden=patternHidden;patternStatusEl.hidden=patternHidden;}
  if(shapeVisible){
    const db=shape.anchors.map(a=>Math.round(a.db)),gradient=shape.gradientValid?t('app.nav.patternGradient',{end:shape.gradientDirection==='far-to-near-rising'?t('app.nav.patternNear'):t('app.nav.patternFar')}):'';
    const patternStatusText=t('app.nav.patternText',{levels:db.join(' / '),gradient});
    if(patternStatusText!==navDomCache.patternStatusText){navDomCache.patternStatusText=patternStatusText;patternStatusEl.textContent=patternStatusText;}
  }
  if(shape!==navDomCache.patternResult||shapeVisible!==navDomCache.patternVisible){
    navDomCache.patternResult=shape;navDomCache.patternVisible=shapeVisible;
    const patternDataset=JSON.stringify({valid:shapeVisible,kind:shape.kind,slots:shape.anchors.map(a=>Number(a.key.split(':').at(-2))),db:shape.anchors.map(a=>a.db),span:shape.span,frames:shape.frames,gradient:shape.gradientValid?shape.gradientDirection:null});
    if(patternDataset!==navDomCache.patternDataset){navDomCache.patternDataset=patternDataset;patternStatusEl.dataset.pattern=patternDataset;}
  }
  const idle=state.mode==='navigation'&&!r.valid&&!['predicted','reconciling'].includes(prediction?.pose)&&!state.reduced&&!state.paused;
  const headingNoteText=heading.phase?t('app.nav.noteRelocating'):now<manualUntil?t('app.nav.noteManual'):idle?(r.cooperativeFlow?.valid?t('app.nav.noteIdleFlow'):t('app.nav.noteIdleInsufficient')):prediction?.pose==='predicted'?t('app.nav.notePredicted'):prediction?.pose==='reconciling'?t('app.nav.noteReconciling'):t('app.nav.noteCandidate',{yaw:(heading.yaw/rad).toFixed(0),pitch:(heading.pitch/rad).toFixed(0)});
  if(headingNoteText!==navDomCache.headingNoteText){navDomCache.headingNoteText=headingNoteText;headingNoteEl.textContent=headingNoteText;}
  if(heading.relocations!==navDomCache.relocations){navDomCache.relocations=heading.relocations;headingStatusEl.dataset.relocations=heading.relocations;}
  const pred=prediction||null;
  const predSame=pred===null?navDomCache.predNull===true:navDomCache.predNull===false&&pred.pose===navDomCache.predPose&&pred.flow===navDomCache.predFlow&&pred.active===navDomCache.predActive&&pred.exitAfterMs===navDomCache.predExitAfterMs&&pred.fadeOutMs===navDomCache.predFadeOutMs&&pred.poseAgeMs===navDomCache.predPoseAgeMs&&pred.flowAgeMs===navDomCache.predFlowAgeMs;
  if(r!==navDomCache.estimateResult||navigation.yaw!==navDomCache.estimateYaw||navigation.pitch!==navDomCache.estimatePitch||!predSame){
    navDomCache.estimateResult=r;navDomCache.estimateYaw=navigation.yaw;navDomCache.estimatePitch=navigation.pitch;
    if(pred===null){navDomCache.predNull=true;}
    else{navDomCache.predNull=false;navDomCache.predPose=pred.pose;navDomCache.predFlow=pred.flow;navDomCache.predActive=pred.active;navDomCache.predExitAfterMs=pred.exitAfterMs;navDomCache.predFadeOutMs=pred.fadeOutMs;navDomCache.predPoseAgeMs=pred.poseAgeMs;navDomCache.predFlowAgeMs=pred.flowAgeMs;}
    const estimateDataset=JSON.stringify({algorithm:'weighted',yaw:navigation.yaw/rad,pitch:navigation.pitch/rad,confidence:r.confidence,valid:r.valid,inlierRatio:r.inlierRatio??null,medianResidual:r.medianResidual??null,degenerate:r.degenerate??null,groups:r.groupMotion?.groups??0,signals:r.navigationCandidate?.signals??[],observerStatus:r.observerMotion?.status??'legacy-unknown',prediction:pred});
    if(estimateDataset!==navDomCache.estimateDataset){navDomCache.estimateDataset=estimateDataset;headingStatusEl.dataset.estimate=estimateDataset;}
  }
}
function draw(now){
  if(!gl)return;
  const dpr=Math.min(devicePixelRatio,1.5),w=Math.round(canvas.clientWidth*dpr),h=Math.round(canvas.clientHeight*dpr);
  const m=state.snapshot||state.history;
  const layoutOk=Boolean(m&&state.layout?.layoutRevision===m.layoutRevision&&state.layout?.routeId===m.routeId);
  const spectrumSignature=state.mode==='spectrum'?spectrumFrameSignature({
    mode:state.mode,width:w,height:h,dpr,yaw:state.yaw,tilt:state.tilt,zoom:state.zoom,
    selected:state.selected,window:state.window,history:state.history,layoutOk,
    layoutSignature:spectrumLayoutSignature(state.layout),
    routeId:state.snapshot?.routeId??null,sessionId:state.snapshot?.sessionId??null,
    streamEpoch:state.snapshot?.streamEpoch??null,telemetrySeq:state.snapshot?.telemetrySeq??null
  }):null;
  if(state.mode==='spectrum'){
    if(canvas.width===w&&canvas.height===h&&spectrumSignature===lastSpectrumSignature)return;
  }else lastSpectrumSignature=null;
  const start=performance.now();let query=null;
  if(gpuTimer){while(gpuPending.length&&gl.getQueryParameter(gpuPending[0],gl.QUERY_RESULT_AVAILABLE)){const q=gpuPending.shift();if(!gl.getParameter(gpuTimer.GPU_DISJOINT_EXT))record('gpu',gl.getQueryParameter(q,gl.QUERY_RESULT)/1e6);gl.deleteQuery(q);}if(gpuPending.length<4){query=gl.createQuery();gl.beginQuery(gpuTimer.TIME_ELAPSED_EXT,query);}}
  if(canvas.width!==w||canvas.height!==h){canvas.width=w;canvas.height=h;gl.viewport(0,0,w,h);}gl.clearColor(0,0,0,0);gl.clear(gl.COLOR_BUFFER_BIT);picks=[];
  const aspect=canvas.width/canvas.height;
  frameProject=createViewProjector(state,aspect);
  camCy=frameProject.cy;camSy=frameProject.sy;camCx=frameProject.cx;camSx=frameProject.sx;camScale=frameProject.scale;camScaleX=frameProject.scaleX;
  const active=state.mode==='navigation'&&!baseline,gridAlpha=.21*(active?heading.fade:1),ref=rotation(active?heading.yaw:0,active?heading.pitch:0);
  const gridLine=(a,b)=>line(apply(ref,a),apply(ref,b),.27,.52,.53,gridAlpha),gridNodes=[];
  if(active){
    const offsetX=gridOffset[0],offsetZ=gridOffset[2],time=state.reduced?0:now/1000;
    const flowLine=(axis,lane,offset)=>{
      let previous=null;
      for(let step=0;step<=48;step++){
        const coordinate=-1.5+step/16;
        const source=axis==='x'?[coordinate,-.8,lane]:[lane,-.8,coordinate];
        const current={p:apply(ref,source),opacity:gridFlowOpacity(coordinate,offset,source[0],source[2],time)*heading.fade};
        if(previous){vertex(previous.p,.27,.52,.53,previous.opacity);vertex(current.p,.27,.52,.53,current.opacity);}
        previous=current;
      }
    };
    for(let i=-3;i<=3;i++){
      flowLine('x',i*.5+offsetZ,offsetX);
      flowLine('z',i*.5+offsetX,offsetZ);
    }
    for(let x=-3;x<=3;x++)for(let z=-3;z<=3;z++){
      const px=x*.5+offsetX,pz=z*.5+offsetZ;
      if(Math.abs(px)<=1.5&&Math.abs(pz)<=1.5)gridNodes.push({p:apply(ref,[px,-.8,pz]),opacity:gridJunctionOpacity(px,pz,time)*heading.fade});
    }
  }else for(let i=-3;i<=3;i++){const p=i*.5;gridLine([-1.5,-.8,p],[1.5,-.8,p]);gridLine([p,-.8,-1.5],[p,-.8,1.5]);}
  flush(false);
  if(gridNodes.length){
    gl.uniform1f(cloudTime,(state.reduced?0:now/1000)%1000);
    for(const node of gridNodes)vertex(node.p,.27,.52,.53,node.opacity*.22,15*dpr);
    flush('cloud');
    for(const node of gridNodes)vertex(node.p,.36,.67,.67,node.opacity,4*dpr);
    flush(true);
  }
  if(state.mode==='navigation'){
    // Pose the geometric acoustic listener glyph about its bounds center, then
    // position it below the fixed listener origin. Camera projection stays shared.
    const pose=listenerTransform(listenerCenter,listenerFollow,state.listenerHeight);
    for(const face of listenerConeFaces){
      for(const p of face)vertex(pose(p),.37,.92,.83,.72);
    }
    flush('triangles');
    const posed=listenerLines.map(([a,b])=>[pose(a),pose(b)]);
    const occlusionDirty=listenerHidden.length!==posed.length
      ||lastOcclusion.yaw!==state.yaw
      ||lastOcclusion.tilt!==state.tilt
      ||lastOcclusion.zoom!==state.zoom
      ||lastOcclusion.aspect!==aspect
      ||lastOcclusion.followYaw!==listenerFollow.yaw
      ||lastOcclusion.followPitch!==listenerFollow.pitch
      ||lastOcclusion.followRoll!==listenerFollow.roll
      ||lastOcclusion.listenerHeight!==state.listenerHeight;
    if(listenerHidden.length!==posed.length||(occlusionDirty&&now-lastListenerOcclusion>=50)){
      const occluders=prepareListenerOccluders(listenerFaces,pose,frameProject);
      listenerHidden=posed.map(([a,b])=>coveredListenerLine(a,b,occluders,frameProject));
      lastListenerOcclusion=now;
      lastOcclusion.yaw=state.yaw;
      lastOcclusion.tilt=state.tilt;
      lastOcclusion.zoom=state.zoom;
      lastOcclusion.aspect=aspect;
      lastOcclusion.followYaw=listenerFollow.yaw;
      lastOcclusion.followPitch=listenerFollow.pitch;
      lastOcclusion.followRoll=listenerFollow.roll;
      lastOcclusion.listenerHeight=state.listenerHeight;
    }
    for(let i=0;i<posed.length;i++)line(posed[i][0],posed[i][1],.28,.87,.68,listenerHidden[i] ? .14 : .78);
    flush(false);
    const corePos=pose(listenerCore);
    vertex(corePos,.20,.83,.60,.32,16*dpr);
    vertex(corePos,.65,.95,.82,.95,5.5*dpr);
    flush(true);
  }
  if(state.mode==='spectrum')for(let ring=0;ring<3;ring++)for(let i=0;i<96;i++){const a=i*Math.PI/48,b=(i+1)*Math.PI/48;
    const p=t=>ring===0?[Math.cos(t),0,Math.sin(t)]:ring===1?[Math.cos(t),Math.sin(t),0]:[0,Math.sin(t),Math.cos(t)];line(p(a),p(b),.3,.5,.53,.21);}
  if(state.mode==='spectrum'){line([-1.4,0,0],[1.4,0,0],.42,.68,.65,.26);line([0,0,-1.4],[0,0,1.4],.42,.68,.65,.26);}
  flush(false);
  if(!m){if(state.mode==='spectrum')lastSpectrumSignature=spectrumSignature;if(query){gl.endQuery(gpuTimer.TIME_ELAPSED_EXT);gpuPending.push(query);}return;}
  const age=state.source==='socket'?now-state.received:0,alpha=age>1500?.15:1;
  if(state.mode==='spectrum'&&layoutOk){
    const field=getSpectrumField(state.layout),points=field.points;
    evaluateSpectrumField(field,displayedChannels(),spectrumDb);
    for(let i=0;i<field.count;i++){
      const db=spectrumDb[i],offset=i*3;
      tintInto(db,tintScratch);
      spectrumPoint[0]=points[offset];spectrumPoint[1]=points[offset+1];spectrumPoint[2]=points[offset+2];
      vertex(spectrumPoint,tintScratch[0],tintScratch[1],tintScratch[2],.12+clamp((db+60)/60)*.65,12*dpr);
    }
    for(const c of field.directions){const q=vertexPick(c.direction,.79,.94,.83,.95,(state.selected===c.channelId?23:16)*dpr);picks.push({q,key:c.channelId});}
  }
  if(state.mode==='navigation'&&state.snapshot){
    const advancing=state.source==='demo'||state.source==='socket'||state.source==='replay'&&replay?.playing;
    const sourceNow=m.sourceTimeUs+(advancing?Math.min(state.source==='socket'?Infinity:100,Math.max(0,now-state.received))*1000:0);
    const haloEvents=visibleOnsets(sourceNow),haloKeys=new Set(haloEvents.map(e=>keyOf(e.objectKey)));
    if(!baseline){drawCloud(now,dpr,alpha,haloKeys);drawWeakField(now,dpr,alpha,haloKeys);drawVoiceArcs(now,alpha);}
    if(!baseline&&pattern.result.valid&&(state.source!=='socket'||now-state.received<350)){
      const anchors=pattern.result.anchors.map(a=>({p:mapPosition(a.position,spaceScale),strength:clamp((a.db+60)/40,.12,1)}));
      for(const a of anchors)ring(a.p,.035+.035*a.strength,.12+.20*a.strength,.57,.87,.93);
      flush(false);
    }
    for(const [key,value]of state.objects){const {object:o,seen}=value;let p=positionAt(value,now);
      if(o.kind==='static')p=staticBedDirection(o.staticType,layoutOk?state.layout.channels:null);
      if((o.kind==='dynamic'&&!o.spatial.positionValid)||!p)continue;
      const strength=clamp(((o.meter.rmsDbfs??-60)+60)/60),fade=now-seen>1500&&state.source==='socket'?.15:alpha;
      const weak=baseline?0:value.weakField?.mix||0,voice=!baseline&&visualLayer(o)==='voice',transient=haloKeys.has(key)||(state.transientUntil.get(key)||0)>m.sourceTimeUs;
      const nodePriority=baseline||voice||transient?0:clamp((1.2-Math.hypot(...p))/.8)*clamp((.35-weak)/.35)*clamp((strength-.03)/.2);
      if(!transient)vertex(p,.35,.78,.73,(.18*strength*(1-.8*weak)*(voice?.28:1)+.05*nodePriority)*fade,(22+strength*(!baseline&&value.sustained>350?55:27))*(1-.35*weak)*(voice?.65:1)*dpr);
      if(!baseline&&!state.reduced&&strength>0&&strength<.35)for(let i=0;i<3;i++){const a=now/700+i*2.1+o.objectKey.slot;sparkPoint[0]=p[0]+Math.cos(a)*.015;sparkPoint[1]=p[1]+Math.sin(a)*.015;sparkPoint[2]=p[2];vertex(sparkPoint,.38,.68,.73,strength*.4,2*dpr);}
      const pointSize=(2+strength*12+1.5*nodePriority+(state.selected===key?7:0))*dpr;
      const q=voice?vertexPick(p,.82,.87,1,(.12+strength*.6)*fade,pointSize):vertexPick(p,.65,.98,.85,Math.min(1,(.05+strength*.95)*(1-.55*weak)+.16*nodePriority)*fade,pointSize);picks.push({q,key});
    }
    for(const {channelId,meter} of displayedUpmix()){
      const p=upmixDirections[channelId];
      if(!p)continue;
      const level=clamp(((meter.rmsDbfs??-72)+72)/72);
      vertex(p,.49,.67,1,.3+.65*level,(6+21*level)*dpr);
    }
    if(!baseline&&!state.reduced){
      const events=haloEvents;
      flush(true);
      for(const e of events){const t=(sourceNow-e.sourceTimeUs)/(e.expiresTimeUs-e.sourceTimeUs),p=mapPosition(e.spatial.position,spaceScale);
        ring(p,.035+t*.32,(1-t)*(1-t)*.62,.96,.79,.48);
      }flush(false);
      for(const e of events){const t=(sourceNow-e.sourceTimeUs)/(e.expiresTimeUs-e.sourceTimeUs),p=mapPosition(e.spatial.position,spaceScale);vertex(p,1,.84,.52,Math.exp(-t*6),(12+44*Math.exp(-t*9))*dpr);for(let i=0;i<18;i++){const offset=burstOffset(i,t,e.objectKey.slot);burstPoint[0]=p[0]+offset[0];burstPoint[1]=p[1]+offset[1];burstPoint[2]=p[2]+offset[2];vertex(burstPoint,.96,.79,.48,(1-t)*(1-t)*.8,(2+4*(1-t))*dpr);}}
    }
  }
  flush(true);
  if(state.mode==='spectrum')lastSpectrumSignature=spectrumSignature;
  if(query){gl.endQuery(gpuTimer.TIME_ELAPSED_EXT);gpuPending.push(query);}record('cpu',performance.now()-start);
  if(stats.cpu.length%30===0){const report={};for(const [name,values]of Object.entries(stats)){const sorted=[...values].sort((a,b)=>a-b);report[name]={n:sorted.length,p50:sorted[Math.floor(sorted.length*.5)]??null,p95:sorted[Math.floor(sorted.length*.95)]??null};}canvas.dataset.performance=JSON.stringify(report);}
}
let drag=null;
function markView(name){syncToggleGroup(document.querySelectorAll('[data-view]'),button=>button.dataset.view===name,'active');}
function viewFitPoints(now){
  const points=[[0,0,0]];
  for(const {channelId} of displayedUpmix()){
    if(upmixDirections[channelId])points.push(upmixDirections[channelId]);
  }
  for(const value of state.objects.values()){
    const object=value.object;
    const p=object.kind==='static'
      ?staticBedDirection(object.staticType,state.layout?.channels)
      :object.spatial.positionValid?positionAt(value,now):null;
    if(p?.every(Number.isFinite))points.push(p);
  }
  const pose=listenerTransform(listenerCenter,listenerFollow,state.listenerHeight);
  for(const [a,b] of listenerLines){points.push(pose(a),pose(b));}
  return points;
}
function setNamedView(name){
  const aspect=canvas.clientWidth/Math.max(1,canvas.clientHeight);
  Object.assign(state,namedView(name,defaultView,viewFitPoints(performance.now()),aspect));
  markView(name);manualUntil=performance.now()+2500;lastListenerOcclusion=-Infinity;
  if(state.paused)draw(performance.now());
}
document.querySelectorAll('[data-view]').forEach(button=>button.onclick=()=>setNamedView(button.dataset.view));
const scenePanel=document.querySelector('.scene-panel');
const fullscreenButton=$('sceneFullscreen');
function syncSceneFullscreen(){
  const active=document.fullscreenElement===scenePanel;
  fullscreenButton.textContent=active?t('app.scene.exitFullscreen'):t('app.scene.fullscreen');
  fullscreenButton.setAttribute('aria-label',active?t('app.scene.exitFullscreenAria'):t('app.scene.fullscreenAria'));
  syncToggleButton(fullscreenButton,active);
  lastSpectrumSignature=null;
}
fullscreenButton.onclick=async()=>{
  try{
    if(document.fullscreenElement===scenePanel)await document.exitFullscreen();
    else await scenePanel.requestFullscreen();
  }catch{notice(t('app.scene.fullscreenUnsupported'));}
};
document.addEventListener('fullscreenchange',syncSceneFullscreen);
syncSceneFullscreen();
canvas.onpointerdown=e=>{manualUntil=performance.now()+2500;drag={x:e.clientX,y:e.clientY,startX:e.clientX,startY:e.clientY};canvas.setPointerCapture(e.pointerId);};
canvas.onpointermove=e=>{if(!drag)return;manualUntil=performance.now()+2500;
  Object.assign(state,dragView(state,e.clientX-drag.x,e.clientY-drag.y));
  markView(null);drag.x=e.clientX;drag.y=e.clientY;};
canvas.onpointerup=e=>{manualUntil=performance.now()+2500;if(drag&&Math.hypot(e.clientX-drag.startX,e.clientY-drag.startY)<5){const r=canvas.getBoundingClientRect(),x=(e.clientX-r.left)/r.width*2-1,y=1-(e.clientY-r.top)/r.height*2;let best=null,dist=.06;
  for(const pick of picks){const d=Math.hypot((pick.q[0]-x)*r.width/r.height,pick.q[1]-y);if(d<dist){best=pick.key;dist=d;}}if(best){state.selected=best;updateUI();}}drag=null;};
canvas.onpointercancel=()=>drag=null;
canvas.ondblclick=()=>{$('reset').click();};
canvas.addEventListener('wheel',e=>{e.preventDefault();manualUntil=performance.now()+2500;state.zoom=clamp(state.zoom*Math.exp(-e.deltaY*.001),.05,1.8);markView(null);},{passive:false});
function isInteractiveTarget(target){
  if(!(target instanceof Element))return false;
  if(['INPUT','TEXTAREA','SELECT','BUTTON','A','SUMMARY'].includes(target.tagName))return true;
  return Boolean(target.isContentEditable||target.closest('[contenteditable]'));
}
canvas.addEventListener('keydown',e=>{
  if(e.ctrlKey||e.metaKey||e.altKey)return;
  const orbit=keyboardOrbitView(state,e.key,e.shiftKey);
  if(orbit){
    e.preventDefault();
    Object.assign(state,orbit);
    markView(null);manualUntil=performance.now()+2500;lastListenerOcclusion=-Infinity;
    if(state.paused)draw(performance.now());
    return;
  }
  if(!state.canvasShortcuts)return;
  const zoomed=keyboardZoomView(state,e.key);
  if(zoomed){
    e.preventDefault();
    Object.assign(state,zoomed);
    markView(null);manualUntil=performance.now()+2500;
    if(state.paused)draw(performance.now());
    return;
  }
  if(e.code==='Space'||e.key===' '){e.preventDefault();$('pause').click();return;}
  if(e.key==='0'||e.key.toLowerCase()==='r'){e.preventDefault();$('reset').click();}
});
function setMode(mode){state.mode=mode;$('viewSwitch').hidden=mode!=='navigation';syncToggleGroup(document.querySelectorAll('[data-mode]'),b=>b.dataset.mode===mode,'active');
  $('title').replaceChildren(document.createTextNode(mode==='navigation'?t('app.title.navigation'):t('app.title.spectrum')));const tag=document.createElement('span');tag.textContent=mode==='navigation'?t('app.mode.navigationName'):t('app.mode.spectrumName');$('title').append(tag);
  $('subtitle').textContent=mode==='navigation'?t('app.subtitle.navigation'):t('app.subtitle.spectrum');
  $('headingPanel').hidden=mode!=='navigation';$('navigationControls').hidden=mode!=='navigation'||state.source!=='demo';$('sceneContext').textContent=mode==='navigation'?t('app.scene.contextNavigation'):t('app.scene.contextSpectrum');$('meaning').textContent=mode==='navigation'?t('app.aside.meaningNavigation'):t('app.aside.meaningSpectrum');updateUI();}
document.querySelectorAll('[data-mode]').forEach(b=>b.onclick=()=>setMode(b.dataset.mode));
$('reset').onclick=()=>setNamedView('oblique');
$('saveView').onclick=()=>{defaultView={yaw:state.yaw,tilt:state.tilt,zoom:state.zoom,listenerHeight:state.listenerHeight};
  try{localStorage.setItem('merula.defaultView',JSON.stringify(defaultView));}catch{}
  markView('oblique');$('saveView').textContent=t('app.action.savedView');setTimeout(()=>$('saveView').textContent=t('app.action.saveView'),1800);};
$('pause').onclick=()=>{state.paused=!state.paused;$('pause').textContent=state.paused?t('app.action.resume'):t('app.action.pause');syncToggleButton($('pause'),state.paused);announceStatus($('pausedBadge'),state.paused?t('app.pausedBadge'):'');if(!state.paused)updateUI();};
$('motion').checked=state.reduced;$('motion').onchange=e=>state.reduced=e.target.checked;
$('canvasShortcuts').checked=state.canvasShortcuts;$('canvasShortcuts').onchange=e=>{state.canvasShortcuts=e.target.checked;try{localStorage.setItem('merula.canvasShortcuts',String(state.canvasShortcuts));}catch{}};
$('clearSelection').onclick=()=>{state.selected=null;$('selectionTitle').textContent=t('app.aside.selectionTitle');updateUI();};
$('objectSelect').onchange=e=>{state.selected=e.target.value||null;updateUI();};
$('settings').onclick=()=>{$('connection').hidden=!$('connection').hidden;$('settings').setAttribute('aria-expanded',!$('connection').hidden);};
document.addEventListener('keydown',e=>{
  if(e.ctrlKey||e.metaKey||e.altKey)return;
  if(isInteractiveTarget(e.target))return;
  if(e.key==='Escape')$('clearSelection').click();
});
function disconnect(){socketGeneration++;clearInterval(signalPathTimer);$('signalPath').hidden=true;if($('signalPathDiagnostics'))$('signalPathDiagnostics').open=false;if(socket){socket.close();socket=null;}negotiated=false;syncConnectButton();}
function syncHistoryWindow(seconds){syncToggleGroup(document.querySelectorAll('[data-window]'),b=>Number(b.dataset.window)===seconds,'active');}
function resetSource(source){lastSpectrumSignature=null;disconnect();replayGeneration++;replay?.dispose();replay=null;replayManifest=null;$('replayBar').hidden=true;historyGeneration++;state.source=source;if(source!=='socket')state.connectionState='disconnected';navigation.reset();heading.reset();weakInertia.reset();listenerFollow.reset();lastHeadingYaw=lastHeadingPitch=0;lastRollSeq=-1;forecast.reset();pattern.reset();gridOffset=[0,0,0];$('navigationControls').hidden=source!=='demo'||state.mode!=='navigation';state.scope='';state.snapshot=null;state.history=null;state.window=0;state.events.clear();clearObjects();clearWeakEchoes();state.transientUntil.clear();state.onsetHistory.clear();state.channelLatches.clear();state.selected=null;state.error='';selectorSignature='reset';syncHistoryWindow(0);updateLiveBar();}
if($('resetClip'))$('resetClip').onclick=()=>{state.channelLatches.clear();updateUI();};
for(const [value,label]of Object.entries(scenarios)){const option=document.createElement('option');option.value=value;option.textContent=label;$('scenario').append(option);}
$('scenario').onchange=()=>{scenario=$('scenario').value;$('demo').click();};
async function enterDemoMode(){resetSource('demo');state.layout=await fetchJSON('fixtures/layout.json');demoStart=performance.now();demoTick=0;lastDemo=0;simulate(demoStart);}
$('demo').onclick=enterDemoMode;
$('liveSwitchDemo').onclick=()=>{$('demo').click();};
$('liveReconnect').onclick=()=>{connectLive();};
$('liveConnectLive').onclick=()=>{connectLive();};
$('liveDisconnect').onclick=()=>{stopLiveConnection();};
$('liveEditEndpoint').onclick=()=>{$('connection').hidden=false;$('settings').setAttribute('aria-expanded','true');syncConnectButton();$('endpoint').focus();$('endpoint').select();};
if($('offlineSwitchDemo'))$('offlineSwitchDemo').onclick=()=>{$('demo').click();};
if($('offlineRetryNow'))$('offlineRetryNow').onclick=()=>{connectLive();};
async function fetchJSON(path){const r=await fetch(fixtureRoot+path);assert(r.ok,t('app.error.fetchFailed',{status:r.status}));return r.json();}
async function getHistory(seconds){const request=++historyGeneration;
  if(!seconds){state.window=0;state.history=null;syncHistoryWindow(0);updateUI();return;}
  try{let data;
    if(state.source==='demo')data=await fetchJSON(seconds===600?'fixtures/history-partial-600.json':'fixtures/history-silent-3600.json');
    else if(state.source==='replay'){const r=await fetch(`/replay/history-${seconds}.json`);assert(r.ok,t('app.error.replayHistoryFailed'));data=await r.json();}
    else if(state.source==='socket'){const url=new URL($('endpoint').value);url.protocol=url.protocol==='wss:'?'https:':'http:';url.pathname=`/v1/routes/${encodeURIComponent(state.snapshot.routeId)}/history`;url.search=`?window=${seconds}&band=all`;const r=await fetch(url,{signal:AbortSignal.timeout(5000)});assert(r.ok,t('app.error.historyRequestFailed',{status:r.status}));data=await r.json();}
    else throw Error(t('app.error.importHistoryFirst'));
    validate(data);if(request!==historyGeneration)return;assert(data.messageType==='history'&&data.requestedWindowSeconds===seconds,t('app.error.historyWindowMismatch'));if(state.source==='socket')assert(state.snapshot&&historyMatchesSnapshot(data,state.snapshot),t('app.error.historyConfigMismatch'));state.window=seconds;state.history=data;
    syncHistoryWindow(seconds);updateUI();if(state.source==='demo')notice(t('app.notice.demoHistory'));
  }catch(e){state.error=e.message;notice(e.message);}
}
document.querySelectorAll('[data-window]').forEach(b=>b.onclick=()=>getHistory(Number(b.dataset.window)));
function replayStatus(status,position,error){
  const time=seconds=>`${String(Math.floor(seconds/60)).padStart(2,'0')}:${(seconds%60).toFixed(1).padStart(4,'0')}`;
  $('replayTime').textContent=`${time(position)} / ${time((replayManifest?.durationUs||60000000)/1e6)}`;
  if(!replayScrubbing)$('replaySeek').value=position;
  $('replayStatus').textContent=t(`app.replay.status.${status}`);
  $('replayPlay').textContent=status==='playing'?t('app.replay.pause'):status==='ended'?t('app.replay.replayAgain'):t('app.replay.play');
  if(error){state.error=error;notice(error);}
}
async function probeReplayAvailability(query){
  if(query.get('dev')==='1'){$('loadReplay').hidden=false;return;}
  try{
    const response=await fetch('/replay/manifest.json',{method:'GET',signal:AbortSignal.timeout(2000),cache:'no-store'});
    $('loadReplay').hidden=!response.ok;
  }catch{$('loadReplay').hidden=true;}
}
async function loadReplay(){
  resetSource('replay');const generation=replayGeneration;
  state.paused=false;$('pause').textContent=t('app.action.pause');syncToggleButton($('pause'),false);announceStatus($('pausedBadge'),'');
  notice(t('app.notice.loadingReplay'));
  try{
    const response=await fetch('/replay/manifest.json');assert(response.ok,t('app.error.replayNotFound'));const manifest=await response.json();if(generation!==replayGeneration)return;
    assert(manifest.dataOrigin==='measured'&&manifest.playbackKind==='recorded-source-offline-rerender',t('app.error.replayOriginMismatch'));
    const responseLayout=await fetch('/replay/layout.json');assert(responseLayout.ok,t('app.error.replayLayoutMissing'));const loadedLayout=validate(await responseLayout.json());if(generation!==replayGeneration)return;
    const voiceProbe=new URLSearchParams(location.search).get('voice')==='probe';
    let overlay=frame=>frame;
    if(voiceProbe){
      const labelsResponse=await fetch('/replay/voice-candidates.json');
      assert(labelsResponse.ok,t('app.error.voiceLabelsMissing'));
      overlay=createVoiceOverlay(await labelsResponse.json(),manifest);
      if(generation!==replayGeneration)return;
      notice(t('app.notice.voiceCandidatesLoaded'));
    }
    replayManifest=manifest;state.layout=loadedLayout;
    const player=new Replay(manifest,async file=>{const r=await fetch(`/replay/${file}`);assert(r.ok,t('app.error.replayChunkFailed'));const frames=await r.json();for(const frame of frames)validate(overlay(frame));return frames;},
      (frame,seek,previousFrames=[])=>{if(generation!==replayGeneration)return;if(seek){state.scope='';state.snapshot=null;clearObjects();clearWeakEchoes();state.transientUntil.clear();state.onsetHistory.clear();state.events.clear();state.channelLatches.clear();state.selected=null;}accept(frame,{validated:true});
        if(seek&&!baseline){pattern.reset();for(const previous of previousFrames)pattern.ingest(previous);pattern.ingest(frame);}
      },
      (status,position,error)=>{if(generation===replayGeneration)replayStatus(status,position,error);});
    replay=player;$('replayBar').hidden=false;$('replaySeek').max=manifest.durationUs/1e6;$('frameLabel').textContent=t('app.replay.frameLabel');
    await player.seek(0,true);
  }catch(e){if(generation===replayGeneration){state.error=t('app.error.replayLoadFailed',{error:e.message});notice(state.error);}}
}
$('loadReplay').onclick=loadReplay;
$('replayPlay').onclick=()=>{if(!replay)return;if(replay.playing)replay.pause();else replay.play();};
$('replayRestart').onclick=()=>replay?.seek(0,true).catch(e=>notice(e.message));
$('replaySeek').oninput=()=>{if(!replayScrubbing){replayResumeAfterScrub=replay?.playing||false;replayScrubbing=true;replay?.pause();}};
$('replaySeek').onchange=e=>{const resume=replayScrubbing?replayResumeAfterScrub:replay?.playing;replayScrubbing=false;replay?.seek(Number(e.target.value),resume).catch(e=>notice(e.message));};
document.addEventListener('visibilitychange',()=>{if(!replay)return;if(document.hidden){hiddenReplayPlaying=replay.playing;replay.pause();}else if(hiddenReplayPlaying){hiddenReplayPlaying=false;replay.play();}});
const RECONNECT_DELAYS_MS=[2000,4000,8000,16000,30000],MAX_RECONNECT_ATTEMPTS=5;
let reconnectTimer=null,reconnectCountdownTimer=null,reconnectAttempts=0,reconnectRetryCount=0,reconnectCountdownSec=0,reconnectPaused=false,retryingInFlight=false,hasAnnouncedDisconnect=false,liveWanted=false,activeEndpoint='';
function clearReconnectTimers(){clearTimeout(reconnectTimer);reconnectTimer=null;clearInterval(reconnectCountdownTimer);reconnectCountdownTimer=null;reconnectCountdownSec=0;}
function resetReconnectState(){clearReconnectTimers();reconnectAttempts=0;reconnectRetryCount=0;reconnectPaused=false;retryingInFlight=false;hasAnnouncedDisconnect=false;}
function formatLiveError(error){
  if(error?.kind==='invalid-url')return t('app.error.invalidWsScheme');
  const msg=typeof error?.message==='string'?error.message:'';
  if(error?.name==='TimeoutError'||error?.name==='AbortError'||/timeout|timed out|aborted/i.test(msg))return t('app.error.connectionTimeout');
  if(error?.name==='SyntaxError'||error?.kind==='invalid-json')return t('app.error.invalidServiceResponse');
  if(error?.kind==='http')return t('app.error.backendUnavailable');
  if(error?.name==='TypeError'||/failed to fetch|networkerror|load failed|fetch|econnrefused|network/i.test(msg))return t('app.error.backendNotRunning');
  if(error?.localized&&msg)return msg;
  return t('app.liveBar.offlineFallback');
}
function canDisconnectCurrentEndpoint(){return Boolean((socket||(liveWanted&&(reconnectTimer!==null||retryingInFlight)))&&state.source==='socket'&&$('endpoint').value.trim()===activeEndpoint);}
function syncConnectButton(){if($('connect'))$('connect').textContent=canDisconnectCurrentEndpoint()?(socket?t('app.connection.disconnect'):t('app.liveBar.stopRetrying')):t('app.connection.connect');}
function stopLiveConnection(){const wasConnected=socket?.readyState===WebSocket.OPEN;liveWanted=false;activeEndpoint='';rememberConnection();resetReconnectState();disconnect();state.connectionState='disconnected';state.error=wasConnected?t('app.notice.userDisconnected'):t('app.notice.stoppedRetrying');notice(state.error);updateUI();}
let signalPathTimer;
function binauralDiagnostics(metrics){
  const missing=t('common.unavailable');
  if(!metrics)return [[t('config.binaural.title'),t('common.waitingSample')]];
  const count=n=>Number.isSafeInteger(n)&&n>=0?String(n):'—';
  const {direct,overflow,beds,fading,age_us,ild_db,ic}=metrics;
  // A zero pose timestamp is the ABI sentinel for no head pose. ILD and IC
  // are raw block readings and can both legitimately be zero.
  return [
    [t('app.signal.binauralCounts'),[direct,overflow,beds].map(count).join(' / ')],
    [t('app.signal.modeFade'),fading===1?t('common.active'):fading===0?t('common.idle'):missing],
    [t('app.signal.poseAge'),Number.isSafeInteger(age_us)&&age_us>0?`${age_us} µs`:missing],
    [t('app.signal.interauralLevel'),Number.isFinite(ild_db)?`${ild_db.toFixed(2)} dB`:missing],
    [t('app.signal.interauralCorrelation'),Number.isFinite(ic)&&Math.abs(ic)<=1?ic.toFixed(3):missing],
  ];
}
function watchSignalPath(http, generation) {
  upmixAvailable=false;upmixActivity='';updateUpmixPanel();
  const url = new URL('/v1/routes/native-route/signal-path', http);
  let previous, pending = false;
  async function update() {
    if (pending || document.hidden || generation !== socketGeneration) return;
    pending = true;
    try {
      const response = await fetch(url, {signal:AbortSignal.timeout(1800), cache:'no-store'});
      const status = response.ok ? await response.json() : null;
      if (generation !== socketGeneration) return;
      const input = status?.input;
      $('signalPath').hidden = !status;
      const wasapi = status?.outputBackend === 'wasapi';
      const output = wasapi ? status.output?.stats : null;
      const spatial = Array.isArray(input?.spatialBlocks) ? input.spatialBlocks.reduce((total, value) => total + value, 0) : undefined;
      const activity = (count, prior) => !Number.isFinite(count) ? t('common.waitingSample') : t('app.signal.activity', {state: prior === undefined ? t('common.waitingSample') : count > prior ? t('common.active') : t('common.idle'), count: count.toLocaleString()});
      const limiter = input?.limiter;
      const meter = [limiter?.masterDb,limiter?.appliedGainDb,limiter?.postPeakDbfs,limiter?.reductionDb].every(Number.isFinite) ? limiter : null;
      const loudness = wasapi ? status.output?.loudness : null;
      const gain = meter ? (meter.masterDb + meter.appliedGainDb).toFixed(1) : null;
      const worker = input?.pcmUpmixWorker;
      const mft = status?.mediaFoundation;
      const pcmCapture = status?.pcm;
      const browser = status?.browserIdentity;
      const binaural=status?.adapter==='Binaural';
      const mode=status?.binauralMetrics?.mode;
      const modeKey=Number.isInteger(mode)&&['config.binaural.crossfeed','config.binaural.hybrid','config.binaural.brir'][mode];
      const adapter=binaural?t(modeKey||'config.binaural.title'):status?.adapter;
      const backend=wasapi?'WASAPI':status?.outputBackend==='asio'?'ASIO':status?.outputBackend==='aoip'?'AoIP':null;
      const outputPathLabel=[status?.rendererLayout,adapter,status?.deviceLayout,backend].filter(Boolean).join(' → ')||'—';
      const peakLabel=meter?`${meter.postPeakDbfs.toFixed(1)} dBFS`:'—';
      rows($('signalPathSummary'), [
        [t('app.signal.outputChain'), outputPathLabel],
        [t('app.signal.spatialStream'), input ? activity(spatial, previous?.spatial) : t('common.waitingSample')],
        [t('app.signal.postLimiterPeak'), peakLabel],
      ]);
      $('signalPathDiagMeta').textContent=[status?.rendererLayout||'7.1.4','48 kHz',peakLabel].join(' · ');
      rows($('signalPathRows'), [
        ...(status?.rendererLayout ? [[t('app.signal.outputChain'),outputPathLabel]] : []),
        ...(binaural ? binauralDiagnostics(status.binauralMetrics) : []),
        ['Media Foundation', mft?.state ?? t('common.notReceived')],
        [t('app.signal.pcmCapture'), pcmCapture?.state ?? (pcmCapture ? t('common.loaded') : t('common.notReceived'))],
        ...(pcmCapture?.activeSources == null ? [] : [
          [t('app.signal.pcmStreams'), `${pcmCapture.activeSources} / ${pcmCapture.attachedSources} / ${pcmCapture.slotLimit}`],
          [t('app.signal.pcmCapacityMisses'), String(pcmCapture.capacityMisses)],
        ]),
        [t('app.signal.browserIdentity'), browser?.state ?? (pcmCapture?.browserIdentity ? t('app.signal.waitingBind') : t('common.notEnabled'))],
        ...(worker ? [[t('app.signal.inferenceDevice'),worker.inferenceBackend ?? worker.configuredBackend],
          [t('app.signal.jointScheduling'), [worker.cpuFailover ? t('app.signal.cpuFallback') : '', worker.inferenceMmcssRegistered || worker.mmcssRegistered ? 'MMCSS' : '', worker.inferenceEfficientCorePreferred ? t('app.signal.ecorePreferred') : ''].filter(Boolean).join(' / ') || t('app.signal.defaultScheduling')]] : []),
        ...(input ? [
        [t('app.signal.rendererInstances'), String(status.rendererInstances??'—')],
        [t('app.signal.spatialStream'), activity(spatial, previous?.spatial)],
        [t('app.signal.regularPcm'), activity(input.pcmBlocks, previous?.pcm)],
        [t('app.signal.upmix480'), input.pcmUpmixLoaded ? t('app.signal.upmixBlocks', {blocks: input.upmixedPcmBlocks?.toLocaleString()??'—', fallback: input.pcmUpmixFallbackBlocks??'—'}) : t('common.notEnabled')],
        ...(input.pcmUpmixWorker?.nonfiniteVocalHops == null ? [] : [
          [t('app.signal.vocalProtection'), t('app.signal.timesCount', {count: input.pcmUpmixWorker.nonfiniteVocalHops.toLocaleString()})],
        ]),
        [t('app.signal.upmixWithSpatial'), t('app.signal.blocksCount', {count: input.upmixedWithSpatialBlocks?.toLocaleString()??'—'})],
        ...(Array.isArray(input.pcmBlocksByLane) ? [
          [t('app.signal.pcmBlocksByLane'), input.pcmBlocksByLane.map((count, lane) => `${lane + 1}: ${count.toLocaleString()}`).join(' / ')],
        ] : []),
        ...(status.unifiedSlotProfile ? [
          [t('app.signal.slotPolicy'), status.unifiedSlotProfile === 'dtsxHtCompact' ? 'DTS:X HT 4+4 → 8+8' : t('common.standard')],
        ] : []),
        ...(status.unifiedPrimaryPolicy ? [
          [t('app.signal.primaryPolicy'), status.unifiedPrimaryPolicy === 'objectCount' ? t('app.signal.policyObjectCount') : t('app.signal.policyLegacy')],
        ] : []),
        ...(input.preparedSpatialSlots == null || input.preparedPcmSlots == null ? [] : [
          [t('app.signal.preparedSlots'), `${input.preparedSpatialSlots} / ${input.preparedPcmSlots}`],
        ]),
        ...(input.expansionDrops == null ? [] : [
          [t('app.signal.expansionDrops'), input.expansionDrops.toLocaleString()],
        ]),
        ...(input.objectBudgetDrops == null ? [] : [
          [t('app.signal.objectBudgetDrops'), input.objectBudgetDrops.toLocaleString()],
        ]),
        ...(input.objectTapTruncatedRecords == null ? [] : [
          [t('app.signal.truncatedRecords'), t('app.signal.truncatedValue', {records: input.objectTapTruncatedRecords.toLocaleString(), blocks: input.objectTapTruncatedBlocks.toLocaleString()})],
        ]),
        ...(status.receiverRoutes ? [
          [t('app.signal.captureRoutes'), `${status.receiverRoutes.registeredSlots} / ${status.receiverRoutes.slotLimit}`],
          [t('app.signal.captureCapacityDrops'), status.receiverRoutes.capacityDrops.toLocaleString()],
          [t('app.signal.captureRecycled'), status.receiverRoutes.recycledRoutes.toLocaleString()],
          [t('app.signal.captureStaleDrops'), status.receiverRoutes.staleSourceDrops.toLocaleString()],
        ] : []),
        [t('app.signal.ingressDrops'), `${input.discardedBlocks??'—'} / ${input.queueRejected??'—'}`],
        ] : []),
        ...(wasapi ? [['WASAPI', output?.hr ? t('app.signal.wasapiError', {hr: output.hr}) : Number.isFinite(output?.writtenFrames) ? t('app.signal.wasapiWritten', {frames: output.writtenFrames.toLocaleString()}) : t('app.signal.wasapiWaiting')]] : []),
        [t('app.signal.gainLimiter'), meter ? `${gain} dB / −${meter.reductionDb.toFixed(1)} dB` : t('common.waitingLevel')],
        ...(loudness ? [
          [t('app.signal.hardwareAttenuation'), Number.isFinite(loudness.hardwareAttenuationDb) ? `${loudness.hardwareAttenuationDb.toFixed(1)} dB` : t('common.unavailable')],
          [t('app.signal.loudnessGain'), Array.isArray(meter?.loudnessGainDb)&&meter.loudnessGainDb.every(Number.isFinite) ? meter.loudnessGainDb.map(db=>`+${db.toFixed(1)} dB`).join(' / ') : t('common.waitingLevel')],
        ] : []),
        [t('app.signal.postLimiterPeak'), meter ? `${meter.postPeakDbfs.toFixed(1)} dBFS` : '—'],
      ]);
      upmixAvailable=Boolean(input?.pcmUpmixLoaded);
      if (!input) { previous = undefined; upmixActivity=''; updateUpmixPanel(); return; }
      const pcm=input.pcmBlocks, fallback=input.pcmUpmixFallbackBlocks;
      upmixActivity=previous&&pcm===previous.pcm?t('app.aside.upmixPcmIdle'):
        previous&&fallback>previous.fallback?t('app.aside.upmixPcmFallback'):'';
      previous = {spatial, pcm, fallback};
      updateUpmixPanel();
    } catch {
      if (generation === socketGeneration) {
        $('signalPath').hidden = true;
        previous=undefined;upmixActivity='';updateUpmixPanel();
      }
    } finally {
      pending = false;
    }
  }
  update();
  signalPathTimer = setInterval(update, 1000);
}
function rememberConnection(){try{localStorage.setItem('merula.liveConnection',JSON.stringify({enabled:liveWanted,endpoint:$('endpoint').value}));}catch{}}
$('demo').addEventListener('click',()=>{liveWanted=false;activeEndpoint='';rememberConnection();resetReconnectState();});
$('loadReplay').addEventListener('click',()=>{liveWanted=false;activeEndpoint='';rememberConnection();resetReconnectState();});
$('file').addEventListener('change',()=>{liveWanted=false;activeEndpoint='';rememberConnection();resetReconnectState();});
function scheduleReconnect(){
  clearReconnectTimers();
  if(!liveWanted||state.source!=='socket')return false;
  if(reconnectAttempts>=MAX_RECONNECT_ATTEMPTS){
    reconnectPaused=true;
    retryingInFlight=false;
    return 'paused';
  }
  const delayMs=RECONNECT_DELAYS_MS[Math.min(reconnectRetryCount,RECONNECT_DELAYS_MS.length-1)];
  reconnectRetryCount++;
  reconnectCountdownSec=Math.ceil(delayMs/1000);
  reconnectCountdownTimer=setInterval(()=>{
    if(reconnectCountdownSec>1){
      reconnectCountdownSec--;
      updateLiveBar();
    }
  },1000);
  reconnectTimer=setTimeout(()=>{
    reconnectTimer=null;
    clearInterval(reconnectCountdownTimer);
    reconnectCountdownTimer=null;
    reconnectCountdownSec=0;
    if(!socket&&liveWanted&&state.source==='socket')connectLive({fromReconnect:true});
  },delayMs);
  return 'scheduled';
}
async function connectLive({fromReconnect=false}={}){
  liveWanted=true;rememberConnection();clearReconnectTimers();
  if(!fromReconnect){reconnectAttempts=0;reconnectRetryCount=0;reconnectPaused=false;retryingInFlight=false;hasAnnouncedDisconnect=false;}
  let generation=null;
  try{
    const endpoint=$('endpoint').value.trim();
    let url;
    try{url=new URL(endpoint);}catch{const err=Error(t('app.error.invalidWsScheme'));err.kind='invalid-url';throw err;}
    if(!['ws:','wss:'].includes(url.protocol)){const err=Error(t('app.error.invalidWsScheme'));err.kind='invalid-url';throw err;}
    activeEndpoint=endpoint;
    if(!fromReconnect){
      resetSource('socket');state.connectionState='connecting';updateUI();generation=socketGeneration;
      notice(t('app.notice.fetchingCapabilities'));
    }else{
      disconnect();retryingInFlight=true;generation=socketGeneration;
      updateLiveBar();
    }
    reconnectAttempts++;
    const http=new URL(url);http.protocol=url.protocol==='wss:'?'https:':'http:';http.pathname='/v1/capabilities';http.search='';
    const response=await fetch(http,{signal:AbortSignal.timeout(5000)});
    if(generation!==socketGeneration)return;
    if(!response.ok){const err=Error(`HTTP ${response.status}`);err.kind='http';err.status=response.status;throw err;}
    const caps=validate(await response.json());
    if(generation!==socketGeneration)return;
    assert(caps.messageType==='capabilities'&&caps.routes.length,t('app.error.noRoutes'));
    const route=caps.routes[0];http.pathname=`/v1/routes/${encodeURIComponent(route.routeId)}/layout`;
    const lr=await fetch(http,{signal:AbortSignal.timeout(5000)});
    if(generation!==socketGeneration)return;
    if(!lr.ok){const err=Error(`HTTP ${lr.status}`);err.kind='http';err.status=lr.status;throw err;}
    const loadedLayout=validate(await lr.json());
    if(generation!==socketGeneration)return;
    state.layout=loadedLayout;
    socket=new WebSocket(url);syncConnectButton();
    watchSignalPath(http, generation);
    socket.onopen=()=>{if(generation!==socketGeneration)return;resetReconnectState();state.connectionState='connected';state.error='';socket.send(JSON.stringify({schemaVersion:caps.schemaVersion,messageType:'subscribe',routeId:route.routeId,mode:route.soundNavigation&&route.soundSpectrum?'both':route.soundNavigation?'sound-navigation':'sound-spectrum',publishRateHz:caps.publishRatesHz.includes(10)?10:caps.publishRatesHz[0],bands:['all']}));notice(t('app.notice.connectedWaiting'));updateUI();};
    socket.onmessage=e=>{if(generation!==socketGeneration)return;try{assert(typeof e.data==='string'&&e.data.length<2*1024*1024,t('app.error.messageTooLarge'));accept(JSON.parse(e.data));}catch(err){state.error=t('app.error.dataRejected',{error:err.message});notice(state.error);}};
    socket.onclose=()=>{if(generation!==socketGeneration)return;disconnect();state.connectionState='disconnected';retryingInFlight=false;state.error=t('app.notice.serviceDisconnected');const outcome=scheduleReconnect();updateUI();if(outcome==='paused'){hasAnnouncedDisconnect=true;notice(t('app.liveBar.pausedDetail',{error:state.error,max:MAX_RECONNECT_ATTEMPTS}));}else if(!hasAnnouncedDisconnect){hasAnnouncedDisconnect=true;notice(outcome==='scheduled'?t('app.notice.disconnectedReconnecting'):t('app.notice.serviceDisconnected'));}};
    socket.onerror=()=>{if(generation!==socketGeneration)return;if(!hasAnnouncedDisconnect){hasAnnouncedDisconnect=true;notice(t('app.notice.connectError'));}};
  }catch(e){
    if(generation!==null&&generation!==socketGeneration)return;
    retryingInFlight=false;
    state.connectionState='disconnected';
    state.error=formatLiveError(e);
    const outcome=generation!==null&&e?.kind!=='invalid-url'?scheduleReconnect():false;
    updateUI();
    if(outcome==='paused'){
      hasAnnouncedDisconnect=true;
      notice(t('app.liveBar.pausedDetail',{error:state.error,max:MAX_RECONNECT_ATTEMPTS}));
    }else if(!hasAnnouncedDisconnect){
      hasAnnouncedDisconnect=true;
      notice(state.error);
    }
  }
}
$('connect').onclick=()=>{
  if(canDisconnectCurrentEndpoint()){stopLiveConnection();return;}
  connectLive();
};
$('endpoint').addEventListener('input',syncConnectButton);
$('endpoint').addEventListener('keydown',e=>{if(e.key==='Enter'){e.preventDefault();connectLive();}});
$('file').onchange=async e=>{try{
  const messages=[];for(const file of e.target.files){assert(file.size<=2*1024*1024,t('app.error.fileTooLarge'));messages.push(validate(JSON.parse(await file.text())));}
  assert(messages.every(m=>['layout','snapshot','history'].includes(m.messageType)),t('app.error.unsupportedFileType'));
    if(messages.some(m=>m.messageType!=='layout'))resetSource('import');for(const type of ['layout','snapshot','history'])for(const m of messages.filter(x=>x.messageType===type)){if(type==='history'){state.window=m.requestedWindowSeconds;state.history=m;}else accept(m,{validated:true});}
  syncHistoryWindow(state.window);updateUI();
}catch(err){notice(t('app.error.importFailed',{error:err.message}));}finally{e.target.value='';}};
async function init(){try{schema=await fetchJSON('schema.json');validate=createValidator(schema);seed=await fetchJSON('fixtures/silence.json');state.layout=validate(await fetchJSON('fixtures/layout.json'));}catch(e){notice(t('app.error.initFailed',{error:e.message}));return;}
  const query = new URLSearchParams(location.search);
  try{const saved=JSON.parse(localStorage.getItem('merula.liveConnection'));if(typeof saved?.endpoint==='string'&&saved.endpoint.trim())$('endpoint').value=saved.endpoint.trim();}catch{}
  probeReplayAvailability(query);
  const demoRequested=location.hash==='#demo'||query.get('demo')==='1';
  if(query.get('replay')==='wwise-minute')await loadReplay();
  else if(demoRequested)await enterDemoMode();
  else connectLive();
  function loop(now){requestAnimationFrame(loop);if(document.hidden)return;if(state.source==='demo'&&now-lastDemo>=100){lastDemo=now;simulate(now);}if(state.source==='replay')replay?.tick(now);if(!state.paused&&now-lastNavigation>=50)navigationStep(now);if(!state.paused&&now-lastDraw>=1000/30){lastDraw=now;draw(now);}if(state.source==='socket'&&now-state.received>1500&&!state.paused&&now-lastStatus>500){lastStatus=now;updateUI();}}requestAnimationFrame(loop);
}
// Only subscribes; no route-control or Hook lifecycle requests exist in this page.
init();
