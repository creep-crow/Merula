// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
import {t} from './i18n.js';

// Shared by Observatory and Configuration. Never infer an open device from
// saved settings, or report a shared-mode automatic request as 48 kHz.
const validRate=value=>Number.isFinite(value)&&value>=8000&&value<=384000;
const frameCount=value=>Number.isInteger(value)&&value>=0&&value<=0xffffffff;
export const formatSampleRate=value=>validRate(value)?value.toLocaleString('en-US',{maximumFractionDigits:3})+' Hz':t('common.unavailable');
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
