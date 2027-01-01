// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
import {signedAngle,updateAzimuth,closestPoint,stepPoint,channelFrame,sceneFrame,matchingLayout} from './azimuth.js';
import {assert, createValidator} from "./data.js";
import {outputLayouts,deviceLayouts} from './layout-presets.js';
import {channelDisplayName} from './channel-labels.js';
import {MeterBank, atFullScale, channelPeak, meterDbText, observeMeter, postDspReading} from './meters.js';
import {mapPosition,referenceScale,cloudDepthStyle,burstOffset,staticBedDirection} from './visual-space.js';
import {updateCloudEnvelope} from './cloud-field.js';
import {SPECTRUM_POINT_COUNT,getSpectrumField,evaluateSpectrumField,spectrumLayoutSignature,spectrumFrameSignature} from './spectrum-field.js';
import {emitGrid} from './ground-grid.js';
import {createFieldSurface} from './field-surface.js';
import {StageOverlay,stagePalette,spectrumColor} from './stage-overlay.js';
import {drawProjectedBatch} from './projected-canvas.js';
import {Replay} from "./replay.js";
import {Navigation,VisualHeading,rotation,unit,norm,direction,rad} from './navigation.js';
import {NavigationForecast} from './navigation-forecast.js';
import {SpatialPattern} from './spatial-pattern.js';
import {updateWeakField,weakBlockFlash,weakConnectionBrightness,weakFilamentBrightness,WeakInertia,WeakGeometryPool,WeakTopologyCache,growWeakFilamentsInto,exploreWeakConnectionInto,swimWeakPointsInPlaceFlat,createWeakEcho,sampleWeakEchoInto,emitWeakMembraneBetweenFlat,emitWeakMembraneFromFilamentsFlat} from './weak-field.js';
import {isVoiceCategory,visualLayer,voiceArcVisible,voiceArcRadius,writeVoiceArcSegments} from './voice-visual.js';
import {createVoiceOverlay} from './voice-labels.js';
import {listenerLines,listenerFaces,listenerConeFaces,listenerCore} from './assets/toilet-wire.js';
import {ListenerFollow,DirectPoseState,listenerBoundsCenter,listenerTransform} from './listener-follow.js';
import {binaspectPoseStatus,renderBinaspectView} from './binaspect-view.js';
import {formatBinaspectCalibration,formatBinaspectIngressState,formatBinaspectPoseStatus} from './i18n-mappers.js';
import {prepareListenerOccluders,coveredListenerLine} from './listener-occlusion.js';
import {createViewProjector,namedView,dragView,keyboardOrbitView,keyboardZoomView} from './view-camera.js';
import {scenarios,scenarioObjects,metricScenario} from './navigation-scenarios.js';
import {FrontendDiagnostics,deviceRateRows,formatRecenterError,formatSampleRate,formatTrackerFault,isRecenterShortcut,requestHeadRecenter,spatialAudioState,trackerRows,trackerSourceLabel} from './diagnostics.js';
import {uiReady,t,getLanguage} from './i18n.js';
import {syncToggleButton,syncToggleGroup,announceStatus} from './a11y.js';
await uiReady;
import {meterOnset,selectVisibleOnsets} from './transient-visual.js';
let diagnosticStorage=null;try{diagnosticStorage=localStorage;}catch{}
const diagnostics=new FrontendDiagnostics({storage:diagnosticStorage});
function diagnostic(kind,message,details={}){const event=diagnostics.record(kind,message,details);if(event)console.info('[Merula frontend]',JSON.stringify(event));}
const baseline=new URLSearchParams(location.search).get('navigation')==='off';
const navigation=new Navigation(),heading=new VisualHeading(),forecast=new NavigationForecast(),pattern=new SpatialPattern(),weakInertia=new WeakInertia(),weakGeometry=new WeakGeometryPool(),weakTopology=new WeakTopologyCache(),listenerFollow=new ListenerFollow(),directPoseState=new DirectPoseState(),listenerCenter=listenerBoundsCenter(listenerLines);
let demoTick=0,spaceScale=null;
let scenario='turn',manualUntil=0,lastNavigation=0,gridOffset=[0,0,0],lastRollSeq=-1;
let listenerHidden=[],lastListenerOcclusion=-Infinity;
const lastOcclusion={yaw:NaN,tilt:NaN,zoom:NaN,aspect:NaN,followYaw:NaN,followPitch:NaN,followRoll:NaN,listenerHeight:NaN};
const navDomCache={headingStatusText:undefined,flowStatusText:undefined,flowResult:null,flowCoop:undefined,flowScene:undefined,flowObserver:undefined,flowConf:undefined,flowPred:undefined,flowDataset:undefined,energyStatusText:undefined,energyStatusTitle:undefined,patternHidden:undefined,patternStatusText:undefined,patternResult:null,patternVisible:undefined,patternDataset:undefined,headingNoteText:undefined,relocations:undefined,estimateResult:null,estimateYaw:NaN,estimatePitch:NaN,predNull:undefined,predPose:undefined,predFlow:undefined,predActive:undefined,predExitAfterMs:undefined,predFadeOutMs:undefined,predPoseAgeMs:undefined,predFlowAgeMs:undefined,estimateDataset:undefined};
const stats={estimate:[],cpu:[],gpu:[]},record=(name,value)=>{stats[name].push(value);if(stats[name].length>600)stats[name].shift();};
const $ = id => document.getElementById(id);
const dom = {
  sourceTag: document.querySelector('.source-tag'),
  liveDot: document.querySelector('.live-dot'),
  scenePanel: document.querySelector('.scene-panel'),
  inspectorRail: document.querySelector('.signal-inspector'),
  liveBar: $('liveBar'),
  offlineOverlay: $('offlineOverlay'),
  endpoint: $('endpoint'),
  sourceAddress: $('sourceAddress'),
  demo: $('demo'),
  liveEndpoint: $('liveEndpoint'),
  liveBarSep: $('liveBarSep'),
  liveStatus: $('liveStatus'),
  liveDetail: $('liveDetail'),
  liveReconnect: $('liveReconnect'),
  liveDisconnect: $('liveDisconnect'),
  liveEditEndpoint: $('liveEditEndpoint'),
  liveSwitchDemo: $('liveSwitchDemo'),
  liveConnectLive: $('liveConnectLive'),
  connect: $('connect'),
  channels: $('channels'),
  channelLayout: $('channelLayout'),
  channelCaption: $('channelCaption'),
  clipSummary: $('clipSummary'),
  postDspPeak: $('postDspPeak'),
  resetClip: $('resetClip'),
  historyNote: $('historyNote'),
  inputQuality: $('inputQuality'),
  outputQuality: $('outputQuality'),
  objectSelect: $('objectSelect'),
  layoutLabel: $('layoutLabel'),
  sourceLabel: $('sourceLabel'),
  quality: $('quality'),
  objectCount: $('objectCount'),
  coverageTitle: $('coverageTitle'),
  coverage: $('coverage'),
  sceneContext: $('sceneContext'),
  drops: $('drops'),
  footerState: $('footerState'),
  notice: $('notice'),
  frameLabel: $('frameLabel'),
  pcmUpmixedBed: $('pcmUpmixedBed'),
  pcmUpmixedBedStatus: $('pcmUpmixedBedStatus'),
  pcmUpmixedBedRows: $('pcmUpmixedBedRows'),
  inspector: $('inspector'),
  clearSelection: $('clearSelection'),
  objectDetails: $('objectDetails'),
  selectionTitle: $('selectionTitle'),
  objectMetadata: $('objectMetadata'),
  headingStatus: $('headingStatus'),
  flowStatus: $('flowStatus'),
  energyStatus: $('energyStatus'),
  patternStatus: $('patternStatus'),
  headingNote: $('headingNote'),
};
const layoutByRevision = new Map();
for (const preset of [...outputLayouts, ...deviceLayouts]) {
  const revision = 'ideal' + preset.id.replaceAll('.', '') + '-v1';
  if (!layoutByRevision.has(revision)) layoutByRevision.set(revision, preset);
}
const uiDomCache = Object.create(null);
let uiDomLocale = getLanguage();
let liveBarState = null;
let connectButtonState = null;
let cachedOriginEndpoint = null, cachedOriginValue = '';
let lastInspectorSelection = undefined, lastInspectorRowCount = -1;
let latestBinaspect = null;
let cachedBinaspectMeta = {};
let lastRenderedBinaspect = null;
function binaspectMetaKey(value) {
  if (value == null) return '';
  return typeof value === 'object' ? JSON.stringify(value) : String(value);
}
function resetBinaspectState() {
  latestBinaspect = null;
  cachedBinaspectMeta = {};
  lastRenderedBinaspect = null;
}
function flushBinaspectView() {
  if (!latestBinaspect) return;
  const panel = $('binaspectPanel');
  if (!panel || !panel.open) return;
  const view = $('binaspectView');
  if (!view) return;
  const {sample, poseStatus, meta, metaKey} = latestBinaspect;
  const sequence = Number.isSafeInteger(sample.sequence) ? sample.sequence : null;
  const locale = getLanguage();
  if (
    sequence !== null &&
    lastRenderedBinaspect !== null &&
    lastRenderedBinaspect.sequence === sequence &&
    lastRenderedBinaspect.poseStatus === poseStatus &&
    lastRenderedBinaspect.metaKey === metaKey &&
    lastRenderedBinaspect.locale === locale
  ) {
    return;
  }
  const hasMeta = meta !== null && Object.keys(meta).length > 0;
  const payload = hasMeta ? {...sample, ...meta} : sample;
  renderBinaspectView(view, payload);
  lastRenderedBinaspect = sequence !== null ? {sequence, poseStatus, metaKey, locale} : null;
}
function updateBinaspect(sample, meta = null) {
  if (meta) {
    cachedBinaspectMeta = meta;
  }
  const activeMeta = cachedBinaspectMeta;
  const poseStatus = binaspectPoseStatus(sample);
  const hoaInput = activeMeta.hoaInput !== undefined ? activeMeta.hoaInput : sample.hoaInput;
  const iamfIngress = activeMeta.iamfIngress !== undefined ? activeMeta.iamfIngress : sample.iamfIngress;
  const headphoneCalibration = activeMeta.headphoneCalibration !== undefined ? activeMeta.headphoneCalibration : sample.headphoneCalibration;
  const calibrationSource = activeMeta.calibrationSource !== undefined ? activeMeta.calibrationSource : sample.calibrationSource;
  latestBinaspect = {
    sample,
    poseStatus,
    meta: activeMeta,
    metaKey: [
      binaspectMetaKey(hoaInput),
      binaspectMetaKey(iamfIngress),
      binaspectMetaKey(headphoneCalibration),
      binaspectMetaKey(calibrationSource),
    ].join('\u0000'),
  };
  const panel = $('binaspectPanel');
  if (panel && panel.hidden) panel.hidden = false;
  const preview = $('binaspectPreview');
  if (preview) setText(preview, 'binaspectPreview', formatBinaspectPoseStatus(poseStatus));
  flushBinaspectView();
}
function resetUiDomCache() {
  for (const key of Object.keys(uiDomCache)) delete uiDomCache[key];
  uiDomLocale = getLanguage();
  liveBarState = null;
  connectButtonState = null;
  lastRenderedBinaspect = null;
}
function checkUiLocale() {
  if (getLanguage() !== uiDomLocale) resetUiDomCache();
}
function endpointOrigin(endpoint) {
  if (endpoint === cachedOriginEndpoint) return cachedOriginValue;
  cachedOriginEndpoint = endpoint;
  try {
    cachedOriginValue = new URL(endpoint).origin;
  } catch {
    cachedOriginValue = '';
  }
  return cachedOriginValue;
}
function setText(el, key, value) {
  const text = String(value);
  if (uiDomCache[key] !== text) {
    uiDomCache[key] = text;
    el.textContent = text;
  }
}
function setHidden(el, key, value) {
  const hidden = Boolean(value);
  if (uiDomCache[key] !== hidden) {
    uiDomCache[key] = hidden;
    el.hidden = hidden;
  }
}
function setDisabled(el, key, value) {
  const disabled = Boolean(value);
  if (uiDomCache[key] !== disabled) {
    uiDomCache[key] = disabled;
    el.disabled = disabled;
  }
}
function setTitle(el, key, value) {
  const title = String(value);
  if (uiDomCache[key] !== title) {
    uiDomCache[key] = title;
    el.title = title;
  }
}
function setDataset(el, prop, key, value) {
  const next = String(value);
  if (uiDomCache[key] !== next) {
    uiDomCache[key] = next;
    el.dataset[prop] = next;
  }
}
function setClass(el, cls, key, force) {
  const next = Boolean(force);
  if (uiDomCache[key] !== next) {
    uiDomCache[key] = next;
    el.classList.toggle(cls, next);
  }
}
let channelIds = ['FL','FR','C','LFE','SL','SR','BL','BR','TFL','TFR','TBL','TBR'];
const fixtureRoot = '/contracts/visualization/v0/';
const qualityLabel = q => t(`app.quality.${q}`);
const keyOf = k => {const sid=String(k.sessionId);return `${sid.length}:${sid}:${k.streamEpoch}:${k.slot}:${k.generation}`;};
const clamp = (x,a=0,b=1) => Math.max(a,Math.min(b,x));
const dbText = meterDbText;
const displayNumber=(value,precision=2)=>Number.isFinite(value)?value.toFixed(precision).replace('-','−'):'–';
const upmixDirections = Object.fromEntries(Object.entries({FL:-30,FR:30,C:0,SL:-90,SR:90,BL:-150,BR:150}).map(([channel,az])=>[
  channel,[1.12*Math.sin(az*rad),0,-1.12*Math.cos(az*rad)]
]));
const savedListenerHeight=()=>{try{const raw=localStorage.getItem('merula.listenerHeight')??localStorage.getItem('merula.toiletHeight');const value=Number(raw);return raw!==null&&Number.isFinite(value)?clamp(value,-.2,.55):.2;}catch{return .2;}};
const readDefaultView=()=>{try{const value=JSON.parse(localStorage.getItem('merula.defaultView'));
  const height=value?.listenerHeight??value?.toiletHeight;
  if(value&&Number.isFinite(value.yaw)&&Number.isFinite(value.tilt)&&Number.isFinite(value.zoom)&&Number.isFinite(height))
    return {yaw:value.yaw,tilt:clamp(value.tilt,-Math.PI/2,Math.PI/2),zoom:clamp(value.zoom,.05,1.8),listenerHeight:clamp(height,-.2,.55)};
}catch{}return {yaw:.43,tilt:.52,zoom:1.08,listenerHeight:savedListenerHeight()};};
const readCanvasShortcuts=()=>{try{return localStorage.getItem('merula.canvasShortcuts')!=='false';}catch{return true;}};
let defaultView=namedView('oblique',readDefaultView(),[],1);
const state = {mode:'navigation', source:'socket', connectionState:'connecting', paused:false, reduced:matchMedia('(prefers-reduced-motion: reduce)').matches, canvasShortcuts:readCanvasShortcuts(),
  snapshot:null, layout:null, selected:null, window:0, history:null, received:0, directPose:null, events:new Map(), objects:new Map(), weakEchoes:new Map(), transientUntil:new Map(), onsetHistory:new Map(), channelLatches:new Map(), scope:'', ...defaultView, error:''};
const objectKeyBySlot = new Map(), weakEchoKeyBySlot = new Map();
let weakEchoVersion = 0;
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
  weakEchoVersion++;
}
function deleteWeakEcho(key){
  const echo=state.weakEchoes.get(key);
  if(!echo)return false;
  state.weakEchoes.delete(key);
  if(weakEchoKeyBySlot.get(echo.slot)===key)weakEchoKeyBySlot.delete(echo.slot);
  weakEchoVersion++;
  return true;
}
function evictWeakEchoSlot(slot,keepKey){
  const prev=weakEchoKeyBySlot.get(slot);
  if(prev!==undefined&&prev!==keepKey){state.weakEchoes.delete(prev);weakEchoKeyBySlot.delete(slot);weakEchoVersion++;}
}
function clearWeakEchoes(){state.weakEchoes.clear();weakEchoKeyBySlot.clear();weakEchoVersion++;}
// The receiver and clipping latches keep running during visual inspection.
// Freeze the data and its clock together, inheriting only interactive state
// such as the camera, selection and history controls from the live view.
let pausedFrame=null;
const presented=()=>pausedFrame??state;
const presentationTime=()=>pausedFrame?.time??performance.now();
function setPaused(paused){
  if(state.paused===paused)return;
  state.paused=paused;
  pausedFrame=paused?Object.assign(Object.create(state),{
    time:performance.now(),scale:spaceScale,snapshot:state.snapshot,layout:state.layout,received:state.received,
    objects:structuredClone(state.objects),events:new Map(state.events),
    transientUntil:new Map(state.transientUntil),weakEchoes:structuredClone(state.weakEchoes),
    channelLatches:structuredClone(state.channelLatches),shape:pattern.result,
  }):null;
  weakTopology.invalidate();
  syncPause();
}
let schema, validate, seed, demoStart=performance.now(), lastDemo=0, lastStatus=0, socket=null, socketGeneration=0, historyGeneration=0, negotiated=false, selectorSignature='';
let replay=null,replayGeneration=0,replayManifest=null,hiddenReplayPlaying=false;
let replayScrubbing=false,replayResumeAfterScrub=false;
const notice = text => {
  const target=dom.notice;
  if(target.textContent!==text)announceStatus(target,text);
  setDataset(target,'tone','noticeTone',state.error?'warn':'');
};
window.addEventListener('error',e=>diagnostic('runtime-error',e.message,{file:e.filename,line:e.lineno,stack:e.error?.stack}));
window.addEventListener('unhandledrejection',e=>diagnostic('unhandled-rejection',e.reason?.message||String(e.reason),{stack:e.reason?.stack}));
diagnostic('page-open','Frontend loaded');
const identityText = k => t('app.aside.objectOption',{slot:String(k.slot).padStart(2,'0'),generation:k.generation});
const azimuthTargets=new Map();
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
  return selectVisibleOnsets(presented().events.values(),sourceNow,pausedFrame?.scale??spaceScale);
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
  if(state.paused)refreshHistoryView();
}
function accept(m,{validated=false}={}){
  if(!validated)validate(m);
  if(m.messageType==='layout'){state.layout=m;updateUI();return;}
  if(m.messageType==='history'){
    if(m.requestedWindowSeconds!==state.window||state.paused)return;
    if(state.source==='socket'&&!historyMatchesSnapshot(m,state.snapshot))return;
    state.history=m;
    updateUI();
    return;
  }
  if(m.messageType==='negotiated'){negotiated=true;setText(dom.frameLabel,'frameLabel',t('app.scene.frameRate',{rate:m.publishRateHz}));return;}
  if(m.messageType==='binaspect'){
    state.binaspect=m;
    if(m.directPose) directPoseState.update(m.directPose);
    currentDirectPose();
    updateBinaspect(m);
    return;
  }
  if(m.messageType!=='snapshot')return;
  if(state.source==='socket')assert(negotiated,t('app.error.negotiatedFirst'));
  const scope=JSON.stringify([m.routeId,m.sessionId,m.streamEpoch]);
  if(state.scope===scope&&state.snapshot){assert(m.telemetrySeq>state.snapshot.telemetrySeq&&m.sourceSequenceRange.start>=state.snapshot.sourceSequenceRange.endExclusive,t('app.error.duplicateSnapshot'));}
  if(state.scope!==scope){
    setPaused(false);
    const historyIncompatible=state.history&&!(state.source==='socket'?historyMatchesSnapshot(state.history,m):historyMatchesScope(state.history,m));
    if(state.scope!==''||historyIncompatible||(state.window&&!state.history))invalidateHistory();
    lastSpectrumSignature=null;state.events.clear();clearObjects();clearWeakEchoes();weakTopology.invalidate();state.transientUntil.clear();state.onsetHistory.clear();state.channelLatches.clear();state.selected=null;state.directPose=null;state.scope=scope;spaceScale=null;navigation.reset();heading.reset();weakInertia.reset();listenerFollow.reset();directPoseState.reset();lastRollSeq=-1;forecast.reset();pattern.reset();gridOffset=[0,0,0];
  }else if(state.source==='socket'&&(state.window||state.history||pendingHistory)&&((state.snapshot&&(state.snapshot.meterRevision!==m.meterRevision||state.snapshot.layoutRevision!==m.layoutRevision))||(state.history&&!historyMatchesSnapshot(state.history,m)))){
    invalidateHistory();
  }
  const meterTime=performance.now();
  for(const ch of m.taps['render-ready'].channels)observeMeter(state.channelLatches,ch.channelId,ch.meter,meterTime);
  if(state.snapshot&&state.snapshot.meterRevision!==m.meterRevision){heading.reset();weakInertia.reset();listenerFollow.reset();lastRollSeq=-1;forecast.reset();pattern.reset();gridOffset=[0,0,0];}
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
    setObjectEntry(k,{object:o,seen:state.received,trail,from:continuous?previous.object.spatial.position:o.spatial.position,interval,sustained,visualEnergy,weakField,cloud,cloudFrom:continuous?previous.cloud?.mix||0:0,positionBuf:previous?.positionBuf||[0,0,0]});}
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
function quality(name){const state=presented();if(!state.snapshot)return 'disconnected';if(state.source==='socket'&&(!socket||socket.readyState!==WebSocket.OPEN))return 'disconnected';if(state.source==='socket'&&presentationTime()-state.received>1500)return 'stale';return state.snapshot.taps[name].quality;}
function frameChannels(frame){
  if(frame?.messageType!=='history')return frame?.taps['render-ready'].channels||[];
  return frame.channels.map(c=>{
    const peak=c.samplePeak,peakDbfs=peak!=null&&peak>0?20*Math.log10(peak):null;
    return {...c,band:'all',meter:{meanSquare:c.meanSquare,rmsDbfs:c.meanSquare?10*Math.log10(c.meanSquare):null,
      samplePeak:peak,peakDbfs,silent:c.validSamples>0&&c.sumSquares===0,overFullScale:peak!=null&&peak>1,sampleCount:c.validSamples}};
  });
}
const meterBank=new MeterBank(dom.channels,state.channelLatches,selectItem);
let outputLevel=null;
function showOutputLevel(){
  checkUiLocale();
  const chip=dom.postDspPeak;
  const visible=Boolean(outputLevel&&state.source==='socket'&&!state.paused&&!state.window&&
    hasLiveSnapshot()&&state.snapshot.dataOrigin==='measured'&&performance.now()-outputLevel.at<1500);
  setHidden(chip,'postDspPeakHidden',!visible);
  if(!visible)return;
  setText(chip,'postDspPeak',t('app.signal.postDspBrief',{peak:outputLevel.peak}));
  setDataset(chip,'over','postDspPeakOver',outputLevel.over);
}
meterBank.build(channelIds);
dom.channels.addEventListener('keydown',event=>{
  if(event.key==='Escape'&&!event.altKey&&!event.metaKey&&!event.ctrlKey&&state.selected){
    event.preventDefault();
    dom.clearSelection.click();
  }
});
const historyButtons=document.querySelectorAll('[data-window]');
let pendingHistory=0;

function updateChannelBank(){
  checkUiLocale();
  const view=presented();
  const reading=channelFrame(view);
  const channels=frameChannels(reading);
  const history=reading?.messageType==='history';
  const speakerLayout=reading?matchingLayout(view,reading):view.layout;
  let ids=speakerLayout?.channels.map(c=>c.channelId)??channels.map(c=>c.channelId);
  if(!ids.length)ids=channelIds;
  // A recording can be imported before its optional layout. Never discard
  // a channel just because the previous source used a different speaker set.
  if(channels.length&&(ids.length!==channels.length||channels.some(c=>!ids.includes(c.channelId)))){
    ids=channels.map(c=>c.channelId);
  }
  if(ids.length!==channelIds.length||ids.some((id,i)=>id!==channelIds[i])){
    if(channelIds.includes(state.selected)&&!ids.includes(state.selected))state.selected=null;
    channelIds=ids;
    meterBank.build(ids);
  }
  const layout=reading?.layoutRevision?layoutByRevision.get(reading.layoutRevision):undefined;
  setText(dom.channelLayout,'channelLayout',layout?.id??'');
  setText(dom.channelCaption,'channelCaption',t('app.channel.caption',{count:channelIds.length}));
  const stale=Boolean(reading&&!history&&['disconnected','stale'].includes(quality('render-ready')));
  const {clippedCount,hasPeak}=meterBank.update(channels,{history,selected:state.selected,stale,now:presentationTime(),latches:view.channelLatches});
  const summary=dom.clipSummary;
  if(clippedCount)setTitle(summary,'clipSummaryTitle',t('app.channel.preDspHelp'));
  setHidden(summary,'clipSummaryHidden',clippedCount===0);
  const text=clippedCount?t('app.channel.clipSummary',{count:clippedCount}):'';
  setText(summary,'clipSummary',text);
  setDisabled(dom.resetClip,'resetClipDisabled',history||(!clippedCount&&!hasPeak));
  showOutputLevel();
  updateHistoryControls();
}
function displayedUpmix(){
  const state=presented();
  if(state.mode!=='navigation'||state.source==='socket'&&!hasLiveSnapshot())return [];
  return state.snapshot?.pcmUpmixedBed||[];
}
function hasLiveSnapshot(){return socket?.readyState===WebSocket.OPEN&&state.snapshot&&performance.now()-state.received<=1500;}
let upmixAvailable=false,upmixActivity='';
function rows(target,items){
  if(target.children.length!==items.length){
    target.replaceChildren();
    for(let i=0;i<items.length;i++){
      const row=document.createElement('div');
      row.className='status-row';
      row.append(document.createElement('span'),document.createElement('b'));
      target.append(row);
    }
  }
  items.forEach(([label,value,tone],index)=>{
    const [name,reading]=target.children[index].children;
    const labelText=String(label);
    const valueText=String(value);
    if(name.textContent!==labelText)name.textContent=labelText;
    if(reading.textContent!==valueText)reading.textContent=valueText;
    const className=tone?'tone-'+tone:'';
    if(reading.className!==className)reading.className=className;
  });
}
function updateUpmixPanel(){
  checkUiLocale();
  const bed=displayedUpmix();
  if(state.source==='socket'&&bed.length)upmixAvailable=true;
  const panel=dom.pcmUpmixedBed;
  const hidden=state.mode!=='navigation'||!(bed.length||state.source==='socket'&&upmixAvailable);
  setHidden(panel,'upmixHidden',hidden);
  if(hidden)return;
  setText(dom.pcmUpmixedBedStatus,'upmixStatus',bed.length?t('app.aside.upmixActive'):!hasLiveSnapshot()?t('common.waitingData'):upmixActivity||t('app.aside.upmixNone'));
  const meters=dom.pcmUpmixedBedRows;
  setHidden(meters,'upmixRowsHidden',!bed.length);
  if(bed.length&&panel.open)rows(meters,bed.map(({channelId,meter})=>[
    channelId,meter.silent?t('common.silent'):`${dbText(meter.rmsDbfs)} dBFS`
  ]));
}
dom.pcmUpmixedBed.addEventListener('toggle',()=>{if(dom.pcmUpmixedBed.open)updateUpmixPanel();});
$('binaspectPanel')?.addEventListener?.('toggle',()=>{if($('binaspectPanel')?.open)flushBinaspectView();});
function updateLiveBar(){
  checkUiLocale();
  const bar=dom.liveBar;
  const overlay=dom.offlineOverlay;
  const isSocket=state.source==='socket';
  const connected=isSocket&&socket?.readyState===WebSocket.OPEN;
  const hasSnapshot=Boolean(state.snapshot);
  const endpoint=dom.endpoint.value.trim();
  const retryingTimer=reconnectTimer!==null;
  const locale=uiDomLocale;
  const prev=liveBarState;
  if(prev&&prev.source===state.source&&prev.connectionState===state.connectionState&&prev.connected===connected
      &&prev.hasSnapshot===hasSnapshot&&prev.endpoint===endpoint&&prev.activeEndpoint===activeEndpoint
      &&prev.liveWanted===liveWanted&&prev.retryingTimer===retryingTimer&&prev.retryingInFlight===retryingInFlight
      &&prev.reconnectAttempts===reconnectAttempts&&prev.reconnectCountdownSec===reconnectCountdownSec
      &&prev.reconnectPaused===reconnectPaused&&prev.error===state.error&&prev.locale===locale){
    return;
  }
  liveBarState={source:state.source,connectionState:state.connectionState,connected,hasSnapshot,endpoint,activeEndpoint,
    liveWanted,retryingTimer,retryingInFlight,reconnectAttempts,reconnectCountdownSec,reconnectPaused,error:state.error,locale};
  if(overlay)setHidden(overlay,'offlineOverlayHidden',!(isSocket&&!hasSnapshot&&!connected));
  if(!bar)return;
  const retrying=isSocket&&!connected&&liveWanted&&(retryingTimer||retryingInFlight);
  const connecting=isSocket&&state.connectionState==='connecting'&&!connected&&!retrying;
  setClass(bar,'connected','liveBarConnected',connected);
  setClass(bar,'offline','liveBarOffline',isSocket&&!connected&&!connecting);
  const address=dom.sourceAddress;
  const connectedEndpoint=activeEndpoint||endpoint;
  if(address){
    // Never put URL credentials, query parameters or access tokens in the header.
    setText(address,'sourceAddress',isSocket?endpointOrigin(connectedEndpoint):'');
  }
  const sourceTag=dom.sourceTag;
  if(sourceTag?.dataset)setDataset(sourceTag,'state','sourceTagState',connected?'online':isSocket&&!connecting?'offline':state.source);
  setHidden(dom.demo,'demoHidden',state.source!=='demo');
  setText(dom.liveEndpoint,'liveEndpoint',connectedEndpoint);
  setHidden(dom.liveEndpoint,'liveEndpointHidden',!isSocket);
  setHidden(dom.liveBarSep,'liveBarSepHidden',!isSocket);
  if(isSocket){
    setText(dom.liveStatus,'liveStatus',connected?t('app.liveBar.connected'):connecting?t('app.liveBar.connecting'):t('app.liveBar.disconnected'));
    const baseError=state.error||t('app.error.backendNotRunning');
    let detailText='';
    if(connecting)detailText=t('app.liveBar.connectingDetail');
    else if(!connected){
      if(retryingInFlight)detailText=t('app.liveBar.retryingDetail',{error:baseError,attempt:Math.min(reconnectAttempts,MAX_RECONNECT_ATTEMPTS),max:MAX_RECONNECT_ATTEMPTS});
      else if(retrying&&reconnectCountdownSec>0)detailText=t('app.liveBar.countdownDetail',{error:baseError,seconds:reconnectCountdownSec,attempt:Math.min(reconnectAttempts+1,MAX_RECONNECT_ATTEMPTS),max:MAX_RECONNECT_ATTEMPTS});
      else if(reconnectPaused)detailText=t('app.liveBar.pausedDetail',{error:baseError,max:MAX_RECONNECT_ATTEMPTS});
      else detailText=state.error||t('app.liveBar.offlineFallback');
    }
    setText(dom.liveDetail,'liveDetail',detailText);
    setHidden(dom.liveDetail,'liveDetailHidden',!detailText);
    setHidden(dom.liveReconnect,'liveReconnectHidden',connected);
    setText(dom.liveReconnect,'liveReconnect',t('app.liveBar.retryNow'));
    const canStop=connected||(liveWanted&&!reconnectPaused);
    setHidden(dom.liveDisconnect,'liveDisconnectHidden',!canStop);
    setText(dom.liveDisconnect,'liveDisconnect',connected?t('app.liveBar.disconnect'):t('app.liveBar.stopRetrying'));
    setHidden(dom.liveEditEndpoint,'liveEditEndpointHidden',connected);
    setHidden(dom.liveSwitchDemo,'liveSwitchDemoHidden',false);
    setHidden(dom.liveConnectLive,'liveConnectLiveHidden',true);
  }else if(state.source==='demo'){
    setText(dom.liveStatus,'liveStatus',t('app.source.demo'));
    setHidden(dom.liveDetail,'liveDetailHidden',true);
    setHidden(dom.liveReconnect,'liveReconnectHidden',true);
    setHidden(dom.liveDisconnect,'liveDisconnectHidden',true);
    setHidden(dom.liveEditEndpoint,'liveEditEndpointHidden',true);
    setHidden(dom.liveSwitchDemo,'liveSwitchDemoHidden',true);
    setHidden(dom.liveConnectLive,'liveConnectLiveHidden',false);
  }else{
    setText(dom.liveStatus,'liveStatus',state.source==='replay'?t('app.source.replay'):t('app.source.offlineRecord'));
    setHidden(dom.liveDetail,'liveDetailHidden',true);
    setHidden(dom.liveReconnect,'liveReconnectHidden',true);
    setHidden(dom.liveDisconnect,'liveDisconnectHidden',true);
    setHidden(dom.liveEditEndpoint,'liveEditEndpointHidden',true);
    setHidden(dom.liveSwitchDemo,'liveSwitchDemoHidden',false);
    setHidden(dom.liveConnectLive,'liveConnectLiveHidden',false);
  }
  syncConnectButton();
}
function updateUI(){
  checkUiLocale();
  const state=presented();
  updateLiveBar();
  updateChannelBank();

  const m=sceneFrame(state);
  for(const [el,key,tap] of [[dom.inputQuality,'inputQuality','decoded-input'],[dom.outputQuality,'outputQuality','render-ready']]){
    const signal=quality(tap);
    setText(el,key,qualityLabel(signal));
    setDataset(el,'quality',`${key}Data`,signal);
  }
  const spectrum=state.mode==='spectrum';
  setDisabled(dom.objectSelect,'objectSelectDisabled',spectrum?!m:state.objects.size===0);
  if(!m){
    if(dom.objectSelect.value!=='')dom.objectSelect.value='';
    const reference=state.layout?.layoutRevision?layoutByRevision.get(state.layout.layoutRevision):undefined;
    setText(dom.layoutLabel,'layoutLabel',reference?t('app.aside.referenceLayout',{layout:reference.id}):t('app.aside.layoutUnknown'));
    const connected=state.source==='socket'&&socket?.readyState===WebSocket.OPEN;
    setText(dom.sourceLabel,'sourceLabel',state.source==='socket'?(connected?t('app.source.liveTelemetry'):uiDomCache.liveStatus??dom.liveStatus.textContent):state.source==='replay'?t('app.source.replay'):state.source==='import'?t('app.source.offlineRecord'):t('app.source.demo'));
    if(dom.sourceTag)setClass(dom.sourceTag,'measured','sourceTagMeasured',connected);
    if(dom.liveDot)setClass(dom.liveDot,'measured','liveDotMeasured',connected);
    setText(dom.quality,'quality',state.source==='socket'?(connected?t('app.liveBar.connected'):state.connectionState==='connecting'?t('app.liveBar.connecting'):t('app.liveBar.disconnected')):t('common.waitingData'));
    setText(dom.objectCount,'objectCount','–');
    setText(dom.coverage,'coverage','–');
    setText(dom.drops,'drops','–');
    setText(dom.footerState,'footerState',t('app.footer.state',{source:state.source==='socket'?t('app.source.liveTelemetry'):t('app.source.demo')}));
    updateUpmixPanel();
    updateInspector();
    return;
  }
  const simulated=m.dataOrigin==='simulated';
  const liveMeasured=!simulated&&state.source==='socket'&&socket?.readyState===WebSocket.OPEN;
  setText(dom.sourceLabel,'sourceLabel',state.source==='replay'?t('app.source.replay'):simulated?(state.source==='import'?t('app.source.importSimulated'):t('app.source.demo')):(state.source==='import'?t('app.source.importMeasured'):t('app.source.liveTelemetry')));
  if(dom.sourceTag)setClass(dom.sourceTag,'measured','sourceTagMeasured',liveMeasured);
  if(dom.liveDot)setClass(dom.liveDot,'measured','liveDotMeasured',liveMeasured);
  const q=quality(state.mode==='navigation'?'decoded-input':'render-ready');
  const qLabel=qualityLabel(q);
  setText(dom.quality,'quality',qLabel);
  setTitle(dom.quality,'qualityTitle',t(simulated?'app.quality.prefixSimulated':'app.quality.prefixMeasured',{quality:qLabel}));
  setText(dom.objectCount,'objectCount',spectrum
    ?frameChannels(m).filter(c=>c.meter.sampleCount&&!c.meter.silent).length
    :m.taps?.['decoded-input'].objects.length??'–');
  const useHistory=m.messageType==='history';
  const c=useHistory?m.coverage:m.taps[spectrum?'render-ready':'decoded-input'].coverage;
  setText(dom.coverageTitle,'coverageTitle',t(useHistory?'app.aside.windowCoverage':'app.aside.coverage'));
  setText(dom.coverage,'coverage',c?(c.ratio*100).toFixed(c.ratio===1?0:1)+'%':'–');
  if(spectrum){
    const key=state.window===600?'app.channel.window10m':'app.channel.window1h';
    setText(dom.sceneContext,'sceneContext',useHistory?t('app.scene.channelWindow',{window:t(key)}):t('app.scene.contextSpectrum'));
  }
  setText(dom.drops,'drops',m.droppedBlocks?`${m.droppedBlocks['decoded-input']+m.droppedBlocks['render-ready']} / ${m.eventOverflow}`:'–');
  const sameLayout=matchingLayout(state,m);
  const layoutName=sameLayout?.layoutRevision?layoutByRevision.get(sameLayout.layoutRevision)?.id:undefined;
  setText(dom.layoutLabel,'layoutLabel',sameLayout?t('app.aside.layoutIdeal',{layout:layoutName??t('app.aside.layoutUnknownName')}):t('app.aside.layoutUnknown'));
  setText(dom.footerState,'footerState',t('app.footer.state',{source:m.routeId}));
  if(!state.error)notice(state.source==='replay'?(state.window?t('app.notice.replayHistory'):t('app.notice.replayLive')):state.source==='socket'?(simulated?t('app.notice.socketSimulated'):t('app.notice.socketMeasured')):state.source==='import'?t('app.notice.import'):state.window?t('app.notice.demoHistory'):t('app.notice.demoLive'));
  const selector=dom.objectSelect;
  const sig=spectrum?'channels:'+channelIds.join('|'):'objects:'+Array.from(state.objects.keys()).join('|');
  if(sig!==selectorSignature){
    selectorSignature=sig;
    const empty=document.createElement('option');
    empty.value='';
    empty.textContent=t(spectrum?'app.aside.chooseChannel':'app.aside.selectObjectOption');
    selector.replaceChildren(empty);
    if(spectrum){
      for(const id of channelIds){
        const option=document.createElement('option');
        option.value=id;
        option.textContent=channelDisplayName(id);
        selector.append(option);
      }
    }else{
      for(const [key,{object:o}] of state.objects){
        const option=document.createElement('option');
        option.value=key;
        option.textContent=identityText(o.objectKey)+(o.kind==='static'?t('app.object.staticSuffix'):!o.spatial.positionValid?t('app.object.unpositionedSuffix'):'');
        selector.append(option);
      }
    }
  }
  const current=spectrum?channelIds.includes(state.selected):state.objects.has(state.selected);
  if(selector.value!==(current?state.selected:''))selector.value=current?state.selected:'';
  updateUpmixPanel();
  updateInspector();
}
function maybeScheduleInspectorScroll(view){
  const selection=view.selected??null;
  const inspectorRows=uiDomCache.inspectorText!==undefined?0:dom.inspector.children.length;
  const metaRows=dom.objectDetails.hidden||!dom.objectDetails.open?0:dom.objectMetadata.children.length;
  const rowCount=inspectorRows+metaRows;
  if(selection!==lastInspectorSelection||rowCount!==lastInspectorRowCount){
    lastInspectorSelection=selection;
    lastInspectorRowCount=rowCount;
    scheduleInspectorScrollSync();
  }
}
function updateInspector(){
  checkUiLocale();
  const state=presented();
  const target=dom.inspector;
  setClass(target,'empty','inspectorEmpty',!state.selected);
  setDisabled(dom.clearSelection,'clearSelectionDisabled',!state.selected);
  setHidden(dom.objectDetails,'objectDetailsHidden',!state.objects.has(state.selected));
  if(state.paused)stage.reselect?.(state.selected);
  const position=updateAzimuth(state,azimuthTargets);
  if(!state.selected){
    const spectrum=state.mode==='spectrum';
    setText(dom.selectionTitle,'selectionTitle',t(spectrum?'app.aside.channelInspector':'app.aside.selectionTitle'));
    setText(target,'inspectorText',!sceneFrame(state)?t('app.aside.unavailable'):t(spectrum?'app.aside.channelPrompt':'app.aside.inspectorEmpty'));
    maybeScheduleInspectorScroll(state);
    return;
  }
  if(channelIds.includes(state.selected)){
    const reading=channelFrame(state);
    const c=frameChannels(reading).find(c=>c.channelId===state.selected);
    setText(dom.selectionTitle,'selectionTitle',t('app.inspector.channelTitle',{channel:channelDisplayName(state.selected)}));
    if(!c){setText(target,'inspectorText',t('common.waitingData'));maybeScheduleInspectorScroll(state);return;}
    const latch=state.channelLatches.get(c.channelId);
    const history=reading.messageType==='history';
    const direction=matchingLayout(state,reading)?.channels.find(channel=>channel.channelId===c.channelId)?.direction;
    const {peakHoldDbfs,clipped,clipSnapshots}=channelPeak(latch,c.meter,history,presentationTime());
    const hold=peakHoldDbfs==null&&c.meter.silent&&(history||latch)?'−∞':meterDbText(peakHoldDbfs,true);
    uiDomCache.inspectorText=undefined;
    rows(target,[
      ['RMS',`${c.meter.silent?'−∞':meterDbText(c.meter.rmsDbfs,true)} dBFS`],
      [t('app.aside.samplePeak'),c.meter.samplePeak==null?t('common.unknown'):`${c.meter.silent?'−∞':meterDbText(c.meter.peakDbfs,true)} dBFS`,atFullScale(c.meter)?'warn':''],
      [t('app.inspector.peakHold'),`${hold} dBFS`,peakHoldDbfs!=null&&peakHoldDbfs>=0?'warn':''],
      [t('app.inspector.clippingStatus'),clipped?t('app.inspector.clippingOver'):c.meter.sampleCount?t('app.inspector.clippingOk'):t('common.unavailable'),clipped?'warn':''],
      [t('app.inspector.clipSnapshots'),clipSnapshots],
      [t('app.inspector.spatialPosition'),c.channelId==='LFE'?t('app.inspector.nonDirectional'):direction?t('app.inspector.idealDirection'):t('common.unknown')],
      [t('app.inspector.tap'),'render-ready'],
    ]);
    maybeScheduleInspectorScroll(state);
    return;
  }
  const o=state.objects.get(state.selected)?.object;
  if(!o){setText(dom.selectionTitle,'selectionTitle',t('app.object.endedTitle'));setText(target,'inspectorText',t('app.object.endedBody'));maybeScheduleInspectorScroll(state);return;}
  setText(dom.selectionTitle,'selectionTitle',t('app.aside.selectionTitle'));
  const level=o.meter.silent?'−∞':meterDbText(o.meter.rmsDbfs,true);
  uiDomCache.inspectorText=undefined;
  rows(target,[
    ['RMS',level+' dBFS'],
    [t('app.aside.azimuth'),signedAngle(position?.azimuth)],
    [t('app.aside.elevation'),signedAngle(position?.elevation)],
    [t('app.aside.radius'),displayNumber(position?.radius)],
  ]);
  if(dom.objectDetails.open)rows(dom.objectMetadata,[
    [t('app.inspector.type'),o.kind==='static'?t('app.inspector.staticBed'):t('app.inspector.dynamicObject')],
    [t('app.inspector.rawCoords'),o.spatial.position?.map(v=>displayNumber(v)).join(', ')||t('common.unknown')],
    [t('app.inspector.sourceCategory'),o.sourceCategory==='speech-candidate'?t('app.inspector.voiceCandidate'):isVoiceCategory(o.sourceCategory)?t('app.inspector.voiceLabeled'):o.sourceCategory||t('app.inspector.unclassified')],
    [t('app.inspector.appOwner'),o.applicationName||t('common.unknown')],
    [t('app.aside.gainMode'),state.snapshot.taps['decoded-input'].gainMode],
    [t('app.inspector.positionUnits'),t('app.inspector.sourceUnitsUnverified')],
  ]);
  maybeScheduleInspectorScroll(state);
}

// WebGL carries the moving field. The transparent overlay shares its camera and picks.
const canvas=$('scene'),gl=canvas.getContext('webgl2',{alpha:false,antialias:true});
const stage=new StageOverlay(canvas),picks=stage.items;
const software=gl?null:canvas.getContext('2d',{alpha:false});
let program,buffer,pointMode,drawSurface,vertexCount=0,lastSpectrumSignature=null;
let palette=stagePalette(canvas),idleStage=false,renderedFrames=0,canvasResizeObserved=false;
function canvasCssSize(){
  return canvasResizeObserved
    ? {width:stage.sceneWidth,height:stage.sceneHeight}
    : {width:canvas.clientWidth,height:canvas.clientHeight};
}
function refreshStage(){
  palette=stagePalette(canvas);
  stage.measure(canvas);
  idleStage=false;
  lastSpectrumSignature=null;
  if(state.paused&&!document.hidden)draw(performance.now());
}
if(gl||software){
  if(globalThis.MutationObserver){
    const exposure=new MutationObserver(refreshStage);
    exposure.observe(document.documentElement,{attributes:true,attributeFilter:['data-theme']});
    exposure.observe(canvas.parentElement,{attributes:true,attributeFilter:['data-darkroom']});
  }
  if(globalThis.ResizeObserver){
    const resize=new ResizeObserver(refreshStage);
    for(const target of [canvas,stage.header,stage.footer,stage.offline,...stage.notices])if(target)resize.observe(target);
    canvasResizeObserved=true;
  }
  matchMedia('(prefers-contrast: more)').addEventListener?.('change',refreshStage);
  matchMedia('(forced-colors: active)').addEventListener?.('change',refreshStage);
  matchMedia('(prefers-color-scheme: dark)').addEventListener?.('change',refreshStage);
  document.addEventListener('fullscreenchange',refreshStage);
  document.fonts?.addEventListener('loadingdone',refreshStage);
}
const vertices=new Float32Array(20000*7),spectrumDb=new Float64Array(SPECTRUM_POINT_COUNT),spectrumPoint=[0,0,0];
const gpuTimer=gl?.getExtension('EXT_disjoint_timer_query_webgl2'),gpuPending=[];
if(gl){
  function shader(type,source){const s=gl.createShader(type);gl.shaderSource(s,source);gl.compileShader(s);assert(gl.getShaderParameter(s,gl.COMPILE_STATUS),gl.getShaderInfoLog(s));return s;}
  program=gl.createProgram();gl.attachShader(program,shader(gl.VERTEX_SHADER,`#version 300 es
  in vec2 p;in vec4 color;in float size;out vec4 c;void main(){gl_Position=vec4(p,0.,1.);gl_PointSize=size;c=color;}`));
  gl.attachShader(program,shader(gl.FRAGMENT_SHADER,`#version 300 es
  precision highp float;in vec4 c;uniform int points;out vec4 outColor;
  float hash(vec2 p){return fract(sin(dot(p,vec2(127.1,311.7)))*43758.5453);}
  float noise(vec2 p){vec2 i=floor(p),f=fract(p);f=f*f*(3.-2.*f);return mix(mix(hash(i),hash(i+vec2(1,0)),f.x),mix(hash(i+vec2(0,1)),hash(i+vec2(1,1)),f.x),f.y);}
  void main(){float a=1.;if(points>0){vec2 p=(gl_PointCoord-.5)*2.;float r=length(p);if(r>1.)discard;
    if(points==2){vec2 uv=p*3.;float n=.55*noise(uv)+.3*noise(uv*2.1)+.15*noise(uv*4.3);a=exp(-r*r*3.6)*(1.-smoothstep(.65,1.,r))*(.35+.9*n);}
    else if(points==3)a=.8*(1.-smoothstep(.18,.38,r))+.2*(1.-r)*(1.-r);
    else a=pow(1.-r,1.3);}
    outColor=vec4(c.rgb,c.a*a);}`));
  gl.linkProgram(program);assert(gl.getProgramParameter(program,gl.LINK_STATUS),gl.getProgramInfoLog(program));gl.useProgram(program);buffer=gl.createBuffer();gl.bindBuffer(gl.ARRAY_BUFFER,buffer);gl.bufferData(gl.ARRAY_BUFFER,vertices.byteLength,gl.DYNAMIC_DRAW);
  for(const [name,size,offset]of [['p',2,0],['color',4,2],['size',1,6]]){const loc=gl.getAttribLocation(program,name);gl.enableVertexAttribArray(loc);gl.vertexAttribPointer(loc,size,gl.FLOAT,false,28,offset*4);}
  pointMode=gl.getUniformLocation(program,'points');gl.enable(gl.BLEND);gl.blendFunc(gl.SRC_ALPHA,gl.ONE_MINUS_SRC_ALPHA);
  drawSurface=createFieldSurface(gl,shader,program);
}else $('fallback').hidden=false;
let frameProject=null;
const projected=[0,0,0];
// Classify rim edges in model space. A small roll can raise part of the
// lower rim above the pivot, but should never change which edge is inked.
const lowerRim=listenerLines.map(([a,b])=>a[1]<listenerCore[1]&&b[1]<listenerCore[1]);
let listenerMesh;
function measuredListenerTransform(pose,height){
  if(pose?.status!=='measured'||!Array.isArray(pose.pose?.quat)||pose.pose.quat.length!==4)return null;
  const [qx,qy,qz,qw]=pose.pose.quat;
  const position=Array.isArray(pose.pose.position)&&pose.pose.position.length===3?pose.pose.position:[0,0,0];
  return point=>{
    const v=[point[0]-listenerCenter[0],point[1]-listenerCenter[1],point[2]-listenerCenter[2]];
    const uv=[qy*v[2]-qz*v[1],qz*v[0]-qx*v[2],qx*v[1]-qy*v[0]];
    const uuv=[qy*uv[2]-qz*uv[1],qz*uv[0]-qx*uv[2],qx*uv[1]-qy*uv[0]];
    const rotated=[v[0]+2*(qw*uv[0]+uuv[0]),v[1]+2*(qw*uv[1]+uuv[1]),v[2]+2*(qw*uv[2]+uuv[2])];
    return [listenerCenter[0]+position[0]+rotated[0],listenerCenter[1]+position[1]+rotated[1]+height,listenerCenter[2]+position[2]+rotated[2]];
  };
}
function currentDirectPose(){
  if(directPoseState.pose) state.directPose=directPoseState.snapshot();
  return state.directPose;
}
function posedReference(){
  const {yaw,pitch,roll}=listenerFollow,height=state.listenerHeight;
  const directPose=currentDirectPose();
  const measured=measuredListenerTransform(directPose,height);
  const pose=measured??listenerTransform(listenerCenter,listenerFollow,height);
  const key=measured?JSON.stringify({quat:directPose.pose.quat,position:directPose.pose.position}):'';
  if(listenerMesh&&listenerMesh.yaw===yaw&&listenerMesh.pitch===pitch
      &&listenerMesh.roll===roll&&listenerMesh.height===height&&listenerMesh.measuredKey===key)return listenerMesh;
  listenerMesh={yaw,pitch,roll,height,measuredKey:key,pose,lowerRim,core:pose(listenerCore),
    lines:listenerLines.map(([a,b])=>[pose(a),pose(b)]),
    cone:listenerConeFaces.map(face=>face.map(pose))};
  return listenerMesh;
}
const tintScratch=[0,0,0],ringPrev=[0,0,0],ringCurr=[0,0,0],burstPoint=[0,0,0],positionScratch=[0,0,0];
const cloudPuffPool=Array.from({length:192},()=>({x:0,y:0,depth:0,energy:0,size:0,opacity:0,r:0,g:0,b:0}));
const cloudAnchorPool=[],cloudAnchors=[],cloudPuffs=[];
const compareCloudAnchor=(a,b)=>b.energy*b.envelope-a.energy*a.envelope;
const compareCloudPuff=(a,b)=>b.depth-a.depth;
const voiceCandidatePool=[],voiceCandidates=[],voiceNormal=[0,0,0],voiceArcBuf=new Float64Array(32*7);
const compareVoiceCandidate=(a,b)=>b.energy-a.energy;
const channelMeterById=new Map();
const spectrumWireframe=(()=>{
  const buf=new Float32Array((3*96+2)*2*4);
  let o=0;
  const pushSeg=(ax,ay,az,bx,by,bz,alpha)=>{
    buf[o++]=ax;buf[o++]=ay;buf[o++]=az;buf[o++]=alpha;
    buf[o++]=bx;buf[o++]=by;buf[o++]=bz;buf[o++]=alpha;
  };
  for(let ring=0;ring<3;ring++){
    for(let i=0;i<96;i++){
      const a=i*Math.PI/48,b=(i+1)*Math.PI/48;
      const ca=Math.cos(a),sa=Math.sin(a),cb=Math.cos(b),sb=Math.sin(b);
      if(ring===0)pushSeg(ca,0,sa,cb,0,sb,.33);
      else if(ring===1)pushSeg(ca,sa,0,cb,sb,0,.33);
      else pushSeg(0,sa,ca,0,sb,cb,.33);
    }
  }
  pushSeg(-1.4,0,0,1.4,0,0,.31);
  pushSeg(0,0,-1.4,0,0,1.4,.31);
  return buf;
})();
function vertexXYZ(x,y,z,r,g,b,a,size=1){
  frameProject.xyz(x,y,z,projected);
  vertexScreen(projected[0],projected[1],r,g,b,a,size);
}
function vertex(p,r,g,b,a,size=1){
  frameProject.into(p,projected);
  vertexScreen(projected[0],projected[1],r,g,b,a,size);
}
let weakMembraneBuf=new Float32Array(2048*4),weakStrokeBuf=new Float32Array(2048*10),weakMembraneLen=0,weakStrokeLen=0;
let weakMembraneWeight=1;
const weakCandidatePool=[],weakCandidates=[],weakStrands=[],weakIncident=Array.from({length:20},()=>[]),weakIncidentEntryPool=[];
const weakRootsScratch=new Float32Array(6);
const weakConnScratch={offset:0,length:0,grown:0,connected:false};
const WEAK_STRAND_FRACTIONS=[.24,.5];
const WEAK_PATH_OPTS_MAIN={outward:false,branch:false},WEAK_PATH_OPTS_BRANCH={outward:false,branch:true},WEAK_PATH_OPTS_OUTWARD={outward:true,branch:false};
function pushWeakStrokeXYZ(ax,ay,az,bx,by,bz,r,g,bl,al){
  const needed=weakStrokeLen+10;
  if(needed>weakStrokeBuf.length){let cap=weakStrokeBuf.length;while(cap<needed)cap*=2;const next=new Float32Array(cap);next.set(weakStrokeBuf);weakStrokeBuf=next;}
  const o=weakStrokeLen;
  weakStrokeBuf[o]=ax;weakStrokeBuf[o+1]=ay;weakStrokeBuf[o+2]=az;
  weakStrokeBuf[o+3]=bx;weakStrokeBuf[o+4]=by;weakStrokeBuf[o+5]=bz;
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
function emitWeakMembrane(x0,y0,z0,a0,x1,y1,z1,a1,x2,y2,z2,a2){
  pushWeakMembraneTriangle(x0,y0,z0,a0,x1,y1,z1,a1,x2,y2,z2,a2,weakMembraneWeight);
}
function vertexScreen(x,y,r,g,b,a,size=1){const i=vertexCount*7;if(i+7>vertices.length)return;vertices[i]=x;vertices[i+1]=y;vertices[i+2]=r;vertices[i+3]=g;vertices[i+4]=b;vertices[i+5]=a;vertices[i+6]=size;vertexCount++;}
function line(a,b,r,g,bCol,alpha){vertex(a,r,g,bCol,alpha);vertex(b,r,g,bCol,alpha);}
function flush(points){
  if(!vertexCount)return;
  if(software){
    drawProjectedBatch(software,points,vertices,vertexCount);
    vertexCount=0;
    return;
  }
  gl.uniform1i(pointMode,points==='spectrum'?3:points==='cloud'?2:points===true?1:0);
  gl.bufferSubData(gl.ARRAY_BUFFER,0,vertices,0,vertexCount*7);
  gl.drawArrays(points==='triangles'?gl.TRIANGLES:points?gl.POINTS:gl.LINES,0,vertexCount);
  vertexCount=0;
}
function positionAt(v,now){
  const p=v.object.spatial.position;
  if(!p){v.positionTime=now;v.position=null;return null;}
  if(v.positionTime===now)return v.position;
  v.positionTime=now;
  const f=state.reduced?1:clamp((now-v.seen)/v.interval);
  let src=p;
  if(f<1&&v.from){
    positionScratch[0]=v.from[0]+(p[0]-v.from[0])*f;
    positionScratch[1]=v.from[1]+(p[1]-v.from[1])*f;
    positionScratch[2]=v.from[2]+(p[2]-v.from[2])*f;
    src=positionScratch;
  }
  const buf=v.positionBuf||(v.positionBuf=[0,0,0]);
  v.position=mapPosition(src,pausedFrame?.scale??spaceScale,buf);
  return v.position;
}
function ring(p,r,alpha,cr,cg,cb){const n=norm(p)>1e-6?unit(p):[-Math.sin(state.yaw)*Math.cos(state.tilt),Math.sin(state.tilt),Math.cos(state.yaw)*Math.cos(state.tilt)],u=unit(Math.abs(n[1])<.9?[n[2],0,-n[0]]:[1,0,0]),v=[n[1]*u[2]-n[2]*u[1],n[2]*u[0]-n[0]*u[2],n[0]*u[1]-n[1]*u[0]];const px=p[0],py=p[1],pz=p[2];ringPrev[0]=px+r*u[0];ringPrev[1]=py+r*u[1];ringPrev[2]=pz+r*u[2];for(let i=1;i<=24;i++){const a=i*Math.PI/12,ca=Math.cos(a),sa=Math.sin(a);ringCurr[0]=px+r*(ca*u[0]+sa*v[0]);ringCurr[1]=py+r*(ca*u[1]+sa*v[1]);ringCurr[2]=pz+r*(ca*u[2]+sa*v[2]);line(ringPrev,ringCurr,cr,cg,cb,alpha);ringPrev[0]=ringCurr[0];ringPrev[1]=ringCurr[1];ringPrev[2]=ringCurr[2];}}
function drawWeakField(now,dpr,alpha,haloKeys){
  const state=presented();
  const ink=palette.secondary,bright=palette.main;
  const scale=pausedFrame?.scale??spaceScale;
  const snapshotUs=state.snapshot?.sourceTimeUs||0;
  const advancing=!state.paused&&(state.source!=='replay'||!!replay?.playing);
  const visualUs=snapshotUs+(advancing?Math.min(state.source==='replay'?100:1200,Math.max(0,now-state.received))*1000:0);
  const headerMatch=weakTopology.matchesHeader(state.scope,state.snapshot,pausedFrame,state.reduced,scale,weakEchoVersion,haloKeys);
  const fastHit=headerMatch&&!weakTopology.hasInterpolating&&(!weakTopology.hasEchoes||weakTopology.visualUs===visualUs);
  if(!fastHit){
    let candCount=0,hasInterpolating=false,posChanged=!headerMatch;
    for(const [key,v] of state.objects.entries()){
      if(v.object.kind!=='dynamic'||visualLayer(v.object)==='voice'||(v.weakField?.mix||0)<.12||!v.object.spatial.positionValid||state.weakEchoes.has(key)||haloKeys.has(key)||(state.transientUntil.get(key)||0)>state.snapshot.sourceTimeUs)continue;
      const p=positionAt(v,now);
      if(!p)continue;
      const pRaw=v.object.spatial.position;
      if(!state.reduced&&!pausedFrame&&v.from&&(now-v.seen)<v.interval
          &&(v.from[0]!==pRaw[0]||v.from[1]!==pRaw[1]||v.from[2]!==pRaw[2])){
        hasInterpolating=true;
      }
      let c=weakCandidatePool[candCount];
      if(!c){c={p:[0,0,0],mix:0,dwell:0,outer:0,slot:0,reach:1,echo:false};weakCandidatePool[candCount]=c;}
      if(!posChanged&&(c.p[0]!==p[0]||c.p[1]!==p[1]||c.p[2]!==p[2]||c.mix!==v.weakField.mix||c.dwell!==v.weakField.dwell||c.outer!==v.weakField.outer||c.slot!==v.object.objectKey.slot||c.echo)){
        posChanged=true;
      }
      c.p[0]=p[0];c.p[1]=p[1];c.p[2]=p[2];
      c.mix=v.weakField.mix;c.dwell=v.weakField.dwell;c.outer=v.weakField.outer;
      c.slot=v.object.objectKey.slot;c.reach=1;c.echo=false;
      weakCandidates[candCount++]=c;
    }
    if(state.weakEchoes.size>0){
      for(const [key,echo] of state.weakEchoes){
        let c=weakCandidatePool[candCount];
        if(!c){c={p:[0,0,0],mix:0,dwell:0,outer:0,slot:0,reach:1,echo:false};weakCandidatePool[candCount]=c;}
        const prevX=c.p[0],prevY=c.p[1],prevZ=c.p[2],prevMix=c.mix,prevSlot=c.slot,prevEcho=c.echo;
        const alive=sampleWeakEchoInto(echo,visualUs,c);
        if(alive&&c.mix>=.12){
          if(!posChanged&&(prevX!==c.p[0]||prevY!==c.p[1]||prevZ!==c.p[2]||prevMix!==c.mix||prevSlot!==c.slot||!prevEcho)){
            posChanged=true;
          }
          weakCandidates[candCount++]=c;
        }else if(!alive){
          if(!pausedFrame)deleteWeakEcho(key);
          else{state.weakEchoes.delete(key);weakEchoVersion++;}
          posChanged=true;
        }
      }
    }
    if(candCount!==weakTopology.candidateCount)posChanged=true;
    if(posChanged)weakTopology.rebuild(weakCandidates,candCount);
    weakTopology.commitHeader(state.scope,state.snapshot,pausedFrame,state.reduced,scale,weakEchoVersion,visualUs,hasInterpolating,state.weakEchoes.size>0,haloKeys,candCount);
  }
  const anchors=weakTopology.anchors,anchorCount=anchors.length;
  const time=state.reduced?0:now/1000;
  weakGeometry.reset();
  weakMembraneLen=0;weakStrokeLen=0;
  let strandCount=0,incidentEntryCount=0;
  while(weakIncident.length<anchorCount)weakIncident.push([]);
  for(let i=0;i<anchorCount;i++)weakIncident[i].length=0;
  for(let ai=0;ai<anchorCount;ai++){
    const a=anchors[ai];
    const growth=a.echo?a.reach:clamp((a.dwell-650)/1150);
    const maturity=state.reduced?0:clamp((a.dwell-950)/850);
    const peripheralGain=1-.30*clamp((a.outer-.4)/.6);
    const glow=a.mix*alpha*peripheralGain;
    const apx=a.p[0],apy=a.p[1],apz=a.p[2];
    const startPath=weakGeometry.pathCount;
    const pathCount=growWeakFilamentsInto(weakGeometry,apx,apy,apz,a.slot,growth,time);
    weakRootsScratch[0]=apx;weakRootsScratch[1]=apy;weakRootsScratch[2]=apz;
    const coords=weakGeometry.coords,offsets=weakGeometry.pathOffsets,lengths=weakGeometry.pathLengths,flags=weakGeometry.pathFlags;
    const endPath=startPath+pathCount;
    for(let pIdx=startPath;pIdx<endPath;pIdx++){
      const pOff=offsets[pIdx],pLen=lengths[pIdx],pFlag=flags[pIdx];
      swimWeakPointsInPlaceFlat(coords,pOff,pLen,weakRootsScratch,1,time,a.outer,maturity,weakInertia);
      const opts=pFlag===2?WEAK_PATH_OPTS_OUTWARD:pFlag===1?WEAK_PATH_OPTS_BRANCH:WEAK_PATH_OPTS_MAIN;
      for(let i=0;i<pLen-1;i++){
        const o0=(pOff+i)*3,o1=o0+3;
        const x0=coords[o0],y0=coords[o0+1],z0=coords[o0+2];
        const x1=coords[o1],y1=coords[o1+1],z1=coords[o1+2];
        const dx=(x0+x1)*.5-apx,dy=(y0+y1)*.5-apy,dz=(z0+z1)*.5-apz;
        const distance=Math.sqrt(dx*dx+dy*dy+dz*dz);
        pushWeakStrokeXYZ(x0,y0,z0,x1,y1,z1,ink[0],ink[1],ink[2],weakFilamentBrightness(distance,opts)*glow);
      }
      if(pFlag===0){
        let s=weakStrands[strandCount];
        if(!s){s={offset:0,length:0,glow:0,bridge:false};weakStrands[strandCount]=s;}
        s.offset=pOff;s.length=pLen;s.glow=glow;s.bridge=false;
        strandCount++;
      }
    }
    const membraneGrowth=clamp((a.dwell-1700)/300);
    if(membraneGrowth>0){weakMembraneWeight=glow;emitWeakMembraneFromFilamentsFlat(weakGeometry,startPath,pathCount,a.outer,membraneGrowth,emitWeakMembrane);}
  }
  const edgeCount=weakTopology.edgeCount,edgeI=weakTopology.edgeI,edgeJ=weakTopology.edgeJ,edgeBlock=weakTopology.edgeBlock,edgeComponent=weakTopology.edgeComponent;
  for(let e=0;e<edgeCount;e++){
    const ia=edgeI[e],ib=edgeJ[e],block=edgeBlock[e],component=edgeComponent[e];
    const a=anchors[ia],b=anchors[ib],reach=clamp(Math.min(a.reach??1,b.reach??1,(Math.min(a.dwell,b.dwell)-650)/1050));
    const flash=state.reduced?0:weakBlockFlash(block,component,time);
    const outer=Math.min(a.outer,b.outer);
    const peripheralGain=1-.30*clamp((outer-.4)/.6);
    const weight=Math.min(a.mix,b.mix)*alpha*peripheralGain;
    const ap=a.p,bp=b.p;
    const raw=exploreWeakConnectionInto(weakGeometry,ap[0],ap[1],ap[2],bp[0],bp[1],bp[2],a.slot*37+b.slot*19,reach,time,weakConnScratch);
    if(raw.length===0)continue;
    const maturity=state.reduced?0:clamp((Math.min(a.dwell,b.dwell)-950)/850);
    weakRootsScratch[0]=ap[0];weakRootsScratch[1]=ap[1];weakRootsScratch[2]=ap[2];
    weakRootsScratch[3]=bp[0];weakRootsScratch[4]=bp[1];weakRootsScratch[5]=bp[2];
    const coords=weakGeometry.coords;
    swimWeakPointsInPlaceFlat(coords,raw.offset,raw.length,weakRootsScratch,2,time,outer,maturity,weakInertia);
    const pulseAt=raw.connected&&!state.reduced?(time*.18+(a.slot*3+b.slot)*.071)%1:null;
    const denom=raw.length-1,leftLen=raw.grown+1,rightOffset=raw.length-leftLen;
    for(let i=0;i<leftLen-1;i++){
      const brightness=weakConnectionBrightness((i+.5)/denom,flash,pulseAt);
      const o0=(raw.offset+i)*3,o1=o0+3;
      pushWeakStrokeXYZ(coords[o0],coords[o0+1],coords[o0+2],coords[o1],coords[o1+1],coords[o1+2],bright[0],bright[1],bright[2],brightness*weight);
    }
    for(let i=0;i<leftLen-1;i++){
      const brightness=weakConnectionBrightness((rightOffset+i+.5)/denom,flash,pulseAt);
      const o0=(raw.offset+rightOffset+i)*3,o1=o0+3;
      pushWeakStrokeXYZ(coords[o0],coords[o0+1],coords[o0+2],coords[o1],coords[o1+1],coords[o1+2],bright[0],bright[1],bright[2],brightness*weight);
    }
    if(raw.connected){
      let s=weakStrands[strandCount];
      if(!s){s={offset:0,length:0,glow:0,bridge:false};weakStrands[strandCount]=s;}
      s.offset=raw.offset;s.length=raw.length;s.glow=weight*.30;s.bridge=true;
      strandCount++;
      if(outer>=.5){
        let ea=weakIncidentEntryPool[incidentEntryCount];
        if(!ea){ea={offset:0,length:0,reversed:false,outer:0,weight:0,flash:0};weakIncidentEntryPool[incidentEntryCount]=ea;}
        ea.offset=raw.offset;ea.length=raw.length;ea.reversed=false;ea.outer=outer;ea.weight=weight;ea.flash=flash;
        incidentEntryCount++;
        weakIncident[ia].push(ea);
        let eb=weakIncidentEntryPool[incidentEntryCount];
        if(!eb){eb={offset:0,length:0,reversed:false,outer:0,weight:0,flash:0};weakIncidentEntryPool[incidentEntryCount]=eb;}
        eb.offset=raw.offset;eb.length=raw.length;eb.reversed=true;eb.outer=outer;eb.weight=weight;eb.flash=flash;
        incidentEntryCount++;
        weakIncident[ib].push(eb);
      }
    }
  }
  const coords=weakGeometry.coords;
  for(let ai=0;ai<anchorCount;ai++){
    const paths=weakIncident[ai],n=paths.length;
    for(let i=0;i<n;i++)for(let j=i+1;j<n;j++){
      const a=paths[i],b=paths[j];
      weakMembraneWeight=Math.min(a.weight,b.weight)*(.72+.28*Math.max(a.flash,b.flash));
      emitWeakMembraneBetweenFlat(coords,a.offset,a.length,a.reversed,b.offset,b.length,b.reversed,Math.min(a.outer,b.outer),emitWeakMembrane);
    }
  }
  for(let i=0;i<weakMembraneLen;i+=4)vertexXYZ(weakMembraneBuf[i],weakMembraneBuf[i+1],weakMembraneBuf[i+2],ink[0],ink[1],ink[2],weakMembraneBuf[i+3]);
  flush('triangles');
  for(let i=0;i<weakStrokeLen;i+=10){
    const r=weakStrokeBuf[i+6],g=weakStrokeBuf[i+7],bl=weakStrokeBuf[i+8],al=weakStrokeBuf[i+9];
    vertexXYZ(weakStrokeBuf[i],weakStrokeBuf[i+1],weakStrokeBuf[i+2],r,g,bl,al);
    vertexXYZ(weakStrokeBuf[i+3],weakStrokeBuf[i+4],weakStrokeBuf[i+5],r,g,bl,al);
  }
  flush(false);
  for(let sIdx=0;sIdx<strandCount;sIdx++){
    const strand=weakStrands[sIdx];
    for(let fi=0;fi<WEAK_STRAND_FRACTIONS.length;fi++){
      const fraction=WEAK_STRAND_FRACTIONS[fi];
      const o=(strand.offset+Math.min(strand.length-1,Math.floor(fraction*(strand.length-1))))*3;
      const gradient=strand.bridge?(.18+.82*Math.abs(2*fraction-1)):(1-fraction)*(1-fraction);
      vertexXYZ(coords[o],coords[o+1],coords[o+2],ink[0],ink[1],ink[2],.06*strand.glow*gradient,(34-8*fraction)*dpr);
    }
  }
  flush('cloud');
  for(let ai=0;ai<anchorCount;ai++){const a=anchors[ai];vertex(a.p,bright[0],bright[1],bright[2],.21*a.mix*alpha,(4+5*a.mix)*dpr);}
  flush(true);
}
function drawCloud(now,dpr,alpha,haloKeys){
  const state=presented();
  cloudAnchors.length=0;
  cloudPuffs.length=0;
  let anchorCount=0;
  for(const [key,v] of state.objects.entries()){
    if(v.object.kind!=='dynamic'||visualLayer(v.object)==='voice'||!v.cloud?.visible||!v.object.spatial.positionValid||haloKeys.has(key)||(state.transientUntil.get(key)||0)>state.snapshot.sourceTimeUs)continue;
    const p=positionAt(v,now),energy=(v.visualEnergy||0)*(1-.9*(v.weakField?.mix||0));
    if(!p||energy<.08)continue;
    const f=clamp((now-v.seen)/v.interval),envelope=v.cloudFrom+(v.cloud.mix-v.cloudFrom)*f;
    if(envelope<.02)continue;
    let a=cloudAnchorPool[anchorCount];
    if(!a){a={p:null,energy:0,envelope:0,slot:0,sustain:0,depth:{opacity:0,size:0,spread:0}};cloudAnchorPool[anchorCount]=a;}
    a.p=p;a.energy=energy;a.envelope=envelope;a.slot=v.object.objectKey.slot;a.sustain=clamp(v.sustained/700);
    cloudDepthStyle(Math.hypot(p[0],p[1],p[2]),a.depth);
    cloudAnchors[anchorCount++]=a;
  }
  cloudAnchors.length=anchorCount;
  cloudAnchors.sort(compareCloudAnchor);
  const usedAnchors=Math.min(48,anchorCount);
  cloudAnchors.length=usedAnchors;
  let puffIndex=0;
  const color=palette.secondary;
  for(let ai=0;ai<usedAnchors;ai++){
    const a=cloudAnchors[ai];
    for(let i=0;i<4;i++){
      const phase=a.slot*2.39996+i*1.7,spread=(.08+i*.065)*a.depth.spread;
      const px=a.p[0]+Math.sin(phase)*spread,py=a.p[1]+Math.sin(phase+2.1)*spread,pz=a.p[2]+Math.sin(phase+4.2)*spread;
      frameProject.xyz(px,py,pz,projected);
      const puff=cloudPuffPool[puffIndex++];
      puff.x=projected[0];puff.y=projected[1];puff.depth=projected[2];
      puff.energy=a.energy*(.55+.45*a.sustain);puff.size=(115+70*a.energy+15*i)*a.depth.size*(.82+.18*a.envelope);puff.opacity=.095*a.depth.opacity*a.envelope;
      puff.r=color[0];puff.g=color[1];puff.b=color[2];
      cloudPuffs[puffIndex-1]=puff;
    }
  }
  cloudPuffs.length=puffIndex;
  cloudPuffs.sort(compareCloudPuff);
  const sizeScale=clamp(frameProject.scale*stage.h/440,.42,1.2);
  for(let i=0;i<puffIndex;i++){const p=cloudPuffs[i],perspective=clamp(3.9/Math.max(.5,3.9+p.depth),.45,1.7);vertexScreen(p.x,p.y,p.r,p.g,p.b,p.opacity*p.energy*alpha,Math.min(240,p.size*perspective)*sizeScale*dpr);}
  cloudAnchors.length=0;
  cloudPuffs.length=0;
  flush('cloud');
}
function drawVoiceArcs(now,alpha){
  const state=presented();
  voiceCandidates.length=0;
  let voiceCount=0;
  for(const v of state.objects.values()){
    if(!voiceArcVisible(v.object,v.visualEnergy)||!v.object.spatial.positionValid)continue;
    const p=positionAt(v,now);
    if(!p)continue;
    let c=voiceCandidatePool[voiceCount];
    if(!c){c={p:null,energy:0};voiceCandidatePool[voiceCount]=c;}
    c.p=p;c.energy=v.visualEnergy||0;
    voiceCandidates[voiceCount++]=c;
  }
  voiceCandidates.length=voiceCount;
  voiceCandidates.sort(compareVoiceCandidate);
  voiceNormal[0]=-Math.sin(state.yaw)*Math.cos(state.tilt);
  voiceNormal[1]=Math.sin(state.tilt);
  voiceNormal[2]=Math.cos(state.yaw)*Math.cos(state.tilt);
  const limit=Math.min(8,voiceCount);
  const mr=palette.main[0],mg=palette.main[1],mb=palette.main[2];
  for(let vi=0;vi<limit;vi++){
    const v=voiceCandidates[vi];
    const q=frameProject.into(v.p,spectrumPoint);
    const pixelsPerUnit=frameProject.scale*stage.h*.5*3.9/Math.max(.5,3.9+q[2]);
    const radius=clamp(.2*voiceArcRadius(-60+60*v.energy),10/pixelsPerUnit,23/pixelsPerUnit);
    const opacity=(.36+.49*v.energy)*alpha;
    const segCount=writeVoiceArcSegments(v.p,radius,0,voiceNormal,voiceArcBuf);
    for(let si=0,o=0;si<segCount;si++,o+=7){
      const a=opacity*voiceArcBuf[o+6];
      vertexXYZ(voiceArcBuf[o],voiceArcBuf[o+1],voiceArcBuf[o+2],mr,mg,mb,a);
      vertexXYZ(voiceArcBuf[o+3],voiceArcBuf[o+4],voiceArcBuf[o+5],mr,mg,mb,a);
    }
  }
  voiceCandidates.length=0;
  flush(false);
}
function navigationStep(now){
  // Navigation is sampled at 20 Hz. Integrate in bounded steps without
  // discarding elapsed time between observations.
  const elapsed=Math.min(.1,(now-lastNavigation)/1000||.05),steps=Math.ceil(elapsed*30);
  const dt=Math.min(elapsed/steps,1/30);
  lastNavigation=now;
  const advancing=state.source!=='replay'||replay?.playing;
  const displayNav=!baseline?forecast.step(navigation,now,{allow:advancing}):navigation;
  const prediction=displayNav.result.prediction;
  const fresh=(now-state.received<350||prediction?.active)&&advancing;
  const manual=!!drag||now<manualUntil;
  for(let step=0;step<steps;step++)heading.step(displayNav,dt,{manual,reduced:state.reduced,fresh});
  const rollFresh=state.snapshot?.telemetrySeq!==lastRollSeq;
  if(rollFresh)lastRollSeq=state.snapshot?.telemetrySeq;
  const motionEnabled=state.mode==='navigation'&&!baseline&&!manual&&!state.reduced&&fresh&&!heading.phase&&
    !displayNav.result.stationaryLock?.active&&(displayNav.result.navigationCandidate?.valid||prediction?.active);
  // Return-to-center and forecast reconciliation are camera presentation,
  // not new measured angular motion. Never feed them back into prop inertia.
  const observationDt=Math.max(.05,(state.snapshot?.sourceSequenceRange.endExclusive-state.snapshot?.sourceSequenceRange.start)*.01||.1);
  const angular=[
    rollFresh&&navigation.result.valid?navigation.result.sceneDelta[1]/observationDt:displayNav.result.visualAngularVelocity?.[0]||0,
    rollFresh&&navigation.result.valid?navigation.result.sceneDelta[0]/observationDt:displayNav.result.visualAngularVelocity?.[1]||0,
    rollFresh&&navigation.result.valid&&navigation.result.confidence>=.7?navigation.result.sceneDelta[2]/observationDt:0
  ];
  if(state.reduced){
    if(weakInertia.translation.some(Boolean)||weakInertia.rotation.some(Boolean))weakInertia.reset();
    listenerFollow.reset();
  }else{
    const travel=heading.flow.map(value=>-value);
    for(let step=0;step<steps;step++){
      weakInertia.step(heading.flow,angular,dt,{enabled:motionEnabled});
      listenerFollow.step(travel,-angular[1],dt,{enabled:motionEnabled});
    }
  }
  for(let i=0;i<3;i++)gridOffset[i]=(gridOffset[i]+heading.flow[i]*elapsed)% .5;
  const r=navigation.result,translation=r.translation,turn=Math.abs(r.sceneDelta[0])>.0003?(r.sceneDelta[0]>0?t('app.nav.turnLeft'):t('app.nav.turnRight')):t('app.nav.turnStable');
  const headingStatusEl=dom.headingStatus,flowStatusEl=dom.flowStatus,energyStatusEl=dom.energyStatus,patternStatusEl=dom.patternStatus,headingNoteEl=dom.headingNote;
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
  const state=presented();
  if(pausedFrame)now=pausedFrame.time;
  if(!gl&&!software)return;
  const {width,height}=canvasCssSize();
  if(!width||!height)return;
  const dpr=Math.min(devicePixelRatio,1.5),w=Math.round(width*dpr),h=Math.round(height*dpr);
  const m=sceneFrame(state);
  const layout=matchingLayout(state,m);
  const history=m?.messageType==='history'?m:null;
  const stale=state.source==='socket'&&!history&&now-state.received>1500;
  const ink=palette.main,muted=palette.secondary,focus=palette.focus;
  const spectrumSignature=state.mode==='spectrum'?spectrumFrameSignature({
    mode:state.mode,width:w,height:h,dpr,yaw:state.yaw,tilt:state.tilt,zoom:state.zoom,
    selected:state.selected,window:history?.requestedWindowSeconds??0,history,layoutOk:Boolean(layout),
    layoutSignature:spectrumLayoutSignature(state.layout),
    routeId:state.snapshot?.routeId??null,sessionId:state.snapshot?.sessionId??null,
    streamEpoch:state.snapshot?.streamEpoch??null,telemetrySeq:state.snapshot?.telemetrySeq??null
  })+stale:null;
  if(state.mode==='spectrum'){
    if(canvas.width===w&&canvas.height===h&&spectrumSignature===lastSpectrumSignature)return;
  }else lastSpectrumSignature=null;
  const idle=!m&&state.mode==='navigation';
  if(idle&&idleStage===state.layout&&w===canvas.width&&h===canvas.height&&state.yaw===lastOcclusion.yaw
      &&state.tilt===lastOcclusion.tilt&&state.zoom===lastOcclusion.zoom
      &&state.listenerHeight===lastOcclusion.listenerHeight&&listenerFollow.yaw===lastOcclusion.followYaw
      &&listenerFollow.pitch===lastOcclusion.followPitch&&listenerFollow.roll===lastOcclusion.followRoll)return;
  idleStage=idle?state.layout:false;
  const start=performance.now();let query=null;
  if(gpuTimer){while(gpuPending.length&&gl.getQueryParameter(gpuPending[0],gl.QUERY_RESULT_AVAILABLE)){const q=gpuPending.shift();if(!gl.getParameter(gpuTimer.GPU_DISJOINT_EXT))record('gpu',gl.getQueryParameter(q,gl.QUERY_RESULT)/1e6);gl.deleteQuery(q);}if(gpuPending.length<4){query=gl.createQuery();gl.beginQuery(gpuTimer.TIME_ELAPSED_EXT,query);}}
  if(canvas.width!==w||canvas.height!==h){
    canvas.width=w;canvas.height=h;
    gl?.viewport(0,0,w,h);
  }
  if(software){
    software.fillStyle=palette.ground;
    software.fillRect(0,0,w,h);
    software.lineWidth=dpr;
  }else{
    gl.clearColor(...palette.base,1);
    gl.clear(gl.COLOR_BUFFER_BIT);
  }
  const aspect=canvas.width/canvas.height;
  const projectionZoom=state.zoom*stage.viewportScale(width,height,state.tilt);
  const offsetY=(stage.lowerInset-stage.top)/height;
  frameProject=createViewProjector({yaw:state.yaw,tilt:state.tilt,zoom:projectionZoom},aspect,offsetY);
  const active=state.mode==='navigation'&&!baseline&&!state.reduced&&state.snapshot;
  const ref=rotation(active?heading.yaw:0,active?heading.pitch:0);
  const floor=listenerCore[1]+state.listenerHeight;
  stage.begin(frameProject,width,height,Math.min(devicePixelRatio,2),palette,floor,ref,state.mode==='navigation',stagePreview());
  const sources=state.mode==='navigation'&&!baseline&&state.snapshot?state.objects:null;
  if(!palette.forced)drawSurface?.(frameProject,palette.base[0],sources,layout?.channels,positionAt,now,stale?.15:1);
  emitGrid(ref,floor,active?gridOffset[0]:0,active?gridOffset[2]:0,.19*(active?heading.fade:1),muted,vertex,frameProject);
  flush(false);
  if(state.mode==='navigation'){
    // Pose the geometric acoustic listener glyph about its bounds center, then
    // position it below the fixed listener origin. Camera projection stays shared.
    const mesh=posedReference();
    const {pose,lines:posed,cone,core}=mesh;
    for(const face of cone)for(const p of face)vertex(p,...ink,.22);
    flush('triangles');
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
    for(let i=0;i<posed.length;i++){
      line(posed[i][0],posed[i][1],...ink,listenerHidden[i] ? .12 : lowerRim[i] ? .24 : .65);
    }
    flush(false);
    mesh.hidden=listenerHidden;
    stage.head=mesh;
    vertex(core,...focus,.9,6*dpr);
    flush(true);
  }
  if(state.mode==='spectrum'){
    const mr=muted[0],mg=muted[1],mb=muted[2];
    for(let i=0;i<spectrumWireframe.length;i+=4){
      vertexXYZ(spectrumWireframe[i],spectrumWireframe[i+1],spectrumWireframe[i+2],mr,mg,mb,spectrumWireframe[i+3]);
    }
  }
  flush(false);
  if(!m){
    // The loaded layout is a passive reference while waiting for the first
    // snapshot. There is no inferred energy, LFE direction or sample value.
    for(const channel of state.layout?.channels??[]){
      if(channel.channelId!=='LFE'&&channel.direction)stage.marker(channel.channelId,channel.direction,null,1);
    }
    stage.paint();
    if(state.mode==='spectrum')lastSpectrumSignature=spectrumSignature;
    if(query){gl.endQuery(gpuTimer.TIME_ELAPSED_EXT);gpuPending.push(query);}
    return;
  }
  const alpha=stale?.15:1;
  const channels=layout?frameChannels(m):[];
  if(state.mode==='spectrum'&&layout){
    const field=getSpectrumField(layout),points=field.points;
    evaluateSpectrumField(field,channels,spectrumDb);
    const spacing=clamp(frameProject.scale*height*.027,7,17)*dpr;
    for(let i=0;i<field.count;i++){
      const db=spectrumDb[i],offset=i*3;
      spectrumColor(db,palette.scale,tintScratch);
      frameProject.xyz(points[offset],points[offset+1],points[offset+2],spectrumPoint);
      const depth=clamp(.78-.46*spectrumPoint[2],.35,1);
      const opacity=(.22+clamp((db+60)/60)*.78)*alpha*depth;
      vertexScreen(spectrumPoint[0],spectrumPoint[1],...tintScratch,opacity,spacing*(.7+.3*depth));
    }
    flush('spectrum');
  }
  if(state.mode==='navigation'&&state.snapshot){
    const advancing=state.source==='demo'||state.source==='socket'||state.source==='replay'&&replay?.playing;
    const sourceNow=m.sourceTimeUs+(advancing?Math.min(state.source==='socket'?Infinity:100,Math.max(0,now-state.received))*1000:0);
    const haloEvents=visibleOnsets(sourceNow),haloKeys=new Set(haloEvents.map(e=>keyOf(e.objectKey)));
    if(!baseline){
      if(gl){drawCloud(now,dpr,alpha,haloKeys);drawWeakField(now,dpr,alpha,haloKeys);}
      drawVoiceArcs(now,alpha);
    }
    const shape=pausedFrame?.shape??pattern.result;
    if(!baseline&&shape.valid&&(state.source!=='socket'||now-state.received<350)){
      const anchors=shape.anchors.map(a=>({p:mapPosition(a.position,pausedFrame?.scale??spaceScale),strength:clamp((a.db+60)/40,.12,1)}));
      for(const a of anchors)ring(a.p,.035+.035*a.strength,.12+.20*a.strength,...ink);
      flush(false);
    }
    for(const [key,value]of state.objects){const {object:o,seen}=value;let p=positionAt(value,now);
      if(o.kind==='static')p=staticBedDirection(o.staticType,layout?.channels);
      if((o.kind==='dynamic'&&!o.spatial.positionValid)||!p)continue;
      const strength=clamp(((o.meter.rmsDbfs??-60)+60)/60),fade=now-seen>1500&&state.source==='socket'?.15:alpha;
      const weak=baseline?0:value.weakField?.mix||0,voice=!baseline&&visualLayer(o)==='voice',transient=haloKeys.has(key)||(state.transientUntil.get(key)||0)>m.sourceTimeUs;
      const nodePriority=baseline||voice||transient?0:clamp((1.2-Math.hypot(...p))/.8)*clamp((.35-weak)/.35)*clamp((strength-.03)/.2);
      const node=stage.marker(key,p,o.meter,fade,o.objectKey.slot,o.kind==='dynamic',voice);
      if(!transient)vertex(p,...ink,(.16*strength*(1-.8*weak)*(voice?.28:1)+.05*nodePriority)*fade,
        (22+strength*(!baseline&&value.sustained>350?55:27))*(1-.35*weak)*(voice?.65:1)*dpr);
      vertexScreen(node.q[0],node.q[1],...ink,(.15+strength*.7)*fade,(3+strength*11)*dpr);
    }
    for(const {channelId,meter} of displayedUpmix()){
      const p=upmixDirections[channelId];
      if(!p)continue;
      const level=clamp(((meter.rmsDbfs??-72)+72)/72);
      vertex(p,...palette.upmix,.3+.65*level,(6+21*level)*dpr);
    }
    if(!baseline&&!state.reduced){
      const events=haloEvents;
      flush(true);
      for(const e of events){const t=(sourceNow-e.sourceTimeUs)/(e.expiresTimeUs-e.sourceTimeUs),p=mapPosition(e.spatial.position,spaceScale);
        ring(p,.035+.32*(1-Math.exp(-4*t)),(1-t)*(1-t)*.62,...ink);
      }flush(false);
      for(const e of events){const t=(sourceNow-e.sourceTimeUs)/(e.expiresTimeUs-e.sourceTimeUs),p=mapPosition(e.spatial.position,spaceScale);vertex(p,...ink,Math.exp(-t*6),(12+44*Math.exp(-t*9))*dpr);for(let i=0;i<18;i++){const offset=burstOffset(i,t,e.objectKey.slot);burstPoint[0]=p[0]+offset[0];burstPoint[1]=p[1]+offset[1];burstPoint[2]=p[2]+offset[2];vertex(burstPoint,...ink,(1-t)*(1-t)*.8,(2+4*(1-t))*dpr);}}
    }
  }
  if(layout){
    channelMeterById.clear();
    for(let i=0;i<channels.length;i++){
      const c=channels[i];
      if(!channelMeterById.has(c.channelId))channelMeterById.set(c.channelId,c.meter);
    }
    for(const channel of layout.channels){
      if(channel.channelId==='LFE'||!channel.direction)continue;
      const meter=channelMeterById.get(channel.channelId);
      const node=stage.marker(channel.channelId,channel.direction,meter,alpha);
      vertexScreen(node.q[0],node.q[1],ink[0],ink[1],ink[2],.15*node.strength*alpha,20*dpr);
    }
    channelMeterById.clear();
  }
  flush(true);
  stage.paint();
  if(state.mode==='spectrum')lastSpectrumSignature=spectrumSignature;
  if(query){gl.endQuery(gpuTimer.TIME_ELAPSED_EXT);gpuPending.push(query);}record('cpu',performance.now()-start);
  if(++renderedFrames%30===0){const report={};for(const [name,values]of Object.entries(stats)){const sorted=[...values].sort((a,b)=>a-b);report[name]={n:sorted.length,p50:sorted[Math.floor(sorted.length*.5)]??null,p95:sorted[Math.floor(sorted.length*.95)]??null};}canvas.dataset.performance=JSON.stringify(report);}
}
let drag=null;
function markView(name){syncToggleGroup(document.querySelectorAll('[data-view]'),button=>button.dataset.view===name,'active');}
function viewFitPoints(now){
  const state=presented();
  if(pausedFrame)now=pausedFrame.time;
  const points=[[0,0,0]];
  const frame=sceneFrame(state);
  const layout=frame?matchingLayout(state,frame):state.layout;
  for(const {direction} of layout?.channels??[]){
    if(direction?.every(Number.isFinite))points.push(direction);
  }
  if(state.mode==='spectrum')return points;
  for(const {channelId} of displayedUpmix()){
    if(upmixDirections[channelId])points.push(upmixDirections[channelId]);
  }
  for(const value of state.objects.values()){
    const object=value.object;
    const p=object.kind==='static'
      ?staticBedDirection(object.staticType,layout?.channels)
      :object.spatial.positionValid?positionAt(value,now):null;
    if(p?.every(Number.isFinite))points.push(p);
  }
  const pose=measuredListenerTransform(currentDirectPose(),state.listenerHeight)??listenerTransform(listenerCenter,listenerFollow,state.listenerHeight);
  for(const [a,b] of listenerLines){points.push(pose(a),pose(b));}
  return points;
}
function setNamedView(name){
  const {width,height}=canvasCssSize();
  const aspect=width/Math.max(1,height);
  Object.assign(state,namedView(name,defaultView,viewFitPoints(performance.now()),aspect));
  markView(name);manualUntil=performance.now()+2500;lastListenerOcclusion=-Infinity;
  if(state.paused)draw(performance.now());
}
document.querySelectorAll('[data-view]').forEach(button=>button.onclick=()=>setNamedView(button.dataset.view));
const scenePanel=dom.scenePanel;
const inspectorRail=dom.inspectorRail;
let inspectorScrollSyncPending=false;
function syncInspectorScroll(){
  if(!inspectorRail||typeof inspectorRail.scrollHeight!=='number')return;
  const more=inspectorRail.scrollHeight>inspectorRail.clientHeight+2&&
    inspectorRail.scrollTop+inspectorRail.clientHeight<inspectorRail.scrollHeight-2;
  const next=more?'true':'';
  if((inspectorRail.dataset.scrollMore||'')!==next){
    if(more)inspectorRail.dataset.scrollMore='true';
    else delete inspectorRail.dataset.scrollMore;
  }
}
function scheduleInspectorScrollSync(){
  if(!inspectorRail||inspectorScrollSyncPending||typeof requestAnimationFrame!=='function')return;
  inspectorScrollSyncPending=true;
  requestAnimationFrame(()=>{
    inspectorScrollSyncPending=false;
    syncInspectorScroll();
  });
}
if(inspectorRail){
  inspectorRail.addEventListener('scroll',syncInspectorScroll,{passive:true});
  inspectorRail.addEventListener('toggle',syncInspectorScroll,true);
  if(typeof ResizeObserver==='function')new ResizeObserver(syncInspectorScroll).observe(inspectorRail);
}
const fullscreenButton=$('sceneFullscreen');
function syncSceneFullscreen(){
  const active=document.fullscreenElement===scenePanel;
  fullscreenButton.title=active?t('app.scene.exitFullscreen'):t('app.scene.fullscreen');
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
let hoverKey=null;
function stagePreview(){return state.selected??hoverKey;}
function preview(key){
  if(hoverKey===key)return;
  hoverKey=key;
  if(!state.selected)stage.reselect(key);
}
function selectItem(key){
  state.selected=key;
  hoverKey=null;
  updateUI();
  stage.reselect(state.selected);
}
function nearestSource(event){
  const radius=event.pointerType==='touch'?22:13;
  let best=null,distance=radius*radius;
  const bounds=canvas.getBoundingClientRect();
  const x=event.clientX-bounds.left,y=event.clientY-bounds.top;
  for(const node of picks){
    const d=(x-node.x)**2+(y-node.y)**2;
    if(d<distance){best=node.key;distance=d;}
  }
  return best;
}
function planeSource(event){
  const rect=$('azimuthPlot').getBoundingClientRect();
  return closestPoint(azimuthTargets,
    (event.clientX-rect.left)/rect.width*132-66,(event.clientY-rect.top)/rect.height*132-66);
}
const picker=$('azimuthPicker');
picker.onclick=event=>{
  const key=event.detail?planeSource(event):stepPoint(azimuthTargets,state.selected,1);
  if(key)selectItem(key);
};
picker.onpointermove=event=>{if(event.pointerType==='mouse')preview(planeSource(event));};
picker.onpointerleave=()=>preview(null);
picker.onkeydown=event=>{
  if(event.ctrlKey||event.metaKey||event.altKey)return;
  const direction={ArrowLeft:-1,ArrowUp:-1,ArrowDown:1,ArrowRight:1}[event.key];
  if(direction){
    event.preventDefault();
    selectItem(stepPoint(azimuthTargets,state.selected,direction));
  }else if(event.key==='Escape')selectItem(null);
};
// A transient readout must never replace a selection pinned by click or key.
canvas.onpointerdown=e=>{
  if(drag||e.button>0)return;
  manualUntil=performance.now()+2500;
  preview(null);
  drag={pointerId:e.pointerId,x:e.clientX,y:e.clientY,startX:e.clientX,startY:e.clientY,
    target:nearestSource(e),moved:false,yaw:state.yaw,tilt:state.tilt};
  canvas.setPointerCapture(e.pointerId);
};
canvas.onpointermove=e=>{
  if(!drag){
    if(e.pointerType==='touch')return;
    const key=nearestSource(e);
    if(canvas.dataset.pick!==String(Boolean(key)))canvas.dataset.pick=String(Boolean(key));
    preview(key);
    return;
  }
  if(drag.pointerId!==e.pointerId)return;
  if(!drag.moved&&Math.hypot(e.clientX-drag.startX,e.clientY-drag.startY)<3)return;
  drag.moved=true;
  manualUntil=performance.now()+2500;
  Object.assign(state,dragView(state,e.clientX-drag.x,e.clientY-drag.y));
  markView(null);
  drag.x=e.clientX;
  drag.y=e.clientY;
  if(state.paused)draw(performance.now());
};
canvas.onpointerup=e=>{
  if(!drag||drag.pointerId!==e.pointerId)return;
  const {moved,target,startX,startY}=drag;
  drag=null;
  manualUntil=performance.now()+2500;
  if(!moved&&Math.hypot(e.clientX-startX,e.clientY-startY)<5)selectItem(target);
};
canvas.onpointerleave=()=>{preview(null);canvas.dataset.pick='false';};
function cancelOrbit(){
  if(!drag)return;
  state.yaw=drag.yaw;
  state.tilt=drag.tilt;
  if(canvas.hasPointerCapture?.(drag.pointerId))canvas.releasePointerCapture(drag.pointerId);
  drag=null;
  if(state.paused)draw(performance.now());
}
canvas.onpointercancel=cancelOrbit;
canvas.onlostpointercapture=cancelOrbit;
canvas.ondblclick=()=>{$('reset').click();};
canvas.addEventListener('wheel',e=>{e.preventDefault();manualUntil=performance.now()+2500;state.zoom=clamp(state.zoom*Math.exp(-e.deltaY*.001),.05,1.8);markView(null);if(state.paused)draw(performance.now());},{passive:false});
function isInteractiveTarget(target){
  if(!target||typeof Element==='undefined'||!(target instanceof Element))return false;
  if(['INPUT','TEXTAREA','SELECT','BUTTON','A','SUMMARY'].includes(target.tagName))return true;
  return Boolean(target.isContentEditable||target.closest('[contenteditable]'));
}
canvas.addEventListener('keydown',e=>{
  if(e.ctrlKey||e.metaKey||e.altKey||isInteractiveTarget(document.activeElement))return;
  if(e.key==='Escape'&&drag){e.preventDefault();cancelOrbit();return;}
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
function setMode(mode){
  state.mode=mode;
  preview(null);
  const spatial=mode==='navigation';
  if(!spatial&&!channelIds.includes(state.selected))state.selected=null;
  $('overviewHeading').textContent=t(spatial?'app.aside.overview':'app.aside.channelOverview');
  $('countTitle').textContent=t(spatial?'app.aside.activeObjects':'app.aside.activeChannels');
  $('objectSelect').setAttribute('aria-label',t(spatial?'app.aside.selectObjectAria':'app.aside.chooseChannel'));
  $('viewSwitch').hidden=!spatial;
  syncToggleGroup(document.querySelectorAll('[data-mode]'),b=>b.dataset.mode===mode,'active');
  $('title').textContent=t(spatial?'app.title.navigation':'app.title.spectrum');
  $('headingPanel').hidden=!spatial;
  $('navigationControls').hidden=!spatial||state.source!=='demo';
  setText(dom.sceneContext,'sceneContext',t(spatial?'app.scene.contextNavigation':'app.scene.contextSpectrum'));
  $('meaning').textContent=t(spatial?'app.aside.meaningNavigation':'app.aside.meaningSpectrum');
  lastSpectrumSignature=null;
  updateUI();
  if(state.paused)draw(performance.now());
}
document.querySelectorAll('[data-mode]').forEach(b=>b.onclick=()=>setMode(b.dataset.mode));
$('reset').onclick=()=>setNamedView('oblique');
let feedbackTimer;
$('saveView').onclick=()=>{
  defaultView={yaw:state.yaw,tilt:state.tilt,zoom:state.zoom,listenerHeight:state.listenerHeight};
  let saved=true;
  try{localStorage.setItem('merula.defaultView',JSON.stringify(defaultView));}catch{saved=false;}
  markView('oblique');
  clearTimeout(feedbackTimer);
  announceStatus($('viewFeedback'),t(saved?'app.action.savedView':'app.scene.saveSession'));
  feedbackTimer=setTimeout(()=>announceStatus($('viewFeedback'),''),1800);
};
function syncShortcuts(){
  const enabled=state.canvasShortcuts;
  $('canvasShortcuts').checked=enabled;
  canvas.setAttribute('aria-label',t(enabled?'app.scene.canvasAria':'app.scene.canvasBasic'));
  $('reset').title=t(enabled?'app.action.resetTitle':'app.action.reset');
  $('pause').title=t(enabled?'app.action.pauseTitle':state.paused?'app.action.resume':'app.action.pause');
  $('shortcutHelp').textContent=t(enabled?'app.scene.footerHint':'app.scene.footerBasic');
  for(const hint of document.querySelectorAll('.keyboard-hint'))hint.hidden=!enabled;
  $('pauseHint').textContent=t(state.paused?'app.scene.hintResume':'app.scene.hintPause');
}
function syncPause(){
  syncShortcuts();
  $('pause').setAttribute('aria-label',t(state.paused?'app.action.resume':'app.action.pause'));
  syncToggleButton($('pause'),state.paused);
  announceStatus($('pausedBadge'),state.paused?t('app.pausedBadge'):'');
}
$('pause').onclick=()=>{
  setPaused(!state.paused);
  updateUI();
  if(state.paused)draw(pausedFrame.time);
};
const motionPreference=matchMedia('(prefers-reduced-motion: reduce)');
function syncMotion(reduced){
  state.reduced=motionPreference.matches||reduced;
  $('motion').checked=state.reduced;
  $('motion').disabled=motionPreference.matches;
  if(state.paused)draw(performance.now());
}
syncMotion(state.reduced);
motionPreference.addEventListener?.('change',e=>syncMotion(e.matches));
$('motion').onchange=e=>syncMotion(e.target.checked);
syncShortcuts();
$('canvasShortcuts').onchange=e=>{
  state.canvasShortcuts=e.target.checked;
  syncShortcuts();
  try{localStorage.setItem('merula.canvasShortcuts',String(state.canvasShortcuts));}catch{}
};
$('clearSelection').onclick=()=>selectItem(null);
$('objectDetails').addEventListener('toggle',()=>{if($('objectDetails').open)updateInspector();});
$('objectSelect').onchange=e=>selectItem(e.target.value||null);
function showSources(open,restore=true){
  const panel=$('connection');
  panel.inert=!open;
  panel.hidden=!open;
  $('settings').setAttribute('aria-expanded',String(open));
  if(open){
    probeReplayAvailability();
    $('closeConnection').focus();
  }
  else if(restore){
    const trigger=matchMedia('(max-width: 767px)').matches?$('shellMenu'):$('settings');
    trigger.focus();
  }
}
$('settings').onclick=()=>showSources($('connection').hidden);
$('closeConnection').onclick=()=>showSources(false);
document.addEventListener('pointerdown',e=>{
  if(!$('connection').hidden&&!$('connection').contains(e.target)&&!$('settings').contains(e.target))showSources(false,false);
});
document.addEventListener('focusin',e=>{
  if(!$('connection').hidden&&!$('connection').contains(e.target)&&e.target!==$('settings'))showSources(false,false);
});
document.addEventListener('keydown',e=>{
  if(e.ctrlKey||e.metaKey||e.altKey||e.defaultPrevented||e.key!=='Escape')return;
  if(!$('connection').hidden){e.preventDefault();showSources(false);return;}
  if(!isInteractiveTarget(e.target))$('clearSelection').click();
});
let obsRecenterToken=null,obsRecenterRequest=null,obsRecenterPollTimer=null,obsLastTracking=null;
function clearObsRecenterPoll(){
  if(obsRecenterPollTimer!=null){clearTimeout(obsRecenterPollTimer);obsRecenterPollTimer=null;}
}
function renderSignalPathTracking(binaural,mode,tracking){
  const bar=$('signalPathTracking'),button=$('signalPathRecenter'),feedback=$('signalPathTrackingFeedback'),sourceEl=$('signalPathTrackingSource');
  obsLastTracking=binaural&&tracking&&trackerSourceLabel(tracking.source)?{mode,tracking}:null;
  if(!bar||!button||!feedback)return;
  if(!obsLastTracking){
    bar.hidden=true;
    button.disabled=true;
    bar.dataset.tone='';
    clearObsRecenterPoll();
    obsRecenterRequest=null;
    return;
  }
  bar.hidden=false;
  const sourceName=trackerSourceLabel(tracking.source);
  if(sourceEl&&sourceEl.textContent!==sourceName)sourceEl.textContent=sourceName;
  const crossfeed=mode===0;
  const ready=!crossfeed&&tracking.fresh===true&&tracking.fault==null;
  const req=obsRecenterRequest;
  button.disabled=crossfeed||!ready||req?.phase==='pending';
  let text='',tone='';
  if(crossfeed){
    text=t('config.tracking.crossfeedFixed');
  }else if(req?.phase==='pending'){
    text=t('config.tracking.pending');
  }else if(req?.phase==='failed'){
    text=formatRecenterError(req.error);
    tone='warn';
  }else if(ready){
    text=t(req?.phase==='done'?'config.tracking.centered':'config.tracking.ready');
    tone='live';
  }else{
    text=formatTrackerFault(tracking.fault,tracking.faultDetail);
    tone=tracking.fault&&tracking.fault!=='noData'?'warn':'';
  }
  if(feedback.textContent!==text)feedback.textContent=text;
  if(bar.dataset.tone!==tone)bar.dataset.tone=tone;
}
async function pollObsRecenterConfirmation(request){
  if(obsRecenterRequest!==request||request.phase!=='pending')return;
  try{
    const response=await fetch('/api/web/status',{cache:'no-store'});
    const data=response.ok?await response.json():null;
    if(obsRecenterRequest!==request)return;
    const session=data?.backend?.sessionState==='running'?data.backend.session:null;
    if(!session||session.id!==request.sessionId){
      request.phase='failed';
      request.error={code:'SessionNotRunning'};
      renderSignalPathTracking(Boolean(obsLastTracking),obsLastTracking?.mode,obsLastTracking?.tracking);
      return;
    }
    if(session.headTrackingStatus?.recenteredUs===request.revision){
      request.phase='done';
      renderSignalPathTracking(Boolean(obsLastTracking),obsLastTracking?.mode,obsLastTracking?.tracking);
      return;
    }
  }catch{}
  if(obsRecenterRequest!==request)return;
  if(Date.now()-request.start>=2500){
    request.phase='failed';
    request.error=null;
    renderSignalPathTracking(Boolean(obsLastTracking),obsLastTracking?.mode,obsLastTracking?.tracking);
    return;
  }
  obsRecenterPollTimer=setTimeout(()=>pollObsRecenterConfirmation(request),250);
  obsRecenterPollTimer?.unref?.();
}
async function recenterFromObservatory(){
  const button=$('signalPathRecenter');
  if(!obsLastTracking||!button||button.disabled)return;
  clearObsRecenterPoll();
  const request={phase:'pending',start:Date.now(),revision:null,sessionId:null,error:null};
  obsRecenterRequest=request;
  renderSignalPathTracking(true,obsLastTracking.mode,obsLastTracking.tracking);
  try{
    const reply=await requestHeadRecenter({
      getToken:()=>obsRecenterToken,
      setToken:next=>{obsRecenterToken=next;},
    });
    if(obsRecenterRequest!==request)return;
    if(reply?.queued===true&&Number.isSafeInteger(reply.revisionUs)&&reply.revisionUs>0){
      request.revision=reply.revisionUs;
      request.sessionId=reply.sessionId??null;
      pollObsRecenterConfirmation(request);
      return;
    }
    request.phase='failed';
  }catch(error){
    if(obsRecenterRequest!==request)return;
    request.error=error;
    request.phase='failed';
  }
  renderSignalPathTracking(Boolean(obsLastTracking),obsLastTracking?.mode,obsLastTracking?.tracking);
}
if($('signalPathRecenter'))$('signalPathRecenter').onclick=recenterFromObservatory;
window.addEventListener('keydown',e=>{
  if(!isRecenterShortcut(e))return;
  if(!$('connection').hidden)return;
  const button=$('signalPathRecenter');
  if(!obsLastTracking||!button||button.disabled||$('signalPath').hidden)return;
  e.preventDefault?.();
  if(!$('signalPath').open){
    $('signalPath').open=true;
    flushSignalPathSummary();
    flushSignalPathDiagnostics();
  }
  return recenterFromObservatory();
});
function disconnect(){socketGeneration++;clearInterval(signalPathTimer);clearObsRecenterPoll();obsRecenterRequest=null;renderSignalPathTracking(false,null,null);outputLevel=null;showOutputLevel();$('signalPath').hidden=true;resetSignalPathState();if($('binaspectPanel'))$('binaspectPanel').hidden=true;resetBinaspectState();$('signalSpatialWarning').hidden=true;if($('signalPathDiagnostics'))$('signalPathDiagnostics').open=false;if(socket){socket.close();socket=null;}negotiated=false;syncConnectButton();}
function updateHistoryControls(){
  for(const button of historyButtons){
    const seconds=Number(button.dataset.window);
    const busy=Boolean(seconds&&pendingHistory===seconds);
    const unavailable=seconds>0&&state.source==='socket'&&!state.snapshot;
    const notImported=state.source==='import'&&(seconds?state.history?.requestedWindowSeconds!==seconds:!state.snapshot);
    // Native disabling while a request is in flight would drop keyboard focus.
    // getHistory also guards repeated activation of the pending window.
    const disabled=unavailable||notImported;
    if(button.disabled!==disabled)button.disabled=disabled;
    if(button.getAttribute('aria-busy')!==String(busy))button.setAttribute('aria-busy',String(busy));
    if(button.getAttribute('aria-disabled')!==String(disabled||busy))button.setAttribute('aria-disabled',String(disabled||busy));
    const hint=unavailable?t('app.offline.title'):notImported?t(seconds?'app.error.importHistoryFirst':'common.waitingData'):'';
    if(button.title!==hint)button.title=hint;
  }
  const note=dom.historyNote;
  const reading=channelFrame(presented());
  const historical=reading?.messageType==='history';
  setClass(note,'sr-only','historyNoteSrOnly',!historical);
  const text=pendingHistory?t('app.channel.historyLoading'):historical
    ?t('app.channel.historyCoverage',{percent:(reading.coverage.ratio*100).toFixed(2),seconds:1})
    :t('app.channel.historyRmsNote');
  setText(note,'historyNote',text);
}
function syncHistoryWindow(seconds){
  pendingHistory=0;
  syncToggleGroup(historyButtons,b=>Number(b.dataset.window)===seconds,'active');
  updateHistoryControls();
}
function resetSource(source){setPaused(false);hoverKey=null;lastSpectrumSignature=null;disconnect();replayGeneration++;replay?.dispose();replay=null;replayManifest=null;$('replayBar').hidden=true;historyGeneration++;state.source=source;scenePanel?.toggleAttribute?.('data-darkroom',source==='replay');if(source!=='socket')state.connectionState='disconnected';navigation.reset();heading.reset();weakInertia.reset();weakTopology.invalidate();listenerFollow.reset();directPoseState.reset();lastRollSeq=-1;forecast.reset();pattern.reset();gridOffset=[0,0,0];$('navigationControls').hidden=source!=='demo'||state.mode!=='navigation';state.scope='';state.snapshot=null;state.directPose=null;state.binaspect=null;state.history=null;state.window=0;state.events.clear();clearObjects();clearWeakEchoes();state.transientUntil.clear();state.onsetHistory.clear();state.channelLatches.clear();state.selected=null;state.error='';selectorSignature='reset';resetUiDomCache();lastInspectorSelection=undefined;lastInspectorRowCount=-1;syncHistoryWindow(0);updateLiveBar();}
if($('resetClip'))$('resetClip').onclick=()=>{state.channelLatches.clear();pausedFrame?.channelLatches.clear();updateUI();};
for(const [value,label]of Object.entries(scenarios)){const option=document.createElement('option');option.value=value;option.textContent=label;$('scenario').append(option);}
$('scenario').onchange=()=>{scenario=$('scenario').value;$('demo').click();};
async function enterDemoMode(){resetSource('demo');state.layout=await fetchJSON('fixtures/layout.json');demoStart=performance.now();demoTick=0;lastDemo=0;simulate(demoStart);}
$('demo').onclick=enterDemoMode;
function openDemo(){
  if(!$('connection').hidden)showSources(false,false);
  $('demo').click();
  canvas.focus?.({preventScroll:true});
}
$('liveSwitchDemo').onclick=openDemo;
$('liveReconnect').onclick=()=>{connectLive();};
$('liveConnectLive').onclick=()=>{connectLive();};
$('liveDisconnect').onclick=()=>{stopLiveConnection();};
$('liveEditEndpoint').onclick=()=>{showSources(true);syncConnectButton();$('endpoint').focus();$('endpoint').select();};
if($('offlineSwitchDemo'))$('offlineSwitchDemo').onclick=openDemo;
if($('offlineRetryNow'))$('offlineRetryNow').onclick=()=>{connectLive();};
async function fetchJSON(path){const r=await fetch(fixtureRoot+path);assert(r.ok,t('app.error.fetchFailed',{status:r.status}));return r.json();}
function refreshHistoryView(){
  updateUI();
  // History controls remain interactive while the animation clock is frozen.
  if(state.paused)draw(pausedFrame.time);
}
async function getHistory(seconds){
  if(seconds&&(pendingHistory===seconds||(state.source==='socket'&&!state.snapshot)))return;
  const request=++historyGeneration;
  if(!seconds){
    if(state.source!=='import')state.history=null;
    state.window=0;syncHistoryWindow(0);refreshHistoryView();return;
  }
  pendingHistory=seconds;updateHistoryControls();
  try{let data;
    if(state.source==='demo')data=await fetchJSON(seconds===600?'fixtures/history-partial-600.json':'fixtures/history-silent-3600.json');
    else if(state.source==='replay'){const r=await fetch(`/replay/history-${seconds}.json`);assert(r.ok,t('app.error.replayHistoryFailed'));data=await r.json();}
    else if(state.source==='socket'){const url=new URL(activeEndpoint);url.protocol=url.protocol==='wss:'?'https:':'http:';url.pathname=`/v1/routes/${encodeURIComponent(state.snapshot.routeId)}/history`;url.search=`?window=${seconds}&band=all`;const r=await fetch(url,{signal:AbortSignal.timeout(5000)});assert(r.ok,t('app.error.historyRequestFailed',{status:r.status}));data=await r.json();}
    else if(state.source==='import'&&state.history?.requestedWindowSeconds===seconds)data=state.history;
    else throw Error(t('app.error.importHistoryFirst'));
    if(request!==historyGeneration)return;
    validate(data);
    assert(data.messageType==='history'&&data.requestedWindowSeconds===seconds,t('app.error.historyWindowMismatch'));
    if(state.source==='socket')assert(historyMatchesSnapshot(data,state.snapshot)&&historyMatchesSnapshot(data,presented().snapshot),t('app.error.historyConfigMismatch'));
    state.window=seconds;state.history=data;
    syncHistoryWindow(seconds);refreshHistoryView();if(state.source==='demo')notice(t('app.notice.demoHistory'));
  }catch(e){
    if(request!==historyGeneration)return;
    pendingHistory=0;updateHistoryControls();state.error=e.message;notice(e.message);
  }
}
historyButtons.forEach(b=>b.onclick=()=>getHistory(Number(b.dataset.window)));
function replayStatus(status,position,error){
  const time=seconds=>`${String(Math.floor(seconds/60)).padStart(2,'0')}:${(seconds%60).toFixed(1).padStart(4,'0')}`;
  $('replayTime').textContent=`${time(position)} / ${time((replayManifest?.durationUs||60000000)/1e6)}`;
  if(!replayScrubbing)$('replaySeek').value=position;
  $('replayStatus').textContent=t(`app.replay.status.${status}`);
  $('replayPlay').textContent=status==='playing'?t('app.replay.pause'):status==='ended'?t('app.replay.replayAgain'):t('app.replay.play');
  if(error){state.error=error;notice(error);}
}
let replayAvailabilityProbed=false;
async function probeReplayAvailability(query=new URLSearchParams(location.search)){
  if(replayAvailabilityProbed)return;
  replayAvailabilityProbed=true;
  if(query.get('dev')==='1'){$('loadReplay').hidden=false;return;}
  try{
    const response=await fetch('/replay/manifest.json',{method:'GET',signal:AbortSignal.timeout(2000),cache:'no-store'});
    $('loadReplay').hidden=!response.ok;
  }catch{$('loadReplay').hidden=true;}
}
async function loadReplay(){
  resetSource('replay');const generation=replayGeneration;
  setPaused(false);
  notice(t('app.notice.loadingReplay'));
  try{
    const voiceProbe=new URLSearchParams(location.search).get('voice')==='probe';
    const requests=[fetch('/replay/manifest.json'),fetch('/replay/layout.json')];
    if(voiceProbe)requests.push(fetch('/replay/voice-candidates.json'));
    const [response,responseLayout,labelsResponse]=await Promise.all(requests);
    if(generation!==replayGeneration)return;
    assert(response.ok,t('app.error.replayNotFound'));const manifest=await response.json();if(generation!==replayGeneration)return;
    assert(manifest.dataOrigin==='measured'&&manifest.playbackKind==='recorded-source-offline-rerender',t('app.error.replayOriginMismatch'));
    assert(responseLayout.ok,t('app.error.replayLayoutMissing'));const loadedLayout=validate(await responseLayout.json());if(generation!==replayGeneration)return;
    let overlay=frame=>frame;
    if(voiceProbe){
      assert(labelsResponse.ok,t('app.error.voiceLabelsMissing'));
      overlay=createVoiceOverlay(await labelsResponse.json(),manifest);
      if(generation!==replayGeneration)return;
      notice(t('app.notice.voiceCandidatesLoaded'));
    }
    replayManifest=manifest;state.layout=loadedLayout;
    const player=new Replay(manifest,async file=>{const r=await fetch(`/replay/${file}`);assert(r.ok,t('app.error.replayChunkFailed'));const frames=await r.json();for(const frame of frames)validate(overlay(frame));return frames;},
      (frame,seek,previousFrames=[])=>{if(generation!==replayGeneration)return;if(seek){state.scope='';state.snapshot=null;clearObjects();clearWeakEchoes();weakTopology.invalidate();state.transientUntil.clear();state.onsetHistory.clear();state.events.clear();state.channelLatches.clear();state.selected=null;}accept(frame,{validated:true});
        if(seek&&!baseline){pattern.reset();for(const previous of previousFrames)pattern.ingest(previous);pattern.ingest(frame);}
      },
      (status,position,error)=>{if(generation===replayGeneration)replayStatus(status,position,error);});
    replay=player;$('replayBar').hidden=false;$('replaySeek').max=manifest.durationUs/1e6;setText(dom.frameLabel,'frameLabel',t('app.replay.frameLabel'));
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
function canDisconnectCurrentEndpoint(){return Boolean((socket||(liveWanted&&(reconnectTimer!==null||retryingInFlight)))&&state.source==='socket'&&dom.endpoint.value.trim()===activeEndpoint);}
function syncConnectButton(){
  checkUiLocale();
  const button=dom.connect;
  const endpoint=dom.endpoint.value.trim();
  const hasSocket=Boolean(socket);
  const retryingTimer=reconnectTimer!==null;
  const liveDisconnectHidden=Boolean(dom.liveDisconnect?.hidden);
  const locale=uiDomLocale;
  const prev=connectButtonState;
  if(prev&&prev.hasSocket===hasSocket&&prev.liveWanted===liveWanted&&prev.retryingTimer===retryingTimer
      &&prev.retryingInFlight===retryingInFlight&&prev.source===state.source&&prev.endpoint===endpoint
      &&prev.activeEndpoint===activeEndpoint&&prev.liveDisconnectHidden===liveDisconnectHidden
      &&prev.locale===locale){
    return;
  }
  connectButtonState={hasSocket,liveWanted,retryingTimer,retryingInFlight,source:state.source,endpoint,
    activeEndpoint,liveDisconnectHidden,locale};
  const same=Boolean((hasSocket||(liveWanted&&(retryingTimer||retryingInFlight)))&&state.source==='socket'&&endpoint===activeEndpoint);
  setText(button,'connectText',same?(hasSocket?t('app.connection.disconnect'):t('app.liveBar.stopRetrying')):t('app.connection.connect'));
  // Leave one disconnect/retry command at the top of the drawer. An edit
  // offers a distinct connect action without interrupting the current source.
  setHidden(button,'connectHidden',same&&!liveDisconnectHidden);
  setDisabled(button,'connectDisabled',!endpoint);
}
function stopLiveConnection(){const wasConnected=socket?.readyState===WebSocket.OPEN;liveWanted=false;activeEndpoint='';rememberConnection();resetReconnectState();disconnect();state.connectionState='disconnected';state.error=wasConnected?t('app.notice.userDisconnected'):t('app.notice.stoppedRetrying');notice(state.error);updateUI();}
// Short desktop windows keep the route and post-limiter reading in the
// disclosure. An explicit choice persists when the window is resized.
const spaciousInspector=matchMedia('(min-height: 1020px) and (min-width: 768px)');
let pathPreference=false;
const pathPanel=$('signalPath');
const pathDiagnosticsPanel=$('signalPathDiagnostics');
pathPanel.open=spaciousInspector.matches;
pathPanel.addEventListener('toggle',()=>{
  if(pathPanel.open!==spaciousInspector.matches)pathPreference=true;
  if(pathPanel.open){
    flushSignalPathSummary();
    flushSignalPathDiagnostics();
  }
});
pathDiagnosticsPanel?.addEventListener?.('toggle',()=>{
  if(pathDiagnosticsPanel.open)flushSignalPathDiagnostics();
});
spaciousInspector.addEventListener?.('change',()=>{
  if(!pathPreference){
    pathPanel.open=spaciousInspector.matches;
    if(pathPanel.open){
      flushSignalPathSummary();
      flushSignalPathDiagnostics();
    }
  }
});
let signalPathTimer;
let latestSignalPath=null;
function resetSignalPathState(){
  latestSignalPath=null;
}
function binaspectMetaFromSignalPath(status){
  const settings=status?.binauralSettings;
  const calibration=status?.headphoneCalibration ?? settings?.headphoneCalibration;
  const meta={};
  if(status?.hoaInput!==undefined)meta.hoaInput=status.hoaInput;
  if(status?.iamfIngress!==undefined)meta.iamfIngress=status.iamfIngress;
  if(calibration!==undefined)meta.headphoneCalibration=calibration;
  const calibrationSource=status?.calibrationSource ?? settings?.calibrationSource ?? calibration?.source;
  if(calibrationSource!==undefined)meta.calibrationSource=calibrationSource;
  return meta;
}
function frameTotal(frames,seconds){
  if(!Number.isSafeInteger(frames)||frames<0)return null;
  // The driver can change rate on reset. Only the host knows elapsed
  // playback time for cumulative frames spanning multiple device clocks.
  const total=frames.toLocaleString();
  return Number.isFinite(seconds)&&seconds>=0?t('app.signal.frameTime',{total,seconds:seconds.toFixed(3)}):total;
}
function wasapiState(output){
  if(output?.state==='recovering')return t('app.signal.wasapiRecovering');
  if(output?.stats?.hr)return t('app.signal.wasapiError',{hr:output.stats.hr});
  if(output?.state==='faulted')return t('app.signal.wasapiFaulted');
  return output?.state==='running'?t('app.signal.wasapiRunning'):t('app.signal.wasapiWaiting');
}
function binauralDiagnostics(metrics,settings,tracking,pathStatus=null){
  const missing=t('common.unavailable');
  // Tracker input can be visible before the renderer has consumed a block.
  const tracker=trackerRows(tracking);
  const waitingCalibration=formatBinaspectCalibration(settings?.headphoneCalibration ?? pathStatus?.headphoneCalibration)
    ?? formatBinaspectCalibration(pathStatus?.calibrationSource ?? settings?.calibrationSource)
    ?? null;
  if(!metrics)return [[t('config.binaural.title'),t('common.waitingSample')],...(waitingCalibration?[[t('app.binaspect.calibration'),waitingCalibration]]:[]),...tracker,[t('app.signal.poseAge'),missing]];
  const count=n=>Number.isSafeInteger(n)&&n>=0?String(n):'–';
  const {direct,overflow,beds,fading,age_us,ild_db,ic}=metrics;
  const directPose=metrics.directPose ?? tracking?.directPose;
  const decoder=settings?.decoder==='bimagls'?'BiMagLS':settings?.decoder==='magls-pc'?'MagLS-PC':missing;
  const profile=settings?.profile==='sadie-h7'?t('config.binaural.sadie'):settings?.profile==='user-sofa'?t('config.binaural.userSofa'):missing;
  const calibration=settings?.headphoneCalibration ?? pathStatus?.headphoneCalibration;
  const calibrationLabel=formatBinaspectCalibration(calibration)
    ?? formatBinaspectCalibration(pathStatus?.calibrationSource ?? settings?.calibrationSource)
    ?? null;
  // A zero pose timestamp is the ABI sentinel for no head pose. ILD and IC
  // are raw block readings and can both legitimately be zero.
  return [
    ...(metrics.mode===1&&settings?[
      [t('config.binaural.profile'),profile],
      [t('config.binaural.decoder'),decoder],
      [t('config.binaural.dvf'),typeof settings.nearFieldDvf==='boolean'?t(settings.nearFieldDvf?'common.enabled':'common.notEnabled'):missing],
    ]:[]),
    ...(calibrationLabel?[[t('app.binaspect.calibration'),calibrationLabel]]:[]),
    [t('app.signal.binauralCounts'),[direct,overflow,beds].map(count).join(' / ')],
    [t('app.signal.modeFade'),fading===1?t('common.active'):fading===0?t('common.idle'):missing],
    ...tracker,
    ...(directPose?.ageUs == null ? [[t('app.signal.poseAge'),Number.isSafeInteger(age_us)&&age_us>0?`${age_us} µs`:missing]] : []),
    [t('app.signal.interauralLevel'),Number.isFinite(ild_db)?`${displayNumber(ild_db,2)} dB`:missing],
    [t('app.signal.interauralCorrelation'),Number.isFinite(ic)&&Math.abs(ic)<=1?displayNumber(ic,3):missing],
    ...(directPose ? [[t('app.binaspect.directPose'), directPose.stale ? t('app.signal.tracker.stale') : directPose.valid === false ? t('common.notReceived') : t('app.signal.tracker.live'), directPose.stale ? 'warn' : '']]:[]),
    ...(Number.isSafeInteger(directPose?.ageUs) ? [[t('app.signal.poseAge'), `${directPose.ageUs} µs`]] : []),
    ...(pathStatus?.hoaInput == null ? [] : [[t('app.binaspect.hoaInput'), formatBinaspectIngressState(pathStatus.hoaInput)]]),
    ...(pathStatus?.iamfIngress == null ? [] : [[t('app.binaspect.iamfIngress'), formatBinaspectIngressState(pathStatus.iamfIngress)]]),
  ];
}
function signalPathActivity(count, prior) {
  return !Number.isFinite(count) ? t('common.waitingSample')
    : t('app.signal.activity', {
        state: prior === undefined ? t('common.waitingSample') : count > prior ? t('common.active') : t('common.idle'),
        count: count.toLocaleString(),
      });
}
function signalPathViewData(status) {
  const input = status?.input;
  const wasapi = status?.outputBackend === 'wasapi';
  const output = wasapi ? status.output?.stats : null;
  const spatial = Array.isArray(input?.spatialBlocks) ? input.spatialBlocks.reduce((total, value) => total + value, 0) : undefined;
  const binaural = status?.adapter === 'Binaural';
  const spatialAudio = binaural && wasapi && status.output?.state === 'running'
    ? spatialAudioState(status.output.spatialAudio, output?.mode) : null;
  const mode = status?.binauralMetrics?.mode;
  const modeKey = Number.isInteger(mode) && ['config.binaural.crossfeed', 'config.binaural.hybrid', 'config.binaural.brir'][mode];
  const adapter = binaural ? t(modeKey || 'config.binaural.title') : status?.adapter;
  const backend = wasapi ? 'WASAPI' : status?.outputBackend === 'asio' ? 'ASIO' : status?.outputBackend === 'aoip' ? 'AoIP' : null;
  const outputPathLabel = [status?.rendererLayout, adapter, status?.deviceLayout, backend].filter(Boolean).join(' → ') || '–';
  const measured = postDspReading(status?.postDsp);
  const peakLabel = measured?.peak ?? t('common.unavailable');
  const peakRow = [t('app.signal.postDspPeak'), peakLabel, measured?.over ? 'clip' : ''];
  const maxRow = measured ? [t('app.signal.postDspMax'), measured.max, measured.overFrames ? 'clip' : ''] : null;
  return {input, wasapi, output, spatial, binaural, spatialAudio, backend, outputPathLabel, measured, peakRow, maxRow};
}
function flushSignalPathSummary() {
  if (!latestSignalPath || !pathPanel?.open) return;
  const {status, previous} = latestSignalPath;
  const {input, spatial, spatialAudio, backend, outputPathLabel, peakRow, maxRow} = signalPathViewData(status);
  rows($('signalPathSummary'), [
    [t('app.signal.outputChain'), outputPathLabel],
    ...(spatialAudio?.warning ? [[t('config.spatial.label'), spatialAudio.label, 'clip']] : []),
    [t('app.signal.spatialStream'), input ? signalPathActivity(spatial, previous?.spatial) : t('common.waitingSample')],
    peakRow,
    ...(maxRow ? [maxRow] : []),
  ]);
  $('signalPathSummary').title = t('app.signal.postDspHelp');
  const reportedRate = status?.deviceSampleRate;
  $('signalPathDiagMeta').textContent = [backend, Number.isFinite(reportedRate) && reportedRate > 0 ? formatSampleRate(reportedRate) : null].filter(Boolean).join(' · ');
}
function flushSignalPathDiagnostics() {
  if (!latestSignalPath || !pathPanel?.open || !pathDiagnosticsPanel?.open) return;
  const {status, previous} = latestSignalPath;
  const {input, wasapi, output, spatial, binaural, spatialAudio, outputPathLabel, measured, peakRow, maxRow} = signalPathViewData(status);
  const limiter = input?.limiter;
  const meter = [limiter?.masterDb, limiter?.appliedGainDb, limiter?.postPeakDbfs, limiter?.reductionDb].every(Number.isFinite) ? limiter : null;
  const loudness = wasapi ? status.output?.loudness : null;
  const gain = meter ? displayNumber(meter.masterDb + meter.appliedGainDb, 1) : null;
  const worker = input?.pcmUpmixWorker;
  const mft = status?.mediaFoundation;
  const pcmCapture = status?.pcm;
  const browser = status?.browserIdentity;
  const rates = deviceRateRows(status);
  if (spatialAudio) rates.push([t('config.spatial.label'), spatialAudio.label, spatialAudio.warning ? 'clip' : '']);
  const deviceFrames = frameTotal(status?.output?.writtenFrames ?? output?.writtenFrames, status?.output?.writtenSeconds);
  const sourceFrames = frameTotal(status?.output?.sourceFrames, status?.output?.sourceSeconds);
  rows($('signalPathRows'), [
    ...(status?.rendererLayout ? [[t('app.signal.outputChain'), outputPathLabel]] : []),
    ...rates,
    ...(sourceFrames !== null ? [[t('app.signal.sourceFrames'), sourceFrames]] : []),
    ...(deviceFrames !== null ? [[t('app.signal.deviceFrames'), deviceFrames]] : []),
    ...(binaural ? binauralDiagnostics(status.binauralMetrics, status.binauralSettings, status.headTracking, status) : []),
    ...(mft ? [['Media Foundation', mft.state ?? t('common.notReceived')]] : []),
    ...(pcmCapture ? [[t('app.signal.pcmCapture'), pcmCapture.state ?? t('common.loaded')]] : []),
    ...(pcmCapture?.activeSources == null ? [] : [
      [t('app.signal.pcmStreams'), `${pcmCapture.activeSources} / ${pcmCapture.attachedSources} / ${pcmCapture.slotLimit}`],
      [t('app.signal.pcmCapacityMisses'), String(pcmCapture.capacityMisses)],
    ]),
    [t('app.signal.browserIdentity'), browser?.state ?? (pcmCapture?.browserIdentity ? t('app.signal.waitingBind') : t('common.notEnabled'))],
    ...(worker ? [[t('app.signal.inferenceDevice'), worker.inferenceBackend ?? worker.configuredBackend],
      [t('app.signal.jointScheduling'), [worker.cpuFailover ? t('app.signal.cpuFallback') : '', worker.inferenceMmcssRegistered || worker.mmcssRegistered ? 'MMCSS' : '', worker.inferenceEfficientCorePreferred ? t('app.signal.ecorePreferred') : ''].filter(Boolean).join(' / ') || t('app.signal.defaultScheduling')]] : []),
    ...(input ? [
    [t('app.signal.rendererInstances'), String(status.rendererInstances ?? '–')],
    [t('app.signal.spatialStream'), signalPathActivity(spatial, previous?.spatial)],
    [t('app.signal.regularPcm'), signalPathActivity(input.pcmBlocks, previous?.pcm)],
    [t('app.signal.upmix480'), input.pcmUpmixLoaded ? t('app.signal.upmixBlocks', {blocks: input.upmixedPcmBlocks?.toLocaleString() ?? '–', fallback: input.pcmUpmixFallbackBlocks ?? '–'}) : t('common.notEnabled')],
    ...(input.pcmUpmixWorker?.nonfiniteVocalHops == null ? [] : [
      [t('app.signal.vocalProtection'), t('app.signal.timesCount', {count: input.pcmUpmixWorker.nonfiniteVocalHops.toLocaleString()})],
    ]),
    [t('app.signal.upmixWithSpatial'), t('app.signal.blocksCount', {count: input.upmixedWithSpatialBlocks?.toLocaleString() ?? '–'})],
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
    [t('app.signal.ingressDrops'), `${input.discardedBlocks ?? '–'} / ${input.queueRejected ?? '–'}`],
    ] : []),
    ...(wasapi && status.output?.state ? [['WASAPI', wasapiState(status.output)]] : []),
    ...(meter ? [[t('app.signal.gainLimiter'), `${gain} dB / −${meter.reductionDb.toFixed(1)} dB`]] : []),
    ...(loudness ? [
      [t('app.signal.hardwareAttenuation'), Number.isFinite(loudness.hardwareAttenuationDb) ? `${displayNumber(loudness.hardwareAttenuationDb, 1)} dB` : t('common.unavailable')],
      [t('app.signal.loudnessGain'), Array.isArray(meter?.loudnessGainDb) && meter.loudnessGainDb.every(Number.isFinite) ? meter.loudnessGainDb.map(db => `+${db.toFixed(1)} dB`).join(' / ') : t('common.waitingLevel')],
    ] : []),
    ...(!measured && meter && meter.frames > 0 ? [[t('app.signal.postLimiterPeak'), `${displayNumber(meter.postPeakDbfs, 1)} dBFS`]] : []),
    peakRow,
    ...(maxRow ? [maxRow, [t('app.signal.postDspOver'), measured.overFrames.toLocaleString(), measured.overFrames ? 'clip' : '']] : []),
  ]);
}
function watchSignalPath(http, generation) {
  resetSignalPathState();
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
      cachedBinaspectMeta=binaspectMetaFromSignalPath(status);
      const input = status?.input;
      $('signalPath').hidden = !status;
      const binaspect = status?.binaspect;
      const binaspectPanel = $('binaspectPanel');
      if (binaspectPanel) {
        if (binaspect) {
          updateBinaspect(binaspect, cachedBinaspectMeta);
        } else if (!binaspectPanel.hidden) {
          binaspectPanel.hidden = true;
        }
      }
      const wasapi = status?.outputBackend === 'wasapi';
      const output = wasapi ? status.output?.stats : null;
      const spatial = Array.isArray(input?.spatialBlocks) ? input.spatialBlocks.reduce((total, value) => total + value, 0) : undefined;
      const binaural=status?.adapter==='Binaural';
      const spatialAudio=binaural&&wasapi&&status.output?.state==='running'?
        spatialAudioState(status.output.spatialAudio,output?.mode):null;
      $('signalSpatialWarning').hidden=!spatialAudio?.warning;
      const mode=status?.binauralMetrics?.mode;
      const backend=wasapi?'WASAPI':status?.outputBackend==='asio'?'ASIO':status?.outputBackend==='aoip'?'AoIP':null;
      const measured=postDspReading(status?.postDsp);
      outputLevel=measured?{...measured,at:performance.now()}:null;
      showOutputLevel();
      const peakLabel=measured?.peak??t('common.unavailable');
      renderSignalPathTracking(binaural, mode, status?.headTracking ?? null);
      $('signalPathPreview').textContent=[backend,measured?peakLabel:null].filter(Boolean).join(' · ');
      if (status) {
        latestSignalPath = {status, previous: previous ? {...previous} : undefined};
        flushSignalPathSummary();
        flushSignalPathDiagnostics();
      } else {
        resetSignalPathState();
      }
      upmixAvailable=Boolean(input?.pcmUpmixLoaded);
      if (!input) { previous = undefined; upmixActivity=''; updateUpmixPanel(); return; }
      const pcm=input.pcmBlocks, fallback=input.pcmUpmixFallbackBlocks;
      upmixActivity=previous&&pcm===previous.pcm?t('app.aside.upmixPcmIdle'):
        previous&&fallback>previous.fallback?t('app.aside.upmixPcmFallback'):'';
      previous = {spatial, pcm, fallback};
      updateUpmixPanel();
    } catch {
      if (generation === socketGeneration) {
        outputLevel=null;
        showOutputLevel();
        renderSignalPathTracking(false, null, null);
        $('signalPath').hidden = true;
        resetSignalPathState();
        if ($('binaspectPanel')) $('binaspectPanel').hidden = true;
        $('signalSpatialWarning').hidden = true;
        previous=undefined;upmixActivity='';updateUpmixPanel();
      }
    } finally {
      pending = false;
    }
  }
  update();
  signalPathTimer = setInterval(update, 1000);
}
function rememberConnection(){
  try{
    const endpoint=activeEndpoint||JSON.parse(localStorage.getItem('merula.liveConnection'))?.endpoint;
    localStorage.setItem('merula.liveConnection',JSON.stringify({enabled:liveWanted,endpoint}));
  }catch{}
}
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
  const endpoint=fromReconnect?activeEndpoint:$('endpoint').value.trim();
  let url;
  try{url=new URL(endpoint);}catch{}
  if(!url||!['ws:','wss:'].includes(url.protocol)||url.username||url.password||url.hash){
    $('endpoint').setAttribute('aria-invalid','true');
    $('endpointError').textContent=t('app.error.invalidWsScheme');
    $('endpointError').hidden=false;
    if(!socket&&!activeEndpoint){
      state.connectionState='disconnected';
      state.error=t('app.error.invalidWsScheme');
      notice(state.error);
      updateUI();
    }
    return;
  }
  if(!fromReconnect){
    $('endpoint').removeAttribute?.('aria-invalid');
    $('endpointError').hidden=true;
    reconnectAttempts=0;reconnectRetryCount=0;reconnectPaused=false;retryingInFlight=false;hasAnnouncedDisconnect=false;
  }
  activeEndpoint=endpoint;
  liveWanted=true;
  rememberConnection();
  clearReconnectTimers();
  let generation=null;
  try{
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
    socket.onopen=()=>{if(generation!==socketGeneration)return;resetReconnectState();state.connectionState='connected';state.error='';socket.send(JSON.stringify({schemaVersion:caps.schemaVersion,messageType:'subscribe',routeId:route.routeId,mode:route.soundNavigation&&route.soundSpectrum?'both':route.soundNavigation?'sound-navigation':'sound-spectrum',publishRateHz:caps.publishRatesHz.includes(10)?10:caps.publishRatesHz[0],bands:['all'],binaspect:true}));notice(t('app.notice.connectedWaiting'));updateUI();};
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
$('endpoint').addEventListener('input',()=>{
  $('endpoint').removeAttribute?.('aria-invalid');
  $('endpointError').hidden=true;
  syncConnectButton();
});
$('endpoint').addEventListener('keydown',e=>{if(e.key==='Enter'){e.preventDefault();connectLive();}});
$('file').onchange=async e=>{try{
  const messages=[];for(const file of e.target.files){assert(file.size<=2*1024*1024,t('app.error.fileTooLarge'));messages.push(validate(JSON.parse(await file.text())));}
  assert(messages.every(m=>['layout','snapshot','history'].includes(m.messageType)),t('app.error.unsupportedFileType'));
    if(messages.some(m=>m.messageType!=='layout'))resetSource('import');for(const type of ['layout','snapshot','history'])for(const m of messages.filter(x=>x.messageType===type)){if(type==='history'){state.window=m.requestedWindowSeconds;state.history=m;}else accept(m,{validated:true});}
  syncHistoryWindow(state.window);updateUI();
}catch(err){notice(t('app.error.importFailed',{error:err.message}));}finally{e.target.value='';}};
async function init(){try{let layoutData;[schema,seed,layoutData]=await Promise.all([fetchJSON('schema.json'),fetchJSON('fixtures/silence.json'),fetchJSON('fixtures/layout.json')]);validate=createValidator(schema);state.layout=validate(layoutData);}catch(e){notice(t('app.error.initFailed',{error:e.message}));return;}
  const query = new URLSearchParams(location.search);
  try{const saved=JSON.parse(localStorage.getItem('merula.liveConnection'));if(typeof saved?.endpoint==='string'&&saved.endpoint.trim())$('endpoint').value=saved.endpoint.trim();}catch{}
  if(query.get('mode')==='spectrum')setMode('spectrum');
  if(query.get('dev')==='1'){replayAvailabilityProbed=true;$('loadReplay').hidden=false;}
  const demoRequested=location.hash==='#demo'||query.get('demo')==='1';
  if(query.get('replay')==='wwise-minute')await loadReplay();
  else if(demoRequested)await enterDemoMode();
  else connectLive();
  const frameMs=1000/30;
  let nextDraw=0;
  function loop(now){
    requestAnimationFrame(loop);
    if(document.hidden){nextDraw=0;return;}
    if(state.source==='demo'&&now-lastDemo>=100){lastDemo=now;simulate(now);}
    if(state.source==='replay')replay?.tick(now);
    if(state.paused){nextDraw=0;return;}
    meterBank.frame(now);
    if(now-lastNavigation>=50)navigationStep(now);
    // Keep the 30 Hz phase across rounded 33.3/33.4 ms rAF timestamps.
    // A suspended tab or a missed period starts fresh, never a burst.
    if(now+.1>=nextDraw){
      nextDraw=(!nextDraw||now-nextDraw>=frameMs?now:nextDraw)+frameMs;
      draw(now);
    }
    if(state.source==='socket'&&now-state.received>1500&&now-lastStatus>500){lastStatus=now;updateUI();}
  }
  requestAnimationFrame(loop);
}
// Only subscribes; no route-control or Hook lifecycle requests exist in this page.
init();
