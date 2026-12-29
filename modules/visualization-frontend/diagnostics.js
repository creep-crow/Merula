// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
import {t} from './i18n.js';

// Shared by Observatory and Configuration. Never infer an open device from
// saved settings, or report a shared-mode automatic request as 48 kHz.
const validRate=value=>Number.isFinite(value)&&value>=8000&&value<=384000;
const frameCount=value=>Number.isInteger(value)&&value>=0&&value<=0xffffffff;
export const formatSampleRate=value=>validRate(value)?value.toLocaleString('en-US',{maximumFractionDigits:3})+' Hz':t('common.unavailable');

// The playback frontend may intentionally use Sonic on a different endpoint.
// Warn only about a confirmed second processor on the running WASAPI sink.
const spatialFormats=new Map([
  ['WindowsSonic','config.option.formatWindowsSonic'],
  ['DolbyAtmosForHeadphones','config.option.formatDolbyAtmosHeadphones'],
  ['DTSHeadphoneX','config.option.formatDtsHeadphoneX'],
  ['DolbyAtmosForSpeakers','config.option.formatDolbyAtmosSpeakers'],
  ['DolbyAtmosForHomeTheater','config.option.formatDolbyAtmosHomeTheater'],
  ['DTSXUltra','config.option.formatDtsXUltra'],
  ['DTSXForHomeTheater','config.option.formatDtsXHomeTheater'],
]);
export function spatialAudioState(report,mode){
  if(!report||!['shared','exclusive'].includes(mode))return null;
  const key=spatialFormats.get(report.format);
  const label=key?t(key):report.format==='off'?t('config.spatial.off'):
    report.format==='unavailable'?t('common.unavailable'):t('common.unknown');
  const warning=Boolean(key&&mode==='shared'&&report.doubleSpatialization===true);
  return {label,warning};
}

// Only public names belong here. The device interface and local port stay in
// Configuration. ageUs is the age of the latest pose accepted over the FFI.
const trackerSources=new Map([
  ['opentrack','OpenTrack'],['osc','Bridgehead OSC'],
  ['usb-imu','CCTrack'],['midi','USB-MIDI'],
]);
const trackerFaults=new Map([
  ['noData','app.signal.tracker.waiting'],['stale','app.signal.tracker.stale'],
  ['socket','app.signal.tracker.socket'],['device','app.signal.tracker.device'],
  ['publish','app.signal.tracker.publish'],
]);
export function trackerRows(report){
  const title=t('app.signal.tracker.input');
  // A legacy service omits the field. A current service may return null if
  // tracking is disabled or the host could not read a consistent snapshot.
  if(report===null)return [[title,t('app.signal.tracker.inactive')]];
  const source=trackerSources.get(report?.source);
  if(!source)return [[title,t('common.notReceived')]];
  const {fresh,fault,ageUs,received,published,rejected,dropped}=report;
  const valid=n=>Number.isSafeInteger(n)&&n>=0;
  const count=n=>valid(n)?n.toLocaleString():'–';
  const age=valid(ageUs)?`${ageUs} µs`:t('common.unavailable');
  // The producer compares nanoseconds before truncating to microseconds.
  // Respect an explicit stale flag even when ageUs rounds down to 100000.
  let state=trackerFaults.get(fault);
  if(fault===null&&fresh===true&&valid(ageUs)&&valid(published)&&published>0){
    state=ageUs<=100000?'app.signal.tracker.live':'app.signal.tracker.stale';
  }
  const warning=state&&state!=='app.signal.tracker.live'&&fault!=='noData';
  return [
    [title,`${source} · ${t(state??'common.notReceived')}`,warning?'warn':''],
    [t('app.signal.tracker.accepted'),`${count(received)} / ${count(published)}`],
    [t('app.signal.tracker.losses'),`${count(rejected)} / ${count(dropped)}`],
    [t('app.signal.tracker.age'),age],
  ];
}

export function deviceRateRows(report,configured){
  const automatic=report?.deviceRatePolicy==='system-mix';
  const requested=report?.requestedDeviceSampleRate,actual=report?.deviceSampleRate;
  const mismatch=!automatic&&validRate(requested)&&validRate(actual)&&(requested!==actual||report.deviceRateMismatch===true);
  const rows=[
    [t('config.runtime.sourceRate'),formatSampleRate(report?.sourceSampleRate)],
    [t('config.runtime.sampleRate'),formatSampleRate(report?.configuredDeviceSampleRate??configured)],
    [t('config.runtime.requestedRate'),automatic?t('config.binaural.systemMix'):formatSampleRate(requested)],
    [t('config.runtime.actualRate'),mismatch?t('config.runtime.rateMismatch',{rate:formatSampleRate(actual)}):formatSampleRate(actual),mismatch?'stale':null],
  ];
  const source=report?.sourceSampleRate;
  if(source===48000){
    // The renderer reports a common reference, independent of the endpoint.
    // Output SRC lookahead is known only while the device clock is available.
    const delay=(label,frames)=>{
      if(frameCount(frames))rows.push([label,t('config.runtime.sourceDelayValue',{frames,ms:(1000*frames/source).toFixed(2)})]);
    };
    delay(t('config.runtime.rendererDelay'),report.rendererDelayFrames);
    if(validRate(actual))delay(t('config.runtime.resamplerLookahead'),report.resamplerLookaheadSourceFrames);
  }
  const frames=report?.deviceBufferFrames;
  if(validRate(actual)&&frameCount(frames)&&frames>0){
    rows.push([t('config.runtime.deviceBuffer'),t('config.runtime.deviceBufferValue',{frames,ms:(1000*frames/actual).toFixed(2)})]);
  }
  return rows;
}

// Bounded connection/error history only; never stores audio or full snapshots.
export class FrontendDiagnostics {
  constructor({storage=null,clock=()=>Date.now(),limit=80}={}){
    this.storage=storage;this.clock=clock;this.limit=limit;this.key='merula.frontendDiagnostics';this.events=[];
    try{const saved=JSON.parse(storage?.getItem(this.key)||'[]');
      if(Array.isArray(saved))this.events=saved.filter(e=>e&&typeof e.kind==='string'&&typeof e.message==='string'&&typeof e.time==='string').slice(-limit);
    }catch{}
  }
  record(kind,message,details={}){
    const now=this.clock(),last=this.events.at(-1),text=String(message).slice(0,600);
    if(last?.kind===kind&&last.message===text&&now-Date.parse(last.time)<2000)return null;
    const safe={};for(const [key,value]of Object.entries(details))
      if(value===null||typeof value==='boolean'||typeof value==='number'&&Number.isFinite(value)||typeof value==='string')safe[key]=typeof value==='string'?value.slice(0,600):value;
    const event={time:new Date(now).toISOString(),kind:String(kind).slice(0,80),message:text,details:safe};
    this.events.push(event);if(this.events.length>this.limit)this.events.splice(0,this.events.length-this.limit);
    try{this.storage?.setItem(this.key,JSON.stringify(this.events));}catch{}
    return event;
  }
}
