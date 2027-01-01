// Adapted from BestGreed/NativeSpatialPipe, 2026-12-27.
// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
import {orders,getPath,setPath,prepare,numeric,parseConfigJson,finish,outputLayouts,layoutFor,deviceChannels,migrateLayout,switchRenderer,switchDeviceRate,switchTrackerSource,binauralErrors,updateSourceSelection,hasStructuralChanges,DSP_SAMPLE_RATE,BINAURAL_DEVICE_RATES,HEAD_TRACKING_DEFAULTS,EQ_FILTER_TYPES,EQ_MAX_BANDS,EQ_BOUNDS,parseEqFieldPath,validateEqNumber,validateEqConfig,getInvalidEqScopes,defaultEqConfig,compileEqBiquads,createEqEvaluator,evaluateCompiledEqSamples,parseEqFilterText,isAbsoluteFilePath,linearToDb,formatDbInput,formatMsInput,formatDelayInput,parseGainInput,parseDelayInput,DELAY_UNITS,PCM_STEREO_GAIN,validateStereoGainDb,preserveStereoGainEdit} from './configuration-model.js';
import {bindNumber,delayNumber,eqNumbers,fieldNumber,gainNumber,pendingNumber,setNumberText,settleNumber} from './numeric.js';
import {getLanguage,t,uiReady} from './i18n.js';
import {formatFrCompilerError,formatSofaEntryRole,resolveBackendErrorCode} from './i18n-mappers.js';
import {deviceRateRows,formatRecenterError,formatRuntimeTrackingState,formatTrackerFault,isRecenterShortcut,requestHeadRecenter,spatialAudioState,trackerSourceLabel} from './diagnostics.js';
import {visuallyHideLabel,syncToggleGroup,announceStatus,addDescribedBy,removeDescribedBy} from './a11y.js';
import {attachResponseProbe} from './eq-probe.js';
import {createConfigNavigator} from './configuration-nav.js';
import {speakerLabel} from './speaker-map.js';
import {bindCalibrationBrush} from './calibration-brush.js';
import {isRevisionConflict} from './output-drafts.js';
import {isLibraryRoleApplicableForMode,mountSofaLibraryPanel} from './sofa-library-panel.js';
import {mountEarSelectionWizard} from './ear-selection-wizard.js';
import SofaLibraryClient,{isLibraryEntryAccepted,normalizeLibraryEntryRole} from './sofa-library.js';
await uiReady;
export function isOutputDraftRevisionConflict(response){return isRevisionConflict(response);}
const $=id=>document.getElementById(id);
const updateNavigator=createConfigNavigator(document.querySelector?.('#configNavigator'),$('fields'));
const GAIN_UNIT_STORAGE_KEY='merula.config.gainUnit';
const DELAY_UNIT_STORAGE_KEY='merula.config.delayUnit';
const FIRST_RUN_COMPLETE_KEY='merula.config.firstRunComplete';
const FIRST_RUN_DISMISSED_KEY='merula.config.firstRunDismissed';
function readStoredFlag(key){
 try{return globalThis.localStorage?.getItem?.(key)==='1';}catch{return false;}
}
function writeStoredFlag(key,value){
 try{
  if(value)globalThis.localStorage?.setItem?.(key,'1');
  else globalThis.localStorage?.removeItem?.(key);
 }catch{}
}
function isSetupOutputRedirect(){
 try{return new URLSearchParams(globalThis.location?.search??'').get('setup')==='output';}catch{return false;}
}
let firstRunSessionActive=false,firstRunDismissedSession=false,firstRunTestedSession=false,setupRedirectHandled=false;
function readStoredUnit(key,allowed,fallback){
 try{const value=globalThis.localStorage?.getItem?.(key);return allowed.includes(value)?value:fallback;}catch{return fallback;}
}
function writeStoredUnit(key,value){
 try{globalThis.localStorage?.setItem?.(key,value);}catch{}
}
let gainUnit=readStoredUnit(GAIN_UNIT_STORAGE_KEY,['db','linear'],'db');
let delayUnit=readStoredUnit(DELAY_UNIT_STORAGE_KEY,Object.keys(DELAY_UNITS),'ms');
let gainUnitButtons=[],delayUnitButtons=[],unitFieldBindings=[];
let rendererDrafts={};
let masterLabelEl=null,trimHeaderEl=null,delayHeaderEl=null;
let token='',id='playback',loaded=null,working=null,dirty=false,loading=false,rawDirty=false,routePreview=null,hostConnected=false,tokenRefreshPromise=null;
let binauralClient=null,binauralLibrariesPromise=null,activeEarWizardCleanup=null;
let activeSessionRevision=null,pendingSessionRevision=null,dspReloadError=null,sessionRunning=false,activePlaybackBaseline=null,activePlaybackBaselineRevision=null,pendingPlaybackBaseline=null,pendingPlaybackBaselineRevision=null;
let registeredDrivers=[],registeredEndpoints=[],endpointPickers=[],endpointsRefreshing=false,lastStatus=null;
let faultActionBusy=false,faultActionKind=null,faultFeedbackText='',faultFeedbackTone='',lastFaultKey=null;
const CUSTOM_ENDPOINT_VALUE='__custom__';
let presets=[],selectedPresetName='',activePresetName=null,previousPresetName=null,presetBusy=false,writeBusy=false;
let editGeneration=0,tabGeneration=0,writeGeneration=0,pollTimer=null,pollInFlight=false,pollPendingDelay=null;
const BOOTSTRAP_RETRY_MIN_MS=1000,BOOTSTRAP_RETRY_MAX_MS=15000;
let bootstrapInFlight=false,bootstrapRetryTimer=null,bootstrapCountdownTimer=null,bootstrapRetryDelayMs=BOOTSTRAP_RETRY_MIN_MS,bootstrapRetryAttempt=0,bootstrapRetryAtMs=0,bootstrapCurrentDelayMs=BOOTSTRAP_RETRY_MIN_MS;
let offlineUi={statusEl:null,progressEl:null,progressBarEl:null,retryBtn:null};
let pollRetryAtMs=0,pollCountdownTimer=null;
let eqScope='Global',eqGraphScaleMode='auto',eqFeedbackEl=null,eqController=null,pendingUndo=null;
let refreshConvolutionUi=null,refreshStereoDownmix=null;
const TEST_SIGNAL_MIN_LEVEL=-60,TEST_SIGNAL_MAX_LEVEL=-6,TEST_SIGNAL_DEFAULT_LEVEL=-20;
const TEST_SIGNAL_MIN_FREQ=20,TEST_SIGNAL_MAX_FREQ=20000,TEST_SIGNAL_DEFAULT_FREQ=1000;
const TEST_SIGNAL_LEASE_SECONDS=60,TEST_SIGNAL_KEEPALIVE_MS=30000;
const testSignal={active:false,busy:false,stopPending:false,stopFailed:false,needsReconcile:false,waveform:'pink',channel:null,frequencyHz:TEST_SIGNAL_DEFAULT_FREQ,levelDbfs:TEST_SIGNAL_DEFAULT_LEVEL,remainingSeconds:0,expiresAtMs:0,lastLeaseRefreshMs:0};
let testSignalCountdownTimer=null,testSignalRequest=0;
let testSignalUi={waveButtons:[],freqWrap:null,freqInput:null,levelInput:null,indicator:null,indicatorLabel:null,countdownEl:null,stopBtn:null,hintEl:null,rowBindings:[]};
const soloChannels=new Set();
const confirmedSoloChannels=new Set();
let pendingSoloChannels=null;
let soloSyncPromise=null,soloSyncInFlight=false,soloSyncQueued=false,soloTransitionContext=null,lastPlaybackRevision=null,transientSoloPending=false;
let clearSoloBtnEl=null,calibrationRows=[];
const openDisclosures=new Set(['calibration']);
const formats=[
 {value:'WindowsSonic',key:'config.option.formatWindowsSonic'},
 {value:'DTSXForHomeTheater',key:'config.option.formatDtsXHomeTheater'},
 {value:'DolbyAtmosForHomeTheater',key:'config.option.formatDolbyAtmosHomeTheater'},
 {value:'DolbyAtmosForHeadphones',key:'config.option.formatDolbyAtmosHeadphones'},
 {value:'DolbyAtmosForSpeakers',key:'config.option.formatDolbyAtmosSpeakers'},
 {value:'DTSHeadphoneX',key:'config.option.formatDtsHeadphoneX'},
 {value:'DTSXUltra',key:'config.option.formatDtsXUltra'}
];
const errorGuidance={
 CalibrationCompilerUnavailable:{key:'config.err.CalibrationCompilerUnavailable'},
 CalibrationCompilerProtocolError:{key:'config.err.CalibrationCompilerProtocolError'},
 CalibrationCompilerTimeout:{key:'config.err.CalibrationCompilerTimeout'},
 CalibrationCompileFailed:{key:'config.err.CalibrationCompileFailed'},
 HptfUnsupported:{field:'outputProcessing.headphoneCalibration',key:'config.err.HptfUnsupported'},
 HptfFirRequired:{field:'outputProcessing.headphoneCalibration.firFile',key:'config.err.HptfFirRequired'},
 DigestMismatch:{field:'outputProcessing.headphoneCalibration.digest',key:'config.err.DigestMismatch'},
 InvalidWave:{field:'outputProcessing.headphoneCalibration.firFile',key:'config.err.InvalidWave'},
 PiiNotAllowed:{key:'config.err.PiiNotAllowed'},
 BinauralPreviewUnavailable:{key:'config.err.BinauralPreviewUnavailable'},
 BinauralInspectFailed:{key:'config.err.BinauralInspectFailed'},
 AuditionBusy:{key:'config.err.AuditionBusy'},
 StalePreviewSession:{key:'config.err.StalePreviewSession'},
 RevisionConflict:{key:'config.err.RevisionConflict'},
 RestartRequiredForStructuralChange:{key:'config.err.RestartRequiredForStructuralChange'},
 DspReloadUnavailable:{key:'config.err.DspReloadUnavailable'},
 DspReloadFailed:{key:'config.err.DspReloadFailed'},
 DspReloadBusy:{key:'config.err.DspReloadBusy'},
 BinauralProfileReloadFailed:{key:'config.err.BinauralProfileReloadFailed'},
 BinauralSofaReadFailed:{field:'binaural.sofaFile',key:'config.err.BinauralSofaReadFailed'},
 BinauralSofaTooLarge:{field:'binaural.sofaFile',key:'config.err.BinauralSofaTooLarge'},
 BinauralSofaParseFailed:{field:'binaural.sofaFile',key:'config.err.BinauralSofaParseFailed'},
 BinauralBrirReadFailed:{field:'binaural.brirFile',key:'config.err.BinauralBrirReadFailed'},
 BinauralBrirTooLarge:{field:'binaural.brirFile',key:'config.err.BinauralBrirTooLarge'},
 BinauralBrirDecayTrimUnsupported:{field:'binaural.decayTrimS',key:'config.err.BinauralBrirDecayTrimUnsupported'},
 BinauralBrirInvalidChannels:{field:'binaural.brirFile',key:'config.err.BinauralBrirInvalidChannels'},
 BinauralBrirParseFailed:{field:'binaural.brirFile',key:'config.err.BinauralBrirParseFailed'},
 ConfigurationBusy:{key:'config.err.ConfigurationBusy'},
 InvalidJson:{field:null,key:'config.err.InvalidJson'},
 DuplicateField:{field:null,key:'config.err.DuplicateField'},
 SyntaxError:{field:null,key:'config.err.SyntaxError'},
 UnknownField:{field:null,key:'config.err.UnknownField'},
 AoipRequires48000:{field:'sampleRate',key:'config.err.AoipRequires48000'},
 WasapiRequiresLsac48000:{field:'sampleRate',key:'config.err.WasapiRequiresLsac48000'},
 InvalidBinauralConfig:{field:'binaural.mode',key:'config.err.InvalidBinauralConfig'},
 BinauralBrirRequired:{field:'binaural.brirFile',key:'config.err.BinauralBrirRequired'},
 BinauralConflictsWithLsac:{field:'lsac.enabled',key:'config.err.BinauralConflictsWithLsac'},
 BinauralRequiresStereo48000:{field:'sampleRate',key:'config.err.BinauralRequiresStereo48000'},
 BinauralRequiresStereo:{field:'outputBackend',key:'config.err.BinauralRequiresStereo'},
 InvalidBinauralSampleRate:{field:'sampleRate',key:'config.err.InvalidBinauralSampleRate'},
 BinauralSofaRequired:{field:'binaural.sofaFile',key:'config.err.BinauralSofaRequired'},
 BinauralRendererUnavailable:{field:'renderer',key:'config.err.BinauralRendererUnavailable'},
 BinauralInitializationFailed:{field:'renderer',key:'config.err.BinauralInitializationFailed'},
 AsioBinauralAbiRequired:{field:'asioDll',key:'config.err.AsioBinauralAbiRequired'},
 AsioSampleRateUnsupported:{field:'sampleRate',key:'config.err.AsioSampleRateUnsupported'},
 WasapiSampleRateUnsupported:{field:'sampleRate',key:'config.err.WasapiSampleRateUnsupported'},
 WasapiUnsupportedFormat:{field:'sampleRate',key:'config.err.WasapiUnsupportedFormat'},
 BinauralRequiresStereoDsp:{field:'outputProcessing',key:'config.err.BinauralRequiresStereoDsp'},
 ExternalTrackerUnavailable:{field:'binaural.headTracking.enabled',key:'config.err.ExternalTrackerUnavailable'},
 InvalidLoudnessProfile:{field:'outputProcessing.loudness',key:'config.err.InvalidLoudnessProfile'},
 LoudnessRequiresWasapi:{field:'outputProcessing.loudness',key:'config.err.LoudnessRequiresWasapi'},
 BinauralReloadUnavailable:{key:'config.err.BinauralReloadUnavailable'},
 InvalidWasapiPeriod:{field:'wasapi.periodFrames',key:'config.err.InvalidWasapiPeriod'},
 InvalidWasapiMode:{field:'wasapi.mode',key:'config.err.InvalidWasapiMode'},
 InvalidWasapiEndpoint:{field:'wasapi.endpointId',key:'config.err.InvalidWasapiEndpoint'},
 WasapiConfigRequired:{field:'wasapi.endpointId',key:'config.err.WasapiConfigRequired'},
 InvalidOutputBackend:{field:'outputBackend',key:'config.err.InvalidOutputBackend'},
 UnsupportedOutputLayout:{field:'outputLayout',key:'config.err.UnsupportedOutputLayout'},
 ReservedCustomLayoutNotReady:{field:'outputLayout',key:'config.err.ReservedCustomLayoutNotReady'},
 LsacRequires714Wasapi:{field:'outputLayout',key:'config.err.LsacRequires714Wasapi'},
 LsacFilterRequired:{field:'lsac.filterFile',key:'config.err.LsacFilterRequired'},
 LsacFilterInvalid:{field:'lsac.filterFile',key:'config.err.LsacFilterInvalid'},
 LsacFilterUnavailable:{field:'lsac.filterFile',key:'config.err.LsacFilterUnavailable'},
 LsacAdapterRequired:{field:'lsac.filterFile',key:'config.err.LsacAdapterRequired'},
 ConflictingLsacConfig:{field:'lsac.filterFile',key:'config.err.ConflictingLsacConfig'},
 InvalidVirtualBass:{field:'lsac.virtualBass.amount',key:'config.err.InvalidVirtualBass'},
 DuplicatePhysicalChannel:{field:'routing.physicalChannels.0',key:'config.err.DuplicatePhysicalChannel'},
 InvalidPhysicalChannel:{field:'routing.physicalChannels.0',key:'config.err.InvalidPhysicalChannel'},
 InvalidPhysicalChannelCount:{field:'routing.physicalChannels.0',key:'config.err.InvalidPhysicalChannelCount'},
 CustomRoutingRequired:{field:'channelOrder',key:'config.err.CustomRoutingRequired'},
 InvalidSourceChannelCount:{field:'channelOrder',key:'config.err.InvalidSourceChannelCount'},
 InvalidSourceChannel:{field:'channelOrder',key:'config.err.InvalidSourceChannel'},
 CustomRoutingNeedsCustomOrder:{field:'channelOrder',key:'config.err.CustomRoutingNeedsCustomOrder'},
 DvsOrderRequires714:{field:'channelOrder',key:'config.err.DvsOrderRequires714'},
 UnknownOutputOrder:{field:'channelOrder',key:'config.err.UnknownOutputOrder'},
 InvalidCalibrationChannelCount:{field:'outputProcessing.trim.0',key:'config.err.InvalidCalibrationChannelCount'},
 InvalidOutputConfig:{field:'master',key:'config.err.InvalidOutputConfig'},
 InvalidDesktopPlayback:{field:'driver',key:'config.err.InvalidDesktopPlayback'},
 InvalidDesktopPlaybackPath:{field:'bridgeDll',key:'config.err.InvalidDesktopPlaybackPath'},
 InvalidRendererMode:{field:'renderer',key:'config.err.InvalidRendererMode'},
 RoarOptionsWithLiraBackend:{field:'renderer',key:'config.err.RoarOptionsWithLiraBackend'},
 OlrOptionsWithLiraBackend:{field:'positionMapping.mode',key:'config.err.OlrOptionsWithLiraBackend'},
 InvalidPositionMapping:{field:'positionMapping.reference',key:'config.err.InvalidPositionMapping'},
 AoipConfigRequired:{field:'aoip.interfaceIp',key:'config.err.AoipConfigRequired'},
 InvalidAoipIp:{field:'aoip.interfaceIp',key:'config.err.InvalidAoipIp'},
 InvalidAoipConfig:{field:'aoip.txLatencyUs',key:'config.err.InvalidAoipConfig'},
 InvalidSourcePolicy:{field:'sourcePolicy',key:'config.err.InvalidSourcePolicy'},
 UnifiedInputRequired:{field:'sourcePolicy',key:'config.err.UnifiedInputRequired'},
 UnifiedInputRequiresRoarStreamZero:{field:'sourcePolicy',key:'config.err.UnifiedInputRequiresRoarStreamZero'},
 UnifiedInputConflictsWithDedicatedPcm:{field:'sourcePolicy',key:'config.err.UnifiedInputConflictsWithDedicatedPcm'},
 WasapiRequiresFixedSource:{field:'sourcePolicy',key:'config.err.WasapiRequiresFixedSource'},
 InvalidPcmInputEndpoint:{field:'pcmCapture.inputEndpointId',key:'config.err.InvalidPcmInputEndpoint'},
 InvalidStereoGainDb:{field:'pcmCapture.stereoGainDb',key:'config.err.InvalidStereoGainDb'},
 InvalidPaddedStereo:{field:'pcmCapture.allowPaddedStereo',key:'config.err.InvalidPaddedStereo'},
 PcmStereoGainUnavailable:{field:'pcmCapture.stereoGainDb',key:'config.err.PcmStereoGainUnavailable'},
 PcmStereoGainFailed:{field:'pcmCapture.stereoGainDb',key:'config.err.PcmStereoGainFailed'},
 PcmStereoGainRollbackFailed:{field:'pcmCapture.stereoGainDb',key:'config.err.PcmStereoGainRollbackFailed'},
 PcmInputEqualsOutput:{field:'pcmCapture.inputEndpointId',key:'config.err.PcmInputEqualsOutput'},
 PcmCaptureDisabled:{field:'pcmCapture.enabled',key:'config.err.PcmCaptureDisabled'},
 PcmOutputRequiresWasapi:{field:'outputBackend',key:'config.err.PcmOutputRequiresWasapi'},
 BrowserIdentityRequiresPcm:{field:'pcmCapture.enabled',key:'config.err.BrowserIdentityRequiresPcm'},
 UpmixRequiresUnifiedPcm714:{field:'wasapiUpmix.enabled',key:'config.err.UpmixRequiresUnifiedPcm714'},
 UpmixPathRequired:{field:'wasapiUpmix.dllPath',key:'config.err.UpmixPathRequired'},
 InvalidConfig:{field:'version',key:'config.err.InvalidConfig'},
 InvalidConfigPath:{field:null,key:'config.err.InvalidConfigPath'},
 InvalidPresetName:{field:null,key:'config.err.InvalidPresetName'},
 PresetNotFound:{field:null,key:'config.err.PresetNotFound'},
 PresetAlreadyExists:{field:null,key:'config.err.PresetAlreadyExists'},
 WriteAuthorizationRequired:{field:null,key:'config.err.WriteAuthorizationRequired'},
 SessionNotRunning:{field:null,key:'config.err.SessionNotRunning'},
 TestSignalUnavailable:{field:null,key:'config.err.TestSignalUnavailable'},
 TestSignalStopFailed:{field:null,key:'config.err.TestSignalStopFailed'},
 TestSignalBlockedByBypass:{field:'outputProcessing.bypass',key:'config.err.TestSignalBlockedByBypass'},
 InvalidTestSignalConfig:{field:null,key:'config.err.InvalidTestSignalConfig'},
 InvalidTestSignalWaveform:{field:null,key:'config.err.InvalidTestSignalWaveform'},
 InvalidTestSignalChannel:{field:null,key:'config.err.InvalidTestSignalChannel'},
 InvalidTestSignalFrequency:{field:null,key:'config.err.InvalidTestSignalFrequency'},
 InvalidTestSignalLevel:{field:null,key:'config.err.InvalidTestSignalLevel'}
};
function shortRev(rev){return rev?String(rev).slice(0,8):'';}
function reloadErrorText(code){
 const key=errorGuidance[code]?.key;
 return key?t(key):code;
}
function profileRollbackText(reloadError){
 const cause=reloadError&&errorGuidance[reloadError]?.key?reloadErrorText(reloadError):null;
 return cause
  ?t('config.err.BinauralProfileReloadFailedWithCause',{cause})
  :t('config.err.BinauralProfileReloadFailed');
}
function clearPendingUndo(){
 if(!pendingUndo)return;
 if(pendingUndo.dismissOnEdit){message('');return;}
 pendingUndo=null;
 syncUndoButton();
}
function syncUndoButton(){
 const btn=$('undoAction');
 if(!btn)return;
 if(pendingUndo&&pendingUndo.generation===editGeneration){
  btn.hidden=false;
  btn.textContent=pendingUndo.label||t('config.actions.undo');
  btn.onclick=()=>{
   const action=pendingUndo;
   if(!action||action.generation!==editGeneration){
    clearPendingUndo();
    return;
   }
   pendingUndo=null;
   syncUndoButton();
   action.restore();
  };
 }else{
  pendingUndo=null;
  btn.hidden=true;
  btn.onclick=null;
 }
}
function feedbackSlotForScope(scope){
 if(scope==='preset')return $('presetFeedback');
 if(scope==='eq')return eqFeedbackEl??$('eqFeedback');
 return null;
}
function clearScopedFeedback(scope='all'){
 const scopes=scope==='all'?['preset','eq']:[scope];
 for(const item of scopes){
  const slot=feedbackSlotForScope(item);
  if(!slot)continue;
  slot.textContent='';
  if(slot.dataset)slot.dataset.tone='';
 }
}
function message(text,error=false,options={}){
 const result=$('result');
 if(result){
  result.textContent=text;
  result.dataset.loaded=String(id==='playback'&&text===t('config.result.loaded'));
  result.dataset.error=String(error);
  result.dataset.tone=options?.tone??'';
 }
 pendingUndo=options?.undo?{...options.undo,generation:editGeneration}:null;
 syncUndoButton();
 const scope=options?.scope??'global';
 if(scope==='preset'||scope==='eq'){
  const slot=feedbackSlotForScope(scope);
  if(slot){
   slot.textContent=text;
   if(slot.dataset){
    const tone=options?.tone??(text?(error?'error':'live'):'');
    slot.dataset.tone=tone;
   }
  }
 }
}
function markDirty(){editGeneration++;dirty=true;clearPendingUndo();$('dirtyState').dataset.tone='dirty';announceStatus($('dirtyState'),'config.dirty.unsaved');updateActionButtons();}
async function api(path,options={}){
 let response;
 try{
  response=await fetch('/api/web/'+path,{cache:'no-store',...options});
 }catch(cause){
  const error=Error(t('config.error.hostOffline'));
  error.code='WebApiHostOffline';
  error.offline=true;
  error.cause=cause;
  throw error;
 }
 const contentType=response.headers?.get?.('content-type')??null;
 const isJson=contentType===null?true:/\bjson\b/i.test(contentType);
 if(!response.ok){
  let data=null;
  if(isJson){
   try{data=await response.json();}catch{data=null;}
  }
  if(data&&typeof data==='object'&&data.error){
   const error=Error(data.error);
   error.status=response.status;error.code=data.error;error.field=data.field??null;error.expected=data.expected??null;
   error.dspReloadError=typeof data.dspReloadError==='string'?data.dspReloadError:null;
   error.fault=data.fault??null;error.faultDetail=data.faultDetail??null;
   error.body=data;
   throw error;
  }
  const error=Error(isJson?`HTTP ${response.status}`:t('config.error.hostApiUnavailable'));
  error.status=response.status;
  error.code=isJson?'HttpError':'WebApiHostOffline';
  error.offline=!isJson||response.status===502||response.status===503||response.status===504;
  error.body=data;
  throw error;
 }
 if(!isJson){
  const error=Error(t('config.error.hostApiUnavailable'));
  error.status=response.status;
  error.code='WebApiHostOffline';
  error.offline=true;
  throw error;
 }
 try{
  const data=await response.json();
  // The parsed response may already have rounded a number. Check the file
  // text independently before handing the configuration to the form.
  if((path.startsWith('config/')||path==='dsp/apply'||path.startsWith('presets/'))&&data&&typeof data==='object'&&data.config&&typeof data.raw==='string'){
   try{parseConfigJson(data.raw);}
   catch(error){return {...data,config:null,repairError:error.message,repairErrorCode:error.code??'LossyNumber'};}
  }
  return data;
 }catch(cause){
  const error=Error(t('config.error.invalidResponse'));
  error.status=response.status;
  error.code='InvalidResponse';
  error.offline=true;
  error.cause=cause;
  throw error;
 }
}
async function refreshWriteToken(){
 if(tokenRefreshPromise)return tokenRefreshPromise;
 tokenRefreshPromise=(async()=>{
  const bootstrapData=await api('bootstrap');
  if(bootstrapData&&typeof bootstrapData.token==='string'&&bootstrapData.token){
   token=bootstrapData.token;
  }
  return token;
 })();
 try{
  return await tokenRefreshPromise;
 }finally{
  tokenRefreshPromise=null;
 }
}
async function runAuthorizedRequest(send){
 try{
  return await send();
 }catch(error){
  if(error?.status===403&&error?.code==='WriteAuthorizationRequired'){
   try{
    await refreshWriteToken();
   }catch(refreshError){
    throw refreshError?.offline?refreshError:error;
   }
   return await send();
  }
  throw error;
 }
}
function createBinauralClient(){
 return new SofaLibraryClient({getToken:()=>token,onUnauthorized:refreshWriteToken});
}
function getBinauralClient(){
 return binauralClient??=createBinauralClient();
}
function loadBinauralLibraries(force=false){
 if(force||!binauralLibrariesPromise){
  const client=getBinauralClient();
  binauralLibrariesPromise=client.libraries().catch(error=>{binauralLibrariesPromise=null;throw error;});
 }
 return binauralLibrariesPromise;
}
async function ensureAuthorizedWrite(path,options={}){
 return runAuthorizedRequest(()=>{
  const headers={'Content-Type':'application/json',...(options.headers??{}),'X-NSP-Token':token};
  const requestPath=path.startsWith('/api/web/')?path.slice('/api/web/'.length):path;
  return api(requestPath,{...options,headers});
 });
}
async function ensureAuthorizedGet(path){
 return runAuthorizedRequest(()=>api(path,{headers:{'X-NSP-Token':token}}));
}
function stopTestSignalCountdown(){
 if(testSignalCountdownTimer!=null){
  clearInterval(testSignalCountdownTimer);
  testSignalCountdownTimer=null;
 }
}
function clearTestSignalState(){
 testSignal.active=false;
 testSignal.channel=null;
 testSignal.remainingSeconds=0;
 testSignal.expiresAtMs=0;
 testSignal.stopPending=false;
 testSignal.stopFailed=false;
 testSignal.needsReconcile=false;
 stopTestSignalCountdown();
}
function startTestSignalCountdown(){
 stopTestSignalCountdown();
 if(!testSignal.active||typeof setInterval!=='function')return;
 testSignalCountdownTimer=setInterval(()=>{
  if(!testSignal.active){stopTestSignalCountdown();return;}
  const left=Math.max(0,Math.ceil((testSignal.expiresAtMs-Date.now())/1000));
  testSignal.remainingSeconds=left;
  if(left===0){
   stopTestSignalCountdown();
   if(testSignal.stopFailed||testSignal.stopPending||testSignal.needsReconcile){
    testSignal.needsReconcile=true;
    void reconcileTestSignalStatus();
   }else{
    clearTestSignalState();
   }
  }
  updateTestSignalUi();
 },1000);
 testSignalCountdownTimer?.unref?.();
}
function applyTestSignalServerState(data){
 if(!data||typeof data!=='object')return;
 const running=Boolean(data.running??sessionRunning);
 const active=Boolean(data.active)&&running;
 const stopPending=Boolean(data.stopPending)&&running;
 const serverError=typeof data.error==='string'&&data.error.length>0?data.error:null;
 const hadStopFailure=testSignal.stopFailed;
 testSignal.stopPending=stopPending;
 testSignal.active=active;
 if(active){
  const failedApply=Boolean(serverError);
  if(failedApply)testSignal.stopFailed=true;
  testSignal.needsReconcile=stopPending||failedApply;
  if(typeof data.waveform==='string'&&['pink','white','sine'].includes(data.waveform))testSignal.waveform=data.waveform;
  if(Number.isInteger(data.channel)&&data.channel>=0)testSignal.channel=data.channel;
  const {freqInput,levelInput}=testSignalUi;
  if(Number.isFinite(data.frequencyHz)&&data.frequencyHz>=TEST_SIGNAL_MIN_FREQ&&data.frequencyHz<=TEST_SIGNAL_MAX_FREQ){
   testSignal.frequencyHz=data.frequencyHz;
   if(freqInput&&freqInput!==document.activeElement)setNumberText(freqInput,testSignal.frequencyHz);
  }
  if(Number.isFinite(data.levelDbfs)&&data.levelDbfs>=TEST_SIGNAL_MIN_LEVEL&&data.levelDbfs<=TEST_SIGNAL_MAX_LEVEL){
   testSignal.levelDbfs=data.levelDbfs;
   if(levelInput&&levelInput!==document.activeElement)setNumberText(levelInput,testLevelText(testSignal.levelDbfs));
  }
  const rem=Number.isFinite(Number(data.remainingSeconds))?Math.max(0,Math.round(Number(data.remainingSeconds))):TEST_SIGNAL_LEASE_SECONDS;
  testSignal.remainingSeconds=rem;
  testSignal.expiresAtMs=Date.now()+rem*1000;
  startTestSignalCountdown();
  if(failedApply&&!hadStopFailure){
   applyValidationError({code:'TestSignalStopFailed'});
  }
 }else if(stopPending){
  testSignal.needsReconcile=true;
  stopTestSignalCountdown();
 }else{
  clearTestSignalState();
 }
 updateTestSignalUi();
}
async function reconcileTestSignalStatus(){
 const context=writeContext(),request=++testSignalRequest;
 try{
  const tsStatus=await ensureAuthorizedGet('test-signal/status');
  if(request!==testSignalRequest||!currentWrite(context))return false;
  applyTestSignalServerState(tsStatus);
  return true;
 }catch{
  return false;
 }
}
const testLevelText=value=>Number.isInteger(value)?value.toFixed(1):String(value);
function activeTestChannelLabel(){
 if(!testSignal.active||testSignal.channel==null)return '';
 const labels=working&&id==='playback'?deviceChannels(working):[];
 return labels[testSignal.channel]??`Ch ${testSignal.channel+1}`;
}
function isActiveDspBypassed(){
 if(id!=='playback')return false;
 const activeCfg=activePlaybackBaseline??working;
 return Boolean(activeCfg?.outputProcessing?.bypass);
}
function activeTestChannelSilenceReason(){
 if(!testSignal.active||testSignal.channel==null||id!=='playback'||isActiveDspBypassed())return null;
 const ch=testSignal.channel;
 if(soloChannels.size>0)return soloChannels.has(ch)?null:'solo';
 const activeCfg=activePlaybackBaseline??working;
 if(!activeCfg)return null;
 const prefix=activeCfg.lsac?.enabled?'lsac':'outputProcessing';
 return Boolean(getPath(activeCfg,`${prefix}.mute.${ch}`))?'mute':null;
}
function updateTestSignalUi(){
 const sessionReady=Boolean(sessionRunning&&hostConnected&&id==='playback');
 const dspBypassed=isActiveDspBypassed();
 const unconfirmed=testSignal.stopPending||testSignal.stopFailed||testSignal.needsReconcile;
 const canRun=sessionReady&&!dspBypassed&&!unconfirmed;
 syncToggleGroup(testSignalUi.waveButtons,btn=>btn.dataset.testWaveform===testSignal.waveform);
 for(const control of [...testSignalUi.waveButtons,testSignalUi.freqInput,testSignalUi.levelInput]){
  if(control)control.disabled=!hostConnected||testSignal.busy||unconfirmed;
 }
 if(testSignalUi.freqWrap)testSignalUi.freqWrap.hidden=testSignal.waveform!=='sine';
 if(testSignalUi.indicator){
  testSignalUi.indicator.dataset.active=String(testSignal.active);
  testSignalUi.indicator.dataset.pending=String(unconfirmed);
 }
 if(testSignalUi.indicatorLabel){
  const label=unconfirmed?t('config.testSignal.stoppingLabel'):testSignal.active
   ?t('config.testSignal.activeLabel',{channel:activeTestChannelLabel()})
   :t('config.testSignal.idleLabel');
  if(testSignalUi.indicatorLabel.textContent!==label)testSignalUi.indicatorLabel.textContent=label;
 }
 if(testSignalUi.countdownEl){
  testSignalUi.countdownEl.hidden=!testSignal.active||unconfirmed;
  if(testSignal.active){
   testSignalUi.countdownEl.textContent=t('config.testSignal.countdown',{seconds:testSignal.remainingSeconds});
  }
 }
 if(testSignalUi.stopBtn){
  testSignalUi.stopBtn.disabled=!hostConnected||!(testSignal.active||unconfirmed)||testSignal.busy;
 }
 if(testSignalUi.hintEl){
  let hint='';
  if(!sessionReady){
   hint=t('config.testSignal.sessionRequiredHint');
  }else if(dspBypassed){
   hint=t((testSignal.active||unconfirmed)?'config.testSignal.bypassStoppingHint':'config.testSignal.bypassBlockedHint');
  }else{
   const silenceReason=activeTestChannelSilenceReason();
   if(silenceReason==='solo'){
    hint=t('config.testSignal.silencedBySoloHint',{channel:activeTestChannelLabel()});
   }else if(silenceReason==='mute'){
    hint=t('config.testSignal.silencedByMuteHint',{channel:activeTestChannelLabel()});
   }
  }
  testSignalUi.hintEl.hidden=!hint;
  if(testSignalUi.hintEl.textContent!==hint)testSignalUi.hintEl.textContent=hint;
 }
 for(const binding of testSignalUi.rowBindings){
  const chIndex=binding.getChannel();
  const isRowActive=testSignal.active&&testSignal.channel===chIndex;
  const label=binding.getLabel();
  binding.button.disabled=!hostConnected||(!isRowActive&&!canRun)||testSignal.busy;
  if(binding.active===isRowActive&&binding.label===label&&binding.button.dataset.testChannel===String(chIndex))continue;
  binding.active=isRowActive;
  binding.label=label;
  binding.button.dataset.testChannel=String(chIndex);
  binding.caption.textContent=t(isRowActive?'config.testSignal.stop':'config.testSignal.test');
  binding.glyph.setAttribute('d',isRowActive?'M3 3H13V13H3Z':'M2 6H4.5L8 3V13L4.5 10H2Z M11 5Q14 8 11 11');
  binding.button.setAttribute('aria-pressed',String(isRowActive));
  binding.button.setAttribute('aria-label',t(isRowActive?'config.testSignal.stopChannelAria':'config.testSignal.testChannelAria',{channel:label}));
  if(binding.row?.dataset){
   if(isRowActive)binding.row.dataset.testing='true';
   else delete binding.row.dataset.testing;
  }
 }
}
async function startTestSignal(channelIndex,{silent=false}={}){
 if(!hostConnected||!sessionRunning||isActiveDspBypassed()||testSignal.busy||testSignal.stopPending||testSignal.stopFailed||testSignal.needsReconcile){
  updateTestSignalUi();return;
 }
 // Lease refreshes must never play uncommitted keystrokes or drag previews.
 const {levelDbfs:level,frequencyHz:freq}=testSignal;
 if(!Number.isFinite(level)||level<TEST_SIGNAL_MIN_LEVEL||level>TEST_SIGNAL_MAX_LEVEL){message(t('config.err.InvalidTestSignalLevel'),true);return;}
 if(!Number.isFinite(freq)||freq<TEST_SIGNAL_MIN_FREQ||freq>TEST_SIGNAL_MAX_FREQ){message(t('config.err.InvalidTestSignalFrequency'),true);return;}
 const context=writeContext(),request=++testSignalRequest;
 testSignal.busy=true;
 updateTestSignalUi();
 try{
  const payload={
   waveform:testSignal.waveform,
   channel:channelIndex,
   frequencyHz:testSignal.frequencyHz,
   levelDbfs:testSignal.levelDbfs
  };
  const reply=await ensureAuthorizedWrite('test-signal/start',{method:'POST',body:JSON.stringify(payload)});
  if(!acceptTestCommand(request,context))return;
  testSignal.stopPending=false;
  testSignal.stopFailed=false;
  testSignal.needsReconcile=false;
  testSignal.lastLeaseRefreshMs=Date.now();
  applyTestSignalServerState({...reply,running:true,active:reply.active??true,channel:reply.channel??channelIndex});
  if(!firstRunTestedSession){firstRunTestedSession=true;renderFirstRunSetup();}
 }catch(error){
  if(!acceptTestCommand(request,context))return;
  if(!silent)applyValidationError(error);
  if(error?.code==='SessionNotRunning'){
   clearTestSignalState();
  }else if(error?.code==='TestSignalBlockedByBypass'||error?.offline||(typeof error?.status==='number'&&error.status>=500)){
   testSignal.needsReconcile=true;
   await reconcileTestSignalStatus();
  }
 }finally{
  testSignal.busy=false;
  updateTestSignalUi();
 }
}
function acceptTestCommand(request,context){
 if(request===testSignalRequest&&currentWrite(context))return true;
 // A routing change makes the old ACK ambiguous. Keep Stop available and
 // ask the current session instead of claiming that playback has ended.
 testSignal.needsReconcile=true;
 schedulePoll(250);
 return false;
}
async function stopTestSignal({silent=false}={}){
 if(!hostConnected||testSignal.busy)return;
 const context=writeContext(),request=++testSignalRequest;
 testSignal.busy=true;
 updateTestSignalUi();
 try{
  const reply=await ensureAuthorizedWrite('test-signal/stop',{method:'POST',body:'{}'});
  if(!acceptTestCommand(request,context))return;
  const stopPending=Boolean(reply&&typeof reply==='object'&&reply.stopPending&&reply.running!==false);
  const confirmedSilent=Boolean(reply&&typeof reply==='object'&&!stopPending&&(reply.active===false||reply.running===false));
  if(confirmedSilent){
   applyTestSignalServerState(reply);
  }else if(stopPending&&!reply.error){
   testSignal.stopPending=true;
   testSignal.needsReconcile=true;
   applyTestSignalServerState(reply);
   schedulePoll(250);
  }else{
   testSignal.stopFailed=true;
   testSignal.needsReconcile=true;
   applyTestSignalServerState(reply);
   if(!silent)applyValidationError({code:'TestSignalStopFailed'});
  }
 }catch(error){
  if(!acceptTestCommand(request,context))return;
  if(error?.code==='SessionNotRunning'){
   clearTestSignalState();
  }else{
   testSignal.stopFailed=true;
   testSignal.needsReconcile=true;
   if(!silent)applyValidationError(error);
   await reconcileTestSignalStatus();
  }
 }finally{
  testSignal.busy=false;
  updateTestSignalUi();
 }
}
function renderTestSignalToolbar(container){
 testSignalUi={waveButtons:[],freqWrap:null,freqInput:null,levelInput:null,indicator:null,indicatorLabel:null,countdownEl:null,stopBtn:null,hintEl:null,rowBindings:[]};
 const bar=document.createElement('div');
 bar.className='test-signal-toolbar';
 const parameters=document.createElement('div');
 parameters.className='test-signal-parameters';
 parameters.setAttribute('role','group');
 parameters.setAttribute('aria-label',t('config.testSignal.toolbarAria'));

 const waveGroup=document.createElement('div');
 waveGroup.className='test-signal-group';
 const waveLabel=document.createElement('span');
 waveLabel.className='test-signal-label';
 waveLabel.textContent=t('config.testSignal.label');
 const seg=document.createElement('div');
 seg.className='test-signal-segmented segmented';
 seg.setAttribute('role','group');
 seg.setAttribute('aria-label',t('config.testSignal.waveformAria'));
 for(const [value,key] of [['pink','config.testSignal.pink'],['white','config.testSignal.white'],['sine','config.testSignal.sine']]){
  const btn=document.createElement('button');
  btn.type='button';
  btn.className='test-signal-wave-btn';
  btn.dataset.value=value;
  btn.dataset.testWaveform=value;
  btn.textContent=t(key);
  btn.setAttribute('aria-pressed',String(testSignal.waveform===value));
  btn.onclick=()=>{
   if(btn.disabled||testSignal.waveform===value)return;
   testSignal.waveform=value;
   updateTestSignalUi();
   if(testSignal.active&&testSignal.channel!=null&&sessionRunning){
    return startTestSignal(testSignal.channel);
   }
  };
  testSignalUi.waveButtons.push(btn);
  seg.append(btn);
 }
 waveGroup.append(waveLabel,seg);

 const freqWrap=document.createElement('div');
 freqWrap.className='test-signal-group test-signal-freq';
 freqWrap.hidden=testSignal.waveform!=='sine';
 const freqLabel=document.createElement('label');
 freqLabel.className='test-signal-label';
 freqLabel.htmlFor='testSignalFreq';
 freqLabel.textContent=t('config.testSignal.frequency');
 const freqBox=document.createElement('div');
 freqBox.className='test-signal-input-box';
 const freqInput=document.createElement('input');
 freqInput.id='testSignalFreq';
 setNumberText(freqInput,testSignal.frequencyHz);
 bindNumber(freqInput,{
  spec:{min:TEST_SIGNAL_MIN_FREQ,max:TEST_SIGNAL_MAX_FREQ,step:10,fine:1,reset:TEST_SIGNAL_DEFAULT_FREQ,unit:'Hz'},
  identity:()=>numberContext(freqInput),raw:()=>testSignal.frequencyHz,
  commit(value){
   testSignal.frequencyHz=value;
   if(testSignal.active&&testSignal.waveform==='sine'&&testSignal.channel!=null&&sessionRunning){
    return startTestSignal(testSignal.channel);
   }
  }
 });
 const freqUnit=document.createElement('span');
 freqUnit.className='test-signal-unit';
 freqUnit.textContent=t('config.testSignal.frequencyUnit');
 freqBox.append(freqInput,freqUnit);
 freqWrap.append(freqLabel,freqBox);
 testSignalUi.freqWrap=freqWrap;
 testSignalUi.freqInput=freqInput;

 const levelGroup=document.createElement('div');
 levelGroup.className='test-signal-group test-signal-level';
 const levelLabel=document.createElement('label');
 levelLabel.className='test-signal-label';
 levelLabel.htmlFor='testSignalLevel';
 levelLabel.textContent=t('config.testSignal.level');
 const levelBox=document.createElement('div');
 levelBox.className='test-signal-input-box';
 const levelInput=document.createElement('input');
 levelInput.id='testSignalLevel';
 setNumberText(levelInput,testLevelText(testSignal.levelDbfs));
 bindNumber(levelInput,{
  spec:{min:TEST_SIGNAL_MIN_LEVEL,max:TEST_SIGNAL_MAX_LEVEL,step:0.25,fine:0.05,reset:TEST_SIGNAL_DEFAULT_LEVEL,unit:'dBFS'},
  identity:()=>numberContext(levelInput),raw:()=>testSignal.levelDbfs,
  commit(value){
   testSignal.levelDbfs=value;
   setNumberText(levelInput,testLevelText(value));
   if(testSignal.active&&testSignal.channel!=null&&sessionRunning){
    return startTestSignal(testSignal.channel);
   }
  }
 });
 const levelUnit=document.createElement('span');
 levelUnit.className='test-signal-unit';
 levelUnit.textContent=t('config.testSignal.levelUnit');
 levelBox.append(levelInput,levelUnit);
 const ceilingNote=document.createElement('span');
 ceilingNote.className='test-signal-ceiling';
 ceilingNote.id='testSignalCeiling';
 ceilingNote.textContent=t('config.testSignal.safetyCeiling');
 levelInput.setAttribute('aria-describedby',ceilingNote.id);
 levelGroup.append(levelLabel,levelBox,ceilingNote);
 testSignalUi.levelInput=levelInput;

 const statusArea=document.createElement('div');
 statusArea.className='test-signal-status-area';
 const indicator=document.createElement('div');
 indicator.className='test-signal-indicator';
 indicator.id='testSignalIndicator';
 const dot=document.createElement('span');
 dot.className='test-signal-dot';
 dot.setAttribute('aria-hidden','true');
 const indLabel=document.createElement('span');
 indLabel.id='testSignalActiveLabel';
 indLabel.setAttribute('role','status');
 indLabel.setAttribute('aria-live','polite');
 const countdown=document.createElement('span');
 countdown.className='test-signal-countdown';
 countdown.id='testSignalCountdown';
 countdown.setAttribute('role','timer');
 countdown.setAttribute('aria-live','off');
 indicator.append(dot,indLabel,countdown);
 const stopBtn=document.createElement('button');
 stopBtn.type='button';
 stopBtn.id='testSignalStopBtn';
 stopBtn.className='test-signal-stop-btn';
 stopBtn.textContent=t('config.testSignal.stop');
 stopBtn.setAttribute('aria-describedby',indLabel.id);
 const stopIcon=svgEl('svg',{viewBox:'0 0 16 16',width:16,height:16,'aria-hidden':'true',fill:'none',stroke:'currentColor','stroke-width':1.75,'stroke-linecap':'round'});
 stopIcon.append(svgEl('rect',{x:3,y:3,width:10,height:10,rx:1}));
 stopBtn.append(stopIcon);
 stopBtn.onclick=()=>{if(!stopBtn.disabled)return stopTestSignal();};
 statusArea.append(indicator,stopBtn);
 testSignalUi.indicator=indicator;
 testSignalUi.indicatorLabel=indLabel;
 testSignalUi.countdownEl=countdown;
 testSignalUi.stopBtn=stopBtn;

 parameters.append(waveGroup,freqWrap,levelGroup);
 bar.append(parameters,statusArea);
 const hint=document.createElement('p');
 hint.className='test-signal-hint';
 hint.id='testSignalSessionHint';
 hint.setAttribute('role','status');
 testSignalUi.hintEl=hint;
 container.append(bar,hint);
}
function createRowTestCell(row,getChannel,getLabel){
 const td=document.createElement('td');
 td.className='test-col-cell';
 const btn=document.createElement('button');
 btn.type='button';
 btn.className='row-test-btn';
 const icon=svgEl('svg',{viewBox:'0 0 16 16',width:16,height:16,'aria-hidden':'true',fill:'none',stroke:'currentColor','stroke-width':1.75,'stroke-linecap':'round','stroke-linejoin':'round'});
 const glyph=svgEl('path');
 const caption=document.createElement('span');
 icon.append(glyph);
 btn.append(icon,caption);
 btn.setAttribute('aria-describedby','testSignalSessionHint testSignalCeiling');
 btn.onclick=()=>{
  if(btn.disabled)return;
  const chIndex=getChannel();
  if(testSignal.active&&testSignal.channel===chIndex)return stopTestSignal();
  return startTestSignal(chIndex);
 };
 td.append(btn);
 testSignalUi.rowBindings.push({row,button:btn,caption,glyph,getChannel,getLabel});
 return td;
}
function syncHostConnectionUi(){
 const ready=Boolean(loaded);
 const tabs=$('configTabs')??document.querySelector?.('.config-tabs');
 if(tabs)tabs.hidden=!ready;
 const editor=$('configEditor')??document.querySelector?.('.config-editor');
 if(editor?.dataset){
  if(ready)delete editor.dataset.offline;
  else editor.dataset.offline='true';
 }
 const editorHeader=$('editorHeader')??document.querySelector?.('.editor-header');
 if(editorHeader)editorHeader.hidden=!ready;
 if($('fileInfo'))$('fileInfo').hidden=!ready;
 if($('revisionInfo'))$('revisionInfo').hidden=!ready;
 const actions=$('configActions')??document.querySelector?.('#configForm .config-actions');
 if(actions)actions.hidden=!ready;
 const fullJson=$('fullJsonDetails');
 if(fullJson){
  fullJson.hidden=!ready;
  if(!ready)fullJson.open=false;
 }
 const presetBar=$('presetBar');
 if(presetBar&&!ready)presetBar.hidden=true;
 const runtimeRawDetails=$('runtimeRawDetails');
 if(runtimeRawDetails){
  const hasRuntimePayload=Boolean(hostConnected&&lastStatus);
  runtimeRawDetails.hidden=!hasRuntimePayload;
  if(!hasRuntimePayload)runtimeRawDetails.open=false;
 }
 const reconnectBanner=$('reconnectBanner');
 if(reconnectBanner){
  const showBanner=Boolean(ready&&!hostConnected);
  reconnectBanner.hidden=!showBanner;
  if(showBanner)updateReconnectBannerUi();
 }
 if($('playbackTab'))$('playbackTab').disabled=!ready||!hostConnected||loading;
 if($('backendTab'))$('backendTab').disabled=!ready||!hostConnected||loading;
 if($('toJson'))$('toJson').disabled=!ready||!working;
 if($('fromJson'))$('fromJson').disabled=!ready;
 if($('rawConfig'))$('rawConfig').disabled=!ready;
}
function isAriaInvalid(node){
 if(!node)return false;
 if(typeof node.getAttribute==='function')return node.getAttribute('aria-invalid')==='true';
 return node.attrs?.['aria-invalid']==='true';
}
function formatEqValidationMessage(detail,fallbackText=''){
 const info=parseEqFieldPath(detail?.field);
 if(!info)return null;
 if(info.kind==='preamp'){
  if(detail?.eqOutOfRange||detail?.code==='InvalidOutputConfig')return t('config.eq.err.preampRange');
  return t('config.eq.err.preampInvalid',{reason:detail?.message||fallbackText});
 }
 const scope=scopeDisplayLabel(info.scope);
 if(info.kind==='scope'){
  return t('config.eq.err.bandCount',{scope});
 }
 const band=info.index+1;
 if(info.prop==='type')return t('config.eq.err.bandType',{scope,band});
 if(detail?.eqOutOfRange||detail?.code==='InvalidOutputConfig'){
  if(info.prop==='frequencyHz')return t('config.eq.err.bandFreqRange',{scope,band});
  if(info.prop==='gainDb')return t('config.eq.err.bandGainRange',{scope,band});
  if(info.prop==='q')return t('config.eq.err.bandQRange',{scope,band});
 }
 const paramKey=info.prop==='frequencyHz'?'config.eq.colFreq':info.prop==='gainDb'?'config.eq.colGain':'config.eq.colQ';
 return t('config.eq.err.bandInvalid',{scope,band,param:t(paramKey),reason:detail?.message||fallbackText});
}
function findInput(path){if(!path)return null;return Array.from($('fields').querySelectorAll('[data-path]')).find(item=>item.dataset.path===path)??Array.from($('fields').querySelectorAll('input')).concat(Array.from($('fields').querySelectorAll('select'))).find(item=>item.dataset?.eqField===path||item.dataset?.convField===path)??null;}
function fieldErrorId(path){return path?'err-'+String(path).replace(/[^a-zA-Z0-9_-]/g,'-'):'';}
function clearFieldError(input){
 if(!input)return;
 const errId=fieldErrorId(input.dataset?.path||input.dataset?.eqField||input.dataset?.convField||'');
 input.removeAttribute?.('aria-invalid');
 if(input.attrs)delete input.attrs['aria-invalid'];
 if(errId)removeDescribedBy(input,errId);
 if(input.dataset?.eqField){
  if(input.parentElement?.dataset)delete input.parentElement.dataset.invalid;
  eqController?.clearEqErrorForInput?.(input);
  return;
 }
 const row=input.parentElement;
 if(row){
  if(row.dataset)delete row.dataset.invalid;
  const sel=row.querySelector?.('select');
  if(sel&&sel!==input){
   sel.removeAttribute?.('aria-invalid');
   if(sel.attrs)delete sel.attrs['aria-invalid'];
   if(errId)removeDescribedBy(sel,errId);
  }
  const convErr=input.dataset?.convField?(row.querySelector?.('.conv-field-error')??Array.from(row.children??[]).find(c=>c.className==='conv-field-error')):null;
  if(convErr){
   convErr.textContent='';
   convErr.hidden=true;
   if(convErr.id&&convErr.id!==errId)removeDescribedBy(input,convErr.id);
  }
  const existing=row.querySelector?.('.field-error')??Array.from(row.children??[]).find(c=>c.className==='field-error');
  if(existing){
   if(existing.id&&existing.id!==errId){
    removeDescribedBy(input,existing.id);
    if(sel&&sel!==input)removeDescribedBy(sel,existing.id);
   }
   if(typeof existing.remove==='function')existing.remove();
   else if(Array.isArray(row.children))row.children=row.children.filter(c=>c!==existing);
  }
 }
}
function eqFieldInputs(){return Array.from($('fields').querySelectorAll('input')).filter(item=>Boolean(item.dataset?.eqField));}
function convFieldInputs(){return Array.from($('fields').querySelectorAll('input')).filter(item=>Boolean(item.dataset?.convField));}
function eqFieldControls(){return Array.from($('fields').querySelectorAll('input')).concat(Array.from($('fields').querySelectorAll('select'))).filter(item=>Boolean(item.dataset?.eqField));}
function clearFieldErrors(){
 for(const input of Array.from($('fields').querySelectorAll('[data-path]')))clearFieldError(input);
 for(const input of eqFieldControls())clearFieldError(input);
 for(const input of convFieldInputs())clearFieldError(input);
 eqController?.clearAllEqErrors?.();
 eqController?.syncScopeErrorIndicators?.();
}
function expandAncestors(node){
 let cur=node?.parentElement;
 while(cur){
  const tag=(cur.tagName||cur.tag||'').toLowerCase();
  if(tag==='details'){
   cur.open=true;
   if(cur.dataset?.section)openDisclosures.add(cur.dataset.section);
  }
  cur=cur.parentElement;
 }
}
const trackerLabels={
 enabled:['config.tracking.enabled','config.err.tracking.enabled'],
 source:['config.tracking.source','config.err.tracking.source'],
 port:['config.tracking.port','config.err.tracking.port'],
 oscPath:['config.tracking.oscPath','config.err.tracking.oscPath'],
 invertAxes:['config.tracking.invertAxes','config.err.tracking.invertAxes'],
 serialPort:['config.tracking.serialPort','config.err.tracking.serialPort'],
 midiDevice:['config.tracking.midiDevice','config.err.tracking.midiDevice'],
};
function applyValidationError(detail,options={}){
 clearFieldErrors();
 const code=detail?.code??detail?.message??'InvalidConfig';
 const reloadCode=code==='BinauralProfileReloadFailed'&&typeof detail?.dspReloadError==='string'?detail.dspReloadError:null;
 const reloadGuide=reloadCode?errorGuidance[reloadCode]:null;
 const guide=errorGuidance[code];
 const migratedFilter=detail?.field==='notebookFilterFile'&&guide?.field==='lsac.filterFile'&&findInput('lsac.filterFile');
 const targetPath=migratedFilter?'lsac.filterFile':detail?.field??reloadGuide?.field??guide?.field??null;
 const suffix=targetPath==='binaural.sofaFile'?'.sofa':targetPath==='binaural.brirFile'?t('config.binaural.roomExtensions'):null;
 let baseText=code==='BinauralProfileReloadFailed'
  ?profileRollbackText(reloadCode)
  :code==='InvalidDesktopPlaybackPath'&&suffix?t('config.err.binauralPath',{suffix}):guide?t(guide.key):(detail?.message||code);
 if(code==='BinauralProfileReloadFailed'&&reloadCode&&sessionRunning){
  dspReloadError=reloadCode;
  updateSyncStatus();
 }
 if(code==='InvalidBinauralConfig'){
  if(targetPath==='binaural.decoder')baseText=t('config.err.binauralDecoder');
  if(targetPath==='binaural.nearFieldDvf')baseText=t('config.err.binauralDvf');
  if(targetPath==='binaural.decayTrimS')baseText=t('config.err.binauralDecayTrim');
  if(targetPath==='binaural.drrFrontProtectDb')baseText=t('config.err.binauralDrrFrontProtect');
  if(targetPath==='binaural.drrFrComp')baseText=t('config.err.binauralDrrFrComp');
  if(targetPath==='binaural.preferenceTiltDbPerOct')baseText=t('config.err.binauralPreferenceTilt');
  if(targetPath==='binaural.roomDimsM'||targetPath?.startsWith('binaural.roomDimsM.'))baseText=t('config.err.binauralRoomDims');
  if(targetPath?.startsWith('binaural.headTracking.')){
   const key=targetPath.split('.').at(-1);
   if(Object.hasOwn(trackerLabels,key))baseText=t(trackerLabels[key][1]);
  }
 }
 const expectedText=detail?.expected?t('config.error.expectedSuffix',{expected:detail.expected}):'';
 const eqInfo=code==='BinauralRequiresStereoDsp'?null:parseEqFieldPath(targetPath);
 const eqText=eqInfo?formatEqValidationMessage({...detail,code,field:targetPath},baseText):null;
 const fullText=eqText??(guide?baseText:baseText+expectedText);
 message(fullText,true,options);
 const disabledGain=['pcmCapture.stereoGainDb','pcmCapture.allowPaddedStereo'].includes(targetPath)&&findInput(targetPath)?.disabled;
 const roomDimsTarget=targetPath==='binaural.roomDimsM'?findInput('binaural.roomDimsM.0'):null;
 const jsonOnly=disabledGain||code==='BinauralRequiresStereoDsp'||(!findInput(targetPath)&&!roomDimsTarget&&/^(?:binaural(?:\.|$)|lsac\.|notebookFilterFile|notebookVirtualBass|outputProcessing\.loudness|outputLayout$)/.test(targetPath));
 if(code==='InvalidJson'||code==='DuplicateField'||code==='SyntaxError'||code==='UnknownField'||(code==='LossyNumber'&&!targetPath)||jsonOnly){
  const fullJson=$('fullJsonDetails');
  if(fullJson)fullJson.open=true;
  $('rawConfig')?.focus?.();
  return;
 }
 if(eqInfo?.scope&&eqController){
  eqController.switchToScope(eqInfo.scope);
 }
 const allInvalidPaths=Array.isArray(detail?.invalidFields)?detail.invalidFields:(targetPath?[targetPath]:[]);
 if(Array.isArray(detail?.invalidFields)){
  for(const extraPath of detail.invalidFields){
   if(extraPath===targetPath)continue;
   const extraTarget=findInput(extraPath);
   if(!extraTarget)continue;
   extraTarget.setAttribute('aria-invalid','true');
   if(extraTarget.parentElement?.dataset)extraTarget.parentElement.dataset.invalid='true';
  }
 }
 if(roomDimsTarget){
  for(const axisPath of ['binaural.roomDimsM.1','binaural.roomDimsM.2']){
   const axisTarget=findInput(axisPath);
   if(!axisTarget)continue;
   axisTarget.setAttribute('aria-invalid','true');
   if(axisTarget.parentElement?.dataset)axisTarget.parentElement.dataset.invalid='true';
  }
 }
 eqController?.syncScopeErrorIndicators?.(allInvalidPaths);
 const target=findInput(targetPath)||roomDimsTarget;
 if(!target)return;
 target.setAttribute('aria-invalid','true');
 const errId=fieldErrorId(targetPath);
 addDescribedBy(target,errId);
 const row=target.parentElement;
 const focusTarget=(target.hidden&&row?.querySelector?.('select'))||target;
 if(focusTarget!==target){
  focusTarget.setAttribute('aria-invalid','true');
  addDescribedBy(focusTarget,errId);
 }
 if(target.dataset?.eqField&&eqController){
  eqController.showEqErrorForInput(target,errId,fullText);
 }else if(row){
  if(row.dataset)row.dataset.invalid='true';
  const existingConvErr=row.querySelector?.('.conv-field-error')??Array.from(row.children??[]).find(c=>c.className==='conv-field-error');
  if(existingConvErr){
   if(!existingConvErr.id)existingConvErr.id=errId;
   existingConvErr.setAttribute('role','alert');
   existingConvErr.textContent=fullText;
   existingConvErr.hidden=false;
   if(existingConvErr.id!==errId){
    removeDescribedBy(target,errId);
    addDescribedBy(target,existingConvErr.id);
   }
  }else{
   const errEl=document.createElement('p');
   errEl.className='field-error';
   errEl.id=errId;
   errEl.setAttribute('role','alert');
   errEl.textContent=fullText;
   row.append(errEl);
  }
 }
 expandAncestors(focusTarget);
 scrollControlIntoView(focusTarget);
 focusTarget.focus?.({preventScroll:true});
}
function isHorizontalScrollContainer(el){
 if(!el||typeof el.scrollWidth!=='number'||typeof el.clientWidth!=='number'||typeof el.scrollLeft!=='number')return false;
 if(el.scrollWidth<=el.clientWidth)return false;
 if(typeof getComputedStyle==='function'){
  const overflowX=getComputedStyle(el)?.overflowX;
  if(overflowX&&overflowX!=='auto'&&overflowX!=='scroll'&&overflowX!=='overlay')return false;
 }
 return true;
}
function scrollInlineAncestors(target){
 let ancestor=target.parentElement;
 while(ancestor&&ancestor!==document.body&&ancestor!==document.documentElement){
  if(isHorizontalScrollContainer(ancestor)&&typeof ancestor.getBoundingClientRect==='function'){
   const cRect=ancestor.getBoundingClientRect();
   const tRect=target.getBoundingClientRect();
   if(Number.isFinite(cRect?.left)&&Number.isFinite(cRect?.right)&&Number.isFinite(tRect?.left)&&Number.isFinite(tRect?.right)){
    const viewW=cRect.right-cRect.left;
    const targetW=tRect.right-tRect.left;
    const maxScroll=Math.max(0,ancestor.scrollWidth-ancestor.clientWidth);
    if(targetW>=viewW){
     if(tRect.left<cRect.left||tRect.left>cRect.left){
      ancestor.scrollLeft=Math.max(0,Math.min(maxScroll,Math.round(ancestor.scrollLeft+(tRect.left-cRect.left))));
     }
    }else{
     const pad=Math.min(12,Math.max(0,(viewW-targetW)/2));
     if(tRect.left<cRect.left+pad){
      ancestor.scrollLeft=Math.max(0,Math.round(ancestor.scrollLeft+(tRect.left-(cRect.left+pad))));
     }else if(tRect.right>cRect.right-pad){
      ancestor.scrollLeft=Math.min(maxScroll,Math.round(ancestor.scrollLeft+(tRect.right-(cRect.right-pad))));
     }
    }
   }
  }
  ancestor=ancestor.parentElement;
 }
}
function scrollControlIntoView(target){
 if(!target)return;
 if(typeof target.getBoundingClientRect!=='function'||typeof window?.scrollTo!=='function'){
  target.scrollIntoView?.({block:'center',inline:'nearest'});
  return;
 }
 scrollInlineAncestors(target);
 const topbarBottom=document.querySelector?.('.merula-topbar')?.getBoundingClientRect?.().bottom??0;
 const navEl=$('configNavigator');
 const compactNav=navEl&&!navEl.hidden&&window.matchMedia?.('(max-width: 1259px)')?.matches;
 const navHeight=compactNav?(navEl.getBoundingClientRect?.().height??0):0;
 const dockEl=$('configDock');
 const dockTop=dockEl&&!dockEl.hidden?(dockEl.getBoundingClientRect?.().top??window.innerHeight):window.innerHeight;
 const safeTop=topbarBottom+navHeight+12;
 const safeBottom=Math.max(safeTop+40,Math.min(window.innerHeight,dockTop)-12);
 const rect=target.getBoundingClientRect();
 const currentY=Number.isFinite(window.scrollY)?window.scrollY:0;
 const currentX=Number.isFinite(window.scrollX)?window.scrollX:0;
 const viewW=Number.isFinite(window.innerWidth)&&window.innerWidth>0?window.innerWidth:0;
 const needsVertical=rect.top<safeTop||rect.bottom>safeBottom;
 const needsHorizontal=viewW>0&&Number.isFinite(rect.left)&&Number.isFinite(rect.right)&&(rect.left<0||rect.right>viewW);
 if(!needsVertical&&!needsHorizontal)return;
 let desiredY=currentY;
 if(needsVertical){
  const absTop=rect.top+currentY;
  const absBottom=rect.bottom+currentY;
  const safeCenter=(safeTop+safeBottom)/2;
  desiredY=Math.max(0,(absTop+absBottom)/2-safeCenter);
  const tabsEl=$('configTabs');
  if(tabsEl&&!tabsEl.hidden&&typeof tabsEl.getBoundingClientRect==='function'){
   const tabsRect=tabsEl.getBoundingClientRect();
   const tabsAbsTop=tabsRect.top+currentY;
   const tabsAbsBottom=tabsRect.bottom+currentY;
   if(tabsAbsTop-desiredY<topbarBottom&&tabsAbsBottom-desiredY>topbarBottom){
    if(absBottom<=safeBottom&&absTop>=safeTop){
     desiredY=0;
    }else{
     desiredY=Math.max(desiredY,tabsAbsBottom-topbarBottom+4);
    }
   }
  }
  if(absTop-desiredY<safeTop){
   desiredY=Math.max(0,absTop-safeTop);
  }
 }
 let desiredX=currentX;
 if(needsHorizontal){
  const targetW=rect.right-rect.left;
  const pad=Math.min(12,Math.max(0,(viewW-targetW)/2));
  if(rect.left<pad){
   desiredX=Math.max(0,currentX+(rect.left-pad));
  }else if(rect.right>viewW-pad){
   desiredX=Math.max(0,currentX+(rect.right-(viewW-pad)));
  }
 }
 window.scrollTo({top:Math.max(0,Math.round(desiredY)),left:Math.max(0,Math.round(desiredX)),behavior:'auto'});
}
function formatBackendLabel(backend){
 if(backend==='asio')return t('config.backend.asio');
 if(backend==='aoip')return t('config.backend.aoip');
 if(backend==='wasapi')return t('config.backend.wasapi');
 return backend?String(backend):'–';
}
function formatSessionState(code){
 if(!code)return t('config.sessionState.offline');
 if(code==='running')return t('config.sessionState.running');
 if(code==='stopped')return t('config.sessionState.stopped');
 if(code==='idle')return t('config.sessionState.idle');
 if(code==='starting')return t('config.sessionState.starting');
 if(code==='stopping')return t('config.sessionState.stopping');
 if(code==='faulted')return t('config.sessionState.faulted');
 if(code==='recovery-required')return t('config.sessionState.recoveryRequired');
 return String(code);
}
const FAULT_CATEGORIES=new Set(['hook_activation','aoip_output','device_unavailable','config_invalid','stop_timeout','unclean_exit','recovery_required','launch_failed','installation_incomplete','process_lock','unknown']);
const FAULT_REASONS=new Set(['StopEvidenceRequired','OwnershipUnknown','OwnerConflict','SessionNotFaulted','BackendUnavailable','DesktopControlRequired']);
function normalizeFaultCategory(sessionState,fault){
 if(fault&&typeof fault.category==='string'&&FAULT_CATEGORIES.has(fault.category))return fault.category;
 if(sessionState==='recovery-required')return 'recovery_required';
 return 'unknown';
}
function localizeFault(sessionState,fault){
 const category=normalizeFaultCategory(sessionState,fault);
 const cause=t(`config.fault.category.${category}.title`);
 const titleKey=sessionState==='recovery-required'?'config.fault.titleRecoveryRequired':'config.fault.titleFaulted';
 const filterError=['LsacFilterRequired','LsacFilterInvalid','LsacFilterUnavailable'].includes(fault?.code);
 return {
  category,
  cause,
  title:category==='installation_incomplete'?cause:t(titleKey,{cause}),
  detail:filterError?t(errorGuidance[fault.code].key):t(`config.fault.category.${category}.detail`)
 };
}
function faultActionHint(category,fault,recovery){
 if(category==='installation_incomplete')return '';
 if(category==='process_lock'||fault?.recoverable===false)return t('config.fault.desktopLogHint');
 if(recovery?.requiresDesktopControl)return t('config.fault.desktopControlHint');
 if(recovery?.canRecover!==true)return t('config.fault.desktopLogHint');
 return t('config.fault.webControlHint',{action:t('config.fault.stopRecover')});
}
function localizeFaultReason(code){
 return t(FAULT_REASONS.has(code)?`config.fault.reason.${code}`:'config.fault.reason.unknown');
}
function isSessionFaultedState(state){
 const sessionState=state?.backend?.sessionState;
 return sessionState==='faulted'||sessionState==='recovery-required'||Boolean(state?.fault||state?.backend?.fault);
}
function renderFaultRecoveryBanner(state){
 const banner=$('faultRecoveryBanner');
 const details=$('sessionDetails');
 const faulted=isSessionFaultedState(state);
 if(details){
  if(faulted)details.dataset.fault='true';
  else delete details.dataset.fault;
 }
 if(!banner)return;
 if(!faulted){
  banner.hidden=true;
  lastFaultKey=null;
  faultFeedbackText='';
  faultFeedbackTone='';
  return;
 }
 const sessionState=state?.backend?.sessionState??'faulted';
 const fault=state?.fault??state?.backend?.fault??null;
 const recovery=state?.recovery??null;
 const copy=localizeFault(sessionState,fault);
 // A zero PID describes missing registration only. It is never stop evidence.
 const unregisteredHost=copy.category==='launch_failed'&&state?.backend?.session?.orchestratorPid===0;
 const hint=unregisteredHost?'':faultActionHint(copy.category,fault,recovery);
 const nextFaultKey=[sessionState,fault?.category??'',fault?.code??'',fault?.occurredAt??'',unregisteredHost,hint].join('|');
 if(nextFaultKey!==lastFaultKey){
  lastFaultKey=nextFaultKey;
  faultFeedbackText='';
  faultFeedbackTone='';
 }
 const titleEl=$('faultRecoveryTitle');
 if(titleEl)titleEl.textContent=copy.title;
 const detailEl=$('faultRecoveryDetail');
 if(detailEl)detailEl.textContent=unregisteredHost?t('config.fault.unregisteredHost'):copy.detail;
 const webRecoveryBlocked=Boolean(recovery?.requiresDesktopControl||recovery?.canRecover===false);
 const feedbackEl=$('faultRecoveryFeedback');
 if(feedbackEl){
  feedbackEl.textContent=faultFeedbackText||(faultActionBusy?'':hint);
  if(faultFeedbackTone)feedbackEl.dataset.tone=faultFeedbackTone;
  else delete feedbackEl.dataset.tone;
 }
 const recoverBtn=$('faultRecoverBtn');
 if(recoverBtn){
  recoverBtn.textContent=t(faultActionBusy&&faultActionKind==='recover'?'config.fault.recovering':'config.fault.stopRecover');
  recoverBtn.disabled=faultActionBusy||webRecoveryBlocked;
 }
 const openLogBtn=$('faultOpenLogBtn');
 if(openLogBtn){
  openLogBtn.textContent=t(faultActionBusy&&faultActionKind==='open-log'?'config.fault.openingLog':'config.fault.openLog');
  openLogBtn.disabled=faultActionBusy||recovery?.canOpenLog===false;
 }
 banner.hidden=false;
}
async function runFaultAction(kind,action){
 if(faultActionBusy)return false;
 faultActionBusy=true;
 faultActionKind=kind;
 faultFeedbackText='';
 faultFeedbackTone='';
 renderFaultRecoveryBanner(lastStatus);
 try{
  await action();
 }finally{
  faultActionBusy=false;
  faultActionKind=null;
  renderFaultRecoveryBanner(lastStatus);
 }
 return true;
}
async function triggerFaultRecover(){
 const ran=await runFaultAction('recover',async()=>{
  try{
   await ensureAuthorizedWrite('session/recover',{method:'POST',body:'{}'});
   faultFeedbackText=t('config.fault.recovered');
   faultFeedbackTone='success';
   message(faultFeedbackText);
   announceStatus($('faultRecoveryFeedback'),faultFeedbackText);
  }catch(error){
   const code=error?.code;
   if(error?.status===409||error?.status===403||FAULT_REASONS.has(code)){
    faultFeedbackText=t('config.fault.recoveryBlocked',{reason:localizeFaultReason(code)});
   }else{
    faultFeedbackText=t('config.fault.recoveryFailed',{error:error?.message||localizeFaultReason(code)});
   }
   faultFeedbackTone='error';
   message(faultFeedbackText,true);
  }
 });
 if(ran)await poll();
}
async function triggerOpenLog(){
 await runFaultAction('open-log',async()=>{
  try{
   const result=await ensureAuthorizedWrite('session/open-log',{method:'POST',body:'{}'});
   faultFeedbackText=t('config.fault.logOpened',{path:result?.logPath||result?.path||''});
   faultFeedbackTone='success';
   announceStatus($('faultRecoveryFeedback'),faultFeedbackText);
  }catch(error){
   if(error?.status===404||error?.code==='LogNotFound'||error?.code==='LogFileNotFound'){
    faultFeedbackText=t('config.fault.logUnavailable');
   }else{
    faultFeedbackText=t('config.fault.logOpenFailed',{error:error?.message||''});
   }
   faultFeedbackTone='error';
  }
 });
}
// Read only the running session's status. A ready watcher or a bound PCM
// source does not prove that frames reached the output or contain audio.
function inputHealthSummary(backend,playback){
 const rows=[];
 let hint='';
 const health=backend?.inputHealth;
 if(!health||!playback)return {rows,hint};
 const {mediaFoundation:mf,pcmCapture:pcm,output}=health;
 const add=(label,value,advice='')=>{
  if(!value)return;
  rows.push({label,value,tone:advice?'stale':null});
  if(!hint)hint=advice;
 };
 const pending=state=>state==='pending'?t('common.waitingData'):state==='stale'?t('config.input.expired'):'';
 const count=value=>Number.isSafeInteger(value)&&value>=0;
 if(backend.dataState==='waiting-or-stale')add(t('app.source.liveTelemetry'),t('config.input.telemetryWaiting'));
 if(output?.state==='faulted')hint=t('config.input.outputFault');
 if(mf?.enabled===true){
  let status=pending(mf.state),advice='';
  if(mf.state==='watch-ready')status=t('config.input.watcherReady');
  if(mf.state==='error'){
   const code=mf.exitCode;
   status=Number.isInteger(code)&&code>0&&code<=0xffffffff?t('config.input.failedCode',{code}):t('config.input.failed');
   advice=code===24?t('config.input.mfDirectory'):t('config.input.mfError');
  }else if(['invalid-config','untrusted-controller','unavailable'].includes(mf.state)){
   status=t('config.input.failed');
   advice=t(mf.state==='invalid-config'?'config.input.mfConfig':'config.input.mfController');
  }
  add(t('config.input.mediaFoundation'),status,advice);
 }
 const enabled=pcm?.enabled===true;
 const active=enabled&&pcm.state==='capturing'&&Number.isInteger(pcm.sourceCount)&&pcm.sourceCount>0&&pcm.sourceCount<=8;
 const waiting=enabled&&pcm.state==='waiting'&&pcm.sourceCount===0;
 if(enabled){
  let status=pending(pcm.state),advice='';
  if(['waiting','capturing','ambiguous'].includes(pcm.state)&&Number.isInteger(pcm.ingressErrors)&&pcm.ingressErrors>0&&pcm.ingressErrors<=8){
   status=t('config.input.ingressErrors',{count:pcm.ingressErrors});
   advice=t('config.input.checkIngress');
  }else if(pcm.state==='unavailable'||pcm.state==='stopped'){
   status=pcm.state==='stopped'?t('config.sessionState.stopped'):t('common.unavailable');
   advice=t('config.input.checkCapture');
  }else if(pcm.state==='ambiguous'){
   status=t('config.input.ambiguous');
   advice=t('config.input.checkPid');
  }else if(active)status=t('config.input.bound',{count:pcm.sourceCount});
  else if(waiting)status=t('config.input.noActiveSource');
  add(t('app.signal.pcmCapture'),status,advice);
  if(active){
   const modes=new Map([['direct','config.input.stereoDirect'],['padded','config.input.stereoPadded'],
    ['other','config.input.stereoOther'],['mixed','config.input.stereoMixed']]);
   const mode=modes.get(pcm.stereoMode);
   if(mode)add(t('config.input.stereoMode'),t(mode));
  }
  if(['waiting','capturing','ambiguous','stopped'].includes(pcm.state)&&count(pcm.capturedFrames)){
   add(t('config.input.capturedFrames'),pcm.capturedFrames.toLocaleString('en-US'));
  }
 }
 // Counters are cumulative. Never coerce unknown data to zero or infer a
 // wrong slot from an idle output. Dedicated WASAPI PCM bypasses that slot.
 if(['running','waiting','playing','rebuffering'].includes(output?.state)){
  const {receivedFrames:received,writtenFrames:written}=output;
  if(count(received)&&count(written)){
   add(t('config.input.outputFrames'),received.toLocaleString('en-US')+' / '+written.toLocaleString('en-US'));
  }
  const slot=playback.sourceStream;
  const fixed=playback.sourcePolicy==='fixed'&&Number.isInteger(slot)&&slot>=0&&slot<=3
   &&['asio','wasapi'].includes(playback.outputBackend)&&playback.pcmCapture?.routeToOutput!==true;
  if(fixed)add(t('config.field.sourcePolicy'),t('config.option.sourceFixed')+' '+slot);
  if(!hint&&received===0){
   if(fixed)hint=t(active?'config.input.fixedPcm':'config.input.checkFixed',{slot});
   else if(waiting)hint=t('config.input.checkSource');
  }
 }
 return {rows,hint};
}
function activeSpatialAudio(session){
 const playback=session?.playback;
 if(playback?.renderer!=='binaural'||playback.outputBackend!=='wasapi')return null;
 return spatialAudioState(session.spatialAudio,playback.wasapi?.mode??'shared');
}
function updateSpatialWarning(){
 const banner=$('spatialWarning'),button=$('spatialExclusive');
 if(!banner||!button)return;
 const session=hostConnected&&lastStatus?.backend?.sessionState==='running'?lastStatus.backend.session:null;
 const spatial=activeSpatialAudio(session);
 banner.hidden=!spatial?.warning||isSessionFaultedState(lastStatus);
 if(banner.hidden){button.disabled=true;return;}
 // Never overwrite an edited endpoint, another renderer's draft or raw JSON.
 const endpoint=normalizeEndpointId(session.playback.wasapi?.endpointId);
 const same=id==='playback'&&working?.renderer==='binaural'&&working.outputBackend==='wasapi'&&
  endpoint!==''&&normalizeEndpointId(activeWasapiOutputEndpointId())===endpoint;
 const mode=same?findInput('wasapi.mode'):null;
 button.hidden=mode?.value!=='shared';
 button.disabled=button.hidden||mode.disabled||rawDirty||loading||writeBusy||presetBusy||Boolean(loaded?.repairError);
 const selected=mode?.value==='exclusive';
 const detail=selected?t(loaded?.config?.wasapi?.mode==='exclusive'&&normalizeEndpointId(loaded.config.wasapi.endpointId)===endpoint?
  'config.spatial.saved':'config.spatial.pending'):t('config.spatial.detail',{format:spatial.label});
 const copy=$('spatialWarningDetail');
 if(copy.textContent!==detail)copy.textContent=detail;
}
function renderRuntimeSummary(state){
 updateSpatialWarning();
 const container=$('runtimeConfig');
 const rawPre=$('runtimeRawJson');
 if(!container)return;
 const fsa=state?.fsa;
 const session=state?.backend?.sessionState==='running'?state.backend.session:null;
 const activePlayback=session?.playback??(id==='playback'?loaded?.config:null);
 const fsaTone=fsa?.known?(fsa.stale?'stale':'online'):'offline';
 const fsaLabel=t(fsa?.known?(fsa.stale?'config.runtime.fsaStale':'config.runtime.fsaOnline'):'config.runtime.fsaUnknown');
 const modeLabel=formatBackendLabel(activePlayback?.outputBackend);
 const layoutId=activePlayback?.outputLayout;
 const layoutLabel=activePlayback?.renderer==='binaural'?t('config.binaural.title')+' · 2.0':layoutId?t('config.runtime.layoutValue',{layout:layoutId,count:layoutFor(layoutId).channels.length}):'–';
 const rateRows=deviceRateRows(session,activePlayback?.sampleRate);
 const spatial=activeSpatialAudio(session);
 if(spatial)rateRows.push([t('config.spatial.label'),spatial.label,spatial.warning?'stale':null]);
 const faulted=isSessionFaultedState(state);
 const health=inputHealthSummary(state?.backend,session?.playback);
 const feedback=$('inputHealthHint');
 const hint=hostConnected&&!faulted&&!state?.backend?.error&&!state?.dspReloadError?health.hint:'';
 if(feedback&&feedback.textContent!==hint)feedback.textContent=hint;
 const needsSetup=!faulted&&isSetupNeeded();
 const format=$('sessionFormat');
 if(format){
  if(needsSetup){
   format.textContent=t('config.status.setupNeeded');
  }else{
   const name=activePlayback?.outputBackend?formatBackendLabel(activePlayback.outputBackend):null;
   const rate=session?.deviceSampleRate;
   const parts=[formatSessionState(state?.backend?.sessionState),name,
    activePlayback?.renderer==='binaural'?'2.0':layoutId,
    Number.isFinite(rate)&&rate>0?(rate/1000)+' kHz':null];
   format.textContent=parts.filter(Boolean).join(' · ');
  }
 }
 const dot=$('statusDot');
 if(dot&&hostConnected){
  const deviceState=fsa?.known&&fsa.stale?'stale':session&&fsa?.known?'online':'idle';
  dot.dataset.state=faulted?'error':needsSetup?'setup':deviceState;
 }
 const endpointLabel=fsa?.endpoint||state?.backend?.session?.endpoint||'–';
 const trackingSummary=formatRuntimeTrackingState(session,activePlayback);
 const runtimeCalibration=state?.backend?.binauralSettings?.headphoneCalibration??state?.backend?.binaspect?.headphoneCalibration??session?.playback?.outputProcessing?.headphoneCalibration??activePlayback?.outputProcessing?.headphoneCalibration;
 const calibrationSummary=activePlayback?.renderer==='binaural'&&runtimeCalibration?`${runtimeCalibration.source??'bypass'} · ${runtimeCalibration.compensationPolicy??'auto'} · ${runtimeCalibration.active===false||runtimeCalibration.bypassed===true?t('config.runtime.calibrationBypassed'):t('config.runtime.calibrationActive')}`:null;
 const items=[
  {label:t('config.runtime.fsaStatus'),value:fsaLabel,tone:fsaTone},
  ...health.rows,
  {label:t('config.runtime.outputBackend'),value:modeLabel},
  {label:t('config.runtime.layout'),value:layoutLabel},
  ...(trackingSummary?[{label:t('config.runtime.headTracking'),value:trackingSummary.label,tone:trackingSummary.tone}]:[]),
  ...(calibrationSummary?[{label:t('config.runtime.headphoneCalibration'),value:calibrationSummary,tone:runtimeCalibration?.active===false||runtimeCalibration?.bypassed===true?'stale':'online'}]:[]),
  ...rateRows.map(([label,value,tone])=>({label,value,tone})),
  {label:t('config.runtime.activeEndpoint'),value:endpointLabel}
 ];
 container.replaceChildren();
 for(const item of items){
  const wrap=document.createElement('div');
  wrap.className='runtime-item';
  const label=document.createElement('span');
  label.className='runtime-label';
  label.textContent=item.label;
  const val=document.createElement('span');
  val.className='runtime-value';
  if(item.tone)val.dataset.tone=item.tone;
  val.textContent=item.value;
  wrap.append(label,val);
  container.append(wrap);
 }
 if(rawPre){
  rawPre.textContent=state?.backend?.config?JSON.stringify(state.backend.config,null,2):t('config.runtime.noAutoStart');
 }
}
function updateSyncStatus(){
 const sessionEl=$('sessionRevision');
 if(sessionEl)sessionEl.hidden=id!=='playback';
 const revisionEl=$('revisionInfo');
 if(id==='playback'){
  if(sessionRunning&&pendingSessionRevision){
   if(sessionEl){
    sessionEl.dataset.state='pending';
    sessionEl.textContent=activeSessionRevision
     ?t('config.sync.pendingWithActive',{active:shortRev(activeSessionRevision),pending:shortRev(pendingSessionRevision)})
     :t('config.sync.pending',{pending:shortRev(pendingSessionRevision)});
   }
   if(revisionEl&&loaded){
    revisionEl.textContent=t('config.sync.filePending',{file:loaded.revision,pending:shortRev(pendingSessionRevision)});
   }
  }else if(sessionRunning&&dspReloadError){
   if(sessionEl){
    sessionEl.dataset.state='drift';
    sessionEl.textContent=activeSessionRevision
     ?t('config.sync.errorWithActive',{active:shortRev(activeSessionRevision),error:reloadErrorText(dspReloadError)})
     :t('config.sync.error',{error:reloadErrorText(dspReloadError)});
   }
   if(revisionEl&&loaded){
    revisionEl.textContent=t('config.sync.fileError',{file:loaded.revision,error:reloadErrorText(dspReloadError)});
   }
  }else if(sessionRunning&&activeSessionRevision){
   const synced=Boolean(loaded?.revision&&activeSessionRevision===loaded.revision);
   if(sessionEl){
    sessionEl.dataset.state=synced?'synced':'drift';
    sessionEl.textContent=t(synced?'config.sync.synced':'config.sync.drift',{active:shortRev(activeSessionRevision)});
   }
   if(revisionEl&&loaded){
    revisionEl.textContent=synced
     ?t('config.sync.fileSynced',{file:loaded.revision})
     :t('config.sync.fileDrift',{file:loaded.revision,active:shortRev(activeSessionRevision)});
   }
  }else if(sessionRunning){
   if(sessionEl){sessionEl.dataset.state='unknown';sessionEl.textContent=t('config.sync.runningUnknown');}
   if(revisionEl&&loaded){revisionEl.textContent=t('config.sync.fileUnknown',{file:loaded.revision});}
  }else{
   if(sessionEl){sessionEl.dataset.state='offline';sessionEl.textContent=t('config.sync.offline');}
   if(revisionEl&&loaded){revisionEl.textContent=t('config.sync.fileUnknown',{file:loaded.revision});}
  }
 }else{
  if(revisionEl&&loaded){revisionEl.textContent=t('config.sync.fileBackend',{file:loaded.revision});}
 }
}
function isOutputReadyConfig(cfg){
 if(!cfg||typeof cfg!=='object')return false;
 const backend=cfg.outputBackend??'asio';
 if(backend==='wasapi')return true;
 if(backend==='aoip')return String(cfg.aoip?.interfaceIp??'').trim().length>0;
 return String(cfg.driver??'').trim().length>0;
}
function isSetupNeeded(){
 if(id!=='playback'||!loaded||!working||loaded.repairError||sessionRunning)return false;
 if(loaded.exists===false)return true;
 return !isOutputReadyConfig(loaded.config);
}
function isWorkingOutputReady(){
 if(!working)return false;
 const backend=working.outputBackend??'asio';
 if(backend==='wasapi')return true;
 if(backend==='aoip'){
  const ip=findInput('aoip.interfaceIp')?.value??working.aoip?.interfaceIp??'';
  return String(ip).trim().length>0;
 }
 const drv=findInput('driver')?.value??working.driver??'';
 return String(drv).trim().length>0;
}
function shouldShowFirstRunSetup(){
 if(id!=='playback'||!loaded||!working||loaded.repairError)return false;
 if(firstRunDismissedSession)return false;
 if(isSetupOutputRedirect()&&isSetupNeeded())return true;
 if(firstRunSessionActive)return true;
 if(loaded.exists===false&&!readStoredFlag(FIRST_RUN_DISMISSED_KEY)&&!readStoredFlag(FIRST_RUN_COMPLETE_KEY))return true;
 return false;
}
function triggerControlEvent(control,type){
 if(!control)return;
 if(typeof control.dispatchEvent==='function'&&typeof Event==='function')control.dispatchEvent(new Event(type,{bubbles:true}));
 else control.listeners?.[type]?.();
}
function syncSelectOptions(selectEl,opts,selectedValue){
 const existing=selectEl.children??[];
 const changed=existing.length!==opts.length||opts.some((o,idx)=>!existing[idx]||existing[idx].value!==o.value||existing[idx].textContent!==o.label);
 if(changed){
  selectEl.replaceChildren();
  for(const o of opts){
   const option=document.createElement('option');
   option.value=o.value;
   if(o.preserve)option.dataset.i18nPreserve='';
   option.textContent=o.label;
   selectEl.append(option);
  }
 }
 if(selectEl.value!==selectedValue)selectEl.value=selectedValue;
}
function renderFirstRunSetup(){
 const panel=$('firstRunSetup');
 if(!panel)return;
 const visible=shouldShowFirstRunSetup();
 panel.hidden=!visible;
 if(!visible)return;
 const step2Done=Boolean(loaded?.exists&&isOutputReadyConfig(loaded.config));
 const step3Done=Boolean(firstRunTestedSession);
 const doneCount=1+(step2Done?1:0)+(step3Done?1:0);
 const progress=$('firstRunProgress');
 if(progress)progress.textContent=t('config.setup.progress',{done:doneCount});
 const redirectNotice=$('firstRunRedirectNotice');
 if(redirectNotice)redirectNotice.hidden=!(isSetupOutputRedirect()&&!step2Done);
 const step2=$('firstRunStep2');
 if(step2)step2.dataset.state=step2Done?'done':'active';
 const step2Badge=$('firstRunStep2Badge');
 if(step2Badge)step2Badge.textContent=step2Done?'✓':'2';
 const step3=$('firstRunStep3');
 if(step3)step3.dataset.state=step3Done?'done':(step2Done?'active':'pending');
 const step3Badge=$('firstRunStep3Badge');
 if(step3Badge)step3Badge.textContent=step3Done?'✓':'3';
 const backend=working?.outputBackend??'asio';
 const backendButtons=[
  {btn:$('firstRunBackendAsio'),value:'asio'},
  {btn:$('firstRunBackendWasapi'),value:'wasapi'},
  {btn:$('firstRunBackendAoip'),value:'aoip'}
 ];
 for(const item of backendButtons){
  if(!item.btn)continue;
  item.btn.setAttribute('aria-pressed',String(item.value===backend));
  item.btn.disabled=loading||presetBusy||writeBusy;
 }
 const deviceSelect=$('firstRunDevice');
 const aoipInput=$('firstRunAoipIp');
 if(backend==='aoip'){
  if(deviceSelect)deviceSelect.hidden=true;
  if(aoipInput){
   aoipInput.hidden=false;
   const currentIp=String(findInput('aoip.interfaceIp')?.value??working?.aoip?.interfaceIp??'');
   if(aoipInput.value!==currentIp)aoipInput.value=currentIp;
   aoipInput.disabled=loading||presetBusy||writeBusy;
  }
 }else{
  if(aoipInput)aoipInput.hidden=true;
  if(deviceSelect){
   deviceSelect.hidden=false;
   deviceSelect.disabled=loading||presetBusy||writeBusy;
   const opts=[];
   if(backend==='asio'){
    const currentDriver=String(findInput('driver')?.value??working?.driver??'');
    opts.push({value:'',label:registeredDrivers.length?t('config.setup.selectDriver'):t('config.setup.noDrivers')});
    for(const item of registeredDrivers){
     opts.push({value:item.driver,label:item.name||item.driver,preserve:true});
    }
    if(currentDriver&&!opts.some(o=>o.value===currentDriver)){
     opts.push({value:currentDriver,label:currentDriver,preserve:true});
    }
    syncSelectOptions(deviceSelect,opts,currentDriver);
   }else{
    const currentEndpoint=String(findInput('wasapi.endpointId')?.value??working?.wasapi?.endpointId??'');
    opts.push({value:'',label:t('config.setup.wasapiDefault')});
    for(const item of registeredEndpoints){
     opts.push({value:item.id,label:item.name||item.id,preserve:true});
    }
    if(currentEndpoint&&!opts.some(o=>o.value===currentEndpoint)){
     opts.push({value:currentEndpoint,label:currentEndpoint,preserve:true});
    }
    syncSelectOptions(deviceSelect,opts,currentEndpoint);
   }
  }
 }
 const saveBtn=$('firstRunSave');
 if(saveBtn){
  saveBtn.disabled=!hostConnected||loading||presetBusy||writeBusy||!loaded||Boolean(loaded?.repairError)||!isWorkingOutputReady();
 }
 // A disabled device selector cannot receive focus while the form is loading.
 if(!setupRedirectHandled&&hostConnected&&isSetupOutputRedirect()&&isSetupNeeded()&&!isSessionFaultedState(lastStatus)){
  const target=backend==='aoip'?aoipInput:deviceSelect;
  if(target&&!target.disabled){
   setupRedirectHandled=true;
   scrollControlIntoView(target);
   target.focus?.({preventScroll:true});
  }
 }
}
const firstRunDismiss=$('firstRunDismiss');
if(firstRunDismiss)firstRunDismiss.onclick=()=>{
 firstRunDismissedSession=true;
 firstRunSessionActive=false;
 writeStoredFlag(FIRST_RUN_DISMISSED_KEY,true);
 renderFirstRunSetup();
};
for(const [btnId,backendVal] of [['firstRunBackendAsio','asio'],['firstRunBackendWasapi','wasapi'],['firstRunBackendAoip','aoip']]){
 const btn=$(btnId);
 if(btn)btn.onclick=()=>{
  const backendInput=findInput('outputBackend');
  if(!backendInput||backendInput.value===backendVal)return;
  backendInput.value=backendVal;
  triggerControlEvent(backendInput,'change');
 };
}
const firstRunDevice=$('firstRunDevice');
if(firstRunDevice)firstRunDevice.addEventListener('change',()=>{
 const backend=working?.outputBackend??'asio';
 if(backend==='asio'){
  const driverInput=findInput('driver');
  if(driverInput){
   driverInput.value=firstRunDevice.value;
   triggerControlEvent(driverInput,'change');
  }
 }else if(backend==='wasapi'){
  const endpointInput=findInput('wasapi.endpointId');
  if(endpointInput){
   endpointInput.value=firstRunDevice.value;
   triggerControlEvent(endpointInput,'input');
   const picker=endpointPickers.find(p=>p.input===endpointInput);
   picker?.sync?.();
  }
 }
 renderFirstRunSetup();
});
const firstRunAoipIp=$('firstRunAoipIp');
if(firstRunAoipIp)firstRunAoipIp.addEventListener('input',()=>{
 const ipInput=findInput('aoip.interfaceIp');
 if(ipInput){
  ipInput.value=firstRunAoipIp.value;
  triggerControlEvent(ipInput,'input');
 }
 renderFirstRunSetup();
});
const firstRunSave=$('firstRunSave');
if(firstRunSave)firstRunSave.onclick=()=>saveConfig();
const firstRunJumpTest=$('firstRunJumpTest');
if(firstRunJumpTest)firstRunJumpTest.onclick=()=>{
 openDisclosures.add('calibration');
 const calPanel=$('fields')?.querySelector?.('[data-section="calibration"]');
 if(calPanel)calPanel.open=true;
 const target=testSignalUi.waveButtons[0]??testSignalUi.rowBindings[0]?.btn??calPanel?.querySelector?.('summary')??calPanel;
 scrollControlIntoView(target);
 target?.focus?.({preventScroll:true});
};
// An unsaved playback template has no ASIO driver by design. Keep the first
// visit at the EQ. Persisted errors and explicit save attempts still use
// normal field validation and take focus to the rejected control.
function needsFirstOutput(){
 return id==='playback'&&loaded?.exists===false&&working?.outputBackend==='asio'
  &&!findInput('driver')?.value;
}
const chooseOutput=$('chooseOutput');
if(chooseOutput)chooseOutput.onclick=()=>{
 const field=findInput(registeredDrivers.length?'driver':'outputBackend')??findInput('outputBackend');
 scrollControlIntoView(field);
 field?.focus?.({preventScroll:true});
};
function updateActionButtons(){
 syncHostConnectionUi();
 updateRecenterControl();
 updateMidiPickerConnection();
 updateSpatialWarning();
 renderFirstRunSetup();
 refreshStereoDownmix?.();
 if(chooseOutput)chooseOutput.hidden=!needsFirstOutput();
 const repairBlocked=Boolean(loaded?.repairError)||!working;
 const writeBlocked=!hostConnected||loading||presetBusy||writeBusy||!loaded;
 if($('reload'))$('reload').disabled=Boolean(loaded&&!hostConnected)||loading||presetBusy||writeBusy;
 let structural=false;
 if(id==='playback'&&loaded?.config&&working){
  const draft=collect({draft:true});
  structural=hasStructuralChanges(activePlaybackBaseline??loaded.config,draft);
 }
 const useLive=id==='playback'&&sessionRunning&&!structural;
 const saveBtn=$('save');
 if(saveBtn){
  const labelKey=useLive?'config.actions.applyLive':'config.actions.saveNextRestart';
  saveBtn.hidden=false;
  saveBtn.dataset.mode=useLive?'live':'restart';
  saveBtn.dataset.structural=String(structural);
  saveBtn.dataset.i18n=labelKey;
  saveBtn.textContent=t(labelKey);
  saveBtn.onclick=useLive?applyLive:saveConfig;
  saveBtn.disabled=writeBlocked||repairBlocked||!(dirty||rawDirty);
 }
 const dirtyEl=$('dirtyState');
 if(dirtyEl){
  if(id==='playback'&&sessionRunning&&structural){
   const preserveStatus=
    (!dirty&&!rawDirty&&(dirtyEl.dataset.tone==='saved'||dirtyEl.textContent===t('config.preset.dirtyRestart')))
    ||(dirtyEl.dataset.tone==='warn'&&dirtyEl.textContent===t('config.dirty.concurrentSave'));
   if(!preserveStatus){
    dirtyEl.dataset.tone='warn';
    announceStatus(dirtyEl,'config.dirty.structural');
   }
  }else if(dirtyEl.dataset.tone==='warn'&&dirtyEl.textContent===t('config.dirty.structural')){
   if(dirty||rawDirty){
    dirtyEl.dataset.tone='dirty';
    announceStatus(dirtyEl,'config.dirty.unsaved');
   }else{
    dirtyEl.dataset.tone='';
    announceStatus(dirtyEl,'');
   }
  }
 }
 renderPresetBar();
}
// Destructive actions always require an explicit response. Escape and stale
// answers are cancellations, including if the host changed session meanwhile.
async function askBeforeChange(messageKey,actionKey,params={}){
 const dialog=$('confirmAction');
 if(dialog.open||!dialog.showModal)return false;
 const previous=document.activeElement;
 const generation=editGeneration,revision=loaded?.revision,session=activeSessionRevision;
 $('confirmText').textContent=t(messageKey,params);
 $('confirmAccept').textContent=t(actionKey);
 dialog.returnValue='';
 dialog.inert=false;
 const accepted=await new Promise(resolve=>{
  dialog.onclose=()=>{
   dialog.inert=true;
   dialog.onclose=null;
   if(previous?.isConnected)previous.focus({preventScroll:true});
   resolve(dialog.returnValue==='accept');
  };
  dialog.showModal();
 });
 return accepted&&editGeneration===generation&&loaded?.revision===revision&&activeSessionRevision===session;
}
function presetUrl(name){return 'presets/'+encodeURIComponent(name);}
function recordActivatedPreset(name){
 if(!name)return;
 if(activePresetName&&activePresetName!==name)previousPresetName=activePresetName;
 activePresetName=name;
}
function selectedPreset(){return presets.find(item=>item.name===selectedPresetName)??null;}
function closeSavePresetInline(restoreFocus=true){
 const inline=$('savePresetInline');
 const wasOpen=Boolean(inline&&!inline.hidden);
 if(inline)inline.hidden=true;
 const input=$('presetNameInput');
 if(input)input.value='';
 const trigger=$('savePresetAs');
 if(trigger)trigger.setAttribute('aria-expanded','false');
 if(restoreFocus&&wasOpen&&trigger&&!$('presetBar')?.hidden&&!trigger.disabled)trigger.focus?.();
}
function renderPresetBar(){
 const bar=$('presetBar');
 if(!bar)return;
 if(!loaded||id!=='playback'){bar.hidden=true;$('presetManager').open=false;return;}
 bar.hidden=false;
 bar.dataset.empty=String(presets.length===0);
 const select=$('presetSelect');
 if(select){
  const nextOptions=presets.length===0
   ?[{value:'',text:t('config.preset.noneSaved'),disabled:true,preserve:false}]
   :presets.map(item=>({
    value:item.name,
    text:sessionRunning&&item.liveCompatible===true
     ?t('config.preset.optionLive',{name:item.name})
     :sessionRunning&&item.liveCompatible===false
      ?t('config.preset.optionRestart',{name:item.name})
      :item.name,
    disabled:false,
    preserve:true
   }));
  if(presets.length>0&&!presets.some(item=>item.name===selectedPresetName)){
   selectedPresetName=presets.find(item=>item.active)?.name??presets[0]?.name??'';
  }
  const existingOptions=select.children??[];
  const optionsChanged=existingOptions.length!==nextOptions.length||nextOptions.some((opt,index)=>{
   const current=existingOptions[index];
   return !current||current.value!==opt.value||current.textContent!==opt.text||Boolean(current.disabled)!==opt.disabled;
  });
  if(optionsChanged){
   select.replaceChildren();
   for(const opt of nextOptions){
    const option=document.createElement('option');
    option.value=opt.value;
    if(opt.disabled)option.disabled=true;
    if(opt.preserve)option.dataset.i18nPreserve='';
    option.textContent=opt.text;
    select.append(option);
   }
  }
  const targetValue=presets.length===0?'':selectedPresetName;
  if(select.value!==targetValue)select.value=targetValue;
  select.disabled=loading||presetBusy||writeBusy||presets.length===0;
 }
 const busy=loading||presetBusy||writeBusy;
 const writeBlocked=busy||!hostConnected;
 if($('confirmSavePreset'))$('confirmSavePreset').disabled=writeBlocked;
 const sel=selectedPreset();
 const restartRequired=Boolean(sessionRunning&&sel&&sel.liveCompatible===false);
 const applyBtn=$('applyPreset');
 if(applyBtn){
  applyBtn.dataset.restartRequired=String(restartRequired);
  applyBtn.textContent=t(restartRequired?'config.preset.saveNextSession':'config.preset.apply');
  applyBtn.disabled=writeBlocked||!sel||sel.valid===false;
 }
 const abTarget=previousPresetName&&previousPresetName!==activePresetName&&presets.some(item=>item.name===previousPresetName)?previousPresetName:null;
 const abBtn=$('abTogglePreset');
 if(abBtn){
  abBtn.disabled=writeBlocked||!abTarget;
  abBtn.textContent=abTarget?t('config.preset.abToggleTarget',{name:abTarget}):t('config.preset.abToggle');
  abBtn.title=abBtn.textContent;
 }
 if($('savePresetAs'))$('savePresetAs').disabled=writeBlocked||!working;
 if($('overwritePreset'))$('overwritePreset').disabled=writeBlocked||!sel||!working;
 if($('importPreset'))$('importPreset').disabled=writeBlocked||!loaded;
 if($('exportPreset'))$('exportPreset').disabled=busy||(!sel&&!working);
 if($('deletePreset'))$('deletePreset').disabled=writeBlocked||!sel;
 const hint=$('presetHint');
 if(hint){
  if(restartRequired){
   hint.dataset.tone='warn';
   hint.textContent=t('config.preset.hintRestart');
  }else if(sel&&sel.valid===false){
   hint.dataset.tone='error';
   hint.textContent=t('config.preset.hintInvalid');
  }else if(sessionRunning&&sel&&sel.liveCompatible===true){
   hint.dataset.tone='live';
   hint.textContent=t('config.preset.hintLive');
  }else{
   hint.dataset.tone='';
   hint.textContent='';
  }
 }
}
async function loadPresets(preferredName=null,prefetchedResult=null){
 if(id!=='playback')return;
 const reqTabGen=tabGeneration;
 try{
  let data;
  if(prefetchedResult){
   if(prefetchedResult.status==='rejected')throw prefetchedResult.reason;
   data=prefetchedResult.value;
  }else{
   data=await api('presets');
  }
  if(id!=='playback'||tabGeneration!==reqTabGen)return;
  presets=Array.isArray(data.presets)?data.presets:[];
  if(activePresetName&&!presets.some(item=>item.name===activePresetName))activePresetName=null;
  if(previousPresetName&&!presets.some(item=>item.name===previousPresetName))previousPresetName=null;
  if(!activePresetName){
   const activeItem=presets.find(item=>item.active);
   if(activeItem)activePresetName=activeItem.name;
  }
  if(preferredName&&presets.some(item=>item.name===preferredName))selectedPresetName=preferredName;
  else if(!presets.some(item=>item.name===selectedPresetName))selectedPresetName=presets.find(item=>item.active)?.name??presets[0]?.name??'';
  renderPresetBar();
 }catch(error){
  if(id!=='playback'||tabGeneration!==reqTabGen)return;
  const hint=$('presetHint');
  if(hint){hint.dataset.tone='error';hint.textContent=t('config.preset.loadFailed',{error:error.message});}
 }
}
async function savePreset(name,configOverride=null,successKey='config.preset.saved',{overwrite=false,allowConfirmOverwrite=false}={}){
 if(!loaded||!hostConnected||loading||presetBusy||writeBusy)return false;
 const trimmed=String(name??'').trim();
 if(!trimmed){message(t('config.preset.nameRequired'),true,{scope:'preset'});return false;}
 clearFieldErrors();
 presetBusy=true;renderPresetBar();
 let shouldCloseInline=false;
 try{
  if(rawDirty&&!configOverride)throw Error(t('config.error.applyRawFirst'));
  const config=configOverride??collectForWrite();
  let saved;
  try{
   saved=await ensureAuthorizedWrite(presetUrl(trimmed),{method:'PUT',body:JSON.stringify({config,overwrite})});
  }catch(error){
   if(!overwrite&&allowConfirmOverwrite&&error?.code==='PresetAlreadyExists'){
    if(!await askBeforeChange('config.preset.confirmOverwrite','config.confirm.overwriteAction',{name:trimmed}))throw error;
    saved=await ensureAuthorizedWrite(presetUrl(trimmed),{method:'PUT',body:JSON.stringify({config,overwrite:true})});
   }else{
    throw error;
   }
  }
  shouldCloseInline=true;
  await loadPresets(saved.name??trimmed);
  message(t(successKey),false,{scope:'preset',tone:'live'});
  return true;
 }catch(error){
  applyValidationError(error,{scope:'preset'});
  return false;
 }finally{
  presetBusy=false;renderPresetBar();
  if(shouldCloseInline)closeSavePresetInline();
 }
}
function writeContext(){
 return {
  revision:loaded?.revision,active:activeSessionRevision,
  target:JSON.stringify([id,lastStatus?.backend?.session?.endpoint,sessionRunning,
   working?.outputBackend,working?.renderer,working?.outputLayout])
 };
}
function currentWrite(start,result){
 const now=writeContext();
 // Polling may observe our own live revision before the HTTP reply.
 return now.target===start.target&&now.revision===start.revision&&
  (now.active===start.active||now.active===result?.revision);
}
async function runLivePlaybackMutation({setBusy,request,messages,handleRestartRequired=false,onAppliedOrPending,syncUi,reloadPresetName=null,feedbackScope='global'}){
 const startTabGen=tabGeneration;
 const startEditGen=editGeneration;
 const startWriteGen=++writeGeneration;
 const context=writeContext();
 clearFieldErrors();
 setBusy(true);if($('save'))$('save').disabled=true;renderPresetBar();
 try{
  const result=await request();
  const currentRequest=id==='playback'&&tabGeneration===startTabGen&&writeGeneration===startWriteGen;
  if(currentRequest&&!currentWrite(context,result)){schedulePoll(250);return;}
  if(reloadPresetName)recordActivatedPreset(reloadPresetName);
  const preserve=pendingNumber(document.activeElement);
  const newerEdits=editGeneration!==startEditGen||Boolean(preserve);
  if(result.appliedLive||result.pendingLive)onAppliedOrPending?.(result);
  if(!currentRequest){
   if(result.appliedLive){
    setActivePlaybackBaseline(result.activeConfigurationRevision??result.revision,result.config);
    clearPendingPlaybackBaseline();
    pendingSoloChannels=null;
    transientSoloPending=false;
   }else if(result.pendingLive){
    setPendingPlaybackBaseline(result.pendingConfigurationRevision??result.revision,result.config);
    transientSoloPending=false;
    schedulePoll(250);
   }
   return;
  }
  loaded=result;
  if(result?.exists&&isOutputReadyConfig(result.config))writeStoredFlag(FIRST_RUN_COMPLETE_KEY,true);
  if(result.revision)lastPlaybackRevision=result.revision;
  if(result.repairError){
   if(!newerEdits){
    working=null;rendererDrafts={};render();rawDirty=false;
    $('rawConfig').value=result.raw??'';
    if(result.path)$('fileInfo').textContent=t('config.file.existing',{path:result.path});
    updateSyncStatus();if(lastStatus)renderRuntimeSummary(lastStatus);
   }
   applyValidationError({code:result.repairErrorCode??'LossyNumber',message:result.repairError,field:null},{scope:feedbackScope});
   return;
  }
  if(result.appliedLive){
   sessionRunning=true;
   activeSessionRevision=result.activeConfigurationRevision??result.revision;
   pendingSessionRevision=null;
   dspReloadError=null;
   setActivePlaybackBaseline(activeSessionRevision,result.config);
   clearPendingPlaybackBaseline();
   pendingSoloChannels=null;
   transientSoloPending=false;
  }else if(result.pendingLive){
   sessionRunning=true;
   activeSessionRevision=result.activeConfigurationRevision??activeSessionRevision;
   pendingSessionRevision=result.pendingConfigurationRevision??result.revision;
   dspReloadError=null;
   setPendingPlaybackBaseline(pendingSessionRevision,result.config);
   transientSoloPending=false;
   schedulePoll(250);
  }else if(handleRestartRequired&&(result.requiresRestart||result.apply==='restart-required')){
   pendingSessionRevision=null;
   dspReloadError=null;
   clearPendingPlaybackBaseline();
   pendingSoloChannels=null;
   transientSoloPending=false;
  }else if(result.dspReloadError){
   sessionRunning=true;
   activeSessionRevision=result.activeConfigurationRevision??activeSessionRevision;
   pendingSessionRevision=null;
   dspReloadError=result.dspReloadError;
   clearPendingPlaybackBaseline();
   pendingSoloChannels=null;
   transientSoloPending=false;
  }else{
   pendingSessionRevision=null;
   dspReloadError=null;
   clearPendingPlaybackBaseline();
   pendingSoloChannels=null;
   transientSoloPending=false;
  }
  if(newerEdits){
   preserve?.();
   if(result.path)$('fileInfo').textContent=t('config.file.existing',{path:result.path});
   updateSyncStatus();if(lastStatus)renderRuntimeSummary(lastStatus);
   await loadPresets();
   return;
  }
  working=prepare(result.config,'playback');dirty=false;rawDirty=false;editGeneration++;
  if(reloadPresetName)rendererDrafts={};
  $('fileInfo').textContent=t('config.file.existing',{path:result.path});
  $('rawConfig').value=JSON.stringify(result.config,null,2);
  syncUi();
  if(result.appliedLive){
   $('dirtyState').dataset.tone='live';
   announceStatus($('dirtyState'),'config.dirty.liveApplied');
   message(t(messages.liveApplied),false,{scope:feedbackScope,tone:'live'});
  }else if(result.pendingLive){
   $('dirtyState').dataset.tone='pending';
   announceStatus($('dirtyState'),'config.dirty.livePending');
   message(t(messages.livePending),false,{scope:feedbackScope,tone:'live'});
  }else if(handleRestartRequired&&(result.requiresRestart||result.apply==='restart-required')){
   $('dirtyState').dataset.tone='warn';
   announceStatus($('dirtyState'),'config.preset.dirtyRestart');
   message(t(messages.restartRequired),false,{scope:feedbackScope,tone:'warn'});
  }else if(result.dspReloadError){
   $('dirtyState').dataset.tone='warn';
   announceStatus($('dirtyState'),'config.dirty.liveFailed');
   message(t(messages.liveFailed,{error:reloadErrorText(result.dspReloadError)}),true,{scope:feedbackScope,tone:'error'});
  }else{
   $('dirtyState').dataset.tone='saved';
   announceStatus($('dirtyState'),'config.dirty.savedNextSession');
   message(t(messages.savedOffline),false,{scope:feedbackScope,tone:'live'});
  }
  updateSyncStatus();if(lastStatus)renderRuntimeSummary(lastStatus);
  if((result.appliedLive||result.pendingLive)&&Boolean(result.config?.outputProcessing?.bypass)&&(testSignal.active||testSignal.stopPending)){
   testSignal.needsReconcile=true;
   updateTestSignalUi();
   if(result.appliedLive)await reconcileTestSignalStatus();
   else schedulePoll(250);
  }
  await loadPresets(reloadPresetName);
 }catch(error){
  if(id==='playback'&&tabGeneration===startTabGen&&writeGeneration===startWriteGen&&currentWrite(context))applyValidationError(error,{scope:feedbackScope});
 }finally{setBusy(false);updateActionButtons();flushQueuedSoloSync();}
}
async function activatePreset(name){
 if(id!=='playback'||!name||!hostConnected||loading||presetBusy||writeBusy||!loaded)return;
 if((dirty||rawDirty)&&!await askBeforeChange('config.preset.confirmDiscardApply','config.confirm.discardAction'))return;
 const startRevision=loaded.revision;
 await runLivePlaybackMutation({
  setBusy:busy=>{presetBusy=busy;},
  request:async()=>{
   return ensureAuthorizedWrite(presetUrl(name)+'/activate',{method:'POST',body:JSON.stringify({revision:startRevision})});
  },
  messages:{
   liveApplied:'config.preset.liveApplied',
   livePending:'config.preset.livePending',
   restartRequired:'config.preset.restartRequired',
   liveFailed:'config.preset.liveFailed',
   savedOffline:'config.preset.savedOffline'
  },
  handleRestartRequired:true,
  onAppliedOrPending:(result)=>{
   if(result.appliedLive){
    confirmedSoloChannels.clear();
    pendingSoloChannels=null;
   }else if(result.pendingLive){
    pendingSoloChannels=new Set();
   }
  },
  feedbackScope:'preset',
  syncUi:()=>{
   const hadLiveSolo=confirmedSoloChannels.size>0||(pendingSoloChannels!==null&&pendingSoloChannels.size>0);
   soloChannels.clear();
   if(hadLiveSolo&&sessionRunning)soloSyncQueued=true;
   render();
   selectedPresetName=name;
  },
  reloadPresetName:name
 });
}
async function deleteSelectedPreset(){
 if(!loaded||!hostConnected||loading||presetBusy||writeBusy)return;
 const sel=selectedPreset();
 if(!sel)return;
 if(!await askBeforeChange('config.preset.confirmDelete','config.confirm.deleteAction'))return;
 presetBusy=true;renderPresetBar();
 try{
  await ensureAuthorizedWrite(presetUrl(sel.name),{method:'DELETE'});
  if(activePresetName===sel.name)activePresetName=null;
  if(previousPresetName===sel.name)previousPresetName=null;
  if(selectedPresetName===sel.name)selectedPresetName='';
  await loadPresets();
  message(t('config.preset.deleted'),false,{scope:'preset',tone:'live'});
 }catch(error){
  applyValidationError(error,{scope:'preset'});
 }finally{presetBusy=false;renderPresetBar();}
}
async function exportSelectedPreset(){
 if(!loaded)return;
 try{
  const sel=selectedPreset();
  let payload;
  let filename='playback-preset.json';
  if(sel){
   const fetched=await api(presetUrl(sel.name));
   payload=fetched.config??collect();
   filename=`${sel.name}.json`;
  }else{
   payload=collect();
  }
  const text=JSON.stringify(payload,null,2);
  if(typeof Blob!=='undefined'&&typeof URL!=='undefined'&&typeof URL.createObjectURL==='function'){
   const blob=new Blob([text],{type:'application/json'});
   const url=URL.createObjectURL(blob);
   const link=document.createElement('a');
   link.href=url;
   link.download=filename;
   link.click?.();
   URL.revokeObjectURL?.(url);
  }
  message(t('config.preset.exported'),false,{scope:'preset',tone:'live'});
 }catch(error){
  applyValidationError(error,{scope:'preset'});
 }
}
async function importPresetFile(file){
 if(!file||!loaded||!hostConnected||loading||presetBusy||writeBusy)return;
 try{
  const text=typeof file.text==='function'?await file.text():String(file.content??'');
  const parsed=parseConfigJson(text);
  const baseName=String(file.name??'imported-preset').replace(/\.json$/i,'').trim()||'imported-preset';
  await savePreset(baseName,parsed,'config.preset.imported',{overwrite:false,allowConfirmOverwrite:true});
 }catch(error){
  applyValidationError(error,{scope:'preset'});
 }
}
function numberContext(input){
 // The host has no page-global edit lock. A late event must still belong
 // to the same session, revision, device layout, and parameter.
 return JSON.stringify([
  id,tabGeneration,lastStatus?.backend?.session?.endpoint,sessionRunning,
  loaded?.revision,activeSessionRevision,working?.renderer,working?.outputBackend,working?.outputLayout,
  input.dataset.path??input.dataset.eqField??input.dataset.convField??input.id,input.dataset.displayUnit
 ]);
}
function delayHeader(){
 return t({ms:'config.table.delayMs',m:'config.table.delayM',cm:'config.table.delayCm',frames:'config.table.delay'}[delayUnit]);
}
function formatUnitValue(unitKind,rawValue){
 const value=Number(rawValue);
 if(!Number.isFinite(value))return '';
 if(unitKind==='gain'){
  if(gainUnit==='db')return formatDbInput(value);
  return value>0&&value<0.0001?value.toExponential(2):String(Number(value.toPrecision(6)));
 }
 return formatDelayInput(value,delayUnit);
}
function formatAlternateReadout(unitKind,rawValue){
 const value=Number(rawValue);
 if(!Number.isFinite(value))return t('common.unavailable');
 if(unitKind==='gain'){
  if(gainUnit==='db'){
   if(value===0)return t('config.unit.readoutLinearMute');
   return t('config.unit.readoutLinear',{value:String(Number(value.toFixed(3)))});
  }
  if(value===0)return t('config.unit.readoutDbMute');
  const db=linearToDb(value);
  const rounded=Math.round(db*100)/100;
  const formatted=rounded>0?`+${rounded.toFixed(2)}`:(rounded===0?'0.00':rounded.toFixed(2));
  return t('config.unit.readoutDb',{value:formatted.replace('-','−')});
 }
 if(delayUnit==='ms')return t('config.unit.readoutFrames',{frames:Math.round(value)});
 return t('config.unit.readoutMs',{value:formatMsInput(value)});
}
function setUnitValue(input,unitKind,raw){
 input._rawValue=raw;
 input._edited=false;
 setNumberText(input,formatUnitValue(unitKind,raw));
 input._renderedValue=input.value;
}
function resolveUnitRawValue(input,unitKind,activeUnit=unitKind==='gain'?gainUnit:delayUnit){
 if(!input._edited&&input.value===input._renderedValue&&Number.isFinite(input._rawValue))return input._rawValue;
 return unitKind==='gain'?parseGainInput(input.value,activeUnit):parseDelayInput(input.value,activeUnit);
}
function updateUnitReadout(binding){
 if(!binding?.readout)return;
 try{
  const raw=resolveUnitRawValue(binding.input,binding.unitKind);
  binding.readout.textContent=formatAlternateReadout(binding.unitKind,raw);
 }catch{
  binding.readout.textContent=t('common.unavailable');
 }
}
function syncUnitInputsFromWorking(){
 if(!working)return;
 findInput('pcmCapture.stereoGainDb')?.syncStereoGain?.();
 for(const binding of unitFieldBindings){
  const raw=getPath(working,binding.input.dataset.path);
  if(raw!==undefined&&raw!==null&&Number.isFinite(Number(raw))){
   setUnitValue(binding.input,binding.unitKind,Number(raw));
   updateUnitReadout(binding);
  }
 }
}
function setDisplayUnit(unitKind,nextUnit){
 const isGain=unitKind==='gain';
 const allowed=isGain?['db','linear']:Object.keys(DELAY_UNITS);
 const prevUnit=isGain?gainUnit:delayUnit;
 if(!allowed.includes(nextUnit)||nextUnit===prevUnit)return;
 const converted=new Map();
 for(const binding of unitFieldBindings){
  if(binding.unitKind!==unitKind||binding.input.disabled)continue;
  const {input}=binding;
  try{
   converted.set(binding,resolveUnitRawValue(input,unitKind,prevUnit));
  }catch(error){
   if(error&&typeof error==='object'&&!error.field)error.field=input.dataset.path;
   applyValidationError(error);
   return;
  }
 }
 if(isGain){
  gainUnit=nextUnit;
  writeStoredUnit(GAIN_UNIT_STORAGE_KEY,gainUnit);
  syncToggleGroup(gainUnitButtons,btn=>btn.dataset.unitValue===gainUnit);
  if(masterLabelEl)masterLabelEl.textContent=t(gainUnit==='db'?'config.field.masterDb':'config.field.master');
  if(trimHeaderEl)trimHeaderEl.textContent=t(gainUnit==='db'?'config.table.trimDb':'config.table.trim');
 }else{
  delayUnit=nextUnit;
  writeStoredUnit(DELAY_UNIT_STORAGE_KEY,delayUnit);
  syncToggleGroup(delayUnitButtons,btn=>btn.dataset.unitValue===delayUnit);
  if(delayHeaderEl)delayHeaderEl.textContent=delayHeader();
 }
 for(const binding of unitFieldBindings){
  if(binding.unitKind!==unitKind)continue;
  const {input}=binding;
  clearFieldError(input);
  if(converted.has(binding))setUnitValue(input,unitKind,converted.get(binding));
  updateUnitReadout(binding);
 }
 updateCalibrationHighlights();
}
function createUnitToggle(unitKind){
 const isGain=unitKind==='gain';
 const wrap=document.createElement('div');
 wrap.className='unit-toggle-wrap';
 const label=document.createElement('span');
 label.className='unit-toggle-label';
 label.textContent=t(isGain?'config.unit.gainLabel':'config.unit.delayLabel');
 const groupEl=document.createElement('div');
 groupEl.className='unit-toggle-group segmented';
 groupEl.setAttribute('role','group');
 groupEl.setAttribute('aria-label',label.textContent);
 const options=isGain
  ?[{value:'db',label:t('config.unit.db')},{value:'linear',label:t('config.unit.linear')}]
  :[{value:'ms',label:t('config.unit.ms')},{value:'m',label:'m'},{value:'cm',label:'cm'},{value:'frames',label:t('config.unit.frames')}];
 const current=isGain?gainUnit:delayUnit;
 const list=isGain?gainUnitButtons:delayUnitButtons;
 for(const opt of options){
  const btn=document.createElement('button');
  btn.type='button';
  btn.className='unit-toggle';
  btn.dataset.unitToggle=unitKind;
  btn.dataset.unitValue=opt.value;
  if(opt.value==='m'||opt.value==='cm')btn.setAttribute('title',t('config.unit.distanceHint'));
  btn.textContent=opt.label;
  btn.onclick=()=>setDisplayUnit(unitKind,opt.value);
  list.push(btn);
  groupEl.append(btn);
 }
 syncToggleGroup(list,btn=>btn.dataset.unitValue===current);
 wrap.append(label,groupEl);
 return wrap;
}
function field(container,path,label,type='number',options=null,note='',offset=0,unitKind=null){
 const row=document.createElement('label');row.className='config-field';
 const protocol=path==='outputBackend'?working.outputBackend:path==='driver'?'asio':path.split('.')[0];
 if(['aoip','asio','wasapi','lsac'].includes(protocol))row.dataset.protocol=protocol;
 const title=document.createElement('span');title.textContent=label;row.append(title);
 const input=document.createElement(options?'select':'input');input.dataset.path=path;input.dataset.kind=type;input._titleEl=title;
 if(options){
  for(const value of options){
   const option=document.createElement('option');
   option.value=typeof value==='object'?value.value:value;
   option.textContent=typeof value==='object'?value.label:value;
   if(typeof value==='object'&&value.disabled)option.disabled=true;
   if(typeof value==='object'&&value.preserveI18n)option.dataset.i18nPreserve='';
   input.append(option);
  }
 }else if(unitKind){
  input.dataset.unitKind=unitKind;
 }else{
  input.type=type==='integer'||type==='number'?'text':type;
 }
 const configured=getPath(working,path);
 const suggestion=getPath(loaded?.formDefaults,path);
 const calibrationDefault=path==='outputProcessing.headphoneCalibration.source'?'bypass'
  :path==='outputProcessing.headphoneCalibration.compensationPolicy'?'auto':undefined;
 const value=calibrationDefault!==undefined&&(configured===undefined||configured===null)
  ?calibrationDefault
  :(configured===undefined||(configured===null&&path!=='wasapiUpmix.cpuFallbackDll')||configured==='')?suggestion??configured:configured;
 input._initialConfigured=configured;
 let unitBinding=null;
 if(unitKind){
  const rawVal=value==null||value===''?(unitKind==='gain'?1:0):Number(value);
  input._rawValue=Number.isFinite(rawVal)?rawVal:null;
  input._edited=false;
  setNumberText(input,Number.isFinite(rawVal)?formatUnitValue(unitKind,rawVal):'');
  input._renderedValue=input.value;
 }else if(type==='checkbox')input.checked=value??false;else input.value=value==null?'':path==='binaural.sofaLibrary'&&Array.isArray(value)?JSON.stringify(value):offset?value+offset:value;
 if(offset)input.dataset.offset=String(offset);
 const spec=unitKind
  ?()=>unitKind==='gain'?gainNumber(gainUnit):delayNumber(delayUnit)
  :!options&&(type==='integer'||type==='number')&&fieldNumber(path,type==='integer',working.renderer==='binaural');
 const refreshDraft=()=>{
  if(unitBinding)updateUnitReadout(unitBinding);
  if(path.startsWith('routing.'))updateRoutePreview();
  if(isCalibrationPath(path))updateCalibrationHighlights();
 };
 const fieldEdited=()=>{
  clearFieldError(input);
  input._fieldEdited=true;
  if(path==='binaural.brirFile')input._roomEdited=true;
  if(path==='binaural.decayTrimS')input._decayEdited=true;
  if(path.startsWith('binaural.headTracking.')){
   input._trackerEdited=true;
   if(type==='checkbox')input.indeterminate=false;
  }
  if(unitBinding)input._edited=input.value!==input._renderedValue;
  refreshDraft();
  markDirty();
 };
 if(!spec)input.addEventListener('input',fieldEdited);
 if(!spec)input.addEventListener('change',()=>{
  clearFieldError(input);
  const headphoneModeChanged=path==='wasapi.mode'&&working.renderer==='binaural';
  if(!headphoneModeChanged&&!['outputBackend','renderer','binaural.mode','binaural.headTracking.source','sourcePolicy','channelOrder','outputLayout'].includes(path))return fieldEdited();
  try{
   const changingTracker=path==='binaural.headTracking.source';
   let next=collect({preserveInactive:true,changingTracker});
   if(changingTracker&&next.binaural.headTracking)switchTrackerSource(next.binaural.headTracking,working.binaural.headTracking);
   const backendChanged=path==='outputBackend'&&next.outputBackend!==working.outputBackend;
   if(path==='renderer')next=switchRenderer(next,working,rendererDrafts);
   if(headphoneModeChanged||backendChanged&&!(next.renderer==='binaural'&&next.outputBackend==='aoip')){
    switchDeviceRate(next,working,rendererDrafts);
   }
   if(backendChanged&&next.renderer==='binaural'){
    if(next.outputBackend==='wasapi'){
     next.wasapi??={dllPath:'',endpointId:''};
     if(rendererDrafts.loudness)next.outputProcessing.loudness=rendererDrafts.loudness;
    }else if(working.outputBackend==='wasapi'){
     rendererDrafts.loudness=next.outputProcessing.loudness;
     delete next.outputProcessing.loudness;
    }
    if(next.outputBackend==='aoip'){next.renderer='roar';next=switchRenderer(next,working,rendererDrafts);}
   }else if(backendChanged&&next.outputBackend==='wasapi'){
    if(working.outputLayout&&working.outputLayout!=='7.1.4'&&outputLayouts.some(p=>p.id===working.outputLayout))next.preservedOutputLayout=working.outputLayout;
    else delete next.preservedOutputLayout;
    next.outputLayout='7.1.4';next.lsac??={filterFile:''};next.lsac.enabled=true;
    next.renderer='roar';next.mode='olr';
    next.wasapi??={dllPath:'',endpointId:''};
   }else if(backendChanged&&working.outputBackend==='wasapi'){
    if(next.preservedOutputLayout&&outputLayouts.some(p=>p.id===next.preservedOutputLayout)){
     next.outputLayout=next.preservedOutputLayout;
    }
    delete next.preservedOutputLayout;
    const targetCount=layoutFor(next.outputLayout).channels.length;
    if(next.outputProcessing?.trim?.length===2||next.outputProcessing?.delayFrames?.length===2||next.outputProcessing?.mute?.length===2||next.outputProcessing?.invert?.length===2||next.routing?.physicalChannels?.length===2){
     if(targetCount!==2)next=migrateLayout(next,'2.0',next.outputLayout);
    }
    if(next.lsac)next.lsac.enabled=false;
   }
   if(path==='outputLayout'){delete next.preservedOutputLayout;next=migrateLayout(next,working.outputLayout,next.outputLayout);}
   if(backendChanged||path==='renderer'||path==='outputLayout'){
    const hadSolo=soloChannels.size>0||confirmedSoloChannels.size>0||(pendingSoloChannels!==null&&pendingSoloChannels.size>0);
    soloChannels.clear();
    if(hadSolo&&sessionRunning)void scheduleSoloSync();
   }
   if(backendChanged||path==='renderer'||path==='sourcePolicy'||path==='outputLayout')updateSourceSelection(next,backendChanged);
   const keepFocus=document.activeElement===input;
   working=prepare(next,id);render();markDirty();
   if(keepFocus){
    const replacement=findInput(path);
    if(replacement&&!replacement.disabled){
     replacement.focus({preventScroll:true});
     replacement.scrollIntoView?.({block:'nearest'});
    }
   }
  }catch(error){input.value=getPath(working,path);applyValidationError(error);}
 });
 row.append(input);
 if(spec){
  setNumberText(input,input.value);
  bindNumber(input,{
   spec,identity:()=>numberContext(input),raw:unitKind?()=>input._rawValue:null,
   draft:fieldEdited,preview:refreshDraft,
   commit(next){
    if(unitKind){
     const original=input._rawValue;
     const raw=unitKind==='gain'?parseGainInput(String(next),gainUnit):parseDelayInput(String(next),delayUnit);
     setUnitValue(input,unitKind,raw);
     if(raw===original){refreshDraft();return;}
    }
    fieldEdited();
   }
  });
 }
 if(unitKind){
  const readout=document.createElement('small');
  readout.className='unit-readout';
  readout.dataset.unitReadoutFor=path;
  unitBinding={input,readout,unitKind};
  unitFieldBindings.push(unitBinding);
  updateUnitReadout(unitBinding);
  row.append(readout);
 }
 if(note){const small=document.createElement('small');small.textContent=note;row.append(small);}container.append(row);
 return input;
}
function scopeLabel(live){
 const label=document.createElement('span');
 label.className='apply-scope';
 label.textContent=t(live?'config.apply.live':'config.apply.restart');
 return label;
}
function group(title,liveApply=false,parent=$('fields'),section=null){
 const fieldset=document.createElement('fieldset');
 const legend=document.createElement('legend');
 if(section)fieldset.dataset.section=section;
 const showScope=parent===$('fields')&&liveApply!==null;
 legend.textContent=showScope?title+' ':title;
 if(showScope){
  const scope=scopeLabel(liveApply);
  if(id==='backend')scope.textContent=t('config.nav.backendRestart');
  legend.append(scope);
 }
 if(liveApply){fieldset.dataset.liveApply='true';legend.dataset.liveApply='true';}
 fieldset.append(legend);
 const body=document.createElement('div');
 body.className='config-fields';
 fieldset.append(body);
 parent.append(fieldset);
 return body;
}
function disclosure(key,title,liveApply=false){
 const details=document.createElement('details');
 details.className='config-disclosure';
 details.dataset.section=key;
 if(liveApply)details.dataset.liveApply='true';
 details.open=openDisclosures.has(key);
 details.addEventListener('toggle',()=>{if(details.open)openDisclosures.add(key);else openDisclosures.delete(key);});
 const summary=document.createElement('summary');
 summary.textContent=title;
 summary.append(scopeLabel(liveApply));
 details.append(summary);
 const body=document.createElement('div');
 body.className='disclosure-body';
 details.append(body);
 $('fields').append(details);
 return body;
}
function driverOptions(){
 const options=[{value:'',label:t('config.driver.placeholder')}];
 const seen=new Set();
 for(const item of registeredDrivers){
  if(!item?.driver||seen.has(item.driver))continue;
  seen.add(item.driver);
  options.push({value:item.driver,label:item.name||item.driver,preserveI18n:true});
 }
 if(working?.driver&&!seen.has(working.driver)){
  options.push({value:working.driver,label:working.driver,preserveI18n:true});
 }
 return options;
}
function normalizeEndpointId(value){return String(value??'').trim().toLowerCase();}
function activeWasapiOutputEndpointId(){
 const input=findInput('wasapi.endpointId');
 if(input)return String(input.value??'').trim();
 return String(working?.wasapi?.endpointId??'').trim();
}
function isCalibrationPath(path){
 return /^(?:lsac|outputProcessing)\.(?:trim|delayFrames|mute|invert)\.\d+$/.test(String(path??''));
}
function isButtonPressed(button){
 return button.dataset?.pressed==='true'||button.attrs?.['aria-pressed']==='true'||(typeof button.getAttribute==='function'&&button.getAttribute('aria-pressed')==='true');
}
function setButtonPressed(button,pressed){
 const value=pressed?'true':'false';
 button.dataset.pressed=value;
 button.setAttribute('aria-pressed',value);
}
function setsEqual(a,b){
 if(a.size!==b.size)return false;
 for(const item of a)if(!b.has(item))return false;
 return true;
}
function replaceSet(target,source){
 target.clear();
 for(const item of source)target.add(item);
}
function setActivePlaybackBaseline(revision,config){
 if(!revision||!config||typeof config!=='object'||Array.isArray(config))return;
 activePlaybackBaselineRevision=revision;
 activePlaybackBaseline=structuredClone(config);
}
function clearActivePlaybackBaseline(){
 activePlaybackBaseline=null;
 activePlaybackBaselineRevision=null;
}
function setPendingPlaybackBaseline(revision,config){
 if(!revision||!config||typeof config!=='object'||Array.isArray(config))return;
 pendingPlaybackBaselineRevision=revision;
 pendingPlaybackBaseline=structuredClone(config);
}
function clearPendingPlaybackBaseline(){
 pendingPlaybackBaseline=null;
 pendingPlaybackBaselineRevision=null;
}
function preserveNonSoloMute(targetConfig,sourceConfig){
 if(!targetConfig||!sourceConfig)return;
 const useLsac=Boolean(targetConfig.lsac?.enabled);
 const srcUseLsac=Boolean(sourceConfig.lsac?.enabled);
 if(useLsac!==srcUseLsac)return;
 if(useLsac){
  if(Array.isArray(sourceConfig.lsac?.mute)&&targetConfig.lsac){
   targetConfig.lsac.mute=structuredClone(sourceConfig.lsac.mute);
  }
 }else if(Array.isArray(sourceConfig.outputProcessing?.mute)){
  targetConfig.outputProcessing??={};
  targetConfig.outputProcessing.mute=structuredClone(sourceConfig.outputProcessing.mute);
 }
}
function activeSoloBaseConfig(){
 if(activePlaybackBaseline&&(!activeSessionRevision||activePlaybackBaselineRevision===activeSessionRevision)){
  return structuredClone(activePlaybackBaseline);
 }
 if(lastStatus?.backend?.session?.playback){
  const fallback=structuredClone(lastStatus.backend.session.playback);
  if((confirmedSoloChannels.size>0||(pendingSoloChannels!==null&&pendingSoloChannels.size>0))&&activePlaybackBaseline)preserveNonSoloMute(fallback,activePlaybackBaseline);
  return fallback;
 }
 if(id==='playback'&&loaded?.config)return structuredClone(loaded.config);
 return null;
}
function activeSoloRevision(){
 if(id==='playback'&&loaded?.revision)return loaded.revision;
 return lastPlaybackRevision;
}
function activeSoloArrayFromSet(set,channelCount){
 if(set.size===0)return null;
 const mask=Array.from({length:channelCount},(_,i)=>set.has(i));
 return mask.some(Boolean)?mask:null;
}
function syncCalibrationSoloUi(){
 const count=soloChannels.size;
 const anySolo=count>0;
 if(clearSoloBtnEl){
  clearSoloBtnEl.hidden=!anySolo;
  clearSoloBtnEl.disabled=!anySolo;
  clearSoloBtnEl.textContent=t('config.calibration.clearSolo',{count});
 }
 for(const entry of calibrationRows){
  const isSolo=soloChannels.has(entry.index);
  setButtonPressed(entry.soloBtn,isSolo);
  if(isSolo)entry.row.dataset.solo='true';
  else delete entry.row.dataset.solo;
  if(anySolo&&!isSolo)entry.row.dataset.soloDimmed='true';
  else delete entry.row.dataset.soloDimmed;
 }
 updateTestSignalUi();
}
function hasPendingPersistentDsp(){
 return Boolean(sessionRunning&&(pendingPlaybackBaseline||(pendingSessionRevision&&!transientSoloPending)));
}
function flushQueuedSoloSync(){
 if(hostConnected&&soloSyncQueued&&!soloSyncInFlight&&!loading&&!presetBusy&&!writeBusy&&sessionRunning&&!hasPendingPersistentDsp()){
  void scheduleSoloSync();
 }
}
function scheduleSoloSync(transitionContext=null){
 if(transitionContext)soloTransitionContext=transitionContext;
 soloSyncQueued=true;
 if(soloSyncPromise)return soloSyncPromise;
 if(!sessionRunning){
  soloSyncQueued=false;
  soloTransitionContext=null;
  return Promise.resolve();
 }
 if(!hostConnected){
  soloTransitionContext=null;
  return Promise.resolve();
 }
 if(hasPendingPersistentDsp()){
  soloTransitionContext=null;
  schedulePoll(250);
  return Promise.resolve();
 }
 if((loading&&!soloTransitionContext)||presetBusy||writeBusy)return Promise.resolve();
 let runPromise;
 runPromise=drainSoloSync().finally(()=>{
  if(soloSyncPromise===runPromise)soloSyncPromise=null;
  flushQueuedSoloSync();
 });
 soloSyncPromise=runPromise;
 return runPromise;
}
function reconcileFailedSoloSync(targetSolo){
 if(setsEqual(soloChannels,targetSolo)){
  replaceSet(soloChannels,confirmedSoloChannels);
  syncCalibrationSoloUi();
  return true;
 }
 if(setsEqual(soloChannels,pendingSoloChannels??confirmedSoloChannels)){
  syncCalibrationSoloUi();
  return true;
 }
 return false;
}
async function drainSoloSync(){
 if(!hostConnected){
  soloSyncQueued=true;
  return;
 }
 soloSyncInFlight=true;
 writeBusy=true;
 updateActionButtons();
 try{
  while(true){
   if(!sessionRunning){
    soloSyncQueued=false;
    confirmedSoloChannels.clear();
    pendingSoloChannels=null;
    transientSoloPending=false;
    break;
   }
   if(!hostConnected){
    soloSyncQueued=true;
    break;
   }
   if(hasPendingPersistentDsp()){
    soloSyncQueued=true;
    schedulePoll(250);
    break;
   }
   const isTransition=Boolean(soloTransitionContext);
   const effectiveSolo=pendingSoloChannels??confirmedSoloChannels;
   const isDeferredClear=!isTransition&&soloChannels.size===0&&effectiveSolo.size>0&&!loading&&!presetBusy;
   if(!isTransition&&!isDeferredClear&&(id!=='playback'||!loaded||loading||presetBusy)){
    soloSyncQueued=false;
    break;
   }
   const targetSolo=new Set(soloChannels);
   soloSyncQueued=false;
   if(setsEqual(targetSolo,effectiveSolo))break;
   const baseConfig=soloTransitionContext?.config?structuredClone(soloTransitionContext.config):activeSoloBaseConfig();
   const revision=soloTransitionContext?.revision??activeSoloRevision();
   if(!baseConfig||!revision){
    replaceSet(soloChannels,confirmedSoloChannels);
    syncCalibrationSoloUi();
    break;
   }
   const channelCount=deviceChannels(baseConfig).length;
   const solo=activeSoloArrayFromSet(targetSolo,channelCount);
   const startWriteGen=++writeGeneration;
   try{
    const applied=await ensureAuthorizedWrite('dsp/apply',{method:'POST',body:JSON.stringify({revision,config:baseConfig,solo,persist:false})});
    if(applied.dspReloadError){
     dspReloadError=applied.dspReloadError;
     updateSyncStatus();
     if(id==='playback'&&!isTransition&&writeGeneration===startWriteGen){
      message(t('config.result.liveFailed',{error:reloadErrorText(applied.dspReloadError)}),true);
     }
     if(reconcileFailedSoloSync(targetSolo))break;
     continue;
    }
    if(applied.appliedLive){
     replaceSet(confirmedSoloChannels,targetSolo);
     pendingSoloChannels=null;
     transientSoloPending=false;
     dspReloadError=null;
     updateSyncStatus();
     if(id==='playback'&&!isTransition&&writeGeneration===startWriteGen){
      message(t(targetSolo.size===0?'config.result.soloCleared':'config.result.soloApplied'),false);
     }
    }else if(applied.pendingLive){
     pendingSoloChannels=new Set(targetSolo);
     transientSoloPending=true;
     pendingSessionRevision=applied.pendingConfigurationRevision??pendingSessionRevision;
     dspReloadError=null;
     schedulePoll(250);
     updateSyncStatus();
     if(id==='playback'&&!isTransition&&writeGeneration===startWriteGen){
      message(t(targetSolo.size===0?'config.result.soloCleared':'config.result.soloApplied'),false);
     }
    }else{
     confirmedSoloChannels.clear();
     pendingSoloChannels=null;
     transientSoloPending=false;
     break;
    }
   }catch(error){
    if(id==='playback'&&!isTransition&&writeGeneration===startWriteGen){
     applyValidationError(error);
    }
    if(reconcileFailedSoloSync(targetSolo))break;
   }
  }
 }finally{
  soloSyncInFlight=false;
  soloTransitionContext=null;
  writeBusy=false;
  updateActionButtons();
 }
}
function updateCalibrationHighlights(){
 // This rail marks edits not yet saved. The runtime status reports drift
 // independently when the active session still uses an earlier revision.
 const base=loaded?.config??activePlaybackBaseline;
 if(!base||id!=='playback')return;
 // A numeric drag can preview every pointer sample. Only visit the matrix
 // bindings, and skip attribute writes for rows that have not changed.
 const mark=(element,modified)=>{
  if((element.dataset.modified==='true')===modified)return;
  if(modified)element.dataset.modified='true';
  else delete element.dataset.modified;
 };
 // 9.x inserts the wide pair before L/R. Match by loudspeaker identity,
 // just as migrateLayout does when it moves trims and delays between buses.
 const storedLayout=base.outputBackend==='wasapi'?base.preservedOutputLayout??base.outputLayout:base.outputLayout;
 const stereo=base.renderer==='binaural'||base.outputProcessing?.trim?.length===2;
 const storedChannels=stereo?['L','R']:layoutFor(storedLayout).channels;
 for(const {index,row,controls} of calibrationRows){
  let rowModified=false;
  const source=storedChannels.indexOf(row.dataset.channel);
  for(const input of controls){
   const [bank,param]=input.dataset.path.split('.');
   const legacyPair=bank==='lsac'&&base.outputProcessing?.[param]?.length===2?base.outputProcessing[param]:null;
   const saved=bank==='lsac'?(base.lsac?.[param]??legacyPair)?.[index]:base.outputProcessing?.[param]?.[source];
   let modified=false;
   if(input.dataset.kind==='toggle'){
    modified=isButtonPressed(input)!==Boolean(saved);
   }else if(input.value!==''){
    const unit=input.dataset.unitKind;
    const reference=Number(saved??(unit==='gain'?1:0));
    try{
     const value=resolveUnitRawValue(input,unit);
     modified=Number.isFinite(value)&&Number.isFinite(reference)&&value!==reference;
    }catch{ /* An incomplete typed value has not been committed. */ }
   }
   mark(input,modified);
   rowModified||=modified;
  }
  mark(row,rowModified);
 }
}
async function fetchEndpoints(prefetchedResult=null){
 try{
  let listing;
  if(prefetchedResult){
   if(prefetchedResult.status==='rejected')throw prefetchedResult.reason;
   listing=prefetchedResult.value;
  }else{
   listing=await api('endpoints');
  }
  registeredEndpoints=Array.isArray(listing?.endpoints)
   ?listing.endpoints.filter(item=>item&&typeof item.id==='string'&&item.id.trim())
   :[];
 }catch{
  registeredEndpoints=[];
 }
}
async function refreshEndpoints(){
 if(endpointsRefreshing)return;
 endpointsRefreshing=true;
 for(const picker of endpointPickers)picker.syncRefreshState();
 try{
  await fetchEndpoints();
 }finally{
  endpointsRefreshing=false;
  for(const picker of endpointPickers)picker.syncOptions();
 }
}
function syncAllEndpointCollisions(){
 for(const picker of endpointPickers)picker.syncOptions();
}
function endpointField(container,path,label,note='',{checkCollision=false}={}){
 const row=document.createElement('div');
 row.className='config-field endpoint-field';
 if(path.startsWith('wasapi.'))row.dataset.protocol='wasapi';
 const fieldId='field-'+String(path).replace(/[^a-zA-Z0-9_-]/g,'-');
 const labelEl=document.createElement('label');
 labelEl.setAttribute('for',fieldId);
 const title=document.createElement('span');
 title.textContent=label;
 labelEl.append(title);
 row.append(labelEl);

 const controls=document.createElement('div');
 controls.className='endpoint-picker-row';
 const select=document.createElement('select');
 select.id=fieldId;
 select.dataset.endpointSelect=path;
 const refreshBtn=document.createElement('button');
 refreshBtn.type='button';
 refreshBtn.className='endpoint-refresh';
 refreshBtn.dataset.endpointRefresh=path;
 refreshBtn.textContent=t('config.endpoint.refresh');
 controls.append(select,refreshBtn);
 row.append(controls);

 const input=document.createElement('input');
 input.type='text';
 input.className='endpoint-custom-input';
 input.dataset.path=path;
 input.dataset.kind='text';
 input.placeholder=t('config.endpoint.customPlaceholder');
 input.setAttribute('aria-label',t('config.endpoint.customAria',{label}));
 const configured=getPath(working,path);
 const suggestion=getPath(loaded?.formDefaults,path);
 const initialValue=(configured===undefined||configured===null||configured==='')?suggestion??configured:configured;
 input.value=initialValue==null?'':String(initialValue);
 row.append(input);

 const warningEl=document.createElement('p');
 warningEl.className='field-warning';
 warningEl.setAttribute('role','status');
 warningEl.hidden=true;
 row.append(warningEl);

 if(note){
  const small=document.createElement('small');
  small.textContent=note;
  row.append(small);
 }
 container.append(row);

 let isDisabled=false;
 let isFollowsSession=false;
 let customMode=registeredEndpoints.length===0&&!String(input.value||'').trim();

 function syncRefreshState(){
  refreshBtn.disabled=isDisabled||endpointsRefreshing;
  refreshBtn.textContent=t(endpointsRefreshing?'config.endpoint.refreshing':'config.endpoint.refresh');
 }
 function syncOptions(){
  syncRefreshState();
  select.disabled=isDisabled;
  if(isFollowsSession){
   select.replaceChildren();
   const opt=document.createElement('option');
   opt.value='';
   opt.textContent=t('config.placeholder.followsSession');
   select.append(opt);
   select.value='';
   input.hidden=true;
   warningEl.hidden=true;
   warningEl.textContent='';
   return;
  }
  const currentVal=String(input.value??'').trim();
  const currentNorm=normalizeEndpointId(currentVal);
  const blockedNorm=checkCollision?normalizeEndpointId(activeWasapiOutputEndpointId()):'';
  select.replaceChildren();

  const placeholder=document.createElement('option');
  placeholder.value='';
  placeholder.textContent=t('config.endpoint.placeholder');
  select.append(placeholder);

  let matchedRegisteredId=null;
  const seen=new Set();
  for(const item of registeredEndpoints){
   const itemId=String(item.id).trim();
   const itemNorm=normalizeEndpointId(itemId);
   if(!itemNorm||seen.has(itemNorm))continue;
   seen.add(itemNorm);
   const isCurrent=Boolean(currentNorm&&itemNorm===currentNorm);
   if(isCurrent)matchedRegisteredId=itemId;
   const isBlocked=Boolean(checkCollision&&blockedNorm&&itemNorm===blockedNorm);
   const baseLabel=item.isDefault?t('config.endpoint.optionDefault',{name:item.name||itemId}):(item.name||itemId);
   const option=document.createElement('option');
   option.value=itemId;
   option.dataset.i18nPreserve='';
   option.textContent=isBlocked?t('config.endpoint.optionUnavailable',{name:baseLabel}):baseLabel;
   if(isBlocked&&!isCurrent)option.disabled=true;
   select.append(option);
  }

  let hasDisconnectedOption=false;
  if(currentVal&&!matchedRegisteredId&&!customMode){
   const disconnected=document.createElement('option');
   disconnected.value=currentVal;
   disconnected.dataset.i18nPreserve='';
   disconnected.textContent=t('config.endpoint.optionDisconnected',{id:currentVal});
   select.append(disconnected);
   hasDisconnectedOption=true;
  }

  const customOpt=document.createElement('option');
  customOpt.value=CUSTOM_ENDPOINT_VALUE;
  customOpt.textContent=t('config.endpoint.customOption');
  select.append(customOpt);

  if(customMode||(registeredEndpoints.length===0&&!currentVal)){
   customMode=true;
   select.value=CUSTOM_ENDPOINT_VALUE;
   input.hidden=false;
  }else if(matchedRegisteredId){
   select.value=matchedRegisteredId;
   input.hidden=true;
  }else if(hasDisconnectedOption){
   select.value=currentVal;
   input.hidden=true;
  }else{
   select.value='';
   input.hidden=true;
  }

  const hasCollision=Boolean(!isDisabled&&checkCollision&&blockedNorm&&currentNorm&&currentNorm===blockedNorm);
  if(hasCollision){
   warningEl.hidden=false;
   warningEl.textContent=t('config.endpoint.collisionWarning');
  }else if(!isDisabled&&registeredEndpoints.length===0){
   warningEl.hidden=false;
   warningEl.textContent=t('config.endpoint.emptyFallback');
  }else{
   warningEl.hidden=true;
   warningEl.textContent='';
  }
 }
 function setDisabled(nextDisabled,{followsSession=false}={}){
  isDisabled=Boolean(nextDisabled);
  isFollowsSession=Boolean(followsSession);
  input.disabled=isDisabled;
  if(isFollowsSession){
   input.value='';
   input.placeholder=t('config.placeholder.followsSession');
   customMode=false;
  }else{
   input.placeholder=t('config.endpoint.customPlaceholder');
  }
  syncOptions();
 }

 select.addEventListener('change',()=>{
  clearFieldError(input);
  if(select.value===CUSTOM_ENDPOINT_VALUE){
   customMode=true;
   input.hidden=false;
   syncOptions();
   input.focus?.();
   return;
  }
  customMode=false;
  input.hidden=true;
  input.value=select.value;
  markDirty();
  syncAllEndpointCollisions();
  updateActionButtons();
 });
 input.addEventListener('input',()=>{
  clearFieldError(input);
  markDirty();
  syncAllEndpointCollisions();
  updateActionButtons();
 });
 input.addEventListener('change',()=>{
  clearFieldError(input);
  syncAllEndpointCollisions();
  updateActionButtons();
 });
 refreshBtn.onclick=()=>refreshEndpoints();

 const picker={path,input,select,refreshBtn,warningEl,syncOptions,syncRefreshState,setDisabled};
 endpointPickers.push(picker);
 input._picker=picker;
 syncOptions();
 return input;
}
function subdisclosure(parentFieldset,key,title){
 const details=document.createElement('details');
 details.className='config-subdisclosure';
 details.dataset.section=key;
 details.open=openDisclosures.has(key);
 details.addEventListener('toggle',()=>{if(details.open)openDisclosures.add(key);else openDisclosures.delete(key);});
 const summary=document.createElement('summary');
 summary.textContent=title;
 details.append(summary);
 const wrap=document.createElement('div');
 wrap.className='subdisclosure-body';
 const body=document.createElement('div');
 body.className='config-fields';
 wrap.append(body);
 details.append(wrap);
 parentFieldset.append(details);
 return body;
}
const FR_COMPILER_MAX_BYTES=512*1024;
const FR_COMPILER_MAX_PAYLOAD_BYTES=1024*1024;
const FR_SHELF_PRESETS=Object.freeze({
 flat:{bassShelfDb:0,bassShelfHz:125,trebleShelfDb:0,trebleShelfHz:2500,shelfQ:0.7071},
 'studio-nearfield':{bassShelfDb:3.5,bassShelfHz:160,trebleShelfDb:-1.5,trebleShelfHz:3000,shelfQ:0.55},
 'living-room-speaker':{bassShelfDb:5.5,bassShelfHz:140,trebleShelfDb:-2.2,trebleShelfHz:2800,shelfQ:0.55},
 'cinema-atmos':{bassShelfDb:6.5,bassShelfHz:110,trebleShelfDb:-2.5,trebleShelfHz:2500,shelfQ:0.6}
});
const FR_COMPILER_DEFAULTS=Object.freeze({
 curveMode:'raw-5128',leftText:'',leftFilename:'',rightText:'',rightFilename:'',targetText:'',targetFilename:'',targetIsInverse:false,
 shelfPreset:'flat',...FR_SHELF_PRESETS.flat,taps:2048,name:'',statusText:'',statusTone:'',result:null
});
function frCompilerDraft(){
 rendererDrafts.frCompiler??={...FR_COMPILER_DEFAULTS};
 for(const [key,value] of Object.entries(FR_COMPILER_DEFAULTS))rendererDrafts.frCompiler[key]??=value;
 return rendererDrafts.frCompiler;
}
function frCompilerDisplayNumber(value){
 const number=Number(value);
 return Number.isFinite(number)?number.toFixed(2):t('common.unavailable');
}
function frCompilerStatus(draft,text,tone=''){
 draft.statusText=text;draft.statusTone=tone;
}
function frCompilerFileStem(filename){
 return String(filename??'').replace(/\.[^.\\/]+$/,'').trim();
}
function frCompilerResponseSummary(response,draft){
 const format=response?.detectedFormat??response?.format??t('config.fr.unknownFormat');
 const t7=response?.t7Verification??response?.t7??{};
 const channelValue=response?.channelCount??response?.channels??(response?.stereo===true||draft.rightText?'stereo':'mono');
 const isStereo=typeof channelValue==='number'?channelValue>1:String(channelValue).toLowerCase().includes('stereo');
 const channels=t(isStereo?'config.fr.channelStereo':'config.fr.channelMono');
 const taps=response?.taps??draft.taps;
 const preamp=response?.autoPreampDb??response?.autoPreamp?.db??response?.preampDb??response?.preamp;
 const t7Passed=typeof t7?.passed==='boolean'?t7.passed:typeof t7?.ok==='boolean'?t7.ok:null;
 const t7Status=t7Passed===false?t('config.fr.t7Failed'):t7Passed===true?t('config.fr.t7Passed'):t('config.fr.t7Checked');
 const lines=[
  t('config.fr.successFormat',{format}),
  t('config.fr.successChannels',{channels,taps}),
  t('config.fr.successPreamp',{value:frCompilerDisplayNumber(preamp)}),
  t('config.fr.successT7',{status:t7Status,maxGainDb:frCompilerDisplayNumber(t7?.maxGainDb??response?.maxGainDb),gain1khzDb:frCompilerDisplayNumber(t7?.gain1khzDb??response?.gain1khzDb)})
 ];
 for(const warning of Array.isArray(response?.warnings)?response.warnings:[])lines.push(t('config.fr.successWarning',{warning:String(warning)}));
 lines.push(t('config.fr.saveReminder'));
 return lines.join('\n');
}
function frCompilerErrorMessage(error,response){
 return formatFrCompilerError(error,response);
}
function renderFrCompiler(container){
 const draft=frCompilerDraft();
 const panel=document.createElement('details');
 panel.className='config-subdisclosure fr-compiler';
 panel.dataset.section='fr-compiler';
 const summary=document.createElement('summary');
 summary.id='frCompilerTitle';
 summary.textContent=t('config.fr.title');
 panel.append(summary);
 const body=document.createElement('div');
 body.className='subdisclosure-body fr-compiler-body';
 panel.append(body);
 const intro=document.createElement('p');
 intro.className='fr-compiler-intro';
 intro.textContent=t('config.fr.note');
 body.append(intro);
 const fileGrid=document.createElement('div');
 fileGrid.className='fr-compiler-file-grid';
 const makeFileRow=(kind,labelKey)=>{
  const row=document.createElement('div');row.className='fr-compiler-file-row';
  const label=document.createElement('label');label.className='fr-compiler-field-label';label.textContent=t(labelKey);
  const input=document.createElement('input');input.type='file';input.dataset.frInput=kind;
  input.setAttribute('accept','.csv,.txt,text/csv,text/plain');
  label.append(input);
  const selected=document.createElement('span');selected.className='fr-compiler-file-name';
  selected.textContent=draft[`${kind}Filename`]||t('config.fr.noFile');
  const clear=document.createElement('button');clear.type='button';clear.className='fr-compiler-clear';clear.textContent=t('config.fr.clear');
  clear.setAttribute('aria-label',t('config.fr.clearFile',{label:t(labelKey)}));
  clear.disabled=!draft[`${kind}Filename`];
  const setFileState=(filename,text)=>{
   draft[`${kind}Filename`]=filename;draft[`${kind}Text`]=text;
   selected.textContent=filename||t('config.fr.noFile');clear.disabled=!filename;
  };
  let readSequence=0;
  input.addEventListener('change',async()=>{
   const sequence=++readSequence;
   const file=input.files?.[0];
   if(!file){setFileState('','');return;}
   if(Number.isFinite(Number(file.size))&&Number(file.size)>FR_COMPILER_MAX_BYTES){
    setFileState('','');
    frCompilerStatus(draft,t('config.fr.fileTooLarge',{name:String(file.name??labelKey),size:512}), 'error');
    status.textContent=draft.statusText;status.dataset.tone=draft.statusTone;
    return;
   }
   try{
    const text=await file.text();
    if(sequence!==readSequence)return;
    const byteLength=new TextEncoder().encode(text).byteLength;
    if(byteLength>FR_COMPILER_MAX_BYTES){
     setFileState('','');
     frCompilerStatus(draft,t('config.fr.fileTooLarge',{name:String(file.name??labelKey),size:512}), 'error');
    }else{
     setFileState(String(file.name??''),text);
     if(draft.statusTone==='error')frCompilerStatus(draft,'','');
    }
   }catch(error){
    setFileState('','');
    frCompilerStatus(draft,t('config.fr.fileReadFailed',{error:error?.message||t('common.unavailable')}),'error');
   }
   status.textContent=draft.statusText;status.dataset.tone=draft.statusTone;
  });
  clear.addEventListener('click',()=>{input.value='';setFileState('','');});
  row.append(label,selected,clear);fileGrid.append(row);
 };
 makeFileRow('left','config.fr.leftFile');
 makeFileRow('right','config.fr.rightFile');
 body.append(fileGrid);
 const controlGrid=document.createElement('div');controlGrid.className='fr-compiler-control-grid';
 const makeSelect=(key,labelKey,options,parent=controlGrid)=>{
  const row=document.createElement('label');row.className='fr-compiler-field';
  const title=document.createElement('span');title.textContent=t(labelKey);
  const select=document.createElement('select');select.dataset.frField=key;
  for(const [value,text] of options){const option=document.createElement('option');option.value=value;option.textContent=text;select.append(option);}
  select.value=String(draft[key]);row.append(title,select);parent.append(row);return select;
 };
 const curveMode=makeSelect('curveMode','config.fr.curveMode',[
  ['raw-5128',t('config.fr.curveRaw5128')],['raw-gras-711',t('config.fr.curveRawGras711')],['raw-custom-target',t('config.fr.curveRawCustomTarget')],['relative-error',t('config.fr.curveRelativeError')],['direct-eq',t('config.fr.curveDirectEq')]
 ]);
 const targetRow=document.createElement('div');targetRow.className='fr-compiler-target-row';
 const targetLabel=document.createElement('label');targetLabel.className='fr-compiler-field-label';targetLabel.textContent=t('config.fr.targetFile');
 const targetInput=document.createElement('input');targetInput.type='file';targetInput.dataset.frInput='target';targetInput.setAttribute('accept','.csv,.txt,text/csv,text/plain');targetLabel.append(targetInput);
 const targetSelected=document.createElement('span');targetSelected.className='fr-compiler-file-name';targetSelected.textContent=draft.targetFilename||t('config.fr.noFile');
 const targetClear=document.createElement('button');targetClear.type='button';targetClear.className='fr-compiler-clear';targetClear.textContent=t('config.fr.clear');targetClear.setAttribute('aria-label',t('config.fr.clearFile',{label:t('config.fr.targetFile')}));targetClear.disabled=!draft.targetFilename;
 targetRow.append(targetLabel,targetSelected,targetClear);controlGrid.append(targetRow);
 const targetInverseRow=document.createElement('label');targetInverseRow.className='fr-compiler-checkbox';
 const targetInverse=document.createElement('input');targetInverse.type='checkbox';targetInverse.dataset.frField='targetIsInverse';targetInverse.checked=Boolean(draft.targetIsInverse);
 targetInverseRow.append(targetInverse,document.createTextNode?.(t('config.fr.targetInverse'))??(()=>{const span=document.createElement('span');span.textContent=t('config.fr.targetInverse');return span;})());
 controlGrid.append(targetInverseRow);
 const targetFileState=(filename,text)=>{draft.targetFilename=filename;draft.targetText=text;targetSelected.textContent=filename||t('config.fr.noFile');targetClear.disabled=!filename;};
 let targetReadSequence=0;
 targetInput.addEventListener('change',async()=>{
  const sequence=++targetReadSequence;const file=targetInput.files?.[0];
  if(!file){targetFileState('','');return;}
  if(Number.isFinite(Number(file.size))&&Number(file.size)>FR_COMPILER_MAX_BYTES){targetFileState('','');frCompilerStatus(draft,t('config.fr.fileTooLarge',{name:String(file.name??t('config.fr.targetFile')),size:512}),'error');status.textContent=draft.statusText;status.dataset.tone=draft.statusTone;return;}
  try{
   const text=await file.text();if(sequence!==targetReadSequence)return;
   if(new TextEncoder().encode(text).byteLength>FR_COMPILER_MAX_BYTES){targetFileState('','');frCompilerStatus(draft,t('config.fr.fileTooLarge',{name:String(file.name??t('config.fr.targetFile')),size:512}),'error');}
   else{targetFileState(String(file.name??''),text);if(draft.statusTone==='error')frCompilerStatus(draft,'','');}
  }catch(error){targetFileState('','');frCompilerStatus(draft,t('config.fr.fileReadFailed',{error:error?.message||t('common.unavailable')}),'error');}
  status.textContent=draft.statusText;status.dataset.tone=draft.statusTone;
 });
 targetClear.addEventListener('click',()=>{targetInput.value='';targetFileState('','');});
 const shelfPreset=makeSelect('shelfPreset','config.fr.shelfPreset',[
  ['flat',t('config.fr.shelfFlat')],['studio-nearfield',t('config.fr.shelfStudioNearfield')],['living-room-speaker',t('config.fr.shelfLivingRoomSpeaker')],['cinema-atmos',t('config.fr.shelfCinemaAtmos')],['custom',t('config.fr.shelfCustom')]
 ]);
 const shelfGrid=document.createElement('div');shelfGrid.className='fr-compiler-shelf-grid';
 const shelfSpecs=[['bassShelfDb','config.fr.bassShelfDb','-12','12','0.1','dB'],['bassShelfHz','config.fr.bassShelfHz','30','500','1','Hz'],['trebleShelfDb','config.fr.trebleShelfDb','-12','12','0.1','dB'],['trebleShelfHz','config.fr.trebleShelfHz','1000','12000','10','Hz'],['shelfQ','config.fr.shelfQ','0.3','1.5','0.01','']];
 const shelfInputs=new Map();
 for(const [key,labelKey,min,max,step,unit] of shelfSpecs){
  const row=document.createElement('label');row.className='fr-compiler-field';const title=document.createElement('span');title.textContent=t(labelKey);const input=document.createElement('input');input.type='number';input.dataset.frField=key;input.value=String(draft[key]);input.min=min;input.max=max;input.step=step;if(unit)input.dataset.unit=unit;row.append(title,input);shelfGrid.append(row);shelfInputs.set(key,input);
  const editShelf=()=>{draft[key]=input.value;shelfPreset.value='custom';draft.shelfPreset='custom';};
  input.addEventListener('input',editShelf);input.addEventListener('change',editShelf);
 }
 controlGrid.append(shelfGrid);
 const outputGrid=document.createElement('div');outputGrid.className='fr-compiler-output-grid';
 const taps=makeSelect('taps','config.fr.taps',[["1024",'1024'],["2048",'2048'],["4096",'4096']],outputGrid);
 const nameRow=document.createElement('label');nameRow.className='fr-compiler-field';const nameTitle=document.createElement('span');nameTitle.textContent=t('config.fr.name');const nameInput=document.createElement('input');nameInput.type='text';nameInput.dataset.frField='name';nameInput.value=draft.name;nameRow.append(nameTitle,nameInput);outputGrid.append(nameRow);controlGrid.append(outputGrid);
 const syncShelfPreset=()=>{const values=FR_SHELF_PRESETS[shelfPreset.value];if(!values)return;Object.assign(draft,values);for(const [key,input] of shelfInputs)input.value=String(draft[key]);};
 shelfPreset.addEventListener('change',()=>{draft.shelfPreset=shelfPreset.value;syncShelfPreset();});
 curveMode.addEventListener('change',()=>{draft.curveMode=curveMode.value;targetRow.hidden=curveMode.value!=='raw-custom-target';targetInverseRow.hidden=targetRow.hidden;});
 targetInverse.addEventListener('change',()=>{draft.targetIsInverse=targetInverse.checked;});
 taps.addEventListener('change',()=>{draft.taps=Number(taps.value);});
 nameInput.addEventListener('input',()=>{draft.name=nameInput.value;});
 targetRow.hidden=curveMode.value!=='raw-custom-target';targetInverseRow.hidden=targetRow.hidden;
 body.append(controlGrid);
 const compile=document.createElement('button');compile.type='button';compile.className='fr-compiler-compile';compile.dataset.frCompile='true';compile.textContent=t('config.fr.compile');
 const status=document.createElement('p');status.className='fr-compiler-status';status.setAttribute('aria-live','polite');status.setAttribute('role','status');status.dataset.tone=draft.statusTone;status.textContent=draft.statusText;
 body.append(compile,status);
 const readNumber=(key,min,max)=>{
  const raw=draft[key];
  const text=raw==null?'':String(raw).trim();
  const value=text===''?Number.NaN:Number(text);
  if(!Number.isFinite(value)||value<min||value>max)throw Error(t('config.fr.rangeError',{field:t(`config.fr.${key}`),min,max}));
  return value;
 };
 const compileFr=async()=>{
  const leftText=String(draft.leftText??'');
  if(!leftText){frCompilerStatus(draft,t('config.fr.leftRequired'),'error');status.textContent=draft.statusText;status.dataset.tone=draft.statusTone;return;}
  if(draft.curveMode==='raw-custom-target'&&!draft.targetText){frCompilerStatus(draft,t('config.fr.targetRequired'),'error');status.textContent=draft.statusText;status.dataset.tone=draft.statusTone;return;}
  let bassShelfDb,bassShelfHz,trebleShelfDb,trebleShelfHz,shelfQ;
  try{
   bassShelfDb=readNumber('bassShelfDb',-12,12);bassShelfHz=readNumber('bassShelfHz',30,500);trebleShelfDb=readNumber('trebleShelfDb',-12,12);trebleShelfHz=readNumber('trebleShelfHz',1000,12000);shelfQ=readNumber('shelfQ',0.3,1.5);
  }catch(error){frCompilerStatus(draft,error.message,'error');status.textContent=draft.statusText;status.dataset.tone=draft.statusTone;return;}
  const trimmedName=String(draft.name??'').trim()||frCompilerFileStem(draft.leftFilename);
  const payload={format:'auto',curveMode:draft.curveMode,leftText,leftFilename:draft.leftFilename,rightText:draft.rightText||null,rightFilename:draft.rightFilename||null,targetText:draft.curveMode==='raw-custom-target'?(draft.targetText||null):null,targetFilename:draft.curveMode==='raw-custom-target'?(draft.targetFilename||null):null,targetIsInverse:draft.curveMode==='raw-custom-target'?Boolean(draft.targetIsInverse):false,shelfPreset:draft.shelfPreset,bassShelfDb,bassShelfHz,trebleShelfDb,trebleShelfHz,shelfQ,taps:Number(draft.taps),maxBoostDb:6.0,name:trimmedName||null};
  const bodyText=JSON.stringify(payload);
  if(new TextEncoder().encode(bodyText).byteLength>FR_COMPILER_MAX_PAYLOAD_BYTES){
   frCompilerStatus(draft,t('config.fr.payloadTooLarge',{size:1024}),'error');status.textContent=draft.statusText;status.dataset.tone=draft.statusTone;return;
  }
  const startLoaded=loaded,startId=id,startDraft=draft;
  const syncStatusUi=()=>{
   const liveStatus=$('fields')?.querySelector('.fr-compiler-status')??status;
   liveStatus.textContent=draft.statusText;liveStatus.dataset.tone=draft.statusTone;
  };
  compile.disabled=true;frCompilerStatus(draft,t('config.fr.compiling'),'live');syncStatusUi();
  try{
   const response=await ensureAuthorizedWrite('/api/web/binaural/calibration/compile-fr',{method:'POST',body:bodyText});
   if(loaded!==startLoaded||id!==startId||rendererDrafts.frCompiler!==startDraft)return;
   if(!response?.ok)throw Object.assign(Error(frCompilerErrorMessage(null,response)),{body:response});
   const policyInput=findInput('outputProcessing.headphoneCalibration.compensationPolicy');
   const policy=String(policyInput?.value??'').trim()||'auto';
   const source=response.source==='personal'||response.source==='model-5128'?response.source:'model-5128';
   const populated={
    source,firFile:response.firFile,digest:response.digest,reference:response.reference,compensationPolicy:policy
   };
   for(const [key,value] of Object.entries(populated)){
    const input=findInput(`outputProcessing.headphoneCalibration.${key}`);if(!input)continue;
    input.value=value==null?'':String(value);input._fieldEdited=true;clearFieldError(input);
    if(typeof globalThis.Event==='function'){input.dispatchEvent?.(new Event('input',{bubbles:true}));input.dispatchEvent?.(new Event('change',{bubbles:true}));}
   }
   panel.open=source==='model-5128';
   const sourceInput=findInput('outputProcessing.headphoneCalibration.source');
   if(sourceInput)triggerControlEvent(sourceInput,'change');
   draft.result=response;frCompilerStatus(draft,frCompilerResponseSummary(response,draft),'live');
   syncStatusUi();
   markDirty();
  }catch(error){
   if(loaded!==startLoaded||id!==startId||rendererDrafts.frCompiler!==startDraft)return;
   frCompilerStatus(draft,frCompilerErrorMessage(error),'error');syncStatusUi();
  }finally{compile.disabled=false;}
 };
 compile.addEventListener('click',()=>compileFr());
 container.append(panel);
 return panel;
}
function syncSchemaVersionMeta(){
 const meta=$('schemaVersionMeta');
 if(!meta)return;
 if(working&&working.version!=null){
  meta.textContent=t('config.meta.schemaVersion',{version:working.version});
  meta.hidden=false;
 }else{
  meta.textContent='';
  meta.hidden=true;
 }
}
function renderStereoGain(body){
 const row=document.createElement('div');
 row.className='config-field';
 const title=document.createElement('label');
 title.textContent=t('config.field.stereoGainDb');
 const input=document.createElement('input');
 input.id='pcmStereoGainDb';
 title.setAttribute('for',input.id);
 input.dataset.path='pcmCapture.stereoGainDb';
 input.dataset.kind='number';
 const footer=document.createElement('small');
 footer.className='stereo-gain-help';
 const note=document.createElement('span');
 note.id='pcmStereoGainHint';
 addDescribedBy(input,note.id);
 const reset=document.createElement('button');
 reset.type='button';
 reset.dataset.resetStereoGain='true';
 reset.textContent=t('config.stereoGain.reset');
 reset.setAttribute('aria-controls',input.id);
 footer.append(note,reset);
 const paddedLabel=document.createElement('label');
 paddedLabel.className='stereo-gain-option';
 const padded=document.createElement('input');
 padded.type='checkbox';
 padded.dataset.path='pcmCapture.allowPaddedStereo';
 padded.dataset.kind='checkbox';
 const caption=document.createElement('span');
 caption.textContent=t('config.stereoGain.padded');
 const explanation=document.createElement('small');
 explanation.id='pcmPaddedStereoHint';
 explanation.textContent=t('config.stereoGain.paddedNote');
 addDescribedBy(padded,explanation.id);
 paddedLabel.append(padded,caption);
 row.append(title,input,footer,paddedLabel,explanation);
 body.append(row);
 let accepted='';
 const refresh=()=>{
  note.className='';
  note.textContent=t(input.disabled?'config.stereoGain.disabled':'config.stereoGain.note');
  reset.disabled=input.disabled||input.value==='0';
 };
 const show=value=>{
  setNumberText(input,value);
  accepted=input.value;
  refresh();
 };
 input.syncStereoGain=()=>{
  const gain=working.pcmCapture?.stereoGainDb;
  const padding=working.pcmCapture?.allowPaddedStereo;
  padded.indeterminate=padding!==undefined&&typeof padding!=='boolean';
  padded.checked=padding===undefined||padding===true;
  // Omission means unity. Never coerce malformed JSON (e.g. null or "-3").
  show(gain===undefined?0:Number.isFinite(gain)?gain:'');
 };
 const commit=next=>{
  const previous=accepted,wasDirty=dirty;
  clearFieldError(input);
  show(next);
  if(accepted===previous)return;
  markDirty();
  message(t('config.stereoGain.changed',{gain:accepted}),false,{undo:{dismissOnEdit:true,restore(){
   if(findInput(input.dataset.path)!==input)return;
   clearFieldError(input);
   show(previous);
   markDirty();
   if(!wasDirty){
    dirty=false;
    $('dirtyState').dataset.tone='';
    announceStatus($('dirtyState'),'');
    updateActionButtons();
   }
   message(t('config.stereoGain.undone'));
  }}});
 };
 input.syncStereoGain();
 bindNumber(input,{
  spec:PCM_STEREO_GAIN,identity:()=>numberContext(input),commit,
  draft:()=>{clearFieldError(input);refresh();markDirty();},
  preview:next=>{
   const invalid=next==null&&input.value!==accepted;
   note.className=invalid?'field-warning':'';
   note.textContent=t(invalid?'config.err.InvalidStereoGainDb':'config.stereoGain.note');
  }
 });
 reset.onclick=()=>{
  if(input.disabled||findInput(input.dataset.path)!==input)return;
  commit(PCM_STEREO_GAIN.reset);
  input.focus?.({preventScroll:true});
 };
 padded.addEventListener('change',()=>{
  if(padded.disabled||findInput(padded.dataset.path)!==padded)return;
  padded.indeterminate=false;
  clearFieldError(padded);
  markDirty();
 });
 return enabled=>{input.disabled=!enabled;padded.disabled=!enabled;refresh();};
}
function renderLsacFilter(body){
 const installed=loaded?.formDefaults?.stereoDownmixFilter;
 const available=working.lsac?.enabled===true&&typeof installed==='string'&&/^[A-Za-z]:[\\/].+\.nbf$/i.test(installed);
 // Keep the optional action outside the input's label.
 const group=available?document.createElement('div'):body;
 if(available){group.className='config-field';body.append(group);}
 const input=field(group,'lsac.filterFile',t('config.field.lsacFilterFile'),'text');
 if(!working.lsac?.enabled)return;
 // The browser only has a path. Warn about likely mistakes without using
 // the suffix to validate the contents or blocking a renderer change.
 const note=document.createElement('small');
 note.id='lsacFilterGuide';
 note.setAttribute('aria-live','polite');
 input.parentElement.append(note);
 addDescribedBy(input,note.id);
 const refresh=()=>{
  const wav=/\.wave?$/i.test(input.value.trim());
  const copy=t(wav?'config.note.lsacFilterWav':'config.note.lsacFilterFile');
  if(note.textContent===copy)return;
  note.className=wav?'field-warning':'';
  note.textContent=copy;
 };
 input.addEventListener('input',refresh);
 input.addEventListener('change',refresh);
 refresh();
 if(!available)return;
 input.id='lsacFilterFile';
 const button=document.createElement('button');
 button.type='button';
 button.dataset.stereoDownmix='true';
 button.setAttribute('aria-controls',input.id);
 const description=document.createElement('small');
 description.id='stereoDownmixHelp';
 description.textContent=t('config.lsac.downmixHelp');
 addDescribedBy(button,description.id);
 group.append(button,description);
 const key=path=>path.replaceAll('/','\\').toLowerCase();
 const selected=()=>key(input.value)===key(installed);
 const blocked=()=>!hostConnected||loading||presetBusy||writeBusy||rawDirty||loaded?.repairError||
  loaded?.formDefaults?.stereoDownmixFilter!==installed||refreshStereoDownmix!==sync;
 const sync=()=>{
  const current=selected();
  button.disabled=Boolean(current||blocked());
  const label=t(current?'config.lsac.downmixSelected':'config.lsac.useDownmix');
  if(button.textContent!==label)button.textContent=label;
 };
 refreshStereoDownmix=sync;
 sync();
 const fill=path=>{
  input.value=path;
  triggerControlEvent(input,'input');
  input.focus?.({preventScroll:true});
 };
 button.onclick=async()=>{
  if(blocked()||selected())return;
  const previous=input.value;
  if(previous.trim()&&!await askBeforeChange('config.lsac.replaceDraft','config.lsac.useDownmix'))return;
  if(blocked()||input.value!==previous)return;
  const wasDirty=dirty;
  fill(installed);
  message(t('config.lsac.downmixFilled'),false,{undo:{dismissOnEdit:true,restore(){
   if(refreshStereoDownmix!==sync||!selected())return;
   fill(previous);
   if(!wasDirty){
    dirty=false;
    $('dirtyState').dataset.tone='';
    announceStatus($('dirtyState'),'');
    updateActionButtons();
   }
   message(t('config.lsac.downmixUndone'));
  }}});
 };
}
let recenterUi=null,recenterRequest=null,midiPickerUi=null;
function updateMidiPickerConnection(){
 midiPickerUi?.syncConnection?.();
}
function isCrossfeedTrackingMode(){
 const draftCrossfeed=working?.renderer==='binaural'&&working?.binaural?.mode==='crossfeed';
 const liveCrossfeed=sessionRunning&&lastStatus?.backend?.session?.playback?.renderer==='binaural'&&lastStatus?.backend?.session?.playback?.binaural?.mode==='crossfeed';
 return draftCrossfeed||liveCrossfeed;
}
function activeTrackingSession(){
 const session=lastStatus?.backend?.session;
 if(!hostConnected||!sessionRunning||id!=='playback'||working?.renderer!=='binaural'||working?.binaural?.mode==='crossfeed'||isSessionFaultedState(lastStatus))return null;
 if(session?.playback?.renderer!=='binaural'||session.playback.binaural?.mode==='crossfeed'||session.playback.binaural?.headTracking?.enabled!==true)return null;
 return typeof session.id==='string'&&session.id?session:null;
}
function trackingSourceSubtitle(tracker){
 const source=tracker?.source;
 if(!source||source==='none')return t('config.tracking.none');
 const port=Number.isInteger(tracker?.port)&&tracker.port>0?tracker.port:4242;
 if(source==='opentrack')return `OpenTrack · 127.0.0.1:${port}`;
 if(source==='osc')return `Supperware Bridgehead · OSC · 127.0.0.1:${port}`;
 if(source==='midi')return 'Supperware · USB-MIDI';
 if(source==='usb-imu'){
  return Number.isInteger(tracker?.serialPort)&&tracker.serialPort>0
   ?`CCTrack · USB-CDC · COM${tracker.serialPort}`
   :'CCTrack · USB-CDC';
 }
 return trackerSourceLabel(source)??String(source);
}
function updateRecenterControl(){
 const crossfeed=isCrossfeedTrackingMode();
 const session=activeTrackingSession(),status=session?.headTrackingStatus;
 if(!session||recenterRequest?.sessionId!==session.id)recenterRequest=null;
 if(!recenterUi)return;
 const {bar,button,note,hint,sourceEl}=recenterUi;
 const activeConfig=session?.playback?.binaural?.headTracking??working?.binaural?.headTracking;
 const port=Number.isInteger(activeConfig?.port)&&activeConfig.port>0?activeConfig.port:4242;
 if(sourceEl){
  const subtitle=trackingSourceSubtitle({...HEAD_TRACKING_DEFAULTS,...activeConfig});
  if(sourceEl.textContent!==subtitle)sourceEl.textContent=subtitle;
 }
 const ready=!crossfeed&&status?.fresh===true&&status.fault==null;
 const request=recenterRequest;
 if(request?.phase==='pending'&&request.revision){
  if(status?.recenteredUs===request.revision)request.phase='done';
  else if(Date.now()-request.start>=2500){request.phase='failed';request.error=null;}
 }
 button.disabled=crossfeed||!ready||request?.phase==='pending'||loading||writeBusy||presetBusy;
 let text=t('config.tracking.inactive');
 let tone='';
 let hintText='';
 if(crossfeed){
  text=t('config.tracking.crossfeedFixed');
 }else if(session){
  if(request?.phase==='pending'){
   text=t('config.tracking.pending');
  }else if(request?.phase==='failed'){
   text=formatRecenterError(request.error,{port});
   tone='warn';
  }else if(ready){
   text=t(request?.phase==='done'?'config.tracking.centered':'config.tracking.ready');
   tone='live';
  }else{
   text=formatTrackerFault(status?.fault,status?.faultDetail,{port});
   tone=status?.fault&&status.fault!=='noData'?'warn':'';
   hintText=t('config.tracking.unlockHint');
  }
 }
 if(note.textContent!==text)note.textContent=text;
 if(bar&&bar.dataset.tone!==tone)bar.dataset.tone=tone;
 if(hint){
  if(hint.textContent!==hintText)hint.textContent=hintText;
  hint.hidden=!hintText;
 }
}
async function recenterTracker(){
 updateRecenterControl();
 const session=activeTrackingSession();
 if(!session||!recenterUi||recenterUi.button.disabled)return;
 const request={sessionId:session.id,phase:'pending',start:Date.now(),revision:null,error:null};
 recenterRequest=request;
 updateRecenterControl();
 try{
  const reply=await requestHeadRecenter({sessionId:session.id,send:ensureAuthorizedWrite});
  if(reply?.queued===true&&Number.isSafeInteger(reply.revisionUs)&&reply.revisionUs>0)request.revision=reply.revisionUs;
  else request.phase='failed';
 }catch(error){
  request.error=error;
  request.phase='failed';
 }
 if(recenterRequest!==request)return;
 updateRecenterControl();
 schedulePoll(250);
}
function midiInputPicker(panel,tracker){
 const row=document.createElement('div');
 row.className='config-field endpoint-field';
 const label=document.createElement('label');
 label.setAttribute('for','trackerMidiInputs');
 const title=document.createElement('span');
 title.textContent=t('config.tracking.midiInputs');
 label.append(title);
 const group=document.createElement('div');
 group.className='endpoint-picker-row';
 const select=document.createElement('select');
 select.id='trackerMidiInputs';
 select.dataset.midiInputs='true';
 const scan=document.createElement('button');
 scan.type='button';
 scan.className='endpoint-refresh';
 scan.dataset.scanMidi='true';
 scan.textContent=t('config.tracking.scanMidi');
 scan.setAttribute('aria-controls',select.id);
 group.append(select,scan);

 const input=document.createElement('input');
 input.type='text';
 input.className='endpoint-custom-input';
 input.dataset.path='binaural.headTracking.midiDevice';
 input.dataset.kind='text';
 input.placeholder=t('config.tracking.midiCustomPlaceholder');
 input.setAttribute('aria-label',t('config.tracking.midiCustomAria',{label:t(trackerLabels.midiDevice[0])}));
 input._initialConfigured=getPath(working,'binaural.headTracking.midiDevice');
 input.value=String(tracker.midiDevice??'');
 input._trackerStart=input.value;

 const feedback=document.createElement('small');
 feedback.id='trackerMidiStatus';
 feedback.setAttribute('role','status');
 addDescribedBy(select,feedback.id);
 addDescribedBy(input,feedback.id);

 let available=[];
 let explicitCustomMode=false;
 let scanning=false;
 let statusKey='config.tracking.midiNote';

 function syncOptions(){
  select.replaceChildren();
  const empty=document.createElement('option');
  empty.value='';
  empty.textContent=t('config.tracking.selectMidi');
  select.append(empty);

  const nameCounts=new Map();
  for(const item of available){
   const cleanName=typeof item.name==='string'?item.name.trim():'';
   if(cleanName)nameCounts.set(cleanName,(nameCounts.get(cleanName)??0)+1);
  }
  const seenNames=new Map();
  let unnamedIndex=0;
  for(const item of available){
   const option=document.createElement('option');
   option.value=item.midiDevice;
   option.title=item.midiDevice;
   option.dataset.i18nPreserve='';
   const cleanName=typeof item.name==='string'?item.name.trim():'';
   if(cleanName){
    if(nameCounts.get(cleanName)>1){
     const count=(seenNames.get(cleanName)??0)+1;
     seenNames.set(cleanName,count);
     option.textContent=`${cleanName} (${count})`;
    }else{
     option.textContent=cleanName;
    }
   }else{
    unnamedIndex+=1;
    option.textContent=t('config.tracking.midiUnnamed',{index:unnamedIndex});
   }
   select.append(option);
  }

  const customOpt=document.createElement('option');
  customOpt.value=CUSTOM_ENDPOINT_VALUE;
  customOpt.textContent=t('config.tracking.midiCustomOption');
  select.append(customOpt);

  const currentVal=String(input.value??'');
  const matched=currentVal?available.find(device=>device.midiDevice===currentVal):null;
  if(explicitCustomMode||(currentVal&&!matched)){
   select.value=CUSTOM_ENDPOINT_VALUE;
   input.hidden=false;
  }else if(matched){
   select.value=matched.midiDevice;
   input.hidden=true;
  }else{
   select.value='';
   input.hidden=true;
  }
 }

 function syncConnection(){
  scan.disabled=scanning||!hostConnected;
  if(!hostConnected){
   feedback.textContent=t('config.tracking.midiOffline');
  }else if(scanning){
   feedback.textContent=t('config.tracking.scanningMidi');
  }else{
   feedback.textContent=t(statusKey);
  }
 }

 const onManualEdit=()=>{
  clearFieldError(input);
  input._trackerEdited=true;
  markDirty();
 };
 input.addEventListener('input',onManualEdit);
 input.addEventListener('change',onManualEdit);

 select.addEventListener('change',()=>{
  clearFieldError(input);
  select.removeAttribute('aria-invalid');
  if(select.value===CUSTOM_ENDPOINT_VALUE){
   explicitCustomMode=true;
   input.hidden=false;
   input.focus?.();
   return;
  }
  explicitCustomMode=false;
  input.hidden=true;
  if(select.value===''){
   input.value='';
   input._trackerEdited=true;
   markDirty();
   return;
  }
  if(!available.some(device=>device.midiDevice===select.value))return;
  input.value=select.value;
  input._trackerEdited=true;
  markDirty();
 });

 scan.onclick=async()=>{
  if(scan.disabled||!hostConnected)return;
  scanning=true;
  syncConnection();
  try{
   const result=await ensureAuthorizedGet('head-tracking/midi-inputs');
   if(findInput(input.dataset.path)!==input)return;
   if(result?.inputsOpened!==false||!Array.isArray(result.devices))throw Error('MidiInputsUnavailable');
   available=result.devices.filter(item=>item?.selectable===true&&typeof item.midiDevice==='string'&&item.midiDevice);
   // A scan never selects a device or rewrites an existing manual ID.
   syncOptions();
   statusKey=available.length?'config.tracking.midiFound':'config.tracking.midiEmpty';
  }catch(error){
   if(error?.offline){
    hostConnected=false;
    setHostOfflineStatus();
    updateActionButtons();
   }else{
    statusKey='config.tracking.midiFailed';
   }
  }finally{
   scanning=false;
   syncConnection();
  }
 };

 row.append(label,group,input,feedback);
 panel.append(row);
 midiPickerUi={syncConnection};
 syncOptions();
 syncConnection();
}
function renderHeadTracking(container){
 midiPickerUi=null;
 const saved=working.binaural.headTracking;
 // A malformed object is kept intact for repair in the JSON editor.
 if(saved!==undefined&&(!saved||typeof saved!=='object'||Array.isArray(saved)))return;
 const tracker={...HEAD_TRACKING_DEFAULTS,...saved};
 const bar=document.createElement('div');
 bar.className='tracking-live-bar';
 bar.dataset.trackingLiveBar='true';
 bar.dataset.tone='';
 const header=document.createElement('div');
 header.className='tracking-live-header';
 const title=document.createElement('strong');
 title.className='tracking-live-title';
 title.textContent=t('config.tracking.liveTitle');
 const sourceEl=document.createElement('span');
 sourceEl.className='tracking-live-source';
 sourceEl.textContent=trackingSourceSubtitle(tracker);
 header.append(title,sourceEl);
 const note=document.createElement('small');
 note.id='headTrackingFeedback';
 note.className='tracking-live-feedback';
 note.setAttribute('role','status');
 const button=document.createElement('button');
 button.type='button';
 button.className='tracking-live-recenter';
 button.dataset.recenter='true';
 button.setAttribute('aria-keyshortcuts','Control+Alt+H');
 button.setAttribute('aria-describedby','headTrackingFeedback');
 button.textContent=t('config.tracking.recenter');
 button.onclick=recenterTracker;
 const hint=document.createElement('small');
 hint.className='tracking-live-hint';
 hint.hidden=true;
 bar.append(header,note,button,hint);
 container.append(bar);
 recenterUi={bar,button,note,hint,sourceEl};
 updateRecenterControl();
 const panel=subdisclosure(container,'binaural-tracking',t('config.tracking.title'));
 function add(key,kind='text',options=null,noteText=''){
  const control=field(panel,'binaural.headTracking.'+key,t(trackerLabels[key][0]),kind,options,noteText);
  if(kind==='checkbox'){
   control.indeterminate=typeof tracker[key]!=='boolean';
   control.checked=tracker[key]===true;
   control._trackerStart=control.checked;
  }else{
   control.value=String(tracker[key]??'');
   control._trackerStart=control.value;
   if(kind==='integer')control.inputMode='numeric';
  }
  return control;
 }
 const sources=[
  {value:'none',label:t('config.tracking.none')},
  {value:'opentrack',label:'OpenTrack · 127.0.0.1:4242'},
  {value:'osc',label:'Supperware Bridgehead · OSC'},
  {value:'midi',label:'Supperware · USB-MIDI'},
  {value:'usb-imu',label:'CCTrack · USB-CDC'},
 ];
 if(!sources.some(option=>option.value===tracker.source)){
  sources.unshift({value:tracker.source??'',label:String(tracker.source),disabled:true});
 }
 add('source','text',sources,t('config.tracking.note'));
 const enabledLocked=tracker.source==='none'&&tracker.enabled===false;
 const enabledControl=add('enabled','checkbox',null,tracker.source==='none'?t('config.tracking.enableDisabledNote'):'');
 enabledControl.disabled=enabledLocked;
 if(tracker.source==='none'&&!enabledLocked){
  // Keep an imported {source: "none", enabled: true} (or non-boolean) state
  // focusable and repairable in the form, then lock once explicitly cleared.
  enabledControl.addEventListener('change',()=>{
   if(!enabledControl.checked)enabledControl.disabled=true;
  });
 }
 if(tracker.source==='opentrack'){
  const axes=[t('config.tracking.yaw'),t('config.tracking.pitch'),t('config.tracking.roll')];
  const options=Array.from({length:8},(_,value)=>({
   value,label:value?axes.filter((_,i)=>value&(1<<i)).join(' + '):t('config.tracking.none')
  }));
  if(!options.some(option=>option.value===tracker.invertAxes)){
   options.unshift({value:tracker.invertAxes??'',label:String(tracker.invertAxes),disabled:true});
  }
  add('invertAxes','integer',options);
  // An old or malformed explicit port stays editable instead of being hidden.
  if(tracker.port!==4242)add('port','integer');
 }else if(tracker.source==='osc'){
  add('port','integer');
  add('oscPath','text',null,t('config.tracking.oscNote'));
 }else if(tracker.source==='usb-imu'){
  add('serialPort','integer',null,t('config.tracking.serialNote'));
 }else if(tracker.source==='midi'){
  midiInputPicker(panel,tracker);
 }
}
function renderHeadProfile(container){
 // The stored ABI selects the measured default with a null path. Keep the
 // selector and the last custom path strictly local to this editor.
 const row=document.createElement('label');
 row.className='config-field';
 const title=document.createElement('span');
 title.textContent=t('config.binaural.profile');
 title.append(scopeLabel(true));
 const select=document.createElement('select');
 select.dataset.binauralProfile='true';
 for(const [value,label] of [['sadie-h7',t('config.binaural.sadie')],['user-sofa',t('config.binaural.userSofa')]]){
  const option=document.createElement('option');
  option.value=value;option.textContent=label;select.append(option);
 }
 select.value=working.binaural.sofaFile?'user-sofa':rendererDrafts.profile??'sadie-h7';
 row.append(title,select);container.append(row);
 const input=field(container,'binaural.sofaFile',t('config.binaural.sofa'),'text',null,t('config.binaural.sofaNote'));
  renderLibraryQuickPick(input?.parentElement,'binaural.sofaFile','head');
 function showProfile(explicit=false){
  rendererDrafts.profile=select.value;
  input.disabled=select.value!=='user-sofa';
  input.parentElement.hidden=input.disabled;
  input.setAttribute('aria-required',String(!input.disabled));
  if(input.disabled){
   if(explicit)rendererDrafts.sofaFile=input.value;
   input.value='';
  }else if(explicit)input.value=rendererDrafts.sofaFile??'';
 }
 select.addEventListener('change',()=>{
  clearFieldError(input);
  showProfile(true);markDirty();
  if(!input.disabled)input.focus?.();
 });
 showProfile();
}
function libraryConfigRole(row){
 const raw=String(row?.role??'').toLowerCase();
 if(raw==='room'||raw==='room_brir')return 'room';
 if(raw==='artificial_head_5128'||raw==='reference-5128')return 'reference-5128';
 if(raw==='reference-711')return 'reference-711';
 if(raw==='simulation')return 'simulation';
 if(raw==='unknown')return 'unknown';
 return 'listener';
}
function libraryConfigEntry(row){
 const path=String(row?.path??row?.sofaPath??'');
 return {path,role:libraryConfigRole(row)};
}
function refreshSofaLibraryQuickPicks(result,targetSelect=null){
 const libraries=Array.isArray(result)?result:(result?.libraries??[]);
 const rows=libraries.filter(library=>library?.enabled!==false).flatMap(library=>Array.isArray(library?.results)?library.results:[]).filter(row=>isLibraryEntryAccepted(row));
 const selects=targetSelect?[targetSelect]:Array.from($('fields')?.querySelectorAll?.('[data-sofa-quick-pick]')??document.querySelectorAll?.('[data-sofa-quick-pick]')??[]);
 for(const select of selects){
  const roleFilter=select.dataset?.sofaQuickPick??'';
  const targetPath=select.dataset?.sofaTargetPath??'';
  let empty=Array.from(select.children??[]).find(option=>option.tagName==='OPTION'&&option.value==='')??select.querySelector?.('option[value=""]')??null;
  if(!empty){
   empty=document.createElement('option');
   empty.value='';
   empty.textContent=t('config.sofaLibrary.quickPick');
  }
  if(roleFilter==='library'){
   const current=new Set();
   try{for(const item of JSON.parse(String(findInput(targetPath||'binaural.sofaLibrary')?.value??'[]')))current.add(String(item?.path??item?.sofaPath??item??''));}catch{/* keep an empty selection for malformed drafts */}
   select.replaceChildren?.(empty);
   for(const row of rows){
    const entry=libraryConfigEntry(row);if(!entry.path)continue;
    const option=document.createElement('option');option.value=JSON.stringify(entry);
    option.textContent=`${entry.path.split(/[\\/]/).pop()||entry.path} · ${formatSofaEntryRole(entry.role)}`;
    option.title=entry.path;option.selected=current.has(entry.path);select.append(option);
   }
   continue;
  }
  const previousValue=String(select.value||findInput(targetPath)?.value||'').trim();
  select.replaceChildren?.(empty);
  let matched=false;
  for(const row of rows){
   if(normalizeLibraryEntryRole(row)!==roleFilter)continue;
   const path=String(row.path??row.sofaPath??'');
   if(!path)continue;
   const option=document.createElement('option');
   option.value=path;
   option.textContent=path;
   if(path===previousValue){option.selected=true;matched=true;}
   select.append(option);
  }
  select.value=matched?previousValue:'';
 }
}
function renderLibraryQuickPick(container,targetPath,roleFilter){
 if(!container||!globalThis.document?.createElement)return null;
 const select=document.createElement('select');select.dataset.sofaQuickPick=roleFilter;select.dataset.sofaTargetPath=targetPath;select.setAttribute('aria-label',t('config.sofaLibrary.quickPick'));
 if(roleFilter==='library'){select.multiple=true;select.size=5;}
 const empty=document.createElement('option');empty.value='';empty.textContent=t('config.sofaLibrary.quickPick');select.append(empty);container.append(select);
 select.addEventListener('change',()=>{
  const input=findInput(targetPath);
  if(roleFilter==='library'){
   if(!input)return;
   const entries=[...(select.selectedOptions??Array.from(select.children??[]).filter(option=>option.selected))].map(option=>option.value).filter(Boolean).map(value=>{try{return JSON.parse(value);}catch{return null;}}).filter(Boolean);
   input.value=JSON.stringify(entries);input._fieldEdited=true;
   if(typeof globalThis.Event==='function'){input.dispatchEvent?.(new Event('input',{bubbles:true}));input.dispatchEvent?.(new Event('change',{bubbles:true}));}
   markDirty();return;
  }
  if(!select.value)return;
  if(input&&roleFilter==='head'){
   const profile=$('fields')?.querySelector?.('[data-binaural-profile]')??document.querySelector?.('[data-binaural-profile]');
   if(profile&&profile.value!=='user-sofa'){
    profile.value='user-sofa';
    if(typeof globalThis.Event==='function')profile.dispatchEvent?.(new Event('change',{bubbles:true}));
   }
   input.disabled=false;
   if(input.parentElement)input.parentElement.hidden=false;
  }
  if(input){
   input.value=select.value;
   input._fieldEdited=true;
   if(typeof globalThis.Event==='function'){input.dispatchEvent?.(new Event('input',{bubbles:true}));input.dispatchEvent?.(new Event('change',{bubbles:true}));}
  }
  markDirty();
 });
 loadBinauralLibraries().then(result=>{
  refreshSofaLibraryQuickPicks(result,select);
 }).catch(()=>{});
 return select;
}
function mountBinauralLibraryPanel(container,{includeWizard=false}={}){
 const libraryHost=document.createElement('div');
 libraryHost.className='sofa-library-panel';
 libraryHost.dataset.section='sofa-library';
 container.append(libraryHost);
 const binauralClient=getBinauralClient();
 const applyHeadProfilePath=path=>{
  const profile=container.querySelector?.('[data-binaural-profile]')??$('fields')?.querySelector?.('[data-binaural-profile]');
  const sofaInput=findInput('binaural.sofaFile');
  rendererDrafts.profile=path?'user-sofa':'sadie-h7';
  if(profile){
   profile.value=rendererDrafts.profile;
   if(typeof globalThis.Event==='function')profile.dispatchEvent?.(new Event('change',{bubbles:true}));
  }
  if(sofaInput){
   sofaInput.value=path??'';
   sofaInput.disabled=!path;
   sofaInput._fieldEdited=true;
   if(sofaInput.parentElement)sofaInput.parentElement.hidden=!path;
   if(typeof globalThis.Event==='function'){
    sofaInput.dispatchEvent?.(new Event('input',{bubbles:true}));
    sofaInput.dispatchEvent?.(new Event('change',{bubbles:true}));
   }
  }
 };
 let onStartWizard=null;
 if(includeWizard){
  // The blind-listening session needs its own viewport so the scan results
  // and the configuration editor do not compete for the same scroll area.
  // Keep a hidden inline host as a fallback for browsers that block popups.
  const wizardHost=document.createElement('div');
  wizardHost.className='ear-selection-wizard';
  wizardHost.dataset.section='ear-selection-wizard';
  wizardHost.hidden=true;
  container.append(wizardHost);
  let wizard=null;
  let wizardWindow=null;
  const clearWizardUnloadHandlers=win=>{
   if(!win)return;
   try{win.onbeforeunload=null;win.onpagehide=null;}catch{/* popup may already be gone */}
  };
  const cancelActiveWizardForUnload=()=>{
   const currentWizard=wizard;
   const currentWindow=wizardWindow;
   wizard=null;
   wizardWindow=null;
   if(activeEarWizardCleanup===cancelActiveWizardForUnload)activeEarWizardCleanup=null;
   if(currentWizard)void currentWizard.cancel?.({keepalive:true});
   if(currentWindow&&!currentWindow.closed){try{clearWizardUnloadHandlers(currentWindow);currentWindow.close();}catch{/* popup may already be gone */}}
   wizardHost.hidden=true;
  };
  const closeWizardWindow=()=>{
   if(wizardWindow&&!wizardWindow.closed){try{clearWizardUnloadHandlers(wizardWindow);wizardWindow.close();}catch{/* popup may already be gone */}}
   wizardWindow=null;
   wizardHost.hidden=true;
   if(activeEarWizardCleanup===cancelActiveWizardForUnload)activeEarWizardCleanup=null;
  };
  const applyWizardWinner=winner=>{
   const sofaPath=winner?.sofaPath??null;
   working.binaural.sofaFile=sofaPath;
   applyHeadProfilePath(sofaPath);
   markDirty();
  };
  const popupMarkup=()=>{
   const pageCss=['style.css','shell.css','configuration.css','sofa-wizard.css'].map(file=>new URL(file,document.baseURI).href);
   const title=t('config.earWizard.title');
   return `<!doctype html><html lang="${document.documentElement.lang||'en'}" data-theme="${document.documentElement.dataset.theme||'dark'}"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>${title}</title>${pageCss.map(href=>`<link rel="stylesheet" href="${href}">`).join('')}</head><body class="configuration"><main id="earSelectionPopup"></main></body></html>`;
  };
  const mountInlineWizard=candidates=>{
   if(wizard&&wizard.container!==wizardHost){
    const stale=wizard;
    wizard=null;
    stale.onCancel=()=>{};
    void stale.cancel?.({keepalive:true});
   }
   wizardHost.hidden=false;
   if(!wizard)wizard=mountEarSelectionWizard(wizardHost,{client:binauralClient,candidates,config:working,onApply:winner=>{applyWizardWinner(winner);closeWizardWindow();},onCancel:()=>{closeWizardWindow();}});
   else{wizard.config=working;wizard.open(candidates);}
   activeEarWizardCleanup=cancelActiveWizardForUnload;
  };
  const openWizardWindow=candidates=>{
   const popup=globalThis.window?.open?.('','merula-ear-selection-wizard','popup=yes,width=820,height=900,resizable=yes,scrollbars=yes');
   if(!popup||popup.closed){
    mountInlineWizard(candidates);
    return;
   }
   if(wizard){
    const stale=wizard;
    wizard=null;
    stale.onCancel=()=>{};
    void stale.cancel?.({keepalive:true});
   }
   wizardWindow=popup;
   try{
    popup.document.open();popup.document.write(popupMarkup());popup.document.close();
    const host=popup.document.querySelector('#earSelectionPopup');
    if(!host)throw new Error('EarSelectionPopupHostMissing');
    host.className='ear-selection-wizard';
    host.dataset.section='ear-selection-wizard';
    wizardHost.hidden=true;
    const currentWizard=mountEarSelectionWizard(host,{client:binauralClient,candidates,config:working,onApply:winner=>{applyWizardWinner(winner);closeWizardWindow();},onCancel:()=>{closeWizardWindow();}});
    wizard=currentWizard;
    activeEarWizardCleanup=cancelActiveWizardForUnload;
    let popupUnloaded=false;
    const handlePopupUnload=()=>{
     if(popupUnloaded)return;
     popupUnloaded=true;
     clearWizardUnloadHandlers(popup);
     if(wizardWindow===popup)wizardWindow=null;
     if(wizard===currentWizard)wizard=null;
     if(activeEarWizardCleanup===cancelActiveWizardForUnload)activeEarWizardCleanup=null;
     void currentWizard.cancel?.({keepalive:true});
    };
    popup.onbeforeunload=handlePopupUnload;
    popup.onpagehide=handlePopupUnload;
    popup.addEventListener?.('pagehide',handlePopupUnload);
    popup.focus?.();
   }catch{
    clearWizardUnloadHandlers(popup);
    try{popup.close();}catch{/* ignore popup cleanup failures */}
    wizardWindow=null;
    mountInlineWizard(candidates);
   }
  };
  onStartWizard=candidates=>openWizardWindow(candidates);
 }
 return mountSofaLibraryPanel(libraryHost,{
  client:binauralClient,
  load:true,
  loadLibraries:loadBinauralLibraries,
  getConfig:()=>working,
  onLibrariesChanged:refreshSofaLibraryQuickPicks,
  onChange:(next,entry)=>{
   const activeMode=next?.binaural?.mode??working.binaural?.mode??'hybrid';
   const entryRole=normalizeLibraryEntryRole(entry);
   if(!isLibraryRoleApplicableForMode(entryRole,activeMode))return;
   working=next;
   if(entryRole==='room'){
    const brirInput=findInput('binaural.brirFile');
    if(!brirInput)return;
    brirInput.value=next.binaural?.brirFile??entry?.path??'';
    brirInput._fieldEdited=true;
    if(typeof globalThis.Event==='function'){
     brirInput.dispatchEvent?.(new Event('input',{bubbles:true}));
     brirInput.dispatchEvent?.(new Event('change',{bubbles:true}));
    }
    markDirty();
    return;
   }
   if(entryRole==='head'){
    applyHeadProfilePath(next.binaural?.sofaFile??entry?.path??'');
    markDirty();
   }
  },
  onStartWizard,
 });
}
function renderPersonalL1Compiler(container){
 const panel=document.createElement('details');panel.className='config-subdisclosure personal-l1-compiler';panel.dataset.section='personal-l1';
 const summary=document.createElement('summary');summary.textContent=t('config.l1.title');panel.append(summary);
 const body=document.createElement('div');body.className='subdisclosure-body personal-l1-body';panel.append(body);
 const note=document.createElement('p');note.className='personal-l1-note';note.dataset.l1Note='true';note.textContent=t('config.l1.requirement');body.append(note);
 const columns=document.createElement('div');columns.className='personal-l1-columns';body.append(columns);
 const left=[];const right=[];const counters={};
 const syncSideCount=side=>{
  const inputs=side==='left'?left:right;
  const filled=inputs.filter(input=>input.value.trim().length>0).length;
  const counter=counters[side];
  if(counter){
   counter.textContent=t('config.l1.slotCount',{count:filled});
   counter.dataset.complete=filled===5?'true':'false';
  }
 };
 for(const side of ['left','right']){
  const column=document.createElement('div');column.className='personal-l1-column';column.dataset.l1Side=side;
  const heading=document.createElement('div');heading.className='personal-l1-heading';
  const headingLabel=document.createElement('span');headingLabel.className='personal-l1-heading-label';headingLabel.textContent=t(side==='left'?'config.l1.left':'config.l1.right');
  const counter=document.createElement('span');counter.className='personal-l1-count';counter.dataset.l1Count=side;counter.setAttribute('aria-live','polite');
  counters[side]=counter;
  heading.append(headingLabel,counter);column.append(heading);
  for(let i=0;i<5;i++){
   const row=document.createElement('label');row.className='config-field';const title=document.createElement('span');title.textContent=t('config.l1.measurement',{index:i+1});
   const input=document.createElement('input');input.type='text';input.dataset.l1Measurement=side;input.dataset.l1Index=String(i);input.placeholder=t('config.l1.pathPlaceholder');
   const onSlotChange=()=>{
    if(input.value.trim())input.removeAttribute('aria-invalid');
    syncSideCount(side);
   };
   input.addEventListener('input',onSlotChange);
   input.addEventListener('change',onSlotChange);
   row.append(title,input);column.append(row);(side==='left'?left:right).push(input);
  }
  syncSideCount(side);
  columns.append(column);
 }
 const actions=document.createElement('div');actions.className='personal-l1-actions';
 const sensitivity=document.createElement('select');sensitivity.dataset.l1Sensitivity='true';
 for(const [value,key] of [['conservative','config.l1.sensitivity.conservative'],['nominal','config.l1.sensitivity.nominal'],['sensitive','config.l1.sensitivity.sensitive']]){const option=document.createElement('option');option.value=value;option.textContent=t(key);sensitivity.append(option);}
 sensitivity.value='nominal';
 const sensitivityRow=document.createElement('label');sensitivityRow.className='config-field personal-l1-sensitivity';const sensitivityTitle=document.createElement('span');sensitivityTitle.textContent=t('config.l1.sensitivityLabel');sensitivityRow.append(sensitivityTitle,sensitivity);actions.append(sensitivityRow);
 const compile=document.createElement('button');compile.type='button';compile.className='personal-l1-compile';compile.dataset.l1Compile='true';compile.textContent=t('config.l1.compile');actions.append(compile);
 body.append(actions);
 const result=document.createElement('div');result.className='personal-l1-status';result.dataset.l1Result='true';result.setAttribute('aria-live','polite');result.setAttribute('role','status');body.append(result);
 const setStatusText=(text,tone)=>{
  result.replaceChildren?.();
  result.textContent=text;
  result.dataset.tone=tone;
 };
 const formatSealState=value=>{
  if(value===false||value==='ok')return {state:'ok',label:t('config.l1.sealOk')};
  if(value===true||value==='leak')return {state:'leak',label:t('config.l1.sealLeakDetected')};
  return {state:'unknown',label:t('common.unavailable')};
 };
 const formatGainDb=value=>{
  const numericValue=Number(value);
  if(!Number.isFinite(numericValue))return t('common.unavailable');
  const normalized=Math.abs(numericValue)<0.05?0:numericValue;
  return normalized>0?`+${normalized.toFixed(1)}`:normalized.toFixed(1);
 };
 const renderCompiledSummary=compiled=>{
  const unavailable=t('common.unavailable');
  const formatRms=value=>Number.isFinite(Number(value))?Number(value).toFixed(2):unavailable;
  const leftSeal=formatSealState(compiled?.sealLeakLeft);
  const rightSeal=formatSealState(compiled?.sealLeakRight);
  const titleEl=document.createElement('div');titleEl.className='personal-l1-result-title';titleEl.textContent=t('config.l1.compiledTitle');
  const metricsEl=document.createElement('div');metricsEl.className='personal-l1-result-metrics';
  const sealGroup=document.createElement('div');sealGroup.className='personal-l1-metric';
  const sealLabel=document.createElement('span');sealLabel.className='personal-l1-metric-label';sealLabel.textContent=t('config.l1.sealLeakLabel');
  const leftBadge=document.createElement('span');leftBadge.className='personal-l1-badge';leftBadge.dataset.l1Seal='left';leftBadge.dataset.sealState=leftSeal.state;leftBadge.textContent=t('config.l1.sealLeft',{state:leftSeal.label});
  const rightBadge=document.createElement('span');rightBadge.className='personal-l1-badge';rightBadge.dataset.l1Seal='right';rightBadge.dataset.sealState=rightSeal.state;rightBadge.textContent=t('config.l1.sealRight',{state:rightSeal.label});
  sealGroup.append(sealLabel,leftBadge,rightBadge);
  const looGroup=document.createElement('div');looGroup.className='personal-l1-metric';
  const looLabel=document.createElement('span');looLabel.className='personal-l1-metric-label';looLabel.textContent=t('config.l1.looRmsLabel');
  const looValue=document.createElement('span');looValue.className='personal-l1-metric-value';looValue.dataset.l1Loo='true';looValue.textContent=t('config.l1.looRmsValue',{left:formatRms(compiled?.loo?.meanLeftRmsDb),right:formatRms(compiled?.loo?.meanRightRmsDb)});
  looGroup.append(looLabel,looValue);
  const gainGroup=document.createElement('div');gainGroup.className='personal-l1-metric';
  const gainLabel=document.createElement('span');gainLabel.className='personal-l1-metric-label';gainLabel.textContent=t('config.l1.gainRangeLabel');
  const gainValue=document.createElement('span');gainValue.className='personal-l1-metric-value';gainValue.dataset.l1Gain='true';gainValue.textContent=t('config.l1.gainRangeValue',{min:formatGainDb(compiled?.gainRangeDb?.minDb),max:formatGainDb(compiled?.gainRangeDb?.maxDb)});
  gainGroup.append(gainLabel,gainValue);
  metricsEl.append(sealGroup,looGroup,gainGroup);
  result.textContent='';
  result.replaceChildren(titleEl,metricsEl);
  result.dataset.tone='live';
 };
 compile.addEventListener('click',async()=>{
  syncSideCount('left');syncSideCount('right');
  const leftFiles=left.map(input=>input.value.trim()).filter(Boolean);
  const rightFiles=right.map(input=>input.value.trim()).filter(Boolean);
  if(leftFiles.length!==5||rightFiles.length!==5){
   for(const input of [...left,...right]){
    if(!input.value.trim())input.setAttribute('aria-invalid','true');
    else input.removeAttribute('aria-invalid');
   }
   setStatusText(t('config.l1.filesRequired'),'error');
   return;
  }
  for(const input of [...left,...right])input.removeAttribute('aria-invalid');
  const startLoaded=loaded,startId=id,startDrafts=rendererDrafts,startProfile=rendererDrafts.profile;
  compile.disabled=true;
  setStatusText(t('config.l1.compiling'),'live');
  try{
   const payload={sensitivity:sensitivity.value,leftFiles,rightFiles};
   const response=await getBinauralClient().compilePersonalL1(payload);
   if(loaded!==startLoaded||id!==startId||rendererDrafts!==startDrafts||rendererDrafts.profile!==startProfile)return;
   const compiled=response?.result??response;working.outputProcessing??={};working.outputProcessing.headphoneCalibration??={};
   working.outputProcessing.headphoneCalibration.source='personal';working.outputProcessing.headphoneCalibration.firFile=compiled?.firFile??'';working.outputProcessing.headphoneCalibration.digest=compiled?.digest??'';
   const sourceControl=findInput('outputProcessing.headphoneCalibration.source');const fir=findInput('outputProcessing.headphoneCalibration.firFile');const digest=findInput('outputProcessing.headphoneCalibration.digest');
   if(sourceControl){sourceControl.value='personal';sourceControl._fieldEdited=true;if(typeof globalThis.Event==='function'){sourceControl.dispatchEvent?.(new Event('input',{bubbles:true}));sourceControl.dispatchEvent?.(new Event('change',{bubbles:true}));}}
   if(fir){fir.value=working.outputProcessing.headphoneCalibration.firFile;fir._fieldEdited=true;if(typeof globalThis.Event==='function'){fir.dispatchEvent?.(new Event('input',{bubbles:true}));fir.dispatchEvent?.(new Event('change',{bubbles:true}));}}
   if(digest){digest.value=working.outputProcessing.headphoneCalibration.digest;digest._fieldEdited=true;if(typeof globalThis.Event==='function'){digest.dispatchEvent?.(new Event('input',{bubbles:true}));digest.dispatchEvent?.(new Event('change',{bubbles:true}));}}
   renderCompiledSummary(compiled);
   markDirty();
  }catch(error){
   if(loaded!==startLoaded||id!==startId||rendererDrafts!==startDrafts||rendererDrafts.profile!==startProfile)return;
   const code=error?.body?.error??error?.code;
   const detail=typeof error?.body?.detail==='string'?error.body.detail.trim():'';
   const guidance=(code&&errorGuidance[code]?.key?t(errorGuidance[code].key):resolveBackendErrorCode(code))||t('config.l1.failed');
   const message=detail&&detail!==guidance?t('config.l1.errorWithDetail',{message:guidance,detail}):guidance;
   setStatusText(message,'error');
  }
  finally{compile.disabled=false;}
 });
 container.append(panel);return panel;
}
function renderHeadphoneCalibration(){
 const body=group(t('config.binaural.calibrationGroup'),null,$('fields'),'headphone-calibration');
 const sourceControl=field(body,'outputProcessing.headphoneCalibration.source',t('config.binaural.calibrationSource'),'text', [{value:'bypass',label:t('config.binaural.calibrationBypass')},{value:'model-5128',label:t('config.binaural.calibrationModel')},{value:'personal',label:t('config.binaural.calibrationPersonal')}]);
 field(body,'outputProcessing.headphoneCalibration.firFile',t('config.binaural.calibrationFirFile'),'text');field(body,'outputProcessing.headphoneCalibration.digest',t('config.binaural.calibrationDigest'),'text');field(body,'outputProcessing.headphoneCalibration.reference',t('config.binaural.calibrationReference'),'text');
 field(body,'outputProcessing.headphoneCalibration.compensationPolicy',t('config.binaural.compensationPolicy'),'text',[{value:'auto',label:t('config.binaural.compensationAuto')},{value:'bypass-on-brir',label:t('config.binaural.compensationBypass')},{value:'force-apply',label:t('config.binaural.compensationForce')}]);
 const l1Panel=renderPersonalL1Compiler(body);
 const frPanel=renderFrCompiler(body);
 const syncCalibrationPanels=()=>{
  const source=sourceControl?.value??working.outputProcessing?.headphoneCalibration?.source??'bypass';
  const isPersonal=source==='personal';
  l1Panel.hidden=!isPersonal;
  if(!isPersonal)l1Panel.open=false;
  frPanel.open=source==='model-5128';
 };
 syncCalibrationPanels();
 sourceControl?.addEventListener?.('change',syncCalibrationPanels);
 return body;
}
function renderLoudnessControls(parent){
 if(working.outputBackend!=='wasapi')return;
 const details=document.createElement('details');details.className='config-disclosure';details.dataset.section='loudness';const summary=document.createElement('summary');summary.textContent=t('config.loudness.title');details.append(summary);const body=document.createElement('div');body.className='disclosure-body';details.append(body);
 const defaults=()=>({referenceSplDb:80,levels:[{splDb:40,lowDb:2,highDb:0.5},{splDb:80,lowDb:0,highDb:0}]});
 const normalize=value=>{const next={referenceSplDb:Number(value?.referenceSplDb??80),levels:Array.isArray(value?.levels)?value.levels.map(level=>({splDb:Number(level?.splDb??0),lowDb:Number(level?.lowDb??0),highDb:Number(level?.highDb??0)})):[]};return next;};
 let enabled=Boolean(working.outputProcessing?.loudness);let loudness=enabled?normalize(working.outputProcessing.loudness):defaults();
 if(enabled){working.outputProcessing.loudness=loudness;}
 const enabledRow=document.createElement('label');enabledRow.className='config-field';const enabledTitle=document.createElement('span');enabledTitle.textContent=t('config.loudness.enabled');const enabledInput=document.createElement('input');enabledInput.type='checkbox';enabledInput.dataset.loudnessEnabled='true';enabledInput.checked=enabled;enabledRow.append(enabledTitle,enabledInput);body.append(enabledRow);
 const reference=field(body,'outputProcessing.loudness.referenceSplDb',t('config.loudness.reference'),'number');
 const rows=document.createElement('div');rows.dataset.loudnessLevels='true';body.append(rows);
 const add=document.createElement('button');add.type='button';add.textContent=t('config.loudness.add');body.append(add);
 const syncDisabled=()=>{reference.disabled=!enabled;reference.parentElement.hidden=!enabled;rows.hidden=!enabled;for(const input of rows.querySelectorAll?.('[data-path]')??[])input.disabled=!enabled;add.disabled=!enabled;};
 const renderRows=()=>{rows.replaceChildren?.();for(const [index,level] of (loudness.levels??[]).entries()){const row=document.createElement('div');row.className='loudness-level';for(const [key,labelKey] of [['splDb','config.loudness.splDb'],['lowDb','config.loudness.lowDb'],['highDb','config.loudness.highDb']]){const input=document.createElement('input');input.type='text';input.dataset.path=`outputProcessing.loudness.levels.${index}.${key}`;input.dataset.kind='number';input.value=String(level?.[key]??'');input.setAttribute('aria-label',t(labelKey));input.addEventListener('input',()=>{if(!enabled)return;working.outputProcessing??={};working.outputProcessing.loudness=loudness;loudness.levels[index]??={};loudness.levels[index][key]=Number(input.value);input._fieldEdited=true;markDirty();});row.append(input);}const remove=document.createElement('button');remove.type='button';remove.textContent=t('config.loudness.remove');remove.addEventListener('click',()=>{if(!enabled)return;loudness.levels.splice(index,1);working.outputProcessing.loudness=loudness;renderRows();markDirty();});row.append(remove);rows.append(row);}};
 enabledInput.addEventListener('change',()=>{enabled=enabledInput.checked;working.outputProcessing??={};if(enabled){loudness=normalize(working.outputProcessing.loudness??defaults());working.outputProcessing.loudness=loudness;reference.value=String(loudness.referenceSplDb);reference._fieldEdited=true;}else delete working.outputProcessing.loudness;renderRows();syncDisabled();markDirty();});
 reference.addEventListener('input',()=>{if(!enabled)return;working.outputProcessing??={};working.outputProcessing.loudness=loudness;loudness.referenceSplDb=Number(reference.value);});
 add.addEventListener('click',()=>{if(!enabled)return;loudness.levels.push({splDb:(loudness.levels.at(-1)?.splDb??loudness.referenceSplDb??80)+1,lowDb:0,highDb:0});working.outputProcessing.loudness=loudness;renderRows();markDirty();});
 renderRows();syncDisabled();parent.append(details);return details;
}
const DRR_FR_COMP_FACTORS=[1,1,0.85,1.45,1.15,0.85];
const DRR_FR_COMP_SHELF_Q=0.45;
const DRR_FR_COMP_SAMPLE_RATE=48000;
function drrFrCompShelfCoefficients(gainDb,frequency,high){
 if(gainDb===0)return [1,0,0,0,0];
 const A=10**(gainDb/40);
 const omega=2*Math.PI*frequency/DRR_FR_COMP_SAMPLE_RATE;
 const sin=Math.sin(omega),cos=Math.cos(omega);
 const alpha=sin/(2*DRR_FR_COMP_SHELF_Q);
 const twoSqrtAAlpha=2*Math.sqrt(A)*alpha;
 let b0,b1,b2,a0,a1,a2;
 if(high){
  b0=A*((A+1)+(A-1)*cos+twoSqrtAAlpha);
  b1=-2*A*((A-1)+(A+1)*cos);
  b2=A*((A+1)+(A-1)*cos-twoSqrtAAlpha);
  a0=(A+1)-(A-1)*cos+twoSqrtAAlpha;
  a1=2*((A-1)-(A+1)*cos);
  a2=(A+1)-(A-1)*cos-twoSqrtAAlpha;
 }else{
  b0=A*((A+1)-(A-1)*cos+twoSqrtAAlpha);
  b1=2*A*((A-1)-(A+1)*cos);
  b2=A*((A+1)-(A-1)*cos-twoSqrtAAlpha);
  a0=(A+1)+(A-1)*cos+twoSqrtAAlpha;
  a1=-2*((A-1)+(A+1)*cos);
  a2=(A+1)+(A-1)*cos-twoSqrtAAlpha;
 }
 return [b0/a0,b1/a0,b2/a0,a1/a0,a2/a0];
}
function drrFrCompBiquadPower(coefficients,frequency){
 const [b0,b1,b2,a1,a2]=coefficients;
 const omega=2*Math.PI*frequency/DRR_FR_COMP_SAMPLE_RATE;
 const cos=Math.cos(omega),sin=Math.sin(omega),cos2=Math.cos(2*omega),sin2=Math.sin(2*omega);
 const numeratorReal=b0+b1*cos+b2*cos2;
 const numeratorImag=-b1*sin-b2*sin2;
 const denominatorReal=1+a1*cos+a2*cos2;
 const denominatorImag=-a1*sin-a2*sin2;
 const numerator=numeratorReal*numeratorReal+numeratorImag*numeratorImag;
 const denominator=denominatorReal*denominatorReal+denominatorImag*denominatorImag;
 return numerator/denominator;
}
function drrFrCompPolynomialPower(a,b,c,frequency){
 const omega=2*Math.PI*frequency/DRR_FR_COMP_SAMPLE_RATE;
 const cos=Math.cos(omega),sin=Math.sin(omega),cos2=Math.cos(2*omega),sin2=Math.sin(2*omega);
 const real=a+b*cos+c*cos2;
 const imag=-b*sin-c*sin2;
 return real*real+imag*imag;
}
function drrFrCompPinkWeight(frequency){
 const shelf=drrFrCompPolynomialPower(1.53512485958697,-2.69169618940638,1.19839281085285,frequency)
  /drrFrCompPolynomialPower(1,-1.69065929318241,0.73248077421585,frequency);
 const highPass=drrFrCompPolynomialPower(1,-2,1,frequency)
  /drrFrCompPolynomialPower(1,-1.99004745483398,0.99007225036621,frequency);
 return shelf*highPass/frequency;
}
function drrFrCompWetDiPower(frequency,gamma){
 if(gamma===0)return 1;
 const low=drrFrCompShelfCoefficients(3.8*gamma,320,false);
 const high=drrFrCompShelfCoefficients(-5.2*gamma,2800,true);
 const raw=freq=>drrFrCompBiquadPower(low,freq)*drrFrCompBiquadPower(high,freq);
 let reference=0;
 let response=0;
 for(let i=0;i<128;i++){
  const gridFreq=20*1000**(i/127);
  const weight=drrFrCompPinkWeight(gridFreq)*gridFreq;
  reference+=weight;
  response+=weight*raw(gridFreq);
 }
 return raw(frequency)*reference/response;
}
function computeDrrFrCompPreview({w,d,h,rt60MidS,externalization,drrFrontProtectDb,drrFrComp,preferenceTiltDbPerOct}){
 if(![w,d,h,rt60MidS,externalization,drrFrontProtectDb,drrFrComp,preferenceTiltDbPerOct].every(Number.isFinite)
   ||w<2.5||w>12||d<2.5||d>12||h<2.5||h>12||rt60MidS<0.1||rt60MidS>0.8||externalization<0||externalization>1
   ||drrFrontProtectDb<0||drrFrontProtectDb>24||drrFrComp<0||drrFrComp>1
   ||preferenceTiltDbPerOct<-1.2||preferenceTiltDbPerOct>0.6)return null;
 const volume=w*d*h;
 if(!Number.isFinite(volume)||volume<30||volume>250)return null;
 const surface=2*(w*d+d*h+w*h);
 const rListen=Math.min(3.5,Math.max(1.2,0.40*Math.sqrt(w*d)));
 const fSchroeder=Math.min(200,Math.max(105,2000*Math.sqrt(rt60MidS/volume)));
 if(!Number.isFinite(volume)||!Number.isFinite(surface)||surface<=0||!Number.isFinite(rListen)||!Number.isFinite(fSchroeder))return null;
 const qMonitor=f=>1+2.55*(f/1000)**0.78;
 const rtRatio=f=>{
  const oct=Math.log2(f/1000);
  return oct<0?1+0.38*(1-Math.exp(0.45*oct)):Math.max(0.45,1-0.105*oct);
 };
 const protection=10**(-0.5625*drrFrontProtectDb/10);
 const mean=0.161*volume/(surface*rt60MidS);
 const size=[w,h,d];
 const pPhys=f=>{
  const alpha=Math.min(0.95,1-Math.exp(-0.161*volume/(surface*rt60MidS*rtRatio(f))));
  const resistance=surface*alpha/(1-alpha);
  return 1+(16*Math.PI*rListen*rListen)/(qMonitor(f)*resistance);
 };
 const earlyE=f=>{
  let energy=0;
  for(let i=0;i<6;i++){
   const idx=Math.min(256,Math.max(0,Math.round(mean*DRR_FR_COMP_FACTORS[i]*32)));
   const pressure=Math.exp(-0.5*idx/32);
   const pole=0.12+0.19*(1-pressure);
   const omega=2*Math.PI*f/DRR_FR_COMP_SAMPLE_RATE;
   const h2=(1-pole)**2/(1+pole*pole-2*pole*Math.cos(omega));
   energy+=2*(pressure*0.265/size[i>>1])**2*h2;
  }
  return energy;
 };
 const pMerula=(f,gamma)=>1+(earlyE(f)+0.049/(1+(f/8000)**2))*drrFrCompWetDiPower(f,gamma)*externalization*externalization*protection;
 const gamma=drrFrComp===0?1:drrFrComp;
 const pPhys63=pPhys(63),pPhys1000=pPhys(1000);
 const pMerula63=pMerula(63,gamma),pMerula1000=pMerula(1000,gamma);
 const rawBassDb=10*Math.log10(pPhys63/pPhys1000)-10*Math.log10(pMerula63/pMerula1000);
 const bassFullDb=5.5*Math.tanh(Math.max(0,rawBassDb)/5.5);
 const bassDb=gamma*bassFullDb;
 const wetDi8kDb=10*Math.log10(drrFrCompWetDiPower(8000,gamma)/drrFrCompWetDiPower(1000,gamma));
 if(![rawBassDb,bassFullDb,bassDb,wetDi8kDb].every(Number.isFinite))return null;
 return {distance:rListen,fSchroeder,bassDb,wetDi8kDb,preferenceTiltDbPerOct};
}
function formatDrrFrCompDb(value){return `${value>=0?'+':''}${value.toFixed(1)}`;}
function updateDrrFrCompPreview(preview){
 const read=path=>{
  const input=findInput(path);
  if(!input)return Number.NaN;
  try{return numeric(input.value,false);}catch{return Number.NaN;}
 };
 const inputValues=['binaural.drrFrComp','binaural.preferenceTiltDbPerOct','binaural.roomDimsM.0','binaural.roomDimsM.1','binaural.roomDimsM.2','binaural.rt60MidS','binaural.externalization','binaural.drrFrontProtectDb'].map(read);
 preview.dataset.inputSignature=inputValues.join('|');
 const drrFrComp=read('binaural.drrFrComp');
 const result=computeDrrFrCompPreview({
  w:read('binaural.roomDimsM.0'),d:read('binaural.roomDimsM.1'),h:read('binaural.roomDimsM.2'),
  rt60MidS:read('binaural.rt60MidS'),externalization:read('binaural.externalization'),
  drrFrontProtectDb:read('binaural.drrFrontProtectDb'),drrFrComp,preferenceTiltDbPerOct:read('binaural.preferenceTiltDbPerOct'),
 });
 if(!result){preview.textContent='';preview.dataset.tone='';return;}
 const bass=formatDrrFrCompDb(result.bassDb);
 const wet8k=formatDrrFrCompDb(result.wetDi8kDb);
 const directMid='0.0';
 preview.textContent=t(drrFrComp===0?'config.binaural.drrFrCompPreviewOff':'config.binaural.drrFrCompPreviewActive',{
  fs:result.fSchroeder.toFixed(0),bass,wet8k,directMid,tilt:result.preferenceTiltDbPerOct===0?'':t('config.binaural.preferenceTiltPreview',{tilt:formatDrrFrCompDb(result.preferenceTiltDbPerOct)}),
 });
 preview.dataset.tone=drrFrComp===0?'off':'live';
}
function bindDrrFrCompPreview(preview){
 const paths=['binaural.drrFrComp','binaural.preferenceTiltDbPerOct','binaural.roomDimsM.0','binaural.roomDimsM.1','binaural.roomDimsM.2','binaural.rt60MidS','binaural.externalization','binaural.drrFrontProtectDb'];
 const update=()=>updateDrrFrCompPreview(preview);
 for(const path of paths){
  const input=findInput(path);
  input?.addEventListener('input',update);
  input?.addEventListener('change',update);
 }
 update();
}
function render(){
 recenterUi=null;
 midiPickerUi=null;
 refreshStereoDownmix=null;
 routePreview=null;eqController=null;endpointPickers=[];gainUnitButtons=[];delayUnitButtons=[];unitFieldBindings=[];masterLabelEl=null;trimHeaderEl=null;delayHeaderEl=null;eqFeedbackEl=null;refreshConvolutionUi=null;$('fields').replaceChildren();
 syncSchemaVersionMeta();
 if(!working||id!=='playback')updateNavigator(null);
 if(!working)return;
 if(id==='backend'){
  const body=group(t('config.group.backendDefaults'));
  if(working.version!=null){
   const legend=body.parentElement?.querySelector?.('legend');
   if(legend){
    const versionMeta=document.createElement('span');
    versionMeta.className='schema-version-meta';
    versionMeta.dataset.schemaVersion='true';
    versionMeta.textContent=t('config.meta.schemaVersion',{version:working.version});
    legend.append(versionMeta);
   }
  }
  field(body,'spatialFormat',t('config.field.spatialFormat'),'text',formats.map(({value,key})=>({value,label:t(key)})),t('config.note.spatialFormat'));
  field(body,'fullTiming',t('config.field.fullTiming'),'checkbox',null,t('config.note.fullTiming'));
  updateActionButtons();return;
 }
 const channelLabels=deviceChannels(working);
 const outputPlan=channelLabels.length===2?'2.0':layoutFor(working.outputLayout).id;

 renderParametricEq(channelLabels);

 // Keep keyboard traversal in the same order as the visible DSP sections.
 const calibrationPanel=disclosure('calibration',t('config.nav.calibration'),true);
 const calibrationPrefix=working.lsac?.enabled?'lsac':'outputProcessing';
 const calUnitBar=document.createElement('div');
 calUnitBar.className='unit-toolbar calibration-toolbar';
 const calUnitLeft=document.createElement('div');
 calUnitLeft.className='calibration-toolbar-units';
 calUnitLeft.append(createUnitToggle('gain'),createUnitToggle('delay'));
 const resetCalBtn=document.createElement('button');
 resetCalBtn.type='button';
 resetCalBtn.id='resetCalibration';
 resetCalBtn.className='cal-reset-btn';
 resetCalBtn.dataset.calReset='true';
 resetCalBtn.textContent=t('config.calibration.reset');
 const resetIcon=svgEl('svg',{viewBox:'0 0 16 16',width:16,height:16,'aria-hidden':'true',fill:'none',stroke:'currentColor','stroke-width':1.75,'stroke-linecap':'round','stroke-linejoin':'round'});
 resetIcon.append(svgEl('path',{d:'M2 2.5V7h4.5 M2.3 6.9A5.7 5.7 0 1 1 3 11'}));
 resetCalBtn.append(resetIcon);
 clearSoloBtnEl=document.createElement('button');
 clearSoloBtnEl.type='button';
 clearSoloBtnEl.id='clearSolo';
 clearSoloBtnEl.className='cal-clear-solo';
 clearSoloBtnEl.dataset.clearSolo='true';
 clearSoloBtnEl.hidden=soloChannels.size===0;
 clearSoloBtnEl.disabled=soloChannels.size===0;
 clearSoloBtnEl.textContent=t('config.calibration.clearSolo',{count:soloChannels.size});
 clearSoloBtnEl.onclick=()=>{
  if(soloChannels.size===0&&confirmedSoloChannels.size===0&&!(pendingSoloChannels&&pendingSoloChannels.size>0))return;
  soloChannels.clear();
  syncCalibrationSoloUi();
  void scheduleSoloSync();
 };
 const calActions=document.createElement('div');
 calActions.className='calibration-actions';
 calActions.append(clearSoloBtnEl,resetCalBtn);
 calUnitBar.append(calUnitLeft,calActions);
 calibrationPanel.append(calUnitBar);
 renderTestSignalToolbar(calibrationPanel);
 const wrap=document.createElement('div');wrap.className='config-channels calibration-matrix';
 const table=document.createElement('table');
 table.setAttribute('aria-label',t('config.group.calibration',{count:channelLabels.length}));
 table.setAttribute('aria-describedby','calibrationHint');
 const thead=document.createElement('thead');
 const tbody=document.createElement('tbody');
 const head=document.createElement('tr');
 const stdTh=document.createElement('th');stdTh.textContent=t('config.table.channel');stdTh.title=t('config.table.standardChannel');head.append(stdTh);
 trimHeaderEl=document.createElement('th');trimHeaderEl.textContent=t(gainUnit==='db'?'config.table.trimDb':'config.table.trim');head.append(trimHeaderEl);
 delayHeaderEl=document.createElement('th');delayHeaderEl.textContent=delayHeader();head.append(delayHeaderEl);
 trimHeaderEl.id='calGainHeader';
 delayHeaderEl.id='calDelayHeader';
 for(const [glyph,key] of [['S','config.table.solo'],['M','config.table.mute'],['Ø','config.table.polarity']]){
  const th=document.createElement('th');th.className='cal-toggle-col';th.textContent=glyph;
  th.title=t(key);th.setAttribute('aria-label',th.title);head.append(th);
 }
 const calTestTh=document.createElement('th');calTestTh.className='test-col-head';calTestTh.textContent=t('config.table.test');head.append(calTestTh);
 for(const th of head.children)th.scope='col';
 thead.append(head);
 table.append(thead,tbody);

 // Apply one update per pointer sample, even when the brush crosses several
 // rows. Solo lives in the session; mute and polarity belong to the preset.
 const setCalibrationFlags=(buttons,pressed)=>{
  if(buttons[0].dataset.calToggle==='solo'){
   for(const button of buttons){
    const index=Number(button.dataset.channelIndex);
    if(pressed)soloChannels.add(index);
    else soloChannels.delete(index);
   }
   syncCalibrationSoloUi();
   void scheduleSoloSync();
   return;
  }
  for(const button of buttons){
   setButtonPressed(button,pressed);
   setPath(working,button.dataset.path,pressed);
  }
  markDirty();
  updateCalibrationHighlights();
  updateTestSignalUi();
 };
 bindCalibrationBrush(table,setCalibrationFlags);
 calibrationRows=[];
 for(let i=0;i<channelLabels.length;i++){
  const label=channelLabels[i];
  const row=document.createElement('tr');const name=document.createElement('th');name.scope='row';row.append(name);
  const code=document.createElement('span');
  code.className='channel-code';
  code.textContent=label;
  name.append(code);
  row.dataset.channel=label;
  name.id=`calChannel${i}`;
  const position=document.createElement('span');
  position.className='channel-position';
  position.textContent=speakerLabel(outputPlan,label);
  name.append(position);
  for(const [key,kind,unitKind] of [['trim','number','gain'],['delayFrames','integer','delay']]){
   const cell=document.createElement('td');
   cell.className='calibration-value';
   const header=unitKind==='gain'?trimHeaderEl:delayHeaderEl;
   const input=field(cell,`${calibrationPrefix}.${key}.${i}`,`${label} ${header.textContent}`,kind,null,'',0,unitKind);
   input.setAttribute('aria-labelledby',`${name.id} ${header.id}`);
   visuallyHideLabel(cell);
   row.append(cell);
  }
  const createFlagButton=(fieldKey,glyph,ariaKey,toggleClass)=>{
   const cell=document.createElement('td');cell.className='cal-toggle-cell';
   const btn=document.createElement('button');
   btn.type='button';
   btn.className=`cal-toggle ${toggleClass}`;
   btn.textContent=glyph;
   btn.dataset.calToggle=fieldKey;
   btn.dataset.channelIndex=String(i);
   btn.title=t(ariaKey,{channel:label});
   btn.setAttribute('aria-label',btn.title);
   btn.onclick=()=>{if(!btn.disabled)setCalibrationFlags([btn],!isButtonPressed(btn));};
   if(fieldKey==='mute'||fieldKey==='invert'){
    const path=`${calibrationPrefix}.${fieldKey}.${i}`;
    btn.dataset.path=path;
    btn.dataset.kind='toggle';
    setButtonPressed(btn,Boolean(getPath(working,path)));
   }else{
    setButtonPressed(btn,soloChannels.has(i));
   }
   cell.append(btn);
   row.append(cell);
   return btn;
  };
  const soloBtn=createFlagButton('solo','S','config.calibration.soloAria','cal-toggle-solo');
  createFlagButton('mute','M','config.calibration.muteAria','cal-toggle-mute');
  createFlagButton('invert','Ø','config.calibration.polarityAria','cal-toggle-polarity');
  calibrationRows.push({index:i,row,soloBtn,controls:row.querySelectorAll('[data-path]')});
  row.append(createRowTestCell(row,()=>i,()=>channelLabels[i]));
  tbody.append(row);
 }
 resetCalBtn.addEventListener('click',()=>{
  const calBindings=unitFieldBindings.filter(b=>isCalibrationPath(b.input.dataset.path)&&b.input.dataset.path.startsWith(`${calibrationPrefix}.`));
  const snapshot={
   prefix:calibrationPrefix,
   trim:Array.isArray(working[calibrationPrefix]?.trim)?working[calibrationPrefix].trim.slice():null,
   delayFrames:Array.isArray(working[calibrationPrefix]?.delayFrames)?working[calibrationPrefix].delayFrames.slice():null,
   entries:calBindings.map(b=>{
    let raw=Number.NaN;
    try{raw=resolveUnitRawValue(b.input,b.unitKind);}catch{raw=Number.NaN;}
    return {
     path:b.input.dataset.path,
     unitKind:b.unitKind,
     rawValue:Number.isFinite(raw)?raw:null,
     value:b.input.value,
     edited:Boolean(b.input._edited)
    };
   })
  };
  working[calibrationPrefix]??={};
  working[calibrationPrefix].trim=channelLabels.map(()=>1);
  working[calibrationPrefix].delayFrames=channelLabels.map(()=>0);
  for(const b of calBindings){
   const neutral=b.unitKind==='gain'?1:0;
   clearFieldError(b.input);
   setUnitValue(b.input,b.unitKind,neutral);
   updateUnitReadout(b);
  }
  updateCalibrationHighlights();
  markDirty();
  updateActionButtons();
  message(t('config.calibration.resetDone'),false,{
   undo:{
    label:t('config.actions.undo'),
    restore(){
     working[snapshot.prefix]??={};
     if(snapshot.trim)working[snapshot.prefix].trim=snapshot.trim.slice();
     else delete working[snapshot.prefix].trim;
     if(snapshot.delayFrames)working[snapshot.prefix].delayFrames=snapshot.delayFrames.slice();
     else delete working[snapshot.prefix].delayFrames;
     const byPath=new Map(snapshot.entries.map(item=>[item.path,item]));
     for(const b of unitFieldBindings){
      const saved=byPath.get(b.input.dataset.path);
      if(!saved)continue;
      clearFieldError(b.input);
      if(saved.rawValue!==null&&Number.isFinite(saved.rawValue)){
       setUnitValue(b.input,b.unitKind,saved.rawValue);
      }else{
       b.input._rawValue=null;
       b.input._edited=saved.edited;
       b.input.value=saved.value;
       b.input._renderedValue='';
      }
      updateUnitReadout(b);
     }
     updateCalibrationHighlights();
     markDirty();
     updateActionButtons();
     message(t('config.calibration.undoDone'),false);
    }
   }
  });
 });
 wrap.append(table);calibrationPanel.append(wrap);
 const soloHint=document.createElement('p');
 soloHint.className='config-footnote cal-solo-hint';
 soloHint.id='calibrationHint';
 soloHint.textContent=t('config.calibration.soloHint');
 calibrationPanel.append(soloHint);
 syncCalibrationSoloUi();

 // Runtime levels and limiter.
 let body=group(t('config.group.masterLimiter'),true,$('fields'),'master');
 const masterUnitBar=document.createElement('div');
 masterUnitBar.className='unit-toolbar';
 masterUnitBar.append(createUnitToggle('gain'));
 body.parentElement.insertBefore?body.parentElement.insertBefore(masterUnitBar,body):body.append(masterUnitBar);
 const lsacGain=working.lsac?.enabled&&working.lsac.gain!=null;
 const limiterPath=working.lsac?.enabled&&working.lsac.limiter?'lsac.limiter':'outputProcessing.limiter';
 const masterInput=field(body,lsacGain?'lsac.gain':'master',t(gainUnit==='db'?'config.field.masterDb':'config.field.master'),'number',null,'',0,'gain');
 masterLabelEl=masterInput._titleEl;
 const enableStereoGain=renderStereoGain(body);
 field(body,'outputProcessing.bypass',t('config.field.bypass'),'checkbox',null,t('config.note.bypass'));
 field(body,limiterPath+'.enabled',t('config.field.limiterEnabled'),'checkbox');
 field(body,limiterPath+'.ceiling',t('config.field.limiterCeiling'));
 field(body,limiterPath+'.releaseMs',t('config.field.limiterRelease'));
 field(body,limiterPath+'.lookaheadFrames',t('config.field.limiterLookahead'),'integer','',t('config.note.limiterLookahead'));

 // LSAC owns its own filter bank.
 if(!working.lsac?.enabled){
  renderConvolution(channelLabels);
 }

 // Session routing and device configuration.
 body=group(t('config.group.outputDevice'),false,$('fields'),'device');
 field(body,'outputBackend',t('config.field.outputBackend'),'text',[
  {value:'asio',label:t('config.backend.asio')},
  {value:'aoip',label:t('config.backend.aoip')},
  {value:'wasapi',label:t('config.backend.wasapi')}
 ],t('config.note.outputBackend'));
 if(working.outputBackend==='asio'){
  field(body,'driver',t('config.field.driver'),'text',driverOptions(),t('config.note.driver'));
 }
 if(working.outputBackend==='wasapi'){
  endpointField(body,'wasapi.endpointId',t('config.field.wasapiEndpoint'),t('config.note.wasapiEndpoint'));
  const wasapiMode=field(body,'wasapi.mode',t('config.field.wasapiMode'),'text',[{value:'shared',label:t('config.option.wasapiShared')},{value:'exclusive',label:t('config.option.wasapiExclusive')}]);
  if(!wasapiMode.value)wasapiMode.value='shared';
  const wasapiPeriod=field(body,'wasapi.periodFrames',t('config.field.wasapiPeriod'),'integer',null,t('config.note.wasapiPeriod'));
  if(wasapiPeriod.value==='')wasapiPeriod.value='480';
  const updateWasapiPeriod=()=>{wasapiPeriod.disabled=wasapiMode.value!=='exclusive';};
  wasapiMode.addEventListener('change',updateWasapiPeriod);updateWasapiPeriod();
  if(working.renderer!=='binaural')renderLsacFilter(body);
 }
 const headphones=working.renderer==='binaural';
 if(headphones){
  const shared=working.outputBackend==='wasapi'&&(working.wasapi?.mode??'shared')==='shared';
  const rates=BINAURAL_DEVICE_RATES.map(value=>({
   value,label:shared&&value===DSP_SAMPLE_RATE?t('config.binaural.systemMix'):`${value/1000} kHz`
  }));
  // Do not replace an invalid imported rate with the first select option.
  const numericRate=typeof working.sampleRate==='number';
  if(!BINAURAL_DEVICE_RATES.includes(working.sampleRate)){
   rates.unshift({value:numericRate?working.sampleRate:'',label:JSON.stringify(working.sampleRate),disabled:true});
  }
  const sampleRate=field(body,'sampleRate',t('config.binaural.rateLabel'),'number',rates,t(shared?'config.binaural.sharedRate':'config.binaural.rate'));
  if(!numericRate)sampleRate.value='';
 }else field(body,'sampleRate',t('config.field.sampleRate'));
 field(body,'renderer',t('config.field.renderer'),'text',[
  {value:'roar',label:t('config.option.rendererRoar')},
  {value:'lira',label:t('config.option.rendererLira')},
  {value:'binaural',label:t('config.binaural.title'),disabled:working.outputBackend==='aoip'}
 ],t('config.note.renderer'));

 if(working.renderer==='binaural'){
  const binauralMode=working.binaural?.mode??'hybrid';
  body=group(t('config.binaural.title'),true,$('fields'),'binaural');
  field(body,'binaural.mode',t('config.binaural.mode'),'text',[
   {value:'crossfeed',label:t('config.binaural.crossfeed')},
   {value:'hybrid',label:t('config.binaural.hybrid')},
   {value:'brir',label:t('config.binaural.brir')}
  ],t('config.binaural.note'));
  field(body,'binaural.equalLoudnessMatch',t('config.binaural.match'),'checkbox');
  const headphonePanel=body.parentElement;
  if(binauralMode==='crossfeed'){
   field(body,'binaural.crossfeed.angleDeg',t('config.binaural.angle'));
   field(body,'binaural.crossfeed.feedDb',t('config.binaural.feed'));
   field(body,'binaural.crossfeed.lowpassHz',t('config.binaural.lowpass'));
   field(body,'binaural.crossfeed.itdUs',t('config.binaural.delay'));
  }else if(binauralMode==='brir'){
   field(body,'binaural.lfeGainDb',t('config.binaural.lfe'));
   body=group(t('config.binaural.profiles'),true,$('fields'),'profiles');
   const brirInput=field(body,'binaural.brirFile',t('config.binaural.wav'),'text',null,t('config.binaural.wavNote'));
   renderLibraryQuickPick(brirInput?.parentElement,'binaural.brirFile','room');
   const trim=field(body,'binaural.decayTrimS',t('config.binaural.decayTrim'),'number',null,t('config.binaural.decayTrimNote'));
   trim.inputMode='decimal';
   trim._decayStart=trim.value;
   mountBinauralLibraryPanel(body,{includeWizard:false});
  }else{
   field(body,'binaural.externalization',t('config.binaural.depth'));
   field(body,'binaural.rt60MidS',t('config.binaural.rt60'));
   field(body,'binaural.lfeGainDb',t('config.binaural.lfe'));
   field(body,'binaural.drrFrontProtectDb',t('config.binaural.drrFrontProtect'));
   const drrFrComp=field(body,'binaural.drrFrComp',t('config.binaural.drrFrComp'),'number',null,t('config.binaural.drrFrCompNote'));
   const drrFrCompPreview=document.createElement('small');
   drrFrCompPreview.className='drr-fr-comp-preview';
   drrFrCompPreview.setAttribute('aria-live','polite');
   drrFrComp.parentElement.append(drrFrCompPreview);
   field(body,'binaural.preferenceTiltDbPerOct',t('config.binaural.preferenceTilt'),'number',null,t('config.binaural.preferenceTiltNote'));
   const roomDimsGroup=document.createElement('div');
   roomDimsGroup.className='room-dims-group';
   roomDimsGroup.setAttribute('role','group');
   const roomDimsTitle=document.createElement('div');
   roomDimsTitle.className='room-dims-title';
   roomDimsTitle.id='binaural-room-dims-title';
   roomDimsTitle.textContent=t('config.binaural.roomDims');
   roomDimsGroup.setAttribute('aria-labelledby',roomDimsTitle.id);
   const roomDimsFields=document.createElement('div');
   roomDimsFields.className='room-dims-fields';
   for(const [index,key] of [[0,'config.binaural.roomWidth'],[1,'config.binaural.roomDepth'],[2,'config.binaural.roomHeight']]){
    field(roomDimsFields,`binaural.roomDimsM.${index}`,t(key));
   }
   const roomDimsNote=document.createElement('p');
   roomDimsNote.className='room-dims-note';
   roomDimsNote.textContent=t('config.binaural.roomDimsNote');
   roomDimsGroup.append(roomDimsTitle,roomDimsFields,roomDimsNote);
   body.append(roomDimsGroup);
   bindDrrFrCompPreview(drrFrCompPreview);
   const geometryBody=subdisclosure(body.parentElement,'binaural-geometry',t('config.binaural.geometryDisclosure'));
   field(geometryBody,'binaural.headRadiusMm',t('config.binaural.radius'));
   const dvf=field(geometryBody,'binaural.nearFieldDvf',t('config.binaural.dvf'),'checkbox',null,t('config.binaural.dvfNote'));
   if(typeof working.binaural.nearFieldDvf!=='boolean'){
    dvf.indeterminate=true;
    dvf.addEventListener('change',()=>{dvf.indeterminate=false;});
   }
   field(geometryBody,'binaural.maxDirectObjects',t('config.binaural.objects'),'integer');
   field(geometryBody,'binaural.hoaOrder',t('config.binaural.order'),'integer',[3,4]);
   field(geometryBody,'binaural.lowLatencyMode',t('config.binaural.lowLatencyMode'),'text',[
    {value:'auto',label:t('config.binaural.lowLatencyAuto')},{value:'standard',label:t('config.binaural.lowLatencyStandard')},{value:'jit',label:t('config.binaural.lowLatencyJit')}
   ]);
   // Head profiles and the decoder have different application times.
   body=group(t('config.binaural.profiles'),null,$('fields'),'profiles');
   const decoders=[{value:'bimagls',label:'BiMagLS'},{value:'magls-pc',label:'MagLS-PC'}];
   if(!decoders.some(option=>option.value===working.binaural.decoder)){
    decoders.unshift({value:working.binaural.decoder??'',label:String(working.binaural.decoder),disabled:true});
   }
   const decoder=field(body,'binaural.decoder',t('config.binaural.decoder'),'text',decoders,t('config.binaural.decoderNote'));
   decoder._titleEl.append(scopeLabel(false));
   const sofaLibraryInput=field(body,'binaural.sofaLibrary',t('config.binaural.sofaLibrary'),'text',null,t('config.binaural.sofaLibraryNote'));
   renderLibraryQuickPick(sofaLibraryInput?.parentElement,'binaural.sofaLibrary','library');

   renderHeadProfile(body);
   mountBinauralLibraryPanel(body,{includeWizard:true});
  }
  renderHeadphoneCalibration();
  renderHeadTracking(headphonePanel);
 }else{

 body=group(t('config.group.speakerLayout'),false,$('fields'),'layout');
 field(body,'outputLayout',t('config.field.outputLayout'),'text',outputLayouts.map(p=>({value:p.id,label:t('config.runtime.layoutValue',{layout:p.id,count:p.channels.length}),disabled:working.outputBackend==='wasapi'&&p.id!=='7.1.4'})),t(working.outputBackend==='wasapi'?'config.note.outputLayoutWasapi':'config.note.outputLayoutDefault'));

 }
 if(working.outputBackend==='wasapi')renderLoudnessControls($('fields'));
 // 5. Collapsed Disclosure: Device Routing (ASIO only)
 if(working.outputBackend==='asio'){
  const routingPanel=disclosure('routing',t('config.group.routingDisclosure'));
  const route=group(t('config.group.routing'),false,routingPanel);
  field(route,'channelOrder',t('config.field.channelOrder'),'text',[
   {value:'olr',label:t('config.option.orderStandard')},
   {value:'dvs-speakers',label:t('config.option.orderDvs'),disabled:working.renderer==='binaural'||working.outputLayout!=='7.1.4'},
   {value:'custom',label:t('config.option.orderCustom')}
  ],t('config.note.channelOrder'));
  routePreview=document.createElement('p');routePreview.className='route-preview';routePreview.dataset.routePreview='true';routePreview.setAttribute('aria-live','polite');route.parentElement.append(routePreview);
  const standard=channelLabels.map((_,i)=>i);
  const source=working.channelOrder==='custom'?(working.routing.sourceChannelIndices??standard):working.channelOrder==='olr'?standard:orders[working.channelOrder];
  if(working.channelOrder==='custom')working.routing.sourceChannelIndices??=standard.slice();
  const routeWrap=document.createElement('div');routeWrap.className='config-channels';const routeTable=document.createElement('table');const routeThead=document.createElement('thead');const routeTbody=document.createElement('tbody');const routeHead=document.createElement('tr');
  for(const title of [t('config.table.outputSlot'),t('config.table.channel'),t('config.table.asioDeviceChannel')]){const th=document.createElement('th');th.scope='col';th.setAttribute('scope','col');th.textContent=title;routeHead.append(th);}
  const routeTestTh=document.createElement('th');routeTestTh.scope='col';routeTestTh.setAttribute('scope','col');routeTestTh.className='test-col-head';routeTestTh.textContent=t('config.table.test');routeHead.append(routeTestTh);
  routeThead.append(routeHead);
  routeTable.append(routeThead,routeTbody);
  for(let i=0;i<channelLabels.length;i++){
   const row=document.createElement('tr');const slot=document.createElement('th');slot.scope='row';slot.textContent=String(i+1);row.append(slot);
   const speaker=document.createElement('td');
   if(working.channelOrder==='custom'){field(speaker,`routing.sourceChannelIndices.${i}`,t('config.field.slotChannel',{slot:i+1}),'integer',channelLabels.map((label,value)=>({value,label})));visuallyHideLabel(speaker);}
   else speaker.textContent=channelLabels[source?.[i]]??'?';
   row.append(speaker);
   const device=document.createElement('td');field(device,`routing.physicalChannels.${i}`,t('config.field.slotDeviceChannel',{slot:i+1}),'integer',null,'',1);visuallyHideLabel(device);row.append(device);
   const getLogicalChannel=()=>{
    if(working.channelOrder==='custom'){
     const idx=Number(working.routing?.sourceChannelIndices?.[i]);
     return Number.isInteger(idx)&&idx>=0&&idx<channelLabels.length?idx:i;
    }
    const idx=source?.[i];
    return Number.isInteger(idx)&&idx>=0&&idx<channelLabels.length?idx:i;
   };
   row.append(createRowTestCell(row,getLogicalChannel,()=>channelLabels[getLogicalChannel()]??`Ch ${i+1}`));
   routeTbody.append(row);
  }
  routeWrap.append(routeTable);route.parentElement.append(routeWrap);
 }
 updateTestSignalUi();

 // 6. Collapsed Disclosure: Advanced Audio (Source Policy, PCM Capture, Upmix, AoIP, Virtual Bass, Coordinate Mapping)
 const advancedPanel=disclosure('advanced-audio',t('config.group.advancedAudio'));
 body=group(t('config.group.sourceBuffering'),false,advancedPanel);
 const sourcePolicies=[{value:'fixed',label:t('config.option.sourceFixed')},{value:'unified',label:t('config.option.sourceUnified'),disabled:working.renderer==='lira'}];
 if(working.outputBackend==='aoip')sourcePolicies.unshift({value:'active',label:t('config.option.sourceActive')});
 field(body,'sourcePolicy',t('config.field.sourcePolicy'),'text',sourcePolicies);
 if(working.sourcePolicy==='unified'){
  const slotProfile=field(body,'unifiedSlotProfile',t('config.field.unifiedSlotProfile'),'text',[
   {value:'standard',label:t('common.standard')},
   {value:'dtsxHtCompact',label:t('config.option.slotCompact')}
  ],t('config.note.unifiedSlotProfile'));
  if(!slotProfile.value)slotProfile.value='standard';
  const primary=field(body,'unifiedPrimaryPolicy',t('config.field.unifiedPrimaryPolicy'),'text',[
   {value:'legacy',label:t('config.option.primaryLegacy')},
   {value:'objectCount',label:t('config.option.primaryObjectCount')}
  ],t('config.note.unifiedPrimaryPolicy'));
  if(!primary.value)primary.value='legacy';
 }
 if(working.sourcePolicy==='fixed'||(working.outputBackend==='asio'&&working.sourcePolicy!=='unified'))field(body,'sourceStream',t('config.field.sourceStream'),'integer');
 field(body,'mediaFoundation.enabled',t('config.field.mediaFoundation'),'checkbox');
 if(working.outputBackend==='asio'){
  field(body,'bufferFrames',t('config.field.bufferFrames'),'integer');
  field(body,'clockSync',t('config.field.clockSync'),'checkbox');
  field(body,'prebufferFrames',t('config.field.prebufferFrames'),'integer');
 }
 field(body,'drainTimeoutMs',t('config.field.drainTimeout'),'integer');

 body=group(t('config.group.pcmCapture'),false,advancedPanel);
 const pcmEnabled=field(body,'pcmCapture.enabled',t('config.field.pcmEnabled'),'checkbox',null,t('config.note.pcmEnabled'));
 const pcmEndpoint=endpointField(body,'pcmCapture.inputEndpointId',t('config.field.pcmEndpoint'),t('config.note.pcmEndpoint'),{checkCollision:true});
 const pcmPid=field(body,'pcmCapture.sourcePid',t('config.field.pcmPid'),'integer',null,t('config.note.pcmPid'));
 if(pcmPid.value==='')pcmPid.value='0';
 const pcmCaptureDll=field(body,'pcmCapture.captureDll',t('config.field.pcmCaptureDll'),'text');
 const pcmIngressDll=field(body,'pcmCapture.ingressDll',t('config.field.pcmIngressDll'),'text');
 function updatePcmFields(){
  const followsSession=working.sourcePolicy==='unified';
  enableStereoGain(pcmEnabled.checked);
  pcmEndpoint._picker.setDisabled(!pcmEnabled.checked||followsSession,{followsSession});
  for(const input of [pcmPid,pcmCaptureDll,pcmIngressDll])input.disabled=!pcmEnabled.checked;
 }
 pcmEnabled.addEventListener('change',updatePcmFields);updatePcmFields();

 if(working.outputLayout==='7.1.4'&&['roar','binaural'].includes(working.renderer)){
  body=group(t('config.group.pcmUpmix'),false,advancedPanel);
  const upmixEnabled=field(body,'wasapiUpmix.enabled',t('config.field.upmixEnabled'),'checkbox',null,t('config.note.upmixEnabled'));
  const upmixPaths=[
   field(body,'wasapiUpmix.dllPath',t('config.field.upmixDll'),'text',null,t('config.note.upmixDll')),
   field(body,'wasapiUpmix.modelPath',t('config.field.upmixModel'),'text'),
   field(body,'wasapiUpmix.freeSurroundDll',t('config.field.upmixFreeSurround'),'text'),
   field(body,'wasapiUpmix.cpuFallbackDll',t('config.field.upmixCpuFallback'),'text')
  ];
  function updateUpmixFields(){
   upmixEnabled.disabled=working.sourcePolicy!=='unified'||!pcmEnabled.checked;
   if(upmixEnabled.disabled)upmixEnabled.checked=false;
   for(const input of upmixPaths)input.disabled=!upmixEnabled.checked;
  }
  pcmEnabled.addEventListener('change',updateUpmixFields);
  upmixEnabled.addEventListener('change',updateUpmixFields);updateUpmixFields();
 }

 if(working.outputBackend==='aoip'){
  body=group(t('config.group.aoip'),false,advancedPanel);
  field(body,'aoip.interfaceIp',t('config.field.aoipInterfaceIp'),'text');
  field(body,'aoip.masterIp',t('config.field.aoipMasterIp'),'text',null,t('config.note.aoipMasterIp'));
  field(body,'aoip.mac',t('config.field.aoipMac'),'text');
  field(body,'aoip.name',t('config.field.aoipName'),'text');
  field(body,'aoip.txLatencyUs',t('config.field.aoipTxLatency'),'integer',null,t('config.note.aoipTxLatency'));
  field(body,'aoip.framesPerPacket',t('config.field.aoipFramesPerPacket'),'integer',null,t('config.note.aoipFramesPerPacket'));
  field(body,'aoip.prebufferFrames',t('config.field.aoipPrebuffer'),'integer',null,t('config.note.aoipPrebuffer'));
 }

 if(working.lsac?.enabled){
  body=group(t('config.group.lsacVirtualBass'),false,advancedPanel);
  field(body,'lsac.virtualBass.enabled',t('config.field.virtualBassEnabled'),'checkbox',null,t('config.note.virtualBassEnabled'));
  field(body,'lsac.virtualBass.amount',t('config.field.virtualBassAmount'),'number',null,t('config.note.virtualBassAmount'));
  field(body,'lsac.virtualBass.highpassHz',t('config.field.virtualBassHighpass'),'number',null,t('config.note.virtualBassHighpass'));
 }

 if(working.renderer==='roar'){
  body=group(t('config.group.positionMapping'),false,advancedPanel);
  const mappingMode=field(body,'positionMapping.mode',t('config.field.posMode'),'text',[
   {value:'scaled',label:t('config.option.posModeScaled')},
   {value:'direction',label:t('config.option.posModeDirection')}
  ]);
  const reference=field(body,'positionMapping.reference',t('config.field.posReference'),'number',null,t('config.note.posReference'));
  if(!working.positionMapping){mappingMode.value='scaled';setNumberText(reference,1);}
 }

 // 7. Collapsed Disclosure: Developer & Diagnostics (Diagnostic Recording + Module DLL Paths)
 const devPanel=disclosure('developer',t('config.group.developer'));
 const recording=group(t('config.group.recording'),false,devPanel);
 field(recording,'recording.rawStreamStats',t('config.field.recRawStats'),'checkbox',null,t('config.note.recRawStats'));
 field(recording,'recording.pcm',t('config.field.recPcm'),'checkbox',null,t('config.note.recPcm'));
 field(recording,'recording.telemetrySnapshots',t('config.field.recTelemetry'),'checkbox',null,t('config.note.recTelemetry'));

 body=group(t('config.group.modulePaths'),false,devPanel);
 field(body,'bridgeDll',t('config.field.bridgeDll'),'text');
 if(working.outputBackend==='asio')field(body,'asioDll',t('config.field.asioDll'),'text');
 if(working.outputBackend==='wasapi')field(body,'wasapi.dllPath',t('config.field.wasapiDll'),'text');
 field(body,'rendererDll',t('config.field.rendererDll'),'text');

 updateNavigator(outputPlan,channelLabels);
 updateRoutePreview();
 updateCalibrationHighlights();
 updateActionButtons();
}
function svgEl(tag,attrs={}){
 const node=typeof document.createElementNS==='function'?document.createElementNS('http://www.w3.org/2000/svg',tag):document.createElement(tag);
 for(const [k,v] of Object.entries(attrs))node.setAttribute(k,String(v));
 return node;
}
function ensureEqState(){
 working.outputProcessing??={};
 working.outputProcessing.eq??=defaultEqConfig();
 working.outputProcessing.eq.globalBands??=[];
 working.outputProcessing.eq.channelBands??={};
 return working.outputProcessing.eq;
}
function getEqBandsForScope(eq,scope,create=false){
 if(!eq)return [];
 if(scope==='Global'){
  if(create)eq.globalBands??=[];
  return eq.globalBands??[];
 }
 if(create){
  eq.channelBands??={};
  eq.channelBands[scope]??=[];
 }
 return eq.channelBands?.[scope]??[];
}
function scopeDisplayLabel(scope){
 return scope==='Global'?t('config.eq.scopeGlobal'):scope;
}
function eqBandUsesGain(type){
 return type==='PK'||type==='LS'||type==='HS';
}
function eqFilterTypeLabel(type){
 switch(type){
  case 'PK':return t('config.eq.filterType.PK');
  case 'LS':return t('config.eq.filterType.LS');
  case 'HS':return t('config.eq.filterType.HS');
  case 'LP':return t('config.eq.filterType.LP');
  case 'HP':return t('config.eq.filterType.HP');
  case 'NO':return t('config.eq.filterType.NO');
  case 'AP':return t('config.eq.filterType.AP');
  default:return String(type??'');
 }
}
function formatSignedDb(db){
 const val=Number.isFinite(Number(db))?Number(db):0;
 const normalized=Math.abs(val)<0.05?0:val;
 return `${normalized>0?'+':''}${normalized.toFixed(1).replace('-','−')}`;
}
function formatEqFreq(hz){
 const val=Number.isFinite(Number(hz))?Number(hz):1000;
 if(val>=1000){
  const khz=Number((val/1000).toFixed(4));
  return `${khz} kHz`;
 }
 return `${Number(val.toFixed(1))} Hz`;
}
function renderParametricEq(channelLabels){
 if(eqScope!=='Global'&&!channelLabels.includes(eqScope))eqScope='Global';
 function captureTarget(element){
  const target=working,context=numberContext(element),scope=eqScope,generation=editGeneration;
  return ()=>element.isConnected!==false&&working===target&&eqScope===scope&&
   editGeneration===generation&&numberContext(element)===context;
 }
 const eqBody=group(t('config.group.eq'),true,$('fields'),'eq');
 if(eqBody.parentElement){
  eqBody.parentElement.className='eq-section';
  const legend=eqBody.parentElement.querySelector('legend');
  if(legend)legend.className='sr-only';
 }

 const eq=working.outputProcessing?.eq??null;
 const eqEnabled=Boolean(eq?.enabled);
 const preampVal=Number.isFinite(Number(eq?.preampDb))?Number(eq.preampDb):0;

 // Header row
 const header=document.createElement('div');
 header.className='eq-header';
 const headerLeft=document.createElement('div');
 headerLeft.className='eq-header-left';
 const heading=document.createElement('h2');
 heading.textContent=t('config.group.eq');
 heading.append(scopeLabel(true));
 headerLeft.append(heading);

 const toggleWrap=document.createElement('label');
 toggleWrap.className='eq-toggle-label';
 const toggleBtn=document.createElement('button');
 toggleBtn.type='button';
 toggleBtn.id='eqEnabledToggle';
 toggleBtn.className='eq-toggle-switch';
 toggleBtn.dataset.eqToggle='true';
 toggleBtn.setAttribute('role','switch');
 toggleBtn.setAttribute('aria-checked',String(eqEnabled));
 toggleBtn.setAttribute('aria-label',t('config.eq.enabled'));
 const knob=document.createElement('span');
 knob.className='eq-toggle-knob';
 toggleBtn.append(knob);
 const toggleText=document.createElement('span');
 toggleText.setAttribute('aria-hidden','true');
 toggleWrap.append(toggleBtn,toggleText);
 headerLeft.append(toggleWrap);

 const preampWrap=document.createElement('label');
 preampWrap.className='eq-preamp-wrap';
 const preampLabel=document.createElement('span');
 preampLabel.textContent=t('config.eq.preamp');
 const preampBox=document.createElement('span');
 preampBox.className='eq-preamp-box';
 const preampInput=document.createElement('input');
 preampInput.id='eqPreampDb';
 preampInput.dataset.eqPreamp='true';
 preampInput.dataset.eqField='outputProcessing.eq.preampDb';
 setNumberText(preampInput,preampVal);
 preampInput.setAttribute('aria-label',t('config.eq.preamp'));
 const preampUnit=document.createElement('span');
 preampUnit.className='eq-unit';
 preampUnit.textContent='dB';
 preampBox.append(preampInput,preampUnit);
 preampWrap.append(preampLabel,preampBox);
 headerLeft.append(preampWrap);

 const headerActions=document.createElement('div');
 headerActions.className='eq-header-actions';
 const importBtn=document.createElement('button');
 importBtn.type='button';
 importBtn.id='eqImportRew';
 importBtn.dataset.eqImport='true';
 importBtn.textContent=t('config.eq.importRew');
 const importFile=document.createElement('input');
 importFile.type='file';
 importFile.id='eqImportFile';
 importFile.accept='.txt,text/plain';
 importFile.hidden=true;
 const resetScopeBtn=document.createElement('button');
 resetScopeBtn.type='button';
 resetScopeBtn.id='eqResetScope';
 resetScopeBtn.className='eq-reset-btn';
 resetScopeBtn.dataset.eqResetScope='true';
 resetScopeBtn.textContent=t('config.eq.resetScope');
 const resetAllBtn=document.createElement('button');
 resetAllBtn.type='button';
 resetAllBtn.id='eqResetAll';
 resetAllBtn.className='eq-reset-btn';
 resetAllBtn.dataset.eqResetAll='true';
 resetAllBtn.textContent=t('config.eq.resetAll');
 const addBtn=document.createElement('button');
 addBtn.type='button';
 addBtn.id='eqAddBand';
 addBtn.className='eq-add-btn';
 addBtn.dataset.eqAddBand='true';
 addBtn.textContent=t('config.eq.addBand');
 headerActions.append(addBtn,importBtn,importFile,resetScopeBtn,resetAllBtn);
 header.append(headerLeft);
 eqBody.append(header);

 const preampErrorSlot=document.createElement('div');
 preampErrorSlot.id='eqPreampErrorSlot';
 preampErrorSlot.className='eq-preamp-error-slot';
 eqBody.append(preampErrorSlot);

 // Scope selector strip
 const scopeStrip=document.createElement('div');
 scopeStrip.className='segmented eq-scope-strip';
 scopeStrip.setAttribute('role','group');
 scopeStrip.setAttribute('aria-label',t('config.eq.scopeAria'));
 const scopes=['Global',...channelLabels];
 const scopePills=[];
 function syncScopePills(){
  for(const pill of scopePills){
   pill.setAttribute('aria-pressed',String(eqScope===pill.dataset.eqScope));
  }
 }
 function syncScopePillAria(pill,scope,hasErr,activeCount){
  if(hasErr){
   pill.setAttribute('aria-label',t('config.eq.scopeErrorAria',{scope:scopeDisplayLabel(scope)}));
  }else if(activeCount>0){
   pill.setAttribute('aria-label',t('config.eq.scopeActiveAria',{scope:scopeDisplayLabel(scope),count:activeCount}));
  }else{
   pill.removeAttribute?.('aria-label');
   if(pill.attrs)delete pill.attrs['aria-label'];
  }
 }
 function syncScopeBadges(){
  const curEq=working.outputProcessing?.eq??null;
  let anyEqConfigured=false;
  const curPreamp=Number(curEq?.preampDb);
  if(Number.isFinite(curPreamp)&&curPreamp!==0)anyEqConfigured=true;
  if(preampInput.value.trim()!==''&&preampInput.value.trim()!=='0')anyEqConfigured=true;
  for(const pill of scopePills){
   const scope=pill.dataset.eqScope;
   const scopeBands=getEqBandsForScope(curEq,scope,false);
   if(scopeBands.length>0)anyEqConfigured=true;
   const activeCount=scopeBands.filter(b=>b&&b.enabled!==false).length;
   const badge=pill.querySelector?.('.eq-scope-badge');
   if(badge){
    badge.textContent=String(activeCount);
    badge.hidden=activeCount===0;
   }
   pill.dataset.activeCount=String(activeCount);
   if(activeCount>0)pill.dataset.hasActive='true';
   else delete pill.dataset.hasActive;
   syncScopePillAria(pill,scope,pill.dataset.hasError==='true',activeCount);
  }
  const activeScopeBands=getEqBandsForScope(curEq,eqScope,false);
  resetScopeBtn.disabled=activeScopeBands.length===0;
  resetAllBtn.disabled=!anyEqConfigured;
 }
 function syncScopeErrorIndicators(extraInvalidFields=[]){
  const mountedInvalid=Array.from(tableWrap.querySelectorAll('input')).concat(Array.from(tableWrap.querySelectorAll('select')))
   .filter(item=>!item.disabled&&Boolean(item.dataset?.eqField)&&isAriaInvalid(item))
   .map(item=>item.dataset.eqField);
  const invalidScopes=getInvalidEqScopes(working.outputProcessing?.eq,channelLabels,[...mountedInvalid,...(extraInvalidFields??[])]);
  const curEq=working.outputProcessing?.eq??null;
  for(const pill of scopePills){
   const scope=pill.dataset.eqScope;
   const hasErr=invalidScopes.has(scope);
   const dot=pill.querySelector?.('.eq-scope-error-dot');
   const activeCount=getEqBandsForScope(curEq,scope,false).filter(b=>b&&b.enabled!==false).length;
   if(hasErr){
    pill.dataset.hasError='true';
    if(dot)dot.hidden=false;
   }else{
    delete pill.dataset.hasError;
    if(dot)dot.hidden=true;
   }
   syncScopePillAria(pill,scope,hasErr,activeCount);
  }
 }
 function findBandErrorRow(rowIdx){
  if(rowIdx===undefined||rowIdx===null)return null;
  return Array.from(tableWrap.querySelectorAll('tr')).find(r=>r.dataset?.eqErrorRow===String(rowIdx))??null;
 }
 function showEqErrorForInput(input,errId,text){
  const path=input?.dataset?.eqField;
  if(!path)return;
  if(path==='outputProcessing.eq.preampDb'){
   if(preampBox.dataset)preampBox.dataset.invalid='true';
   preampErrorSlot.replaceChildren();
   const errEl=document.createElement('p');
   errEl.className='field-error';
   errEl.id=errId;
   errEl.setAttribute('role','alert');
   errEl.textContent=text;
   preampErrorSlot.append(errEl);
   return;
  }
  const errRow=findBandErrorRow(input.dataset?.eqRow);
  const errTd=errRow?.querySelector?.('td');
  if(!errRow||!errTd)return;
  setTableOpen(true);
  for(const existing of Array.from(errTd.children??[])){
   if(existing.dataset?.eqErrorFor===path){
    if(typeof existing.remove==='function')existing.remove();
    else errTd.children=errTd.children.filter(c=>c!==existing);
   }
  }
  const errEl=document.createElement('p');
  errEl.className='field-error';
  errEl.id=errId;
  errEl.dataset.eqErrorFor=path;
  errEl.setAttribute('role','alert');
  errEl.textContent=text;
  errTd.append(errEl);
  errRow.hidden=false;
 }
 function clearEqErrorForInput(input){
  const path=input?.dataset?.eqField;
  if(!path)return;
  if(path==='outputProcessing.eq.preampDb'){
   if(preampBox.dataset)delete preampBox.dataset.invalid;
   preampErrorSlot.replaceChildren();
   return;
  }
  const errRow=findBandErrorRow(input.dataset?.eqRow);
  const errTd=errRow?.querySelector?.('td');
  if(!errRow||!errTd)return;
  for(const existing of Array.from(errTd.children??[])){
   if(existing.dataset?.eqErrorFor===path){
    if(typeof existing.remove==='function')existing.remove();
    else errTd.children=errTd.children.filter(c=>c!==existing);
   }
  }
  if((errTd.children?.length??0)===0)errRow.hidden=true;
 }
 function clearAllEqErrors(){
  if(preampBox.dataset)delete preampBox.dataset.invalid;
  preampErrorSlot.replaceChildren();
  for(const row of Array.from(tableWrap.querySelectorAll('tr'))){
   if(row.dataset?.eqErrorRow===undefined)continue;
   const td=row.querySelector?.('td');
   td?.replaceChildren?.();
   row.hidden=true;
  }
 }
 function validateActiveEqBandFields(){
  const bandInputs=Array.from(tableWrap.querySelectorAll('input')).filter(item=>Boolean(item.dataset?.eqField));
  const bandErrors=[];
  for(const input of bandInputs){
   if(input.disabled)continue;
   const prop=input.dataset.eqProp||parseEqFieldPath(input.dataset.eqField)?.prop;
   try{
    validateEqNumber(prop,input.value);
   }catch(error){
    error.field=input.dataset.eqField;
    bandErrors.push(error);
   }
  }
  if(bandErrors.length===0)return true;
  const first=bandErrors[0];
  const invalidFields=bandErrors.map(e=>e.field);
  if(!preampInput.disabled){
   try{validateEqNumber('preampDb',preampInput.value);}catch{invalidFields.push(preampInput.dataset.eqField);}
  }
  first.invalidFields=invalidFields;
  applyValidationError(first,{scope:'eq'});
  return false;
 }
 for(const scope of scopes){
  const pill=document.createElement('button');
  pill.type='button';
  pill.className='eq-scope-pill';
  pill.dataset.eqScope=scope;
  pill.setAttribute('aria-pressed',String(eqScope===scope));
  const labelSpan=document.createElement('span');
  labelSpan.className='eq-scope-label';
  labelSpan.textContent=scopeDisplayLabel(scope);
  const badge=document.createElement('span');
  badge.className='eq-scope-badge';
  badge.dataset.eqScopeBadge=scope;
  badge.setAttribute('aria-hidden','true');
  badge.hidden=true;
  const dot=document.createElement('span');
  dot.className='eq-scope-error-dot';
  dot.setAttribute('aria-hidden','true');
  dot.hidden=true;
  pill.append(labelSpan,badge,dot);
  pill.addEventListener('click',()=>{
   if(scope===eqScope)return;
   if(!validateActiveEqBandFields())return;
   clearScopedFeedback('eq');
   eqScope=scope;
   syncScopePills();
   renderBandTable();
  });
  scopePills.push(pill);
  scopeStrip.append(pill);
 }
 header.append(scopeStrip);

 // Interactive logarithmic frequency-response graph
 const graphWrap=document.createElement('div');
 graphWrap.className='eq-graph-wrap';
 const legendEl=document.createElement('div');
 legendEl.className='eq-graph-legend';
 legendEl.dataset.eqLegend='true';
 const scaleGroup=document.createElement('div');
 scaleGroup.className='segmented eq-scale-toggle';
 scaleGroup.setAttribute('role','group');
 scaleGroup.setAttribute('aria-label',t('config.eq.scaleAria'));
 const scaleButtons=['auto','12','24'].map(mode=>{
  const button=document.createElement('button');
  button.type='button';
  button.className='eq-scale-btn';
  button.dataset.eqScale=mode;
  if(mode==='auto'){
   button.textContent=t('config.eq.scaleAuto');
  }else{
   const label=t(mode==='12'?'config.eq.scale12':'config.eq.scale24');
   button.setAttribute('aria-label',label);
   const unit=document.createElement('span');
   unit.className='eq-scale-unit';
   unit.textContent=' dB';
   button.textContent=label.replace(/\s*dB$/,'');
   button.append(unit);
  }
  button.addEventListener('click',()=>{
   eqGraphScaleMode=mode;
   drawGraph();
  });
  return button;
 });
 scaleGroup.append(...scaleButtons);
 header.append(scaleGroup);
 const svg=svgEl('svg',{class:'eq-graph-svg',viewBox:'0 0 920 240',role:'group',tabindex:'0','aria-label':t('config.eq.graphAria')});
 const scaleNotice=document.createElement('div');
 scaleNotice.className='eq-scale-notice';
 scaleNotice.dataset.eqScaleNotice='true';
 scaleNotice.hidden=true;
 const scaleNoticeText=document.createElement('span');
 scaleNoticeText.className='eq-scale-notice-text';
 scaleNoticeText.textContent=t('config.eq.scaleNoticeClipped');
 const scaleNoticeActions=document.createElement('div');
 scaleNoticeActions.className='eq-scale-notice-actions';
 const scaleNotice24Btn=document.createElement('button');
 scaleNotice24Btn.type='button';
 scaleNotice24Btn.className='eq-scale-notice-btn';
 scaleNotice24Btn.dataset.eqScaleAction='24';
 scaleNotice24Btn.textContent=t('config.eq.scaleNoticeSwitch24');
 scaleNotice24Btn.addEventListener('click',()=>{
  eqGraphScaleMode='24';
  drawGraph();
 });
 const scaleNoticeAutoBtn=document.createElement('button');
 scaleNoticeAutoBtn.type='button';
 scaleNoticeAutoBtn.className='eq-scale-notice-btn';
 scaleNoticeAutoBtn.dataset.eqScaleAction='auto';
 scaleNoticeAutoBtn.textContent=t('config.eq.scaleNoticeSwitchAuto');
 scaleNoticeAutoBtn.addEventListener('click',()=>{
  eqGraphScaleMode='auto';
  drawGraph();
 });
 scaleNoticeActions.append(scaleNotice24Btn,scaleNoticeAutoBtn);
 scaleNotice.append(scaleNoticeText,scaleNoticeActions);
 graphWrap.append(svg,legendEl,scaleNotice);
 eqBody.append(graphWrap);

 // Keep all bands editable without displacing the calibration matrix at rest.
 const editorTools=document.createElement('div');
 editorTools.className='eq-editor-tools';
 const tableToggle=document.createElement('button');
 tableToggle.type='button';
 tableToggle.className='eq-table-toggle';
 tableToggle.setAttribute('aria-controls','eqBandEditor');
 const disclosureIcon=svgEl('svg',{viewBox:'0 0 16 16',width:16,height:16,fill:'none',stroke:'currentColor','stroke-width':1.75,'stroke-linecap':'round','stroke-linejoin':'round','aria-hidden':'true'});
 disclosureIcon.append(svgEl('path',{d:'M6 3.5 10.5 8 6 12.5'}));
 const statusEl=document.createElement('span');
 statusEl.id='eqStatusText';
 tableToggle.append(disclosureIcon,statusEl);
 editorTools.append(tableToggle,headerActions);
 const tableWrap=document.createElement('div');
 tableWrap.id='eqBandEditor';
 tableWrap.className='eq-table-wrap';
 eqBody.append(editorTools,tableWrap);
 function setTableOpen(open){
  tableWrap.hidden=!open;
  tableToggle.setAttribute('aria-expanded',String(open));
  if(open)openDisclosures.add('eqBands');
  else openDisclosures.delete('eqBands');
 }
 setTableOpen(openDisclosures.has('eqBands'));
 tableToggle.addEventListener('click',()=>setTableOpen(tableWrap.hidden));

 // Scoped inline feedback
 const eqLiveStatusEl=document.createElement('span');
 eqLiveStatusEl.id='eqLiveStatus';
 eqLiveStatusEl.className='sr-only';
 eqLiveStatusEl.dataset.eqLiveStatus='true';
 eqLiveStatusEl.setAttribute('role','status');
 eqLiveStatusEl.setAttribute('aria-live','polite');
 const feedbackEl=document.createElement('p');
 feedbackEl.className='inline-feedback eq-feedback';
 feedbackEl.id='eqFeedback';
 eqFeedbackEl=feedbackEl;
 eqBody.append(feedbackEl,eqLiveStatusEl);

 // SVG units map 1:1 to CSS pixels after layout, even in narrow WebViews.
 let svgViewW=920,svgViewH=240;
 let plotX0=48,plotX1=900,plotW=plotX1-plotX0;
 const plotY0=16;
 let plotY1=212,plotMidY=114,plotHalfH=98;
 const logMin=Math.log10(20),logMax=Math.log10(20000);
 let activeScaleDb=12;
 let activeDragBandIndex=null;
 let activeKeyboardBandIndex=null;
 let pendingFocusBandIndex=null;
 let restoringHandleFocus=false;
 const bandRowInputs=new Map();
 function syncBandInputsFromGraph(idx,target,{updateFreq=true,updateGain=true,inputs=null}={}){
  const cached=inputs??bandRowInputs.get(idx);
  const fInput=cached?.freqIn??tableWrap.querySelector(`[data-eq-row="${idx}"][data-eq-prop="frequencyHz"]`);
  const gInput=cached?.gainIn??tableWrap.querySelector(`[data-eq-row="${idx}"][data-eq-prop="gainDb"]`);
  if(updateFreq&&fInput){
   setNumberText(fInput,target.frequencyHz);
   if(!fInput.disabled){
    try{validateEqNumber('frequencyHz',fInput.value);clearFieldError(fInput);}catch{}
   }
  }
  if(updateGain&&gInput){
   setNumberText(gInput,target.gainDb);
   if(!gInput.disabled){
    try{validateEqNumber('gainDb',gInput.value);clearFieldError(gInput);}catch{}
   }
  }
  syncScopeErrorIndicators();
 }
 const freqToX=hz=>plotX0+plotW*((Math.log10(Math.min(20000,Math.max(20,hz)))-logMin)/(logMax-logMin));
 const xToFreq=x=>Math.min(EQ_BOUNDS.frequencyHz.max,Math.max(EQ_BOUNDS.frequencyHz.min,
  20*10**(((x-plotX0)/plotW)*(logMax-logMin))));
 const dbToY=(db,scaleDb=activeScaleDb)=>plotMidY-(Math.min(scaleDb,Math.max(-scaleDb,db))/scaleDb)*plotHalfH;
 const yToDb=(y,scaleDb=activeScaleDb)=>((plotMidY-y)/plotHalfH)*scaleDb;
 // Cache screen geometry for the gesture so reading the next pointer position
 // never forces a plot reflow.
 let dragInverse=null;
 function invalidateDragGeometry(){dragInverse=null;}
 const readoutWidths=new Map();
 const gridLayer=svgEl('g',{class:'eq-grid','aria-hidden':'true'});
 const axesLayer=svgEl('g',{class:'eq-axes','aria-hidden':'true'});
 const curvesLayer=svgEl('g',{class:'eq-curves'});
 const offScaleLayer=svgEl('g',{class:'eq-off-scale-layer'});
 const stemLayer=svgEl('g',{class:'eq-band-stems','stroke-dasharray':'2 3','stroke-width':'1'});
 const handlesLayer=svgEl('g',{class:'eq-band-handles'});
 const readoutLayer=svgEl('g',{class:'eq-readout-layer'});
 const preampLineEl=svgEl('line',{
  'data-eq-curve':'preamp','stroke-dasharray':'1 4','stroke-linecap':'round','stroke-width':1
 });
 const channelCurveEl=svgEl('path',{
  'data-eq-curve':'channel',fill:'none','stroke-dasharray':'5 4','stroke-width':1.5
 });
 const effectiveCurveEl=svgEl('path',{
  'data-eq-curve':'effective',fill:'none','stroke-width':2,'stroke-linejoin':'round','stroke-linecap':'round'
 });
 let channelCurveMounted=false;
 curvesLayer.append(preampLineEl,effectiveCurveEl);
 svg.append(gridLayer,axesLayer,curvesLayer,offScaleLayer,stemLayer,handlesLayer,readoutLayer);
 const plotProbe=attachResponseProbe(svg,svgEl,clientToSvgPoint);
 const frequencyFormat=new Intl.NumberFormat('en-US',{maximumFractionDigits:1});
 function createOffScaleNode(top){
  const g=svgEl('g',{class:'eq-off-scale-indicator','data-eq-off-scale':top?'top':'bottom','pointer-events':'none'});
  const line=svgEl('line',{'stroke-width':2,'stroke-dasharray':'4 3'});
  const text=svgEl('text',{'text-anchor':'end'});
  g.append(line,text);
  return {g,line,text,mounted:false};
 }
 const offScaleTop=createOffScaleNode(true);
 const offScaleBottom=createOffScaleNode(false);
 function syncOffScaleNode(node,top,visible){
  if(visible){
   const y=top?plotY0:plotY1;
   node.line.setAttribute('x1',String(plotX0));
   node.line.setAttribute('x2',String(plotX1));
   node.line.setAttribute('y1',String(y));
   node.line.setAttribute('y2',String(y));
   node.text.setAttribute('x',String(plotX1-6));
   node.text.setAttribute('y',String(y+(top?17:-7)));
   node.text.textContent=t(top?'config.eq.offScaleTop':'config.eq.offScaleBottom',{scale:activeScaleDb});
   if(!node.mounted){
    offScaleLayer.append(node.g);
    node.mounted=true;
   }
  }else if(node.mounted){
   node.g.remove();
   node.mounted=false;
  }
 }
 const readoutGroup=svgEl('g',{
  class:'eq-drag-readout','data-eq-readout':'true','pointer-events':'none','aria-hidden':'true'
 });
 const readoutBox=svgEl('rect',{rx:4,'stroke-width':1});
 const readoutTexts=[svgEl('text',{'text-anchor':'middle'}),svgEl('text',{'text-anchor':'middle'})];
 readoutGroup.append(readoutBox,readoutTexts[0]);
 let readoutLineCount=1;
 let readoutMounted=false;
 function clearReadout(){
  if(!readoutMounted)return;
  readoutGroup.remove();
  readoutMounted=false;
 }
 function showReadout(meta){
  if(!meta){clearReadout();return;}
  const {idx,safeFreq,usesGain,band,handleDb,hx,hy}=meta;
  const freq=frequencyFormat.format(safeFreq).replaceAll(',',' ');
  const label=t(usesGain?'config.eq.readoutGain':'config.eq.readoutNoGain',{
   index:idx+1,type:band.type,freq:`${freq} Hz`,gain:formatSignedDb(handleDb),
   q:Number.isFinite(Number(band.q))?Number(band.q).toFixed(2):t('common.unavailable')
  });
  readoutGroup.setAttribute('data-band-index',String(idx));
  const parts=label.split(' · ');
  const lines=plotW<344?[parts.slice(0,2).join(' · '),parts.slice(2).join(' · ')]:[label];
  if(lines.length!==readoutLineCount){
   if(lines.length===2)readoutGroup.append(readoutTexts[1]);
   else readoutTexts[1].remove();
   readoutLineCount=lines.length;
  }
  const activeTexts=lines.length===2?readoutTexts:[readoutTexts[0]];
  for(let i=0;i<lines.length;i++)activeTexts[i].textContent=lines[i];
  if(!readoutMounted){
   readoutLayer.append(readoutGroup);
   readoutMounted=true;
  }
  const height=10+17*lines.length;
  // Tabular digits have equal advances. Only measure a new label shape
  // when the number of digits or the localized units change.
  const shape=lines.join('\n').replace(/\d/g,'0');
  if(!readoutWidths.has(shape)){
   readoutWidths.set(shape,Math.ceil(Math.max(...activeTexts.map(text=>text.getComputedTextLength?.()??300)))+20);
  }
  const width=Math.min(plotW-4,readoutWidths.get(shape));
  const x=Math.max(plotX0+2,Math.min(plotX1-width-2,hx-width/2));
  const gap=idx>=9?18:16;
  const y=hy-gap-height>=plotY0?hy-gap-height:hy+gap;
  readoutBox.setAttribute('width',String(width));
  readoutBox.setAttribute('height',String(height));
  readoutBox.setAttribute('x',x.toFixed(1));
  readoutBox.setAttribute('y',y.toFixed(1));
  for(let i=0;i<lines.length;i++){
   activeTexts[i].setAttribute('x',(x+width/2).toFixed(1));
   activeTexts[i].setAttribute('y',(y+18+i*17).toFixed(1));
  }
 }
 const stemPool=[];
 const handleEntries=[];
 let currentHandleMeta=[];
 let lastGridKey='';
 let lastLegendKey='';

 function createHandleEntry(idx){
  const g=svgEl('g',{
   class:'eq-band-handle',
   'data-band-index':String(idx),
   tabindex:'0',
   role:'slider',
   'aria-valuemin':String(EQ_BOUNDS.frequencyHz.min),
   'aria-valuemax':String(EQ_BOUNDS.frequencyHz.max)
  });
  // The hit area is independent of the visible node. A hollow, dashed node
  // has no gain control and moves horizontally only.
  const hit=svgEl('rect',{class:'eq-handle-hit',x:-22,y:-22,width:44,height:44,fill:'transparent'});
  const node=svgEl('circle',{
   class:'eq-handle-node',r:idx>=9?12:10,fill:'var(--eq-node-fill)',stroke:'var(--eq-node-rim)',
   'stroke-width':1.5
  });
  const label=svgEl('text',{'font-weight':600,'text-anchor':'middle',y:4.5});
  label.textContent=String(idx+1);
  g.append(hit,node,label);
  let titleEl=null;
  let haloCircle=null;
  const showHighlight=()=>{
   if(haloCircle)return;
   haloCircle=svgEl('circle',{class:'eq-handle-ring',r:idx>=9?15:14,fill:'none','stroke-width':2});
   g.append(haloCircle);
  };
  const clearHandleHighlightInPlace=()=>{
   haloCircle?.remove();
   haloCircle=null;
  };
  const setTitleText=text=>{
   if(text){
    if(!titleEl){
     titleEl=svgEl('title');
     g.append(titleEl);
    }
    titleEl.textContent=text;
   }else if(titleEl){
    titleEl.remove();
    titleEl=null;
   }
  };
  g.addEventListener('focus',()=>{
   if(restoringHandleFocus||activeDragBandIndex!==null)return;
   activeKeyboardBandIndex=idx;
   showHighlight();
   showReadout(currentHandleMeta[idx]);
  });
  g.addEventListener('pointerenter',event=>{
   if(activeDragBandIndex!==null||activeKeyboardBandIndex!==null||event.pointerType!=='mouse')return;
   showReadout(currentHandleMeta[idx]);
  });
  g.addEventListener('pointerleave',()=>{
   if(activeDragBandIndex===null&&activeKeyboardBandIndex===null)clearReadout();
  });
  g.addEventListener('pointerdown',event=>{
   if(activeDragBandIndex!==null||event.isPrimary===false||(event.button!==undefined&&event.button!==0))return;
   const startPt=clientToSvgPoint(event.clientX,event.clientY);
   if(!startPt)return;
   event.preventDefault?.();
   document.activeElement?.blur?.();
   const scope=eqScope;
   const current=working.outputProcessing?.eq;
   const target=getEqBandsForScope(current,scope)[idx];
   if(!target)return;
   const usesGain=eqBandUsesGain(target.type);
   // Preview locally. Cancellation never writes a rounded value, mutates an
   // undo record or marks the form dirty, even if the view was resized.
   const preview=structuredClone(current);
   const draft=getEqBandsForScope(preview,scope)[idx];
   const dragInputs=bandRowInputs.get(idx)??{
    freqIn:tableWrap.querySelector(`[data-eq-row="${idx}"][data-eq-prop="frequencyHz"]`),
    gainIn:tableWrap.querySelector(`[data-eq-row="${idx}"][data-eq-prop="gainDb"]`)
   };
   const currentPlot=captureTarget(svg);
   const stillCurrent=()=>currentPlot()&&getEqBandsForScope(working?.outputProcessing?.eq,scope)[idx]===target;
   const pointerId=event.pointerId;
   const samePointer=other=>other?.pointerId===undefined||pointerId===undefined||other.pointerId===pointerId;
   if(pointerId!==undefined&&typeof svg.setPointerCapture==='function'){
    try{svg.setPointerCapture(pointerId);}catch{}
   }
   const startHz=Number.isFinite(Number(target.frequencyHz))?Number(target.frequencyHz):1000;
   const startGain=Number.isFinite(Number(target.gainDb))?Number(target.gainDb):0;
   const startX=freqToX(startHz);
   let dx=0,db=0,previous=startPt,started=false,finished=false;
   let dragFrameId=null,dragFramePending=false;
   const scheduleFrame=typeof window?.requestAnimationFrame==='function'
    ?cb=>window.requestAnimationFrame(cb)
    :(typeof globalThis.requestAnimationFrame==='function'?cb=>globalThis.requestAnimationFrame(cb):null);
   const cancelFrame=typeof window?.cancelAnimationFrame==='function'
    ?id=>window.cancelAnimationFrame(id)
    :(typeof globalThis.cancelAnimationFrame==='function'?id=>globalThis.cancelAnimationFrame(id):null);
   const cancelPendingDragFrame=()=>{
    if(dragFrameId!==null){
     cancelFrame?.(dragFrameId);
     dragFrameId=null;
    }
    dragFramePending=false;
   };
   const flushDragFrame=()=>{
    dragFrameId=null;
    dragFramePending=false;
    if(finished||!stillCurrent())return;
    syncBandInputsFromGraph(idx,draft,{updateGain:usesGain,inputs:dragInputs});
    drawGraph(preview);
   };
   activeKeyboardBandIndex=null;
   activeDragBandIndex=idx;
   showHighlight();
   showReadout(currentHandleMeta[idx]);
   const onMove=moveEvent=>{
    if(finished||!samePointer(moveEvent))return;
    if(!stillCurrent()){cancelDrag();return;}
    if(!started&&Math.hypot(moveEvent.clientX-event.clientX,moveEvent.clientY-event.clientY)<3)return;
    const pt=clientToSvgPoint(moveEvent.clientX,moveEvent.clientY);
    if(!pt)return;
    started=true;
    const gear=moveEvent.shiftKey?0.2:1;
    dx+=(pt.x-previous.x)*gear;
    db+=(yToDb(pt.y)-yToDb(previous.y))*gear;
    previous=pt;
    draft.frequencyHz=Math.abs(dx)<1e-6?target.frequencyHz:Math.round(xToFreq(startX+dx)*10)/10;
    if(usesGain){
     const gain=Math.min(EQ_BOUNDS.gainDb.max,Math.max(EQ_BOUNDS.gainDb.min,startGain+db));
     draft.gainDb=Math.abs(db)<1e-6?target.gainDb:Math.round(gain*10)/10;
    }
    if(scheduleFrame){
     if(!dragFramePending){
      dragFramePending=true;
      dragFrameId=scheduleFrame(flushDragFrame);
     }
    }else{
     syncBandInputsFromGraph(idx,draft,{updateGain:usesGain,inputs:dragInputs});
     drawGraph(preview);
    }
   };
   function finishDrag(cancelled){
    if(finished)return;
    finished=true;
    cancelPendingDragFrame();
    window.removeEventListener?.('pointermove',onMove);
    window.removeEventListener?.('pointerup',commitDrag);
    window.removeEventListener?.('pointercancel',cancelDrag);
    window.removeEventListener?.('keydown',onDragKey,true);
    window.removeEventListener?.('scroll',invalidateDragGeometry,true);
    window.removeEventListener?.('resize',cancelDrag);
    window.removeEventListener?.('blur',cancelDrag);
    svg.removeEventListener?.('lostpointercapture',cancelDrag);
    if(pointerId!==undefined&&typeof svg.releasePointerCapture==='function'){
     try{svg.releasePointerCapture(pointerId);}catch{}
    }
    activeDragBandIndex=null;
    invalidateDragGeometry();
    if(svg.isConnected===false)return;
    const valid=stillCurrent();
    const changed=started&&(draft.frequencyHz!==target.frequencyHz||draft.gainDb!==target.gainDb);
    if(valid&&changed&&!cancelled){
     target.frequencyHz=draft.frequencyHz;
     if(usesGain)target.gainDb=draft.gainDb;
     syncBandInputsFromGraph(idx,target,{updateGain:usesGain,inputs:dragInputs});
     clearScopedFeedback('eq');
     markDirty();
    }else if(started&&scope===eqScope&&getEqBandsForScope(working?.outputProcessing?.eq,scope)[idx]===target){
     syncBandInputsFromGraph(idx,target,{updateGain:usesGain,inputs:dragInputs});
    }
    syncScopeErrorIndicators();
    drawGraph();
    updateActionButtons();
   }
   function commitDrag(other){if(samePointer(other))finishDrag(false);}
   function cancelDrag(other){if(samePointer(other))finishDrag(true);}
   function onDragKey(keyEvent){
    if((keyEvent.ctrlKey||keyEvent.metaKey)&&keyEvent.key?.toLowerCase()==='s'){
     finishDrag(false);
     return;
    }
    if(keyEvent.key!=='Escape')return;
    keyEvent.preventDefault?.();
    keyEvent.stopPropagation?.();
    cancelDrag();
   }
   window.addEventListener?.('pointermove',onMove);
   window.addEventListener?.('pointerup',commitDrag);
   window.addEventListener?.('pointercancel',cancelDrag);
   window.addEventListener?.('keydown',onDragKey,true);
   window.addEventListener?.('scroll',invalidateDragGeometry,true);
   window.addEventListener?.('resize',cancelDrag);
   window.addEventListener?.('blur',cancelDrag);
   svg.addEventListener?.('lostpointercapture',cancelDrag);
  });
  g.addEventListener('keydown',event=>{
   const key=event?.key;
   if(key==='Escape'){
    event.preventDefault?.();
    svg.focus?.({preventScroll:true});
    return;
   }
   if(!['ArrowLeft','ArrowRight','ArrowUp','ArrowDown','Home','End','PageUp','PageDown'].includes(key))return;
   event.preventDefault?.();
   const target=getEqBandsForScope(ensureEqState(),eqScope,true)[idx];
   if(!target)return;
   const bandUsesGain=eqBandUsesGain(target.type);
   const fine=Boolean(event.shiftKey);
   const isPage=key==='PageUp'||key==='PageDown';
   const isHorizontal=key==='ArrowLeft'||key==='ArrowRight'||key==='Home'||key==='End'||(isPage&&!bandUsesGain);
   const originalValue=isHorizontal?target.frequencyHz:target.gainDb;
   if(key==='Home'||key==='End'){
    target.frequencyHz=key==='Home'?EQ_BOUNDS.frequencyHz.min:EQ_BOUNDS.frequencyHz.max;
   }else if(isHorizontal){
    const curFreq=Number.isFinite(Number(target.frequencyHz))
     ?Math.min(EQ_BOUNDS.frequencyHz.max,Math.max(EQ_BOUNDS.frequencyHz.min,Number(target.frequencyHz)))
     :1000;
    const deltaLog=(key==='ArrowRight'||key==='PageUp'?1:-1)*(isPage?0.1:fine?0.004:0.02);
    let nextFreq=Math.round((curFreq*(10**deltaLog))*10)/10;
    if(key==='ArrowRight'&&nextFreq<=curFreq&&curFreq<EQ_BOUNDS.frequencyHz.max){
     nextFreq=Math.round((curFreq+0.1)*10)/10;
    }else if(key==='ArrowLeft'&&nextFreq>=curFreq&&curFreq>EQ_BOUNDS.frequencyHz.min){
     nextFreq=Math.round((curFreq-0.1)*10)/10;
    }
    target.frequencyHz=Math.min(EQ_BOUNDS.frequencyHz.max,Math.max(EQ_BOUNDS.frequencyHz.min,nextFreq));
   }else if(bandUsesGain){
    const curGain=Number.isFinite(Number(target.gainDb))?Number(target.gainDb):0;
    const deltaDb=(key==='ArrowUp'||key==='PageUp'?1:-1)*(isPage?3:fine?0.1:0.5);
    target.gainDb=Math.round(Math.min(EQ_BOUNDS.gainDb.max,Math.max(EQ_BOUNDS.gainDb.min,curGain+deltaDb))*10)/10;
   }else{
    return;
   }
   if((isHorizontal?target.frequencyHz:target.gainDb)===originalValue)return;
   syncBandInputsFromGraph(idx,target,{updateFreq:isHorizontal,updateGain:!isHorizontal&&bandUsesGain});
   clearScopedFeedback('eq');
   activeKeyboardBandIndex=idx;
   pendingFocusBandIndex=idx;
   drawGraph();
   markDirty();
   updateActionButtons();
   if(bandUsesGain){
    announceStatus(eqLiveStatusEl,'config.eq.handleAnnounceGain',{
     index:idx+1,
     freq:formatEqFreq(target.frequencyHz),
     gain:formatSignedDb(target.gainDb)
    });
   }else{
    announceStatus(eqLiveStatusEl,'config.eq.handleAnnounceNoGain',{
     index:idx+1,
     type:target.type,
     freq:formatEqFreq(target.frequencyHz)
    });
   }
  });
  g.addEventListener('blur',()=>{
   if(restoringHandleFocus)return;
   if(activeKeyboardBandIndex===idx){
    activeKeyboardBandIndex=null;
    if(activeDragBandIndex!==idx)clearHandleHighlightInPlace();
    if(activeDragBandIndex===null)clearReadout();
   }
  });
  return {g,hit,node,label,showHighlight,clearHandleHighlightInPlace,setTitleText};
 }
 function clientToSvgPoint(clientX,clientY){
  if(!Number.isFinite(clientX)||!Number.isFinite(clientY))return null;
  if(typeof svg.getScreenCTM==='function'){
   try{
    const inv=dragInverse??svg.getScreenCTM()?.inverse();
    if(inv){
     if(activeDragBandIndex!==null)dragInverse=inv;
     if(typeof svg.createSVGPoint==='function'){
      const pt=svg.createSVGPoint();
      pt.x=clientX;
      pt.y=clientY;
      const mapped=pt.matrixTransform(inv);
      if(Number.isFinite(mapped?.x)&&Number.isFinite(mapped?.y))return {x:mapped.x,y:mapped.y};
     }else if(typeof DOMPoint==='function'){
      const mapped=new DOMPoint(clientX,clientY).matrixTransform(inv);
      if(Number.isFinite(mapped?.x)&&Number.isFinite(mapped?.y))return {x:mapped.x,y:mapped.y};
     }else if(
      Number.isFinite(inv.a)&&Number.isFinite(inv.b)&&
      Number.isFinite(inv.c)&&Number.isFinite(inv.d)&&
      Number.isFinite(inv.e)&&Number.isFinite(inv.f)
     ){
      const x=inv.a*clientX+inv.c*clientY+inv.e;
      const y=inv.b*clientX+inv.d*clientY+inv.f;
      if(Number.isFinite(x)&&Number.isFinite(y))return {x,y};
     }
    }
   }catch{}
  }
  const rect=svg.getBoundingClientRect?.();
  if(!rect||rect.width<=0||rect.height<=0)return null;
  const scale=Math.min(rect.width/svgViewW,rect.height/svgViewH);
  if(!(scale>0))return null;
  const offsetX=(rect.width-svgViewW*scale)/2;
  const offsetY=(rect.height-svgViewH*scale)/2;
  return {
   x:(clientX-rect.left-offsetX)/scale,
   y:(clientY-rect.top-offsetY)/scale
  };
 }

 function appendLegendItem(swatchClass,labelText,kind){
  const item=document.createElement('span');
  item.className='eq-legend-item';
  item.dataset.eqLegendItem=kind;
  const swatch=document.createElement('span');
  swatch.className=`eq-legend-swatch ${swatchClass}`;
  swatch.setAttribute('aria-hidden','true');
  const txt=document.createElement('span');
  txt.textContent=labelText;
  item.append(swatch,txt);
  legendEl.append(item);
 }

 function drawGraph(curEq=working.outputProcessing?.eq??null){
  const globalBands=getEqBandsForScope(curEq,'Global',false);
  const bands=getEqBandsForScope(curEq,eqScope,false);
  const isChannelScope=eqScope!=='Global';
  const effectiveBands=isChannelScope?[...globalBands,...bands]:globalBands;
  const curPreamp=Number.isFinite(Number(curEq?.preampDb))?Number(curEq.preampDb):0;
  const sr=DSP_SAMPLE_RATE;

  // Include each centre frequency so a high-Q notch cannot disappear
  // between logarithmic sample points, even on a compact plot.
  const steps=Math.max(140,Math.ceil(plotW/3));
  const sampleFreqs=Array.from({length:steps+1},(_,i)=>20*10**((i/steps)*(logMax-logMin)));
  let upper=curPreamp,lower=curPreamp;
  for(const band of effectiveBands){
   if(!band||band.enabled===false)continue;
   const hz=Number(band.frequencyHz);
   if(hz>20&&hz<20000)sampleFreqs.push(hz);
   const gain=Number(band.gainDb);
   if(eqBandUsesGain(band.type)&&Number.isFinite(gain)){
    upper=Math.max(upper,gain);
    lower=Math.min(lower,gain);
   }
  }
  sampleFreqs.sort((a,b)=>a-b);
  const globalCompiled=compileEqBiquads(globalBands,sr);
  const channelCompiled=isChannelScope?compileEqBiquads(bands,sr):null;
  const effectiveCompiled=isChannelScope
   ?{sampleRate:sr,coeffs:[...globalCompiled.coeffs,...channelCompiled.coeffs]}
   :globalCompiled;
  const effectiveEvaluator=createEqEvaluator(effectiveCompiled,curPreamp,sr);
  const sampled=evaluateCompiledEqSamples(globalCompiled,channelCompiled,sampleFreqs,curPreamp,isChannelScope);
  const effectiveSamples=sampled.effectiveSamples;
  const channelSamples=sampled.channelSamples;
  upper=Math.max(upper,sampled.upper);
  lower=Math.min(lower,sampled.lower);

  activeScaleDb=eqGraphScaleMode==='auto'?(upper>12||lower< -12?24:12):Number(eqGraphScaleMode);
  toggleText.textContent=t(curEq?.enabled?'config.eq.on':'config.eq.off');
  graphWrap.dataset.enabled=String(Boolean(curEq?.enabled));
  scaleButtons[0].textContent=t('config.eq.scaleAuto');
  syncToggleGroup(scaleButtons,button=>button.dataset.eqScale===eqGraphScaleMode);
  svg.setAttribute('data-scale-db',String(activeScaleDb));
  svg.setAttribute('data-scale-mode',eqGraphScaleMode);
  const clipTop=upper>activeScaleDb;
  const clipBottom=lower< -activeScaleDb;
  if(clipTop||clipBottom){
   svg.setAttribute('data-off-scale',clipTop&&clipBottom?'both':(clipTop?'top':'bottom'));
  }else{
   svg.removeAttribute?.('data-off-scale');
   if(svg.attrs)delete svg.attrs['data-off-scale'];
  }
  scaleNotice.hidden=eqGraphScaleMode!=='12'||!(clipTop||clipBottom);
  scaleNoticeText.textContent=t('config.eq.scaleNoticeClipped');
  scaleNotice24Btn.textContent=t('config.eq.scaleNoticeSwitch24');
  scaleNoticeAutoBtn.textContent=t('config.eq.scaleNoticeSwitchAuto');
  let restoreBandIndex=pendingFocusBandIndex;
  if(restoreBandIndex===null){
   const activeEl=document.activeElement;
   const activeIdx=activeEl?.dataset?.bandIndex??activeEl?.getAttribute?.('data-band-index')??activeEl?.attrs?.['data-band-index'];
   if(activeIdx!==undefined&&activeIdx!==null&&svg.contains?.(activeEl)){
    restoreBandIndex=Number(activeIdx);
   }
  }
  pendingFocusBandIndex=null;

  const legendKey=`${eqScope}|${Boolean(curEq?.enabled)}|${getLanguage()}|${formatSignedDb(curPreamp)}`;
  if(legendKey!==lastLegendKey){
   lastLegendKey=legendKey;
   legendEl.replaceChildren();
   if(!curEq?.enabled){
    const preview=document.createElement('span');
    preview.className='eq-preview';
    preview.textContent=t('config.eq.previewOnly');
    legendEl.append(preview);
   }
   appendLegendItem(
    'eq-legend-swatch-effective',
    isChannelScope
     ?t('config.eq.legendEffectiveChannel',{scope:scopeDisplayLabel(eqScope)})
     :t('config.eq.legendEffectiveGlobal'),
    'effective'
   );
   if(isChannelScope){
    appendLegendItem(
     'eq-legend-swatch-channel',
     t('config.eq.legendChannelBands',{scope:scopeDisplayLabel(eqScope)}),
     'channel'
    );
   }
   appendLegendItem(
    'eq-legend-swatch-preamp',
    t('config.eq.legendPreamp',{db:formatSignedDb(curPreamp)}),
    'preamp'
   );
  }

  // The neutral ruler is in screen space. Keep every frequency grid line, but
  // thin the labels on narrow displays instead of scaling text below 13 px.
  const gridKey=`${svgViewW}|${svgViewH}|${plotX0}|${plotX1}|${plotY0}|${plotY1}|${activeScaleDb}`;
  if(gridKey!==lastGridKey){
   lastGridKey=gridKey;
   gridLayer.replaceChildren();
   axesLayer.replaceChildren();
   const gridSteps=activeScaleDb===24?[24,18,12,6,0,-6,-12,-18,-24]:[12,6,0,-6,-12];
   const bothSides=svgViewW-plotX1>=48;
   for(const db of gridSteps){
    const y=dbToY(db);
    gridLayer.append(svgEl('line',{x1:plotX0,x2:plotX1,y1:y,y2:y,class:db===0?'eq-zero-line':'eq-grid-line'}));
    const value=db===0?'0 dB':(db>0?`+${db}`:`−${Math.abs(db)}`);
    const left=svgEl('text',{x:plotX0-9,y:y+4.5,'text-anchor':'end'});
    left.textContent=value;
    axesLayer.append(left);
    if(bothSides){
     const right=svgEl('text',{x:plotX1+9,y:y+4.5});
     right.textContent=value;
     axesLayer.append(right);
    }
   }
   const ticks=[20,50,100,200,500,1000,2000,5000,10000,20000];
   if(plotW>=600){
    for(const decade of [10,100,1000]){
     for(const multiple of [3,4,6,7,8,9]){
      const x=freqToX(decade*multiple);
      gridLayer.append(svgEl('line',{x1:x,x2:x,y1:plotY0,y2:plotY1,class:'eq-minor-line'}));
     }
    }
   }
   for(const hz of ticks){
    const x=freqToX(hz);
    gridLayer.append(svgEl('line',{x1:x,x2:x,y1:plotY0,y2:plotY1,class:'eq-grid-line'}));
    if(plotW<600&&![20,100,500,2000,20000].includes(hz))continue;
    const last=hz===20000;
    const txt=svgEl('text',{x:last&&bothSides?x+10:x,y:plotY1+22,'text-anchor':last?'end':'middle'});
    txt.textContent=last?'20k Hz':hz>=1000?`${hz/1000}k`:String(hz);
    axesLayer.append(txt);
   }
  }

  plotProbe({
   left:plotX0,right:plotX1,top:plotY0,bottom:plotY1,
   x:freqToX,y:dbToY,hz:xToFreq,
   response:effectiveEvaluator,
   editing:()=>activeDragBandIndex!==null||activeKeyboardBandIndex!==null
  });

  // Effective curves are evaluated at the DSP rate and are never tinted by
  // an area fill. Preamp and channel contributions remain distinguishable.
  const preampY=String(dbToY(curPreamp));
  preampLineEl.setAttribute('x1',String(plotX0));
  preampLineEl.setAttribute('x2',String(plotX1));
  preampLineEl.setAttribute('y1',preampY);
  preampLineEl.setAttribute('y2',preampY);
  const curvePath=samples=>samples.map(([hz,db],i)=>
   `${i===0?'M':'L'} ${freqToX(hz).toFixed(2)},${dbToY(db).toFixed(2)}`
  ).join(' ');
  if(isChannelScope){
   channelCurveEl.setAttribute('d',curvePath(channelSamples));
   if(!channelCurveMounted){
    curvesLayer.replaceChildren(preampLineEl,channelCurveEl,effectiveCurveEl);
    channelCurveMounted=true;
   }
  }else if(channelCurveMounted){
   curvesLayer.replaceChildren(preampLineEl,effectiveCurveEl);
   channelCurveMounted=false;
  }
  effectiveCurveEl.setAttribute('d',curvePath(effectiveSamples));

  syncOffScaleNode(offScaleTop,true,clipTop);
  syncOffScaleNode(offScaleBottom,false,clipBottom);

  // Vertical connector stems from each handle to the effective composite curve.
  const handleMeta=bands.map((band,idx)=>{
   const usesGain=eqBandUsesGain(band.type);
   const rawFreq=Number(band.frequencyHz);
   const safeFreq=Number.isFinite(rawFreq)?rawFreq:1000;
   const clampedFreq=Math.min(EQ_BOUNDS.frequencyHz.max,Math.max(EQ_BOUNDS.frequencyHz.min,safeFreq));
   const bandOutOfRange=!Number.isFinite(rawFreq)||rawFreq<EQ_BOUNDS.frequencyHz.min||rawFreq>EQ_BOUNDS.frequencyHz.max
    ||!Number.isFinite(Number(band.gainDb))||Number(band.gainDb)<EQ_BOUNDS.gainDb.min||Number(band.gainDb)>EQ_BOUNDS.gainDb.max
    ||!Number.isFinite(Number(band.q))||Number(band.q)<EQ_BOUNDS.q.min||Number(band.q)>EQ_BOUNDS.q.max;
   const handleDb=usesGain?(Number.isFinite(Number(band.gainDb))?Number(band.gainDb):0):0;
   const handleOffScale=usesGain&&band.enabled!==false?(handleDb>activeScaleDb?'top':(handleDb< -activeScaleDb?'bottom':null)):null;
   const hx=freqToX(safeFreq);
   const hy=dbToY(handleDb);
   const curveY=dbToY(effectiveEvaluator(clampedFreq));
   let stemEntry=stemPool[idx];
   if(Math.abs(curveY-hy)>0.5){
    if(!stemEntry){
     stemEntry={
      line:svgEl('line',{class:'eq-band-stem','data-band-index':String(idx)}),
      attached:false
     };
     stemPool[idx]=stemEntry;
    }
    stemEntry.line.setAttribute('x1',hx.toFixed(1));
    stemEntry.line.setAttribute('x2',hx.toFixed(1));
    stemEntry.line.setAttribute('y1',hy.toFixed(1));
    stemEntry.line.setAttribute('y2',curveY.toFixed(1));
    stemEntry.line.setAttribute('stroke-opacity',band.enabled!==false?'0.7':'0.35');
    if(!stemEntry.attached){
     stemLayer.append(stemEntry.line);
     stemEntry.attached=true;
    }
   }else if(stemEntry?.attached){
    stemEntry.line.remove();
    stemEntry.attached=false;
   }
   return {band,idx,usesGain,bandOutOfRange,safeFreq,clampedFreq,handleDb,handleOffScale,hx,hy};
  });
  for(let i=bands.length;i<stemPool.length;i++){
   if(stemPool[i]?.attached){
    stemPool[i].line.remove();
    stemPool[i].attached=false;
   }
  }
  currentHandleMeta=handleMeta;

  // Reconcile persistent band handles in place without recreating listeners.
  while(handleEntries.length>bands.length){
   const removed=handleEntries.pop();
   removed.g.remove();
  }
  while(handleEntries.length<bands.length){
   const entry=createHandleEntry(handleEntries.length);
   handleEntries.push(entry);
   handlesLayer.append(entry.g);
  }
  handleMeta.forEach(({band,idx,usesGain,bandOutOfRange,safeFreq,clampedFreq,handleDb,handleOffScale,hx,hy})=>{
   const entry=handleEntries[idx];
   const {g,hit,node}=entry;
   const isActive=activeDragBandIndex===idx||activeKeyboardBandIndex===idx;
   const handleTooltip=t(usesGain?'config.eq.handleGainAria':'config.eq.handleNoGainAria',{index:idx+1,type:eqFilterTypeLabel(band.type)});
   const valueText=usesGain
    ?t('config.eq.handleValueGain',{freq:formatEqFreq(safeFreq),gain:formatSignedDb(handleDb)})
    :t('config.eq.handleValueNoGain',{freq:formatEqFreq(safeFreq)});
   g.setAttribute('class',usesGain?'eq-band-handle':'eq-band-handle eq-band-handle-nogain');
   g.setAttribute('transform',`translate(${hx.toFixed(1)}, ${hy.toFixed(1)})`);
   g.setAttribute('data-band-index',String(idx));
   g.setAttribute('data-band-uses-gain',String(usesGain));
   g.setAttribute('aria-label',handleTooltip);
   g.setAttribute('aria-valuetext',Number.isFinite(Number(band.q))?`${valueText} · Q ${Number(band.q).toFixed(2)}`:valueText);
   g.setAttribute('aria-valuenow',String(Math.round(clampedFreq*10)/10));
   g.setAttribute('data-band-enabled',String(band.enabled!==false));
   if(handleOffScale){
    g.setAttribute('data-off-scale',handleOffScale);
   }else{
    g.removeAttribute?.('data-off-scale');
    if(g.attrs)delete g.attrs['data-off-scale'];
   }
   if(bandOutOfRange){
    g.setAttribute('aria-invalid','true');
   }else{
    g.removeAttribute?.('aria-invalid');
    if(g.attrs)delete g.attrs['aria-invalid'];
   }
   entry.setTitleText(usesGain?null:handleTooltip);
   hit.setAttribute('y',String(-Math.min(22,hy)));
   if(!usesGain){
    node.setAttribute('stroke-dasharray','3 2');
   }else{
    node.removeAttribute?.('stroke-dasharray');
    if(node.attrs)delete node.attrs['stroke-dasharray'];
   }
   if(isActive)entry.showHighlight();
   else entry.clearHandleHighlightInPlace();
  });

  const activeMeta=handleMeta[activeDragBandIndex??activeKeyboardBandIndex];
  if(activeMeta)showReadout(activeMeta);
  else clearReadout();
  if(restoreBandIndex!==null&&Number.isInteger(restoreBandIndex)){
   const nextHandle=handleEntries[restoreBandIndex]?.g;
   if(nextHandle&&document.activeElement!==nextHandle){
    restoringHandleFocus=true;
    try{nextHandle.focus?.({preventScroll:true});}finally{restoringHandleFocus=false;}
   }
  }

  const activeCount=bands.filter(b=>b.enabled!==false).length;
  statusEl.textContent=t('config.eq.statusSummary',{count:activeCount,scope:scopeDisplayLabel(eqScope)});
  addBtn.disabled=bands.length>=EQ_MAX_BANDS;
  if(addBtn.disabled){
   const limit=t('config.eq.maxBandsReached',{scope:scopeDisplayLabel(eqScope)});
   addBtn.setAttribute('title',limit);
   addBtn.setAttribute('aria-description',limit);
  }else{
   addBtn.removeAttribute?.('title');
   addBtn.removeAttribute?.('aria-description');
  }
  syncScopeBadges();
 }

 function renderBandTable(){
  activeDragBandIndex=null;
  activeKeyboardBandIndex=null;
  pendingFocusBandIndex=null;
  bandRowInputs.clear();
  tableWrap.replaceChildren();
  const curEq=working.outputProcessing?.eq??null;
  const bands=getEqBandsForScope(curEq,eqScope,false);
  if(bands.length===0){
   const empty=document.createElement('p');
   empty.className='eq-empty';
   empty.textContent=t('config.eq.emptyScope',{scope:scopeDisplayLabel(eqScope)});
   tableWrap.append(empty);
   syncScopeErrorIndicators();
   drawGraph();
   return;
  }
  const table=document.createElement('table');
  table.className='eq-band-table';
  const thead=document.createElement('thead');
  const headRow=document.createElement('tr');
  for(const col of [t('config.eq.colOn'),t('config.eq.colBand'),t('config.eq.colType'),t('config.eq.colFreq'),t('config.eq.colGain'),t('config.eq.colQ'),'']){
   const th=document.createElement('th');
   th.textContent=col;
   headRow.append(th);
  }
  thead.append(headRow);
  const tbody=document.createElement('tbody');
  const fieldPrefix=eqScope==='Global'?'outputProcessing.eq.globalBands':`outputProcessing.eq.channelBands.${eqScope}`;

  const showInlineEqInputError=(input,error)=>{
   const path=input.dataset.eqField;
   const errId='err-'+String(path).replace(/[^a-zA-Z0-9_-]/g,'-');
   input.setAttribute('aria-invalid','true');
   input.setAttribute('aria-describedby',errId);
   const errMsg=formatEqValidationMessage({...error,field:path},error.message);
   showEqErrorForInput(input,errId,errMsg);
  };

  bands.forEach((band,idx)=>{
   const tr=document.createElement('tr');
   tr.dataset.eqBandRow=String(idx);

   // On checkbox
   const tdOn=document.createElement('td');
   const cb=document.createElement('input');
   cb.type='checkbox';
   cb.checked=band.enabled!==false;
   cb.dataset.eqRow=String(idx);
   cb.dataset.eqProp='enabled';
   cb.setAttribute('aria-label',t('config.eq.bandEnabledAria',{index:idx+1}));
   cb.addEventListener('change',()=>{
    clearScopedFeedback('eq');
    const target=getEqBandsForScope(ensureEqState(),eqScope,true)[idx];
    if(target)target.enabled=cb.checked;
    drawGraph();markDirty();updateActionButtons();
   });
   tdOn.append(cb);
   tr.append(tdOn);

   // Band #
   const tdIdx=document.createElement('td');
   tdIdx.className='eq-band-index';
   tdIdx.textContent=String(idx+1);
   tr.append(tdIdx);

   // Type select
   const tdType=document.createElement('td');
   const sel=document.createElement('select');
   sel.dataset.eqRow=String(idx);
   sel.dataset.eqProp='type';
   sel.dataset.eqField=`${fieldPrefix}.${idx}.type`;
   sel.setAttribute('aria-label',t('config.eq.bandTypeAria',{index:idx+1}));
   for(const fType of EQ_FILTER_TYPES){
    const opt=document.createElement('option');
    opt.value=fType;
    opt.textContent=eqFilterTypeLabel(fType);
    sel.append(opt);
   }
   sel.value=band.type;
   tdType.append(sel);
   tr.append(tdType);

   // Freq input
   const tdFreq=document.createElement('td');
   tdFreq.dataset.label=t('config.eq.colFreq');
   const freqIn=document.createElement('input');
   setNumberText(freqIn,band.frequencyHz);
   freqIn.dataset.eqRow=String(idx);
   freqIn.dataset.eqProp='frequencyHz';
   freqIn.dataset.eqField=`${fieldPrefix}.${idx}.frequencyHz`;
   freqIn.setAttribute('aria-label',t('config.eq.bandFreqAria',{index:idx+1}));
   tdFreq.append(freqIn);
   tr.append(tdFreq);

   // Gain input
   const tdGain=document.createElement('td');
   tdGain.dataset.label=t('config.eq.colGain');
   const gainIn=document.createElement('input');
   setNumberText(gainIn,band.gainDb);
   gainIn.dataset.eqRow=String(idx);
   gainIn.dataset.eqProp='gainDb';
   gainIn.dataset.eqField=`${fieldPrefix}.${idx}.gainDb`;
   gainIn.setAttribute('aria-label',t('config.eq.bandGainAria',{index:idx+1}));
   const gainLockNote=document.createElement('span');
   gainLockNote.className='eq-gain-lock-note';
   gainLockNote.id=`eq-gain-lock-${idx}`;
   gainLockNote.dataset.eqGainLockNote='true';
   const syncGainLock=type=>{
    const locked=!eqBandUsesGain(type);
    gainIn.disabled=locked;
    if(locked){
     const hintText=t('config.eq.gainLockedHint');
     gainIn.dataset.gainLocked='true';
     gainIn.setAttribute('title',hintText);
     gainLockNote.textContent=t('config.eq.gainLockedShort');
     gainLockNote.setAttribute('title',hintText);
     gainLockNote.hidden=false;
     if(!isAriaInvalid(gainIn))gainIn.setAttribute('aria-describedby',gainLockNote.id);
    }else{
     delete gainIn.dataset.gainLocked;
     gainIn.removeAttribute?.('title');
     if(gainIn.attrs)delete gainIn.attrs.title;
     gainLockNote.textContent='';
     gainLockNote.hidden=true;
     const desc=typeof gainIn.getAttribute==='function'?gainIn.getAttribute('aria-describedby'):gainIn.attrs?.['aria-describedby'];
     if(desc===gainLockNote.id){
      gainIn.removeAttribute?.('aria-describedby');
      if(gainIn.attrs)delete gainIn.attrs['aria-describedby'];
     }
    }
   };
   syncGainLock(band.type);
   tdGain.append(gainIn,gainLockNote);
   tr.append(tdGain);
   bandRowInputs.set(idx,{freqIn,gainIn});

   // Q input
   const tdQ=document.createElement('td');
   tdQ.dataset.label=t('config.eq.colQ');
   const qIn=document.createElement('input');
   setNumberText(qIn,band.q);
   qIn.dataset.eqRow=String(idx);
   qIn.dataset.eqProp='q';
   qIn.dataset.eqField=`${fieldPrefix}.${idx}.q`;
   qIn.setAttribute('aria-label',t('config.eq.bandQAria',{index:idx+1}));
   tdQ.append(qIn);
   tr.append(tdQ);

   // Delete button
   const tdDel=document.createElement('td');
   const delBtn=document.createElement('button');
   delBtn.type='button';
   delBtn.className='eq-delete-btn';
   delBtn.dataset.eqDelete=String(idx);
   delBtn.setAttribute('aria-label',t('config.eq.deleteBandAria',{index:idx+1}));
   const deleteIcon=svgEl('svg',{viewBox:'0 0 16 16',width:16,height:16,fill:'none',stroke:'currentColor','stroke-width':1.75,'stroke-linecap':'round','aria-hidden':'true'});
   deleteIcon.append(svgEl('path',{d:'M4 4 12 12 M12 4 4 12'}));
   delBtn.append(deleteIcon);
   delBtn.addEventListener('click',()=>{
    clearScopedFeedback('eq');
    const list=getEqBandsForScope(ensureEqState(),eqScope,true);
    list.splice(idx,1);
    renderBandTable();markDirty();updateActionButtons();
    const next=tableWrap.querySelector(`[data-eq-delete="${Math.min(idx,list.length-1)}"]`);
    (next??addBtn).focus?.({preventScroll:true});
   });
   tdDel.append(delBtn);
   tr.append(tdDel);

   sel.addEventListener('change',()=>{
    clearScopedFeedback('eq');
    const target=getEqBandsForScope(ensureEqState(),eqScope,true)[idx];
    if(target){
     target.type=sel.value;
     clearFieldError(sel);
     if(!eqBandUsesGain(target.type)){
      clearFieldError(gainIn);
      target.gainDb=0;
      setNumberText(gainIn,0);
     }
     syncGainLock(target.type);
    }
    syncScopeErrorIndicators();
    drawGraph();markDirty();updateActionButtons();
   });
   for(const input of [freqIn,gainIn,qIn]){
    bindEqNumber(input,input.dataset.eqProp,error=>showInlineEqInputError(input,error));
   }

   const errTr=document.createElement('tr');
   errTr.className='eq-band-error-row';
   errTr.dataset.eqErrorRow=String(idx);
   errTr.hidden=true;
   const errTd=document.createElement('td');
   errTd.setAttribute('colspan','7');
   errTr.append(errTd);

   tbody.append(tr,errTr);
  });

  table.append(thead,tbody);
  tableWrap.append(table);
  for(const input of Array.from(tableWrap.querySelectorAll('input')).filter(item=>Boolean(item.dataset?.eqField)&&!item.disabled)){
   const prop=input.dataset.eqProp||parseEqFieldPath(input.dataset.eqField)?.prop;
   try{
    validateEqNumber(prop,input.value);
   }catch(error){
    showInlineEqInputError(input,error);
   }
  }
  syncScopeErrorIndicators();
  drawGraph();
 }

 function bindEqNumber(input,prop,showError){
  const path=input.dataset.eqField.slice('outputProcessing.eq.'.length);
  const commit=value=>{
   clearFieldError(input);
   clearScopedFeedback('eq');
   setPath(ensureEqState(),path,value);
   syncScopeErrorIndicators();
   drawGraph();markDirty();
  };
  bindNumber(input,{
   spec:eqNumbers[prop],identity:()=>numberContext(input),commit,
   preview(value){
    if(value===null){drawGraph();return;}
    const draft=structuredClone(working.outputProcessing?.eq??defaultEqConfig());
    setPath(draft,path,value);
    drawGraph(draft);
   },
   draft(){
    clearFieldError(input);
    let value;
    try{value=validateEqNumber(prop,input.value);}catch(error){
     if(/^[+−-]?\.?$/.test(input.value.trim())){
      input.setAttribute('aria-invalid','true');
      if(input.parentElement?.dataset)input.parentElement.dataset.invalid='true';
     }else showError(error);
     syncScopeErrorIndicators();
     return;
    }
    commit(value);
   }
  });
 }
 const showInlinePreampError=error=>{
  const path=preampInput.dataset.eqField;
  const errId='err-'+String(path).replace(/[^a-zA-Z0-9_-]/g,'-');
  preampInput.setAttribute('aria-invalid','true');
  preampInput.setAttribute('aria-describedby',errId);
  const errMsg=formatEqValidationMessage({...error,field:path},error.message);
  showEqErrorForInput(preampInput,errId,errMsg);
 };
 toggleBtn.addEventListener('click',()=>{
  clearScopedFeedback('eq');
  const state=ensureEqState();
  state.enabled=!state.enabled;
  toggleBtn.setAttribute('aria-checked',String(state.enabled));
  drawGraph();markDirty();updateActionButtons();
 });
 bindEqNumber(preampInput,'preampDb',showInlinePreampError);

 addBtn.addEventListener('click',event=>{
  if(!validateActiveEqBandFields())return;
  const state=ensureEqState();
  const list=getEqBandsForScope(state,eqScope,true);
  if(list.length>=EQ_MAX_BANDS){
   message(t('config.eq.maxBandsReached',{scope:scopeDisplayLabel(eqScope)}),true,{scope:'eq'});
   return;
  }
  clearScopedFeedback('eq');
  state.enabled=true;
  toggleBtn.setAttribute('aria-checked','true');
  list.push({enabled:true,type:'PK',frequencyHz:1000,gainDb:0,q:1.41});
  setTableOpen(true);
  renderBandTable();markDirty();updateActionButtons();
  if(event?.detail===0){
   const freq=tableWrap.querySelector(`[data-eq-row="${list.length-1}"][data-eq-prop="frequencyHz"]`);
   if(freq){
    scrollControlIntoView(freq);
    freq.focus?.({preventScroll:true});
    freq.select?.();
   }
  }
 });

 function captureEqSnapshot(includeConv=false){
  const existing=working.outputProcessing?.eq;
  const snap={
   hadEq:Boolean(existing),
   eq:existing?structuredClone(existing):null,
   scope:eqScope
  };
  if(includeConv){
   const existingConv=working.outputProcessing?.convolution;
   snap.includeConv=true;
   snap.hadConv=Boolean(existingConv);
   snap.conv=existingConv?structuredClone(existingConv):null;
  }
  return snap;
 }
 function createEqUndo(snapshot){
  return {
   label:t('config.actions.undo'),
   restore(){
    if(snapshot.hadEq){
     working.outputProcessing??={};
     working.outputProcessing.eq=structuredClone(snapshot.eq);
    }else if(working.outputProcessing){
     delete working.outputProcessing.eq;
    }
    if(snapshot.includeConv){
     if(snapshot.hadConv){
      working.outputProcessing??={};
      working.outputProcessing.convolution=structuredClone(snapshot.conv);
     }else if(working.outputProcessing){
      delete working.outputProcessing.convolution;
     }
     refreshConvolutionUi?.();
    }
    eqScope=snapshot.scope;
    const restoredEq=working.outputProcessing?.eq??null;
    toggleBtn.setAttribute('aria-checked',String(Boolean(restoredEq?.enabled)));
    setNumberText(preampInput,Number.isFinite(Number(restoredEq?.preampDb))?Number(restoredEq.preampDb):0);
    clearFieldError(preampInput);
    clearAllEqErrors();
    syncScopePills();
    renderBandTable();
    markDirty();
    updateActionButtons();
    message(t('config.eq.undoDone'),false,{scope:'eq'});
   }
  };
 }

 function createEqScopeUndo(targetScope,savedBands){
  return {
   label:t('config.actions.undo'),
   restore(){
    const state=ensureEqState();
    const cloned=structuredClone(savedBands);
    if(targetScope==='Global')state.globalBands=cloned;
    else{
     state.channelBands??={};
     state.channelBands[targetScope]=cloned;
    }
    eqScope=targetScope;
    clearAllEqErrors();
    syncScopePills();
    renderBandTable();
    markDirty();
    updateActionButtons();
    message(t('config.eq.undoDone'),false,{scope:'eq'});
   }
  };
 }

 resetScopeBtn.addEventListener('click',()=>{
  const curEq=working.outputProcessing?.eq??null;
  const scopeBands=getEqBandsForScope(curEq,eqScope,false);
  if(scopeBands.length===0)return;
  const targetScope=eqScope;
  const savedBands=structuredClone(scopeBands);
  const state=ensureEqState();
  if(targetScope==='Global')state.globalBands=[];
  else if(state.channelBands)delete state.channelBands[targetScope];
  clearAllEqErrors();
  renderBandTable();
  markDirty();
  updateActionButtons();
  message(t('config.eq.resetScopeDone',{scope:scopeDisplayLabel(targetScope)}),false,{scope:'eq',undo:createEqScopeUndo(targetScope,savedBands)});
 });

 resetAllBtn.addEventListener('click',()=>{
  const snapshot=captureEqSnapshot();
  const state=ensureEqState();
  state.globalBands=[];
  state.channelBands={};
  state.preampDb=0;
  setNumberText(preampInput,0);
  clearFieldError(preampInput);
  clearAllEqErrors();
  renderBandTable();
  markDirty();
  updateActionButtons();
  message(t('config.eq.resetAllDone'),false,{scope:'eq',undo:createEqUndo(snapshot)});
 });

 importBtn.addEventListener('click',()=>{importFile.value='';importFile.click?.();});
 importFile.addEventListener('change',async()=>{
  const file=importFile.files?.[0];
  if(!file||importBtn.disabled)return;
  // Reading a filter file is asynchronous. Never apply its bands to a
  // different scope, newly loaded session, or a more recent edit.
  const isCurrent=captureTarget(importFile);
  importBtn.disabled=true;
  importBtn.setAttribute('aria-busy','true');
  let text;
  try{
   text=typeof file.text==='function'?await file.text():String(file.content??'');
  }catch(error){
   if(isCurrent())applyValidationError(error,{scope:'eq'});
   return;
  }finally{
   importBtn.disabled=false;
   importBtn.removeAttribute?.('aria-busy');
  }
  if(!isCurrent())return;
  try{
   const parsed=parseEqFilterText(text);
   if(parsed.unsupportedDirectives.length>0){
    message(t('config.eq.importUnsupported',{directives:parsed.unsupportedDirectives.join(', ')}),true,{scope:'eq'});
    return;
   }
   const importedChannelKeys=Object.keys(parsed.channelBands);
   const convChannelKeys=Object.keys(parsed.convolution?.channelFiles??{});
   const convFileCount=(parsed.convolution?.globalFile?1:0)+convChannelKeys.length;
   if(parsed.hasChannelDirectives||convChannelKeys.length>0){
    const allImportedChannels=[...new Set([...importedChannelKeys,...convChannelKeys])];
    const unknownChannels=allImportedChannels.filter(ch=>!channelLabels.includes(ch));
    if(unknownChannels.length>0){
     message(t('config.eq.importUnknownChannel',{channels:unknownChannels.join(', ')}),true,{scope:'eq'});
     return;
    }
   }
   const importedCount=parsed.hasChannelDirectives
    ?parsed.globalBands.length+importedChannelKeys.reduce((sum,ch)=>sum+parsed.channelBands[ch].length,0)
    :parsed.bands.length;
   if(importedCount===0&&parsed.preampDb===null&&convFileCount===0){
    message(
     parsed.skipped>0
      ?t('config.eq.importEmptySkipped',{skipped:parsed.skipped})
      :t('config.eq.importEmpty'),
     true,
     {scope:'eq'}
    );
    return;
   }
   const touchedScopes=[];
   if(parsed.hasChannelDirectives){
    if(parsed.globalBands.length>0)touchedScopes.push('Global');
    for(const ch of importedChannelKeys){
     if(parsed.channelBands[ch].length>0)touchedScopes.push(ch);
    }
   }
   const willSwitchScope=parsed.hasChannelDirectives&&touchedScopes.length>0&&!touchedScopes.includes(eqScope);
   if(willSwitchScope&&!validateActiveEqBandFields())return;
   const willModifyConv=convFileCount>0&&!working.lsac?.enabled;
   const eqSnapshot=captureEqSnapshot(willModifyConv);
   let scopeSummary=scopeDisplayLabel(eqScope);
   if(importedCount>0||parsed.preampDb!==null){
    const state=ensureEqState();
    state.enabled=true;
    toggleBtn.setAttribute('aria-checked','true');
    if(parsed.preampDb!==null){
     state.preampDb=parsed.preampDb;
     setNumberText(preampInput,parsed.preampDb);
     clearFieldError(preampInput);
    }
    if(parsed.hasChannelDirectives){
     if(parsed.globalBands.length>0)state.globalBands=parsed.globalBands;
     for(const ch of importedChannelKeys){
      if(parsed.channelBands[ch].length>0)state.channelBands[ch]=parsed.channelBands[ch];
     }
     if(touchedScopes.length>0){
      scopeSummary=touchedScopes.map(scopeDisplayLabel).join(', ');
      if(willSwitchScope){
       eqScope=touchedScopes[0];
       syncScopePills();
      }
     }
    }else if(parsed.bands.length>0){
     if(eqScope==='Global')state.globalBands=parsed.bands;
     else state.channelBands[eqScope]=parsed.bands;
    }
   }
   if(convFileCount>0&&!working.lsac?.enabled){
    working.outputProcessing??={};
    working.outputProcessing.convolution??={enabled:false,gainDb:0,globalFile:null,channelFiles:{}};
    const conv=working.outputProcessing.convolution;
    conv.enabled=true;
    conv.gainDb??=0;
    conv.channelFiles??={};
    if(parsed.convolution.globalFile)conv.globalFile=parsed.convolution.globalFile;
    for(const ch of convChannelKeys){
     conv.channelFiles[ch]=parsed.convolution.channelFiles[ch];
    }
    refreshConvolutionUi?.();
   }
   if(importedCount>0)setTableOpen(true);
   renderBandTable();
   markDirty();updateActionButtons();
   const warningParts=[];
   if(convFileCount>0&&importedCount>0)warningParts.push(t('config.eq.importConvNote',{count:convFileCount}));
   if(parsed.skipped>0)warningParts.push(t('config.eq.importSkippedNote',{count:parsed.skipped}));
   if(parsed.truncated>0)warningParts.push(t('config.eq.importTruncatedNote',{count:parsed.truncated}));
   const suffix=warningParts.length>0
    ?t('config.eq.importWarningsSuffix',{details:warningParts.join(t('config.eq.importListSeparator'))})
    :'';
   const curEqState=working.outputProcessing?.eq??null;
   const untouchedActiveScopes=parsed.hasChannelDirectives
    ?scopes.filter(s=>!touchedScopes.includes(s)&&getEqBandsForScope(curEqState,s,false).some(b=>b&&b.enabled!==false))
    :[];
   const untouchedNote=untouchedActiveScopes.length>0
    ?t('config.eq.importUntouchedActiveNote',{scopes:untouchedActiveScopes.map(scopeDisplayLabel).join(', ')})
    :'';
   const baseMsg=importedCount===0&&parsed.preampDb===null&&convFileCount>0
    ?t('config.eq.importConvOnly',{count:convFileCount})
    :(parsed.preampDb!==null
     ?t('config.eq.importedWithPreamp',{count:importedCount,preamp:parsed.preampDb,scope:scopeSummary})
     :t('config.eq.imported',{count:importedCount,scope:scopeSummary}));
   const relPaths=parsed.convolution?.relativePaths??[];
   if(relPaths.length>0){
    message(baseMsg+suffix+untouchedNote+' '+t('config.eq.importRelativeWarning',{paths:relPaths.join(', ')}),true,{scope:'eq',undo:createEqUndo(eqSnapshot)});
   }else{
    message(baseMsg+suffix+untouchedNote,false,{scope:'eq',tone:warningParts.length>0?'warn':'live',undo:createEqUndo(eqSnapshot)});
   }
  }catch(error){
   applyValidationError(error,{scope:'eq'});
  }
 });

 eqController={
  switchToScope(scope){
   if(scope!=='Global'&&!channelLabels.includes(scope))return false;
   if(eqScope!==scope){
    eqScope=scope;
    syncScopePills();
    renderBandTable();
   }
   return true;
  },
  showEqErrorForInput,
  clearEqErrorForInput,
  clearAllEqErrors,
  syncScopeErrorIndicators
 };
 renderBandTable();
 if(typeof ResizeObserver==='function'){
  const fitGraph=new ResizeObserver(([entry])=>{
   if(!svg.isConnected){fitGraph.disconnect();return;}
   const {width,height}=entry.contentRect;
   if(width<=80||height<=90)return;
   invalidateDragGeometry();
   readoutWidths.clear();
   svgViewW=width;
   svgViewH=height;
   plotX0=width>=640?52:46;
   plotX1=width-(width>=640?52:22);
   plotW=plotX1-plotX0;
   plotY1=height-28;
   plotMidY=(plotY0+plotY1)/2;
   plotHalfH=(plotY1-plotY0)/2;
   svg.setAttribute('viewBox',`0 0 ${width} ${height}`);
   drawGraph();
  });
  fitGraph.observe(svg);
 }
 if(eq&&eq.preampDb!==undefined){
  try{
   validateEqNumber('preampDb',preampInput.value);
  }catch(error){
   showInlinePreampError(error);
  }
 }
}
function renderConvolution(channelLabels){
 const panel=disclosure('convolution',t('config.group.convolution'),true);
 const ensureConvState=()=>{
  working.outputProcessing??={};
  working.outputProcessing.convolution??={enabled:false,gainDb:0,globalFile:null,channelFiles:{}};
  working.outputProcessing.convolution.channelFiles??={};
  return working.outputProcessing.convolution;
 };
 const conv=working.outputProcessing?.convolution??{enabled:false,gainDb:0,globalFile:null,channelFiles:{}};

 const topBar=document.createElement('div');
 topBar.className='conv-toolbar';

 const toggleWrap=document.createElement('label');
 toggleWrap.className='conv-toggle-wrap';
 const toggleBtn=document.createElement('button');
 toggleBtn.type='button';
 toggleBtn.className='eq-toggle-switch';
 toggleBtn.setAttribute('role','switch');
 toggleBtn.setAttribute('aria-label',t('config.conv.enable'));
 toggleBtn.setAttribute('aria-checked',conv.enabled?'true':'false');
 toggleBtn.dataset.convEnable='true';
 const toggleKnob=document.createElement('span');
 toggleKnob.className='eq-toggle-knob';
 toggleBtn.append(toggleKnob);
 const toggleLabel=document.createElement('span');
 toggleLabel.textContent=t('config.conv.enable');
 toggleWrap.append(toggleBtn,toggleLabel);

 const gainWrap=document.createElement('label');
 gainWrap.className='conv-gain-wrap';
 const gainTitle=document.createElement('span');
 gainTitle.textContent=t('config.conv.gainDb');
 const gainInput=document.createElement('input');
 setNumberText(gainInput,conv.gainDb??0);
 gainInput.dataset.convField='outputProcessing.convolution.gainDb';
 const gainErr=document.createElement('small');
 gainErr.className='conv-field-error';
 gainErr.id=fieldErrorId(gainInput.dataset.convField);
 gainErr.setAttribute('role','alert');
 gainErr.hidden=true;
 gainWrap.append(gainTitle,gainInput,gainErr);

 const statusEl=document.createElement('span');
 statusEl.className='conv-status';
 statusEl.dataset.convStatus='true';

 topBar.append(toggleWrap,gainWrap,statusEl);
 panel.append(topBar);

 const globalWrap=document.createElement('label');
 globalWrap.className='conv-file-field';
 const globalTitle=document.createElement('span');
 globalTitle.textContent=t('config.conv.globalFile');
 const globalInput=document.createElement('input');
 globalInput.type='text';
 globalInput.value=conv.globalFile??'';
 globalInput.placeholder='C:\\RoomCorrection\\714_ir_48k.wav';
 globalInput.dataset.convField='outputProcessing.convolution.globalFile';
 const globalNote=document.createElement('small');
 globalNote.textContent=t('config.conv.globalFileNote');
 const globalErr=document.createElement('small');
 globalErr.className='conv-field-error';
 globalErr.id=fieldErrorId(globalInput.dataset.convField);
 globalErr.setAttribute('role','alert');
 globalErr.hidden=true;
 globalWrap.append(globalTitle,globalInput,globalNote,globalErr);
 panel.append(globalWrap);

 const chHeading=document.createElement('div');
 chHeading.className='conv-channels-heading';
 chHeading.textContent=t('config.conv.channelFiles');
 panel.append(chHeading);

 const chGrid=document.createElement('div');
 chGrid.className='conv-channels-grid';
 const chInputs=new Map();
 for(const ch of channelLabels){
  const row=document.createElement('label');
  row.className='conv-channel-row';
  const chTag=document.createElement('span');
  chTag.className='conv-channel-label';
  chTag.textContent=ch;
  const chInput=document.createElement('input');
  chInput.type='text';
  chInput.value=conv.channelFiles?.[ch]??'';
  chInput.placeholder=t('config.conv.channelPlaceholder');
  chInput.dataset.convField=`outputProcessing.convolution.channelFiles.${ch}`;
  const chErr=document.createElement('small');
  chErr.className='conv-field-error';
  chErr.id=fieldErrorId(chInput.dataset.convField);
  chErr.setAttribute('role','alert');
  chErr.hidden=true;
  row.append(chTag,chInput,chErr);
  chGrid.append(row);
  chInputs.set(ch,{input:chInput,err:chErr});
 }
 panel.append(chGrid);

 function setGainError(msg){
  gainErr.textContent=msg;
  gainErr.hidden=!msg;
  if(msg){
   gainInput.setAttribute('aria-invalid','true');
   addDescribedBy(gainInput,gainErr.id);
  }else{
   gainInput.removeAttribute('aria-invalid');
   if(gainInput.attrs)delete gainInput.attrs['aria-invalid'];
   removeDescribedBy(gainInput,gainErr.id);
  }
 }

 function validateGainDraft(){
  try{
   validateEqNumber('gainDb',gainInput.value);
   setGainError('');
   return true;
  }catch(err){
   if(err?.eqOutOfRange){
    setGainError(t('config.conv.errorGainRange'));
    return false;
   }
   const trimmed=String(gainInput.value??'').trim();
   if(!trimmed||trimmed==='-'||trimmed==='+'||trimmed==='−'||trimmed==='.'||trimmed==='-.'||trimmed==='+.'||trimmed==='−.'){
    setGainError('');
    return false;
   }
   setGainError(t('config.conv.errorGainRange'));
   return false;
  }
 }

 function validatePathInput(input,errEl){
  const val=input.value.trim();
  if(val&&!isAbsoluteFilePath(val)){
   errEl.textContent=t('config.conv.errorRelativePath');
   errEl.hidden=false;
   input.setAttribute('aria-invalid','true');
   addDescribedBy(input,errEl.id);
   return false;
  }
  errEl.textContent='';
  errEl.hidden=true;
  input.removeAttribute('aria-invalid');
  if(input.attrs)delete input.attrs['aria-invalid'];
  removeDescribedBy(input,errEl.id);
  return true;
 }

 function syncStatus(){
  const cur=working.outputProcessing?.convolution??{enabled:false,gainDb:0,globalFile:null,channelFiles:{}};
  const chCount=Object.values(cur.channelFiles??{}).filter(v=>typeof v==='string'&&v.trim()).length;
  const total=(cur.globalFile&&cur.globalFile.trim()?1:0)+chCount;
  if(!cur.enabled){
   statusEl.textContent=t('config.conv.statusInactive');
  }else if(total===0){
   statusEl.textContent=t('config.conv.statusNoFiles');
  }else{
   statusEl.textContent=t('config.conv.statusActive',{count:total});
  }
 }

 refreshConvolutionUi=()=>{
  const cur=working.outputProcessing?.convolution??{enabled:false,gainDb:0,globalFile:null,channelFiles:{}};
  toggleBtn.setAttribute('aria-checked',cur.enabled?'true':'false');
  setNumberText(gainInput,cur.gainDb??0);
  setGainError('');
  globalInput.value=cur.globalFile??'';
  validatePathInput(globalInput,globalErr);
  for(const [ch,{input,err}] of chInputs.entries()){
   input.value=cur.channelFiles?.[ch]??'';
   validatePathInput(input,err);
  }
  syncStatus();
 };

 toggleBtn.addEventListener('click',()=>{
  const state=ensureConvState();
  state.enabled=!state.enabled;
  toggleBtn.setAttribute('aria-checked',state.enabled?'true':'false');
  syncStatus();markDirty();updateActionButtons();
 });
 const setConvolutionGain=value=>{
  ensureConvState().gainDb=value;
  clearFieldError(gainInput);
  markDirty();
 };
 bindNumber(gainInput,{
  spec:eqNumbers.gainDb,identity:()=>numberContext(gainInput),commit:setConvolutionGain,
  preview(){validateGainDraft();},
  draft(){
   try{setConvolutionGain(validateEqNumber('gainDb',gainInput.value));}
   catch{validateGainDraft();}
  }
 });
 globalInput.addEventListener('input',()=>{
  const state=ensureConvState();
  const v=globalInput.value.trim();
  state.globalFile=v||null;
  validatePathInput(globalInput,globalErr);
  syncStatus();markDirty();
 });
 globalInput.addEventListener('change',()=>{updateActionButtons();});
 for(const [ch,{input,err}] of chInputs.entries()){
  input.addEventListener('input',()=>{
   const state=ensureConvState();
   const v=input.value.trim();
   if(v)state.channelFiles[ch]=v;
   else delete state.channelFiles[ch];
   validatePathInput(input,err);
   syncStatus();markDirty();
  });
  input.addEventListener('change',()=>{updateActionButtons();});
 }
 refreshConvolutionUi();
}
function updateRoutePreview(){
 if(!routePreview)return;
 try{
  const value=collect();
  const channelLabels=deviceChannels(value);
  const source=value.channelOrder==='custom'?value.routing.sourceChannelIndices:value.channelOrder==='olr'?channelLabels.map((_,i)=>i):orders[value.channelOrder];
  const order=source.map(index=>channelLabels[index]??'?').join(' → ');
  const output=source.map((index,slot)=>t('config.route.outputItem',{channel:channelLabels[index]??'?',number:value.routing.physicalChannels[slot]+1})).join(t('config.route.separator'));
  routePreview.textContent=t('config.route.preview',{order,output});
 }catch{
  routePreview.textContent=t('config.route.incomplete');
 }
}
function collectForWrite(){
 const config=collect();
 return id==='playback'?preserveStereoGainEdit(loaded?.config,config):config;
}
function draftRawMarker(raw){
 return {__draftRaw:String(raw??'')};
}
function collect(options){
 if(!working)throw Error(t('config.error.notLoaded'));
 const draft=Boolean(options?.draft);
 const value=structuredClone(working);
 const room=working.binaural?.mode==='brir'?findInput('binaural.brirFile'):null;
 const clearedRoom=room?.value===''&&(room._roomEdited||working.binaural.brirFile);
 const errors=[];
 for(const input of $('fields').querySelectorAll('[data-path]')){
  if(input.dataset.path==='pcmCapture.allowPaddedStereo'){
   if(input.indeterminate){
    if(draft)setPath(value,input.dataset.path,draftRawMarker('indeterminate'));
    else errors.push(Object.assign(Error(t('config.err.InvalidPaddedStereo')),{code:'InvalidPaddedStereo',field:input.dataset.path}));
   }else if(!input.checked||value.pcmCapture?.allowPaddedStereo!==undefined){
    setPath(value,input.dataset.path,input.checked);
   }
   continue;
  }
  if(input.dataset.path==='pcmCapture.stereoGainDb'){
   // Preserve a valid draft even if capture was disabled after the edit.
   // Omitted defaults must not create a pcmCapture block on older profiles.
   try{
    const gain=validateStereoGainDb(numeric(input.value,false));
    if(gain!==0||value.pcmCapture?.stereoGainDb!==undefined)setPath(value,input.dataset.path,gain);
   }catch(error){
    if(draft){
     setPath(value,input.dataset.path,draftRawMarker(input.value));
     continue;
    }
    error.code??='InvalidStereoGainDb';
    error.field=input.dataset.path;
    errors.push(error);
   }
   continue;
  }
  if(input.dataset.path==='sampleRate'&&value.renderer==='binaural'&&input.value===''&&typeof value.sampleRate!=='number')continue;
  if(input.dataset.path==='binaural.nearFieldDvf'&&input.indeterminate)continue;
  if(input.dataset.path==='binaural.sofaFile'&&input.disabled){
   value.binaural.sofaFile=null;
   continue;
  }
  if(input.dataset.path==='binaural.sofaLibrary'){
   if(!input._fieldEdited&&(input._initialConfigured===undefined||input._initialConfigured===null))continue;
   try{
    const text=String(input.value).trim();
    if(text===''){
     if(value.binaural)delete value.binaural.sofaLibrary;
    }else{
     const parsed=JSON.parse(text);
     if(!Array.isArray(parsed))throw Error(t('config.error.invalidResponse'));
     setPath(value,input.dataset.path,parsed);
    }
   }catch(error){
    if(draft){
     setPath(value,input.dataset.path,draftRawMarker(input.value));
     continue;
    }
    error.field=input.dataset.path;
    errors.push(error);
   }
   continue;
  }
  if(input.dataset.path==='binaural.headTracking.enabled'&&input.disabled){
   if(input._trackerEdited)setPath(value,input.dataset.path,false);
   continue;
  }
  if(input.disabled)continue;
  const path=input.dataset.path;
  const kind=input.dataset.kind;
  const unitKind=input.dataset.unitKind;
  if(path==='binaural.decayTrimS'){
   if(clearedRoom){
    setPath(value,path,null);
    continue;
   }
   // Retain invalid imported values until edited. An empty editor clears
   // the trim, whereas zero requests the shortest measured decay.
   if(!input._decayEdited&&input._decayStart===input.value)continue;
   if(!String(input.value).trim()){
    setPath(value,path,null);
    continue;
   }
  }
  if(path.startsWith('binaural.headTracking.')){
   // Keep missing defaults omitted, and retain invalid JSON values until
   // deliberately edited. A blank COM number is never treated as COM0.
   if(!input._trackerEdited&&input._trackerStart===(kind==='checkbox'?input.checked:input.value))continue;
   if((path==='binaural.headTracking.serialPort'||path==='binaural.headTracking.midiDevice')&&input.value===''){
    setPath(value,path,null);
    continue;
   }
  }
  // Do not turn omitted capture defaults into structural changes when only
  // an input gain was edited. Explicit changes still go through setPath.
  if(path==='pcmCapture.enabled'&&!input.checked&&!value.pcmCapture)continue;
  if(path==='wasapiUpmix.enabled'&&!input.checked&&!value.wasapiUpmix)continue;
  if(path==='mediaFoundation.enabled'&&!input.checked&&!value.mediaFoundation)continue;
  if(path==='pcmCapture.sourcePid'&&input.value==='0'&&value.pcmCapture?.sourcePid===undefined)continue;
  const optionalCalibrationPath=['outputProcessing.headphoneCalibration.firFile','outputProcessing.headphoneCalibration.digest','outputProcessing.headphoneCalibration.reference'].includes(path);
  if(optionalCalibrationPath&&String(input.value).trim()===''){
   if((input._initialConfigured===undefined||input._initialConfigured===null)&&!input._fieldEdited)continue;
   setPath(value,path,null);
   continue;
  }
  // Track B headphone extensions are optional. Do not materialize an
  // omitted/null extension merely because the editor rendered its default
  // control value. An explicit user edit is still serialized, including a
  // deliberate clear back to an empty value.
  if((path==='binaural.sofaLibrary'||path.startsWith('outputProcessing.headphoneCalibration.'))
    &&(input._initialConfigured===undefined||input._initialConfigured===null)
    &&!input._fieldEdited)continue;
  if(path.startsWith('outputProcessing.loudness.')
    &&(input._initialConfigured===undefined||input._initialConfigured===null)
    &&!input._fieldEdited)continue;
  if((path==='pcmCapture.captureDll'||path==='pcmCapture.ingressDll')&&working.pcmCapture?.enabled
    &&!getPath(working,path)&&input.value===getPath(loaded?.formDefaults,path))continue;
  if(path==='wasapi.mode'&&input.value==='shared'&&value.wasapi?.mode===undefined&&loaded?.config?.outputBackend==='wasapi')continue;
  if(path==='wasapi.periodFrames'&&input.value==='480'&&value.wasapi?.periodFrames===undefined&&loaded?.config?.outputBackend==='wasapi')continue;
  if(path==='unifiedSlotProfile'&&input.value==='standard'&&value.unifiedSlotProfile===undefined)continue;
  if(path==='unifiedPrimaryPolicy'&&input.value==='legacy'&&value.unifiedPrimaryPolicy===undefined)continue;
  try{
   const nextVal=kind==='checkbox'?input.checked:kind==='toggle'?isButtonPressed(input):unitKind?resolveUnitRawValue(input,unitKind):(kind==='integer'||kind==='number'?numeric(input.value,kind==='integer')-Number(input.dataset.offset??0):input.value);
   if(path.startsWith('binaural.roomDimsM.')){
    const index=Number(path.slice('binaural.roomDimsM.'.length));
    value.binaural??={};
    if(!Array.isArray(value.binaural.roomDimsM))value.binaural.roomDimsM=[];
    value.binaural.roomDimsM[index]=nextVal;
   }else setPath(value,path,nextVal);
  }catch(error){
   // Skip a partial numeric edit only as its source is being left. The
   // preceding valid draft in working remains available on the next visit.
   if(options?.changingTracker&&(path==='binaural.headTracking.port'||path==='binaural.headTracking.serialPort'))continue;
   if(draft){
    setPath(value,path,draftRawMarker(input.value));
    continue;
   }
   if(error&&typeof error==='object'&&!error.field)error.field=path;
   errors.push(error);
   continue;
  }
 }
 if(!working.positionMapping&&value.positionMapping?.mode==='scaled'&&value.positionMapping.reference===1){
  if(working.positionMapping===null)value.positionMapping=null;
  else delete value.positionMapping;
 }
 for(const input of eqFieldInputs()){
  if(input.disabled)continue;
  const path=input.dataset.eqField;
  const prop=input.dataset.eqProp||parseEqFieldPath(path)?.prop;
  let parsed;
  try{
   parsed=validateEqNumber(prop,input.value);
  }catch(error){
   if(draft){
    if(path==='outputProcessing.eq.preampDb'&&!value.outputProcessing?.eq){
     value.outputProcessing??={};
     value.outputProcessing.eq=defaultEqConfig();
    }
    setPath(value,path,draftRawMarker(input.value));
    continue;
   }
   error.field=path;
   errors.push(error);
   continue;
  }
  if(path==='outputProcessing.eq.preampDb'&&!value.outputProcessing?.eq){
   if(parsed===0)continue;
   value.outputProcessing??={};
   value.outputProcessing.eq=defaultEqConfig();
  }
  setPath(value,path,parsed);
 }
 for(const input of convFieldInputs()){
  if(input.disabled)continue;
  const path=input.dataset.convField;
  if(path==='outputProcessing.convolution.gainDb'){
   let parsed;
   try{
    parsed=numeric(input.value,false);
    if(parsed<-24||parsed>24)throw Error(t('config.conv.errorGainRange'));
   }catch(error){
    if(draft){
     value.outputProcessing??={};
     value.outputProcessing.convolution??={enabled:false,gainDb:0,globalFile:null,channelFiles:{}};
     value.outputProcessing.convolution.gainDb=draftRawMarker(input.value);
     continue;
    }
    error.field=path;
    errors.push(error);
    continue;
   }
   if(value.outputProcessing?.convolution||parsed!==0){
    value.outputProcessing??={};
    value.outputProcessing.convolution??={enabled:false,gainDb:0,globalFile:null,channelFiles:{}};
    value.outputProcessing.convolution.gainDb=parsed;
   }
  }else{
   const v=input.value.trim();
   if(!draft&&v&&!isAbsoluteFilePath(v)){
    const error=Error(t('config.conv.errorRelativePath'));
    error.field=path;
    errors.push(error);
    continue;
   }
   if(path==='outputProcessing.convolution.globalFile'){
    if(v||value.outputProcessing?.convolution){
     value.outputProcessing??={};
     value.outputProcessing.convolution??={enabled:false,gainDb:0,globalFile:null,channelFiles:{}};
     value.outputProcessing.convolution.globalFile=v||null;
    }
   }else if(path.startsWith('outputProcessing.convolution.channelFiles.')){
    const ch=path.slice('outputProcessing.convolution.channelFiles.'.length);
    if(v){
     value.outputProcessing??={};
     value.outputProcessing.convolution??={enabled:false,gainDb:0,globalFile:null,channelFiles:{}};
     value.outputProcessing.convolution.channelFiles??={};
     value.outputProcessing.convolution.channelFiles[ch]=v;
    }else if(value.outputProcessing?.convolution?.channelFiles){
     delete value.outputProcessing.convolution.channelFiles[ch];
    }
   }
  }
 }
 const calibration=value.outputProcessing?.headphoneCalibration;
 if(calibration&&typeof calibration==='object'&&!Array.isArray(calibration)){
  calibration.source??=getPath(working,'outputProcessing.headphoneCalibration.source')??'bypass';
  calibration.compensationPolicy??=getPath(working,'outputProcessing.headphoneCalibration.compensationPolicy')??'auto';
 }
 if(!draft){
  if(id==='playback'&&!options?.preserveInactive){
   errors.push(...binauralErrors(value));
   if(value.renderer==='binaural'&&value.binaural?.mode==='hybrid'&&rendererDrafts.profile==='user-sofa'&&!value.binaural?.sofaFile){
    errors.push(Object.assign(Error(t('config.err.BinauralSofaRequired')),{code:'BinauralSofaRequired',field:'binaural.sofaFile'}));
   }
  }
  if(value.outputProcessing?.eq&&typeof value.outputProcessing.eq==='object'){
   for(const eqErr of validateEqConfig(value.outputProcessing.eq,deviceChannels(value))){
    if(!errors.some(existing=>existing?.field===eqErr.field))errors.push(eqErr);
   }
  }
  if(errors.length>0){
   const first=errors[0];
   first.invalidFields=errors.map(e=>e?.field).filter(Boolean);
   throw first;
  }
 }
 return id==='playback'?finish(value,options):value;
}
async function load(next=id,prefetched=null){
 if(loading||(loaded&&!hostConnected))return;
 if((dirty||rawDirty)&&!await askBeforeChange('config.confirm.discard','config.confirm.discardAction'))return;
 if(loaded&&!hostConnected)return;
 const shouldClearSolo=id==='playback'&&sessionRunning&&(soloChannels.size>0||confirmedSoloChannels.size>0||(pendingSoloChannels!==null&&pendingSoloChannels.size>0)||soloSyncInFlight);
 const transitionContext=shouldClearSolo?{revision:activeSoloRevision(),config:activeSoloBaseConfig()}:null;
 clearScopedFeedback('all');
 clearPendingUndo();
 tabGeneration++;editGeneration++;writeGeneration++;loading=true;if($('save'))$('save').disabled=true;
 try{
  if(shouldClearSolo){
   soloChannels.clear();
   syncCalibrationSoloUi();
   await scheduleSoloSync(transitionContext);
  }
  let value;
  if(prefetched?.configResult){
   if(prefetched.configResult.status==='rejected')throw prefetched.configResult.reason;
   value=prefetched.configResult.value;
  }else{
   value=await api('config/'+next);
  }
  id=next;loaded=value;if(id==='playback'&&value?.revision)lastPlaybackRevision=value.revision;dirty=false;working=null;rendererDrafts={};eqGraphScaleMode='auto';
  if(id==='playback'){
   if(value.exists===false&&!firstRunDismissedSession&&!readStoredFlag(FIRST_RUN_DISMISSED_KEY)&&!readStoredFlag(FIRST_RUN_COMPLETE_KEY)){
    firstRunSessionActive=true;
   }else if(value.exists===true&&!isSetupOutputRedirect()){
    firstRunSessionActive=false;
   }
  }
  if(sessionRunning)replaceSet(soloChannels,pendingSoloChannels??confirmedSoloChannels);
  else soloChannels.clear();
  if(value.config&&typeof value.config==='object'&&!Array.isArray(value.config)){try{working=prepare(value.config,id);}catch{working=null;}}
  if(id==='playback'&&sessionRunning&&activeSessionRevision&&value.revision===activeSessionRevision){setActivePlaybackBaseline(activeSessionRevision,value.config);}
  $('configTitle').textContent=t(id==='playback'?'config.tabs.playback':'config.tabs.backend');syncToggleGroup([$('playbackTab'),$('backendTab')],button=>button===$(id==='playback'?'playbackTab':'backendTab'));
  $('applyInfo').textContent=t(id==='playback'?'config.applyInfo.playback':'config.applyInfo.backend');
  $('configFootnote').textContent=t(id==='playback'?'config.footnote':'config.applyInfo.backend');
  $('fileInfo').textContent=t(value.exists?'config.file.existing':'config.file.new',{path:value.path});
  $('dirtyState').dataset.tone='';announceStatus($('dirtyState'),'');
  render();updateSyncStatus();if(lastStatus)renderRuntimeSummary(lastStatus);rawDirty=false;$('rawConfig').value=value.config==null?(value.raw??''):JSON.stringify(working??value.config,null,2);
  if(value.repairError){
   applyValidationError({code:value.repairErrorCode??'LossyNumber',message:value.repairError,field:null});
  }else{
   const detail=value.validationErrorDetail;
   const newDriver=detail?.code==='InvalidDesktopPlayback'&&detail.field==='driver'&&needsFirstOutput();
   if((detail||value.validationError)&&!newDriver){
    applyValidationError(detail??{code:value.validationError});
   }else{
    clearFieldErrors();
    message(t('config.result.loaded'),false);
   }
  }
  if(id==='playback')await loadPresets(null,prefetched?.presetsResult??null);
 }catch(error){applyValidationError(error);}finally{loading=false;updateActionButtons();}
}
async function applyLive(){
 if(id!=='playback'||!loaded||!hostConnected||!working||Boolean(loaded?.repairError)||loading||presetBusy||writeBusy)return;
 let soloSnapshot=null;
 await runLivePlaybackMutation({
  setBusy:busy=>{writeBusy=busy;},
  request:async()=>{
   if(rawDirty)throw Error(t('config.error.applyRawFirst'));
   const config=collectForWrite();
   soloSnapshot=new Set(soloChannels);
   const solo=soloSnapshot.size>0?activeSoloArrayFromSet(soloSnapshot,deviceChannels(config).length):undefined;
   return ensureAuthorizedWrite('dsp/apply',{method:'POST',body:JSON.stringify(solo?{revision:loaded.revision,config,solo}:{revision:loaded.revision,config})});
  },
  messages:{
   liveApplied:'config.result.liveApplied',
   livePending:'config.result.livePending',
   liveFailed:'config.result.liveFailed',
   savedOffline:'config.result.savedOffline'
  },
  handleRestartRequired:false,
  onAppliedOrPending:(result)=>{
   if(soloSnapshot){
    if(result.appliedLive){
     replaceSet(confirmedSoloChannels,soloSnapshot);
     pendingSoloChannels=null;
    }else if(result.pendingLive){
     pendingSoloChannels=new Set(soloSnapshot);
    }
   }
  },
  syncUi:()=>{syncUnitInputsFromWorking();updateCalibrationHighlights();updateTestSignalUi();}
 });
}
if($('presetSelect'))$('presetSelect').addEventListener('change',()=>{clearScopedFeedback('preset');selectedPresetName=$('presetSelect').value;renderPresetBar();});
if($('applyPreset'))$('applyPreset').onclick=()=>activatePreset(selectedPresetName);
if($('abTogglePreset'))$('abTogglePreset').onclick=()=>{if(previousPresetName&&previousPresetName!==activePresetName)return activatePreset(previousPresetName);};
if($('savePresetAs'))$('savePresetAs').onclick=()=>{
 if(!loaded||!working)return;
 clearScopedFeedback('preset');
 const inline=$('savePresetInline');
 if(!inline)return;
 inline.hidden=false;
 $('savePresetAs').setAttribute('aria-expanded','true');
 const input=$('presetNameInput');
 if(input){input.value='';input.focus?.();}
};
if($('cancelSavePreset'))$('cancelSavePreset').onclick=()=>closeSavePresetInline();
if($('confirmSavePreset'))$('confirmSavePreset').onclick=()=>savePreset($('presetNameInput')?.value??'',null,'config.preset.saved',{overwrite:false,allowConfirmOverwrite:true});
if($('presetNameInput')){
 $('presetNameInput').addEventListener('input',()=>{clearScopedFeedback('preset');});
 $('presetNameInput').addEventListener('keydown',event=>{if(event.key==='Enter'){event.preventDefault();savePreset($('presetNameInput').value,null,'config.preset.saved',{overwrite:false,allowConfirmOverwrite:true});}else if(event.key==='Escape'){closeSavePresetInline();}});
}
if($('overwritePreset'))$('overwritePreset').onclick=async()=>{
 if(!selectedPresetName||!loaded||!working||loading||presetBusy||writeBusy)return;
 const targetName=selectedPresetName;
 if(!await askBeforeChange('config.preset.confirmOverwrite','config.confirm.overwriteAction',{name:targetName}))return;
 return savePreset(targetName,null,'config.preset.overwritten',{overwrite:true});
};
if($('deletePreset'))$('deletePreset').onclick=deleteSelectedPreset;
if($('exportPreset'))$('exportPreset').onclick=exportSelectedPreset;
if($('importPreset'))$('importPreset').onclick=()=>{if(!loaded||!hostConnected)return;clearScopedFeedback('preset');const input=$('importPresetFile');if(input){input.value='';input.click?.();}};
if($('importPresetFile'))$('importPresetFile').addEventListener('change',event=>{const file=event?.target?.files?.[0]??$('importPresetFile')?.files?.[0];if(file)return importPresetFile(file);});
async function saveConfig(){
 if(!hostConnected||loading||presetBusy||writeBusy||!loaded||!working||Boolean(loaded?.repairError))return;
 const targetId=id;
 const startTabGen=tabGeneration;
 const startEditGen=editGeneration;
 const startWriteGen=++writeGeneration;
 const context=writeContext();
 clearFieldErrors();writeBusy=true;if($('save'))$('save').disabled=true;renderPresetBar();
 try{
  if(rawDirty)throw Error(t('config.error.applyRawFirst'));
  const config=collectForWrite();
  const saved=await ensureAuthorizedWrite('config/'+targetId,{method:'PUT',body:JSON.stringify({revision:loaded.revision,config})});
  const currentRequest=id===targetId&&tabGeneration===startTabGen&&writeGeneration===startWriteGen;
  if(!currentRequest)return;
  if(!currentWrite(context,saved)){
   schedulePoll(250);
   $('dirtyState').dataset.tone='warn';
   announceStatus($('dirtyState'),'config.dirty.concurrentSave');
   message(t('config.result.concurrentSave'),false,{tone:'warn'});
   return;
  }
  const preserve=pendingNumber(document.activeElement);
  loaded=saved;
  if(targetId==='playback'&&saved?.exists&&isOutputReadyConfig(saved.config)){
   writeStoredFlag(FIRST_RUN_COMPLETE_KEY,true);
  }
  if(targetId==='playback'&&saved?.revision)lastPlaybackRevision=saved.revision;
  if(saved.repairError){
   if(editGeneration===startEditGen&&!preserve){
    working=null;rendererDrafts={};render();rawDirty=false;
    $('rawConfig').value=saved.raw??'';
    if(saved.path)$('fileInfo').textContent=t('config.file.existing',{path:saved.path});
    updateSyncStatus();if(lastStatus)renderRuntimeSummary(lastStatus);
   }
   applyValidationError({code:saved.repairErrorCode??'LossyNumber',message:saved.repairError,field:null});
   return;
  }
  if(editGeneration!==startEditGen||preserve){
   preserve?.();
   if(saved.path)$('fileInfo').textContent=t('config.file.existing',{path:saved.path});
   updateSyncStatus();if(lastStatus)renderRuntimeSummary(lastStatus);
   if(targetId==='playback')await loadPresets();
   return;
  }
  working=prepare(saved.config,targetId);dirty=false;editGeneration++;syncUnitInputsFromWorking();$('dirtyState').dataset.tone='saved';announceStatus($('dirtyState'),'config.dirty.savedManual');$('fileInfo').textContent=t('config.file.existing',{path:saved.path});$('rawConfig').value=JSON.stringify(saved.config,null,2);updateSyncStatus();updateCalibrationHighlights();if(lastStatus)renderRuntimeSummary(lastStatus);if(targetId==='playback')await loadPresets();message(t(targetId==='playback'?'config.result.savedPlayback':'config.result.savedBackend'));
 }catch(error){
  if(id===targetId&&tabGeneration===startTabGen&&writeGeneration===startWriteGen&&currentWrite(context))applyValidationError(error);
 }finally{writeBusy=false;updateActionButtons();flushQueuedSoloSync();}
}
function triggerPrimarySave(){
 if(!loaded||!hostConnected||loading||presetBusy||writeBusy)return;
 if(!settleNumber(document.activeElement))return;
 const saveBtn=$('save');
 if(saveBtn&&!saveBtn.hidden&&!saveBtn.disabled){
  return saveBtn.onclick?.();
 }
}
$('configForm').addEventListener('submit',event=>{
 event.preventDefault();
 return triggerPrimarySave();
});
function dismissOutsidePanels(event){
 if($('confirmAction').open)return;
 const status=$('sessionDetails');
 if(status.open&&!status.contains(event.target))status.open=false;
 const manager=$('presetManager');
 if(manager.open&&!manager.contains(event.target)){
  manager.open=false;
  closeSavePresetInline(false);
 }
}
document.addEventListener?.('pointerdown',dismissOutsidePanels);
document.addEventListener?.('focusin',dismissOutsidePanels);
window.addEventListener('keydown',event=>{
 const manager=$('presetManager');
 if($('confirmAction').open)return;
 if(isRecenterShortcut(event)&&!manager?.open){
  updateRecenterControl();
  if(!recenterUi||recenterUi.button.disabled)return;
  event.preventDefault?.();
  return recenterTracker();
 }
 if(event.key==='Escape'&&manager?.open){
  if(event.target===$('presetNameInput'))return;
  manager.open=false;
  closeSavePresetInline(false);
  manager.querySelector('summary')?.focus();
  event.preventDefault();
  return;
 }
 const status=$('sessionDetails');
 if(event.key==='Escape'&&status?.open){
  status.open=false;
  status.querySelector('summary')?.focus();
  event.preventDefault();
  return;
 }
 if(!(event.ctrlKey||event.metaKey)||event.altKey||event.shiftKey)return;
 if(String(event.key??'').toLowerCase()!=='s')return;
 event.preventDefault?.();
 return triggerPrimarySave();
});
$('playbackTab').onclick=()=>{if(!loaded||!hostConnected)return;return load('playback');};$('backendTab').onclick=()=>{if(!loaded||!hostConnected)return;return load('backend');};$('reload').onclick=()=>{if(!loaded)return bootstrap({manual:true});if(!hostConnected)return;return load();};
if($('retryNow'))$('retryNow').onclick=()=>{if(!loaded||hostConnected||pollInFlight)return;return poll();};
if($('faultRecoverBtn'))$('faultRecoverBtn').onclick=()=>{if(!hostConnected)return;return triggerFaultRecover();};
if($('faultOpenLogBtn'))$('faultOpenLogBtn').onclick=()=>{if(!hostConnected)return;return triggerOpenLog();};
if($('spatialExclusive'))$('spatialExclusive').onclick=()=>{
 updateSpatialWarning();
 if($('spatialExclusive').disabled)return;
 const mode=findInput('wasapi.mode');
 mode.value='exclusive';
 triggerControlEvent(mode,'change');
 if(findInput('wasapi.mode')?.value==='exclusive')$('save')?.focus({preventScroll:true});
};
$('toJson').onclick=()=>{if(!loaded||!working)return;try{$('rawConfig').value=JSON.stringify(collect(),null,2);rawDirty=false;updateActionButtons();message(t('config.result.syncedToJson'));}catch(error){applyValidationError(error);}};
$('rawConfig').addEventListener('input',()=>{if(!loaded)return;rawDirty=true;markDirty();});
$('fromJson').onclick=()=>{if(!loaded)return;try{const value=parseConfigJson($('rawConfig').value);working=prepare(value,id);rendererDrafts={};if(loaded?.repairError){delete loaded.repairError;delete loaded.repairErrorCode;}render();rawDirty=false;markDirty();updateActionButtons();message(t('config.result.appliedFromJson'));}catch(error){applyValidationError(error);}};
window.addEventListener('pagehide',()=>{activeEarWizardCleanup?.();});
window.addEventListener('beforeunload',event=>{
 if(dirty){event.preventDefault();event.returnValue='';}
 else{activeEarWizardCleanup?.();}
});
let pollStarted=false;
function setHostOfflineStatus(){
 $('sessionFormat').textContent=t('config.runtime.hostOffline');
 const dot=$('statusDot');
 if(dot)dot.dataset.state='offline';
 const details=$('sessionDetails');
 if(details)delete details.dataset.fault;
 const banner=$('faultRecoveryBanner');
 if(banner)banner.hidden=true;
 const runtime=$('runtime');
 if(runtime){
  runtime.dataset.tone='offline';
  runtime.textContent=t('config.runtime.hostOffline');
 }
}
function clearBootstrapCountdown(){
 if(bootstrapCountdownTimer!=null){
  clearInterval(bootstrapCountdownTimer);
  bootstrapCountdownTimer=null;
 }
}
function clearBootstrapTimers(){
 if(bootstrapRetryTimer!=null){
  clearTimeout(bootstrapRetryTimer);
  bootstrapRetryTimer=null;
 }
 clearBootstrapCountdown();
}
function clearPollCountdown(){
 if(pollCountdownTimer!=null){
  clearInterval(pollCountdownTimer);
  pollCountdownTimer=null;
 }
}
function updateReconnectBannerUi(){
 const statusEl=$('reconnectBannerStatus');
 const retryBtn=$('retryNow');
 if(retryBtn)retryBtn.disabled=pollInFlight;
 if(!statusEl)return;
 if(pollInFlight){
  statusEl.textContent=t('config.reconnect.statusChecking');
 }else if(document.hidden){
  statusEl.textContent=t('config.reconnect.statusPaused');
 }else{
  const seconds=Math.max(1,Math.ceil(Math.max(0,pollRetryAtMs-Date.now())/1000));
  statusEl.textContent=t('config.reconnect.statusCountdown',{seconds});
 }
}
function updateOfflineRecoveryUi(){
 const {statusEl,progressEl,progressBarEl,retryBtn}=offlineUi;
 if(retryBtn)retryBtn.disabled=bootstrapInFlight;
 if(!statusEl)return;
 const attempt=Math.max(1,bootstrapRetryAttempt);
 if(bootstrapInFlight){
  statusEl.textContent=t('config.offline.checking',{attempt});
  if(progressEl)progressEl.setAttribute('aria-valuenow','100');
  if(progressBarEl&&progressBarEl.style)progressBarEl.style.width='100%';
  return;
 }
 if(document.hidden||bootstrapRetryAtMs<=0){
  statusEl.textContent=t('config.offline.paused');
  if(progressEl)progressEl.setAttribute('aria-valuenow','0');
  if(progressBarEl&&progressBarEl.style)progressBarEl.style.width='0%';
  return;
 }
 const remainingMs=Math.max(0,bootstrapRetryAtMs-Date.now());
 const seconds=Math.max(1,Math.ceil(remainingMs/1000));
 const totalMs=Math.max(1,bootstrapCurrentDelayMs);
 const percent=Math.min(100,Math.max(0,Math.round(((totalMs-remainingMs)/totalMs)*100)));
 statusEl.textContent=t('config.offline.retrying',{seconds,attempt});
 if(progressEl)progressEl.setAttribute('aria-valuenow',String(percent));
 if(progressBarEl&&progressBarEl.style)progressBarEl.style.width=`${percent}%`;
}
function scheduleBootstrapRetry(delay){
 clearBootstrapTimers();
 if(loaded)return;
 bootstrapCurrentDelayMs=delay;
 if(document.hidden){
  bootstrapRetryAtMs=0;
  updateOfflineRecoveryUi();
  return;
 }
 bootstrapRetryAtMs=Date.now()+delay;
 updateOfflineRecoveryUi();
 bootstrapRetryTimer=setTimeout(()=>{
  bootstrapRetryTimer=null;
  clearBootstrapCountdown();
  if(loaded)return;
  if(document.hidden){
   bootstrapRetryAtMs=0;
   updateOfflineRecoveryUi();
   return;
  }
  return bootstrap();
 },delay);
 if(typeof setInterval==='function'){
  bootstrapCountdownTimer=setInterval(()=>{
   if(typeof document==='undefined'||loaded||document.hidden||bootstrapInFlight){
    clearBootstrapCountdown();
    return;
   }
   updateOfflineRecoveryUi();
  },250);
  bootstrapCountdownTimer?.unref?.();
 }
}
function renderOfflineRecovery(){
 updateNavigator(null);
 updateActionButtons();
 const fields=$('fields');
 if(!fields)return;
 const card=document.createElement('section');
 card.className='config-offline';
 card.setAttribute('aria-labelledby','offlineHeading');
 const heading=document.createElement('h3');
 heading.id='offlineHeading';
 heading.textContent=t('config.runtime.hostOffline');
 const note=document.createElement('p');
 note.textContent=t('config.offline.description');
 const backoff=document.createElement('div');
 backoff.className='config-offline-backoff';
 const status=document.createElement('p');
 status.id='offlineBackoffStatus';
 status.className='config-offline-status';
 status.setAttribute('role','status');
 status.setAttribute('aria-live','polite');
 const progress=document.createElement('div');
 progress.className='config-offline-progress';
 progress.setAttribute('role','progressbar');
 progress.setAttribute('aria-valuemin','0');
 progress.setAttribute('aria-valuemax','100');
 progress.setAttribute('aria-valuenow','0');
 const progressBar=document.createElement('div');
 progressBar.id='offlineBackoffProgressBar';
 progressBar.className='config-offline-progress-bar';
 progress.append(progressBar);
 backoff.append(status,progress);
 const retry=document.createElement('button');
 retry.type='button';
 retry.id='retryBootstrap';
 retry.className='btn-primary';
 retry.textContent=t('config.offline.retryConnection');
 retry.onclick=async()=>{
  const runtime=$('runtime');
  if(runtime){
   delete runtime.dataset.tone;
   runtime.textContent=t('config.status.reading');
  }
  await bootstrap({manual:true});
 };
 offlineUi={statusEl:status,progressEl:progress,progressBarEl:progressBar,retryBtn:retry};
 card.append(heading,note,backoff,retry);
 fields.replaceChildren(card);
 updateOfflineRecoveryUi();
}
function schedulePoll(delay=2000){
 if(pollInFlight){
  pollPendingDelay=pollPendingDelay==null?delay:Math.min(pollPendingDelay,delay);
  return;
 }
 if(pollTimer!=null){
  clearTimeout(pollTimer);
  pollTimer=null;
 }
 clearPollCountdown();
 pollRetryAtMs=Date.now()+delay;
 if(loaded&&!hostConnected){
  updateReconnectBannerUi();
  if(!document.hidden&&typeof setInterval==='function'){
   pollCountdownTimer=setInterval(()=>{
    if(typeof document==='undefined'||!loaded||hostConnected||document.hidden||pollInFlight){
     clearPollCountdown();
     return;
    }
    updateReconnectBannerUi();
   },250);
   pollCountdownTimer?.unref?.();
  }
 }
 pollTimer=setTimeout(()=>{
  pollTimer=null;
  clearPollCountdown();
  if(document.hidden){schedulePoll(2000);return;}
  return poll();
 },delay);
}
async function readBackProfileRollback(rollback,startWriteGen,reloadError=null){
 // A newer edit must survive an asynchronous rejection. Advance the revision
 // only when the server still exposes the exact document it restored.
 if(!rollback?.failed||!rollback.restored||rollback.failed===rollback.restored||
  loading||presetBusy||writeBusy||id!=='playback'||loaded?.revision!==rollback.failed||writeGeneration!==startWriteGen)return;
 const failed=loaded;
 const restored=await api('config/playback');
 if(loaded!==failed||loading||presetBusy||writeBusy||id!=='playback'||writeGeneration!==startWriteGen||
  restored.revision!==rollback.restored||restored.repairError||!restored.config)return;
 loaded=restored;
 lastPlaybackRevision=restored.revision;
 if(restored.revision===activeSessionRevision)setActivePlaybackBaseline(restored.revision,restored.config);
 const rollbackText=profileRollbackText(reloadError);
 if(!dirty&&!rawDirty&&!pendingNumber(document.activeElement)){
  rendererDrafts={};
  working=prepare(restored.config,'playback');
  editGeneration++;
  render();
  $('rawConfig').value=JSON.stringify(restored.config,null,2);
  $('dirtyState').dataset.tone='warn';
  if(reloadError&&errorGuidance[reloadError]?.key){
   announceStatus($('dirtyState'),'config.err.BinauralProfileReloadFailedWithCause',{cause:reloadErrorText(reloadError)});
  }else{
   announceStatus($('dirtyState'),'config.err.BinauralProfileReloadFailed');
  }
 }
 message(rollbackText,true);
}
async function poll(prefetchedStatusResult=null){
 pollStarted=true;
 if(pollInFlight){schedulePoll(250);return;}
 if(pollTimer!=null){clearTimeout(pollTimer);pollTimer=null;}
 clearPollCountdown();
 pollInFlight=true;
 if(loaded&&!hostConnected)updateReconnectBannerUi();
 try{
  const prevRunning=sessionRunning,prevActiveRev=activeSessionRevision,startWriteGen=writeGeneration;
  let state;
  if(prefetchedStatusResult){
   if(prefetchedStatusResult.status==='rejected')throw prefetchedStatusResult.reason;
   state=prefetchedStatusResult.value;
  }else{
   state=await api('status');
  }
  const recoveredFromOffline=!hostConnected;
  if(recoveredFromOffline){
   try{
    await refreshWriteToken();
    hostConnected=true;
   }catch(refreshError){
    if(refreshError?.offline){
     hostConnected=false;
     setHostOfflineStatus();
     updateActionButtons();
     updateTestSignalUi();
     return;
    }
    throw refreshError;
   }
  }else{
   hostConnected=true;
  }
  lastStatus=state;
  const fsa=state.fsa;
  const code=formatSessionState(state.backend?.sessionState);
  sessionRunning=state.backend?.sessionState==='running';
  activeSessionRevision=state.activeConfigurationRevision??null;
  pendingSessionRevision=state.pendingConfigurationRevision??null;
  dspReloadError=state.dspReloadError??null;
  if(sessionRunning&&dspReloadError&&!pendingSessionRevision)await readBackProfileRollback(state.profileRollback,startWriteGen,state.dspReloadError);
  const backendAbsentConfirmed=state.backend!==null&&state.backend!==undefined&&state.backend.sessionState!=='running'&&state.backend.sessionState!=='starting';
  if(!sessionRunning){
   clearActivePlaybackBaseline();
   clearPendingPlaybackBaseline();
   pendingSessionRevision=null;
   dspReloadError=null;
   transientSoloPending=false;
   pendingSoloChannels=null;
   confirmedSoloChannels.clear();
   if(backendAbsentConfirmed&&(testSignal.active||testSignal.stopPending||testSignal.needsReconcile)){clearTestSignalState();}
  }else{
   if(activeSessionRevision&&(!activePlaybackBaseline||activePlaybackBaselineRevision!==activeSessionRevision)){
    if(pendingPlaybackBaseline&&pendingPlaybackBaselineRevision===activeSessionRevision){
     setActivePlaybackBaseline(activeSessionRevision,pendingPlaybackBaseline);
    }else if(id==='playback'&&loaded?.config&&loaded.revision===activeSessionRevision){
     setActivePlaybackBaseline(activeSessionRevision,loaded.config);
    }else if(state.backend?.session?.playback){
     const nextBaseline=structuredClone(state.backend.session.playback);
     if((confirmedSoloChannels.size>0||(pendingSoloChannels!==null&&pendingSoloChannels.size>0))&&activePlaybackBaseline)preserveNonSoloMute(nextBaseline,activePlaybackBaseline);
     setActivePlaybackBaseline(activeSessionRevision,nextBaseline);
    }else{
     clearActivePlaybackBaseline();
    }
   }else if(!activeSessionRevision){
    clearActivePlaybackBaseline();
   }
   if(!pendingSessionRevision){
    if(writeGeneration===startWriteGen){
     const settledPendingSolo=pendingSoloChannels;
     clearPendingPlaybackBaseline();
     transientSoloPending=false;
     pendingSoloChannels=null;
     if(settledPendingSolo!==null){
      if(!dspReloadError){
       replaceSet(confirmedSoloChannels,settledPendingSolo);
      }else if(setsEqual(soloChannels,settledPendingSolo)){
       replaceSet(soloChannels,confirmedSoloChannels);
       syncCalibrationSoloUi();
      }else if(!setsEqual(soloChannels,confirmedSoloChannels)){
       soloSyncQueued=true;
      }
     }
    }
   }else if(pendingPlaybackBaselineRevision!==pendingSessionRevision){
    clearPendingPlaybackBaseline();
   }
  }
  const faulted=isSessionFaultedState(state);
  const runtime=$('runtime');
  if(runtime){
   delete runtime.dataset.tone;
   const errorCode=state.fault?.code??state.backend?.fault?.code??state.backend?.error;
   const errorKey=errorGuidance[errorCode]?.key;
   const faultSummary=faulted?localizeFault(state.backend?.sessionState,state.fault??state.backend?.fault).cause:'';
   runtime.textContent=t(fsa.known?(fsa.stale?'config.runtime.fsaStale':'config.runtime.fsaOnline'):'config.runtime.fsaUnknown')+' · '+code+(faultSummary?' · '+faultSummary:(fsa.message?' · '+fsa.message:''))+(errorKey?' · '+t(errorKey):'');
  }
  renderFaultRecoveryBanner(state);
  renderRuntimeSummary(state);updateSyncStatus();updateCalibrationHighlights();updateActionButtons();updateTestSignalUi();
  flushQueuedSoloSync();
  if((testSignal.active||testSignal.stopPending||testSignal.needsReconcile)&&!testSignal.busy&&id==='playback'){
   if(sessionRunning&&!isActiveDspBypassed()&&testSignal.active&&!testSignal.stopFailed&&!testSignal.stopPending&&!testSignal.needsReconcile&&Date.now()-testSignal.lastLeaseRefreshMs>=TEST_SIGNAL_KEEPALIVE_MS&&testSignal.channel!=null){
    await startTestSignal(testSignal.channel,{silent:true});
   }else{
    await reconcileTestSignalStatus();
   }
  }
  if(id==='playback'&&(prevRunning!==sessionRunning||prevActiveRev!==activeSessionRevision))await loadPresets();
 }catch(error){
  lastStatus=null;
  renderRuntimeSummary(null);
  if(error?.offline){hostConnected=false;setHostOfflineStatus();updateActionButtons();updateTestSignalUi();}
  else{$('runtime').textContent=t('config.error.statusFetchFailed',{error:error?.message||''});}
 }finally{
  pollInFlight=false;
  const nextDelay=pollPendingDelay??(recenterRequest?.phase==='pending'?250:2000);
  pollPendingDelay=null;
  schedulePoll(nextDelay);
 }
}
async function bootstrap({manual=false}={}){
 if(bootstrapInFlight)return;
 if(manual){
  clearBootstrapTimers();
  bootstrapRetryDelayMs=BOOTSTRAP_RETRY_MIN_MS;
  bootstrapRetryAttempt=0;
  bootstrapRetryAtMs=0;
 }
 clearBootstrapTimers();
 bootstrapInFlight=true;
 bootstrapRetryAttempt++;
 if(!loaded&&offlineUi.statusEl)updateOfflineRecoveryUi();
 syncHostConnectionUi();
 try{
  const targetId=id;
  const shouldPrefetchStatus=!pollStarted;
  const [
   bootstrapResult,
   driversResult,
   endpointsResult,
   configResult,
   presetsResult,
   statusResult
  ]=await Promise.allSettled([
   api('bootstrap'),
   api('drivers'),
   api('endpoints'),
   api('config/'+targetId),
   targetId==='playback'?api('presets'):Promise.resolve(null),
   shouldPrefetchStatus?api('status'):Promise.resolve(null)
  ]);
  if(bootstrapResult.status==='rejected')throw bootstrapResult.reason;
  token=bootstrapResult.value.token;
  if(driversResult.status==='rejected')throw driversResult.reason;
  const listing=driversResult.value;
  registeredDrivers=Array.isArray(listing.drivers)?listing.drivers:[];
  $('asioDrivers').replaceChildren();
  for(const driver of registeredDrivers){const option=document.createElement('option');option.value=driver.driver;option.label=driver.name;option.dataset.i18nPreserve='';$('asioDrivers').append(option);}
  await fetchEndpoints(endpointsResult);
  await load(targetId,{configResult,presetsResult:targetId==='playback'?presetsResult:null});
  if(!loaded)throw Error(t('config.error.hostOffline'));
  clearBootstrapTimers();
  bootstrapRetryDelayMs=BOOTSTRAP_RETRY_MIN_MS;
  bootstrapRetryAttempt=0;
  bootstrapRetryAtMs=0;
  offlineUi={statusEl:null,progressEl:null,progressBarEl:null,retryBtn:null};
  hostConnected=true;
  syncHostConnectionUi();
  if(!pollStarted)await poll(shouldPrefetchStatus?statusResult:null);
 }catch{
  hostConnected=false;
  setHostOfflineStatus();
  message('');
  const nextDelay=bootstrapRetryDelayMs;
  bootstrapRetryDelayMs=Math.min(BOOTSTRAP_RETRY_MAX_MS,bootstrapRetryDelayMs*2);
  renderOfflineRecovery();
  bootstrapInFlight=false;
  scheduleBootstrapRetry(nextDelay);
  return;
 }finally{
  bootstrapInFlight=false;
 }
}
document.addEventListener?.('visibilitychange',()=>{
 if(document.hidden){
  clearBootstrapTimers();
  clearPollCountdown();
  if(!loaded){
   bootstrapRetryAtMs=0;
   updateOfflineRecoveryUi();
  }else if(!hostConnected){
   updateReconnectBannerUi();
  }
  return;
 }
 if(!loaded){
  bootstrap({manual:true});
 }else if(!hostConnected){
  poll();
 }
});
await bootstrap();
