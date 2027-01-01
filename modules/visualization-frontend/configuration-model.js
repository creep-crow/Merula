// Adapted from BestGreed/NativeSpatialPipe, 2026-12-27.
// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
import {outputLayouts} from './layout-presets.js';
import {t} from './i18n.js';
export {outputLayouts};
export const layoutFor=id=>outputLayouts.find(p=>p.id===id)??outputLayouts.find(p=>p.id==='7.1.4');
export const deviceChannels=value=>value.outputBackend==='wasapi'||value.renderer==='binaural'?['L','R']:layoutFor(value.outputLayout).channels;
// Pure form model: preserve existing optional/legacy fields and avoid coercing
// empty/invalid numeric entries into valid zero values.
export const channelLabels=['L','R','C','LFE','Ls','Rs','Lrs','Rrs','Ltf','Rtf','Ltr','Rtr'];
export const EQ_FILTER_TYPES=['PK','LS','HS','LP','HP','NO','AP'];
export const EQ_MAX_BANDS=16;
export const EQ_BOUNDS=Object.freeze({
 preampDb:Object.freeze({min:-24,max:24}),
 frequencyHz:Object.freeze({min:10,max:23900}),
 gainDb:Object.freeze({min:-24,max:24}),
 q:Object.freeze({min:0.1,max:30})
});
export const DSP_SAMPLE_RATE=48000;
// Device rates are independent of the fixed 48 kHz renderer/source timeline.
export const BINAURAL_DEVICE_RATES=Object.freeze([44100,48000,88200,96000,176400,192000]);
export const HEAD_TRACKING_DEFAULTS=Object.freeze({
 enabled:false,source:'none',port:4242,invertAxes:0,serialPort:null,midiDevice:null,oscPath:'/SceneRotator/quaternions',
});
const HEADPHONE_CEILING=10**(-1/20);
export function parseEqFieldPath(path){
 if(typeof path!=='string'||!path.startsWith('outputProcessing.eq.'))return null;
 if(path==='outputProcessing.eq.preampDb')return {kind:'preamp',prop:'preampDb'};
 if(path==='outputProcessing.eq.globalBands')return {kind:'scope',scope:'Global'};
 const globalMatch=path.match(/^outputProcessing\.eq\.globalBands\.(\d+)\.(type|frequencyHz|gainDb|q)$/);
 if(globalMatch)return {kind:'band',scope:'Global',index:Number(globalMatch[1]),prop:globalMatch[2]};
 const channelScopeMatch=path.match(/^outputProcessing\.eq\.channelBands\.([^.]+)$/);
 if(channelScopeMatch)return {kind:'scope',scope:channelScopeMatch[1]};
 const channelBandMatch=path.match(/^outputProcessing\.eq\.channelBands\.([^.]+)\.(\d+)\.(type|frequencyHz|gainDb|q)$/);
 if(channelBandMatch)return {kind:'band',scope:channelBandMatch[1],index:Number(channelBandMatch[2]),prop:channelBandMatch[3]};
 return null;
}
export function validateEqNumber(prop,rawValue){
 const bounds=EQ_BOUNDS[prop];
 const num=typeof rawValue==='string'?numeric(rawValue,false):(typeof rawValue==='number'&&Number.isFinite(rawValue)?rawValue:(()=>{throw Error(t('model.error.invalidNumber'));})());
 if(bounds&&(num<bounds.min||num>bounds.max)){
  const expected=`${bounds.min}..${bounds.max}`;
  const error=Error(t('config.err.InvalidOutputConfig'));
  error.code='InvalidOutputConfig';
  error.expected=expected;
  error.eqOutOfRange=true;
  error.eqProp=prop;
  throw error;
 }
 return num;
}
export function validateEqConfig(eq,scopes=channelLabels){
 const errors=[];
 if(!eq||typeof eq!=='object')return errors;
 if(eq.preampDb!==undefined){
  try{
   validateEqNumber('preampDb',eq.preampDb);
  }catch(error){
   error.field='outputProcessing.eq.preampDb';
   errors.push(error);
  }
 }
 const validateBandList=(bands,scope)=>{
  if(!Array.isArray(bands))return;
  const prefix=scope==='Global'?'outputProcessing.eq.globalBands':`outputProcessing.eq.channelBands.${scope}`;
  if(bands.length>EQ_MAX_BANDS){
   const error=Error(t('config.err.InvalidOutputConfig'));
   error.code='InvalidOutputConfig';
   error.field=prefix;
   error.expected=`0..${EQ_MAX_BANDS} bands`;
   errors.push(error);
   return;
  }
  bands.forEach((band,index)=>{
   if(!band||typeof band!=='object')return;
   if(!EQ_FILTER_TYPES.includes(band.type)){
    const error=Error(t('config.err.InvalidOutputConfig'));
    error.code='InvalidOutputConfig';
    error.field=`${prefix}.${index}.type`;
    error.expected='PK, LS, HS, LP, HP, NO, or AP';
    errors.push(error);
   }
   for(const prop of ['frequencyHz','gainDb','q']){
    try{
     validateEqNumber(prop,band[prop]);
    }catch(error){
     error.field=`${prefix}.${index}.${prop}`;
     errors.push(error);
    }
   }
  });
 };
 validateBandList(eq.globalBands,'Global');
 if(eq.channelBands&&typeof eq.channelBands==='object'){
  const orderedScopes=[];
  for(const ch of scopes){
   if(Object.hasOwn(eq.channelBands,ch))orderedScopes.push(ch);
  }
  for(const ch of Object.keys(eq.channelBands)){
   if(!orderedScopes.includes(ch))orderedScopes.push(ch);
  }
  for(const ch of orderedScopes)validateBandList(eq.channelBands[ch],ch);
 }
 return errors;
}
export function getInvalidEqScopes(eq,scopes=channelLabels,extraInvalidFields=[]){
 const invalid=new Set();
 for(const error of validateEqConfig(eq,scopes)){
  const info=parseEqFieldPath(error?.field);
  if(info?.scope)invalid.add(info.scope);
 }
 for(const field of extraInvalidFields??[]){
  const info=parseEqFieldPath(field);
  if(info?.scope)invalid.add(info.scope);
 }
 return invalid;
}
export function defaultEqConfig(){return {enabled:false,preampDb:0,globalBands:[],channelBands:{}};}
export function normalizeEqBand(band={}){
 return {
  enabled:band.enabled!==false,
  type:EQ_FILTER_TYPES.includes(band.type)?band.type:'PK',
  frequencyHz:Number.isFinite(Number(band.frequencyHz))?Number(band.frequencyHz):1000,
  gainDb:Number.isFinite(Number(band.gainDb))?Number(band.gainDb):0,
  q:Number.isFinite(Number(band.q))?Number(band.q):1.41
 };
}
export function computeBiquadCoeffs(band,sampleRate=DSP_SAMPLE_RATE){
 const f0=Math.min(23900,Math.max(10,Number(band?.frequencyHz)||1000));
 const q=Math.min(30,Math.max(0.1,Number(band?.q)||1.41));
 const gainDb=Math.min(24,Math.max(-24,Number(band?.gainDb)||0));
 const omega=(2*Math.PI*f0)/sampleRate;
 const sinW=Math.sin(omega),cosW=Math.cos(omega);
 const alpha=sinW/(2*q);
 const A=10**(gainDb/40);
 const twoSqrtAAlpha=2*Math.sqrt(A)*alpha;
 let b0=1,b1=0,b2=0,a0=1,a1=0,a2=0;
 switch(band?.type){
  case 'PK':
   b0=1+alpha*A;b1=-2*cosW;b2=1-alpha*A;a0=1+alpha/A;a1=-2*cosW;a2=1-alpha/A;break;
  case 'LS':
   b0=A*((A+1)-(A-1)*cosW+twoSqrtAAlpha);
   b1=2*A*((A-1)-(A+1)*cosW);
   b2=A*((A+1)-(A-1)*cosW-twoSqrtAAlpha);
   a0=(A+1)+(A-1)*cosW+twoSqrtAAlpha;
   a1=-2*((A-1)+(A+1)*cosW);
   a2=(A+1)+(A-1)*cosW-twoSqrtAAlpha;break;
  case 'HS':
   b0=A*((A+1)+(A-1)*cosW+twoSqrtAAlpha);
   b1=-2*A*((A-1)+(A+1)*cosW);
   b2=A*((A+1)+(A-1)*cosW-twoSqrtAAlpha);
   a0=(A+1)-(A-1)*cosW+twoSqrtAAlpha;
   a1=2*((A-1)-(A+1)*cosW);
   a2=(A+1)-(A-1)*cosW-twoSqrtAAlpha;break;
  case 'LP':
   b0=(1-cosW)*0.5;b1=1-cosW;b2=(1-cosW)*0.5;a0=1+alpha;a1=-2*cosW;a2=1-alpha;break;
  case 'HP':
   b0=(1+cosW)*0.5;b1=-(1+cosW);b2=(1+cosW)*0.5;a0=1+alpha;a1=-2*cosW;a2=1-alpha;break;
  case 'NO':
   b0=1;b1=-2*cosW;b2=1;a0=1+alpha;a1=-2*cosW;a2=1-alpha;break;
  case 'AP':
   b0=1-alpha;b1=-2*cosW;b2=1+alpha;a0=1+alpha;a1=-2*cosW;a2=1-alpha;break;
 }
 const invA0=1/a0;
 return {b0:b0*invA0,b1:b1*invA0,b2:b2*invA0,a1:a1*invA0,a2:a2*invA0};
}
export function compileEqBiquads(bands,sampleRate=DSP_SAMPLE_RATE,computeCoeffs=computeBiquadCoeffs){
 const coeffs=[];
 for(const band of bands??[]){
  if(!band||band.enabled===false)continue;
  coeffs.push(computeCoeffs(band,sampleRate));
 }
 return {sampleRate,coeffs};
}
function evaluateBiquadCoeffsAtTrig(coeffs,cosW,sinW,cos2W,sin2W,baseDb=0){
 let totalDb=baseDb;
 for(let i=0;i<coeffs.length;i++){
  const {b0,b1,b2,a1,a2}=coeffs[i];
  const numRe=b0+b1*cosW+b2*cos2W;
  const numIm=-(b1*sinW+b2*sin2W);
  const denRe=1+a1*cosW+a2*cos2W;
  const denIm=-(a1*sinW+a2*sin2W);
  const numMag=Math.sqrt(numRe*numRe+numIm*numIm);
  const denMag=Math.sqrt(denRe*denRe+denIm*denIm);
  totalDb+=20*Math.log10(Math.max(1e-12,numMag/Math.max(1e-12,denMag)));
 }
 return totalDb;
}
export function evaluateCompiledEqMagnitudeDb(compiled,freqHz,preampDb=0){
 const sampleRate=compiled?.sampleRate||DSP_SAMPLE_RATE;
 const coeffs=compiled?.coeffs??[];
 const baseDb=Number.isFinite(Number(preampDb))?Number(preampDb):0;
 if(coeffs.length===0)return baseDb;
 const w=(2*Math.PI*freqHz)/sampleRate;
 const cosW=Math.cos(w),sinW=Math.sin(w),cos2W=Math.cos(2*w),sin2W=Math.sin(2*w);
 return evaluateBiquadCoeffsAtTrig(coeffs,cosW,sinW,cos2W,sin2W,baseDb);
}
export function createEqEvaluator(bandsOrCompiled,preampDb=0,sampleRate=DSP_SAMPLE_RATE){
 const compiled=Array.isArray(bandsOrCompiled)||!bandsOrCompiled?.coeffs
  ?compileEqBiquads(bandsOrCompiled,sampleRate)
  :bandsOrCompiled;
 const baseDb=Number.isFinite(Number(preampDb))?Number(preampDb):0;
 const sr=compiled.sampleRate||sampleRate;
 const coeffs=compiled.coeffs;
 return freqHz=>{
  if(coeffs.length===0)return baseDb;
  const w=(2*Math.PI*freqHz)/sr;
  const cosW=Math.cos(w),sinW=Math.sin(w),cos2W=Math.cos(2*w),sin2W=Math.sin(2*w);
  return evaluateBiquadCoeffsAtTrig(coeffs,cosW,sinW,cos2W,sin2W,baseDb);
 };
}
export function evaluateCompiledEqSamples(globalCompiled,channelCompiled,sampleFreqs,preampDb=0,includeChannel=false){
 const sr=globalCompiled?.sampleRate||channelCompiled?.sampleRate||DSP_SAMPLE_RATE;
 const globalCoeffs=globalCompiled?.coeffs??[];
 const channelCoeffs=includeChannel?(channelCompiled?.coeffs??[]):[];
 const baseDb=Number.isFinite(Number(preampDb))?Number(preampDb):0;
 const effectiveSamples=[];
 const channelSamples=[];
 let upper=baseDb,lower=baseDb;
 const twoPiOverSr=(2*Math.PI)/sr;
 for(let i=0;i<sampleFreqs.length;i++){
  const hz=sampleFreqs[i];
  const w=twoPiOverSr*hz;
  const cosW=Math.cos(w),sinW=Math.sin(w),cos2W=Math.cos(2*w),sin2W=Math.sin(2*w);
  const globalDb=evaluateBiquadCoeffsAtTrig(globalCoeffs,cosW,sinW,cos2W,sin2W,baseDb);
  let effDb=globalDb;
  if(includeChannel){
   const chDb=evaluateBiquadCoeffsAtTrig(channelCoeffs,cosW,sinW,cos2W,sin2W,0);
   channelSamples.push([hz,chDb]);
   if(chDb>upper)upper=chDb;
   if(chDb<lower)lower=chDb;
   effDb=globalDb+chDb;
  }
  effectiveSamples.push([hz,effDb]);
  if(effDb>upper)upper=effDb;
  if(effDb<lower)lower=effDb;
 }
 return {effectiveSamples,channelSamples,upper,lower};
}
export function evaluateEqMagnitudeDb(bands,freqHz,preampDb=0,sampleRate=DSP_SAMPLE_RATE){
 const w=(2*Math.PI*freqHz)/sampleRate;
 const cosW=Math.cos(w),sinW=Math.sin(w),cos2W=Math.cos(2*w),sin2W=Math.sin(2*w);
 let totalDb=Number.isFinite(Number(preampDb))?Number(preampDb):0;
 for(const band of bands??[]){
  if(!band||band.enabled===false)continue;
  const {b0,b1,b2,a1,a2}=computeBiquadCoeffs(band,sampleRate);
  const numRe=b0+b1*cosW+b2*cos2W;
  const numIm=-(b1*sinW+b2*sin2W);
  const denRe=1+a1*cosW+a2*cos2W;
  const denIm=-(a1*sinW+a2*sin2W);
  const numMag=Math.hypot(numRe,numIm);
  const denMag=Math.hypot(denRe,denIm);
  totalDb+=20*Math.log10(Math.max(1e-12,numMag/Math.max(1e-12,denMag)));
 }
 return totalDb;
}
const EQ_CHANNEL_ALIASES=Object.freeze({
 l:'L',r:'R',c:'C',lfe:'LFE',sub:'LFE',
 ls:'Ls',rs:'Rs',sl:'Ls',sr:'Rs',
 lrs:'Lrs',rrs:'Rrs',rl:'Lrs',rr:'Rrs',
 ltf:'Ltf',rtf:'Rtf',ltr:'Ltr',rtr:'Rtr',
 lw:'Lw',rw:'Rw',ltm:'Ltm',rtm:'Rtm'
});
const EQ_TYPE_ALIASES={
 PK:'PK',PEQ:'PK',
 LS:'LS',LSC:'LS',LSQ:'LS',
 HS:'HS',HSC:'HS',HSQ:'HS',
 LP:'LP',LPQ:'LP',
 HP:'HP',HPQ:'HP',
 NO:'NO',NOTCH:'NO',
 AP:'AP',APQ:'AP'
};
const STRICT_NUMBER_RE=/^[+-]?(?:\d+(?:\.\d+)?|\.\d+)$/;
function parseStrictNumber(token){
 if(typeof token!=='string'||!STRICT_NUMBER_RE.test(token))return null;
 const val=Number(token);
 return Number.isFinite(val)?val:null;
}
function parseNumericWithUnit(tokens,index,unit){
 if(index>=tokens.length)return null;
 const raw=tokens[index];
 const lowerUnit=unit.toLowerCase();
 if(raw.length>unit.length&&raw.toLowerCase().endsWith(lowerUnit)){
  const val=parseStrictNumber(raw.slice(0,-unit.length));
  return val===null?null:{value:val,nextIndex:index+1};
 }
 const val=parseStrictNumber(raw);
 if(val===null)return null;
 if(index+1<tokens.length&&tokens[index+1].toLowerCase()===lowerUnit){
  return {value:val,nextIndex:index+2};
 }
 return {value:val,nextIndex:index+1};
}
export function isAbsoluteFilePath(filePath){
 const s=String(filePath??'').trim();
 if(!s)return false;
 return /^[A-Za-z]:[\\/]/.test(s)||s.startsWith('/');
}

const SOFA_LIBRARY_ROLES=['listener','reference-5128','reference-711','room','simulation','unknown'];
const SOFA_LIBRARY_KEYS=new Set(['path','role','subjectId','dataset','license']);
function isValidBinauralLabel(value){
 if(typeof value!=='string'||value.length===0||value.length>128)return false;
 if(new TextEncoder().encode(value).length>128)return false;
 for(let i=0;i<value.length;i++){
  const code=value.charCodeAt(i);
  if(code<0x20||code===0x7f)return false;
 }
 return true;
}
// Lexical preview only. The host still checks the opened file and its size.
export function isSafeBinauralProfilePath(path,extension){
 if(typeof path!=='string'||!/^[A-Za-z]:[\\/]/.test(path))return false;
 if(path.length>1024||new TextEncoder().encode(path).length>1024)return false;
 const parts=path.slice(2).split(/[\\/]+/).slice(1);
 const file=parts.at(-1);
 if(!file||!file.toLowerCase().endsWith(extension)||!file.slice(0,-extension.length).replace(/[. ]/g,''))return false;
 const device=/^(?:con|prn|aux|nul|conin\$|conout\$|(?:com|lpt)[1-9¹²³])$/i;
 return parts.every(part=>!/[. ]$|[<>:"|?*]/.test(part)&&![...part].some(ch=>ch.charCodeAt(0)<0x20)&&!device.test(part.split('.')[0].trimEnd()));
}
function checkHeadTracking(value,problem){
 const invalid=key=>problem('binaural.headTracking'+(key?'.'+key:''),'InvalidBinauralConfig');
 if(!value||typeof value!=='object'||Array.isArray(value))return invalid();
 if(Object.keys(value).some(key=>!Object.hasOwn(HEAD_TRACKING_DEFAULTS,key)))return problem('binaural.headTracking','UnknownField');
 const {enabled,source,port,invertAxes,serialPort,midiDevice,oscPath}={...HEAD_TRACKING_DEFAULTS,...value};
 if(typeof enabled!=='boolean')invalid('enabled');
 if(!['none','osc','opentrack','usb-imu','midi'].includes(source))invalid('source');
 else if(enabled&&source==='none')problem('binaural.headTracking.enabled','ExternalTrackerUnavailable');
 if(!Number.isInteger(port)||port<1||port>65535||enabled&&source==='opentrack'&&port!==4242)invalid('port');
 if(!Number.isInteger(invertAxes)||invertAxes<0||invertAxes>7)invalid('invertAxes');
 if(serialPort===null?enabled&&source==='usb-imu':!Number.isInteger(serialPort)||serialPort<1||serialPort>4096)invalid('serialPort');
 if(midiDevice===null?enabled&&source==='midi':typeof midiDevice!=='string'||midiDevice.length<=4||!midiDevice.startsWith('\\\\?\\')||
  new TextEncoder().encode(midiDevice).length>1024||[...midiDevice].some(ch=>{
   const n=ch.codePointAt(0);
   return n<32||n>=127&&n<=159||n>=0xd800&&n<=0xdfff;
  }))invalid('midiDevice');
 if(typeof oscPath!=='string'||oscPath.length<2||oscPath.length>128||!oscPath.startsWith('/')||oscPath.includes('//')||oscPath.endsWith('/')||
  /[^!-~]|[*?[\]{}#,]/.test(oscPath))invalid('oscPath');
}
// A source change hides the previous transport's controls. Keep its valid
// drafts, but do not persist a malformed hidden value that the host rejects.
export function switchTrackerSource(tracker,previous){
 if(tracker.source==='opentrack')tracker.port=4242;
 else if(tracker.invertAxes!==undefined)tracker.invertAxes=0;
 if(tracker.source==='none')tracker.enabled=false;
 else if((previous?.source??'none')==='none')tracker.enabled=true;
 for(const [key,source] of [['port','osc'],['oscPath','osc'],['serialPort','usb-imu'],['midiDevice','midi']]){
  if(tracker.source===source||!Object.hasOwn(tracker,key))continue;
  // Validate the field independently, as a disabled draft. The current
  // source's required fields are still checked on save.
  const valid=value=>{
   let ok=true;
   checkHeadTracking({[key]:value},()=>{ok=false;});
   return ok;
  };
  if(valid(tracker[key]))continue;
  if(previous&&Object.hasOwn(previous,key)&&valid(previous[key]))tracker[key]=previous[key];
  else delete tracker[key];
 }
}
export function binauralErrors(value){
 if(value.renderer!=='binaural')return [];
 const errors=[];
 function problem(field,code,expected=null){
  const error=Error(t(`config.err.${code}`));
  Object.assign(error,{field,code,expected});
  errors.push(error);
 }
 if(!BINAURAL_DEVICE_RATES.includes(value.sampleRate))problem('sampleRate','InvalidBinauralSampleRate');
 if(!['asio','wasapi'].includes(value.outputBackend))problem('outputBackend','BinauralRequiresStereo');
 if(value.outputLayout!=='7.1.4')problem('outputLayout','BinauralRequiresStereo');
 if(!['olr','custom'].includes(value.channelOrder))problem('channelOrder','BinauralRequiresStereo');
 if(value.lsac?.enabled)problem('lsac.enabled','BinauralConflictsWithLsac');
 // Legacy notebook fields conflict with an active binaural renderer. Keep
 // the field attribution aligned with the native WebHost error detail.
 if(value.notebookFilterFile!=null)problem('notebookFilterFile','BinauralConflictsWithLsac');
 else if(value.notebookVirtualBass!=null)problem('notebookVirtualBass','BinauralConflictsWithLsac');
 if(value.outputBackend!=='wasapi'&&value.outputProcessing?.loudness)problem('outputProcessing.loudness','LoudnessRequiresWasapi');
 for(const path of stereoDspMaps){
  for(const ch of Object.keys(getPath(value,path)??{})){
   if(ch!=='L'&&ch!=='R')problem(path+'.'+ch,'BinauralRequiresStereoDsp');
  }
 }
 const settings=value.binaural;
 if(settings){
  if(!['hybrid','crossfeed','brir'].includes(settings.mode))problem('binaural.mode','InvalidBinauralConfig','hybrid | crossfeed | brir');
  if(!['bimagls','magls-pc'].includes(settings.decoder))problem('binaural.decoder','InvalidBinauralConfig','bimagls | magls-pc');
  if(typeof settings.nearFieldDvf!=='boolean')problem('binaural.nearFieldDvf','InvalidBinauralConfig','true | false');
  if(!Number.isFinite(settings.headRadiusMm)||settings.headRadiusMm<70||settings.headRadiusMm>110)problem('binaural.headRadiusMm','InvalidBinauralConfig','70–110 mm');
  if(!Number.isInteger(settings.maxDirectObjects)||settings.maxDirectObjects<0||settings.maxDirectObjects>64)problem('binaural.maxDirectObjects','InvalidBinauralConfig','0–64');
  if(![3,4].includes(settings.hoaOrder))problem('binaural.hoaOrder','InvalidBinauralConfig','3 | 4');
  if(settings.equalLoudnessMatch!==undefined&&typeof settings.equalLoudnessMatch!=='boolean')problem('binaural.equalLoudnessMatch','InvalidBinauralConfig','true | false');
  const boundedNumber=(field,min,max,expected)=>{
   const candidate=settings[field];
   if(candidate!==undefined&&(!Number.isFinite(candidate)||candidate<min||candidate>max))problem('binaural.'+field,'InvalidBinauralConfig',expected);
  };
  boundedNumber('externalization',0,1,'0..1');
  boundedNumber('rt60MidS',0.1,0.8,'0.1..0.8');
  boundedNumber('drrFrontProtectDb',0,24,'0..24');
  boundedNumber('drrFrComp',0,1,'0..1');
  boundedNumber('preferenceTiltDbPerOct',-1.2,0.6,'-1.2..0.6');
  boundedNumber('lfeGainDb',-24,10,'-24..10');
  if(settings.roomDimsM!==undefined){
   if(!Array.isArray(settings.roomDimsM)||settings.roomDimsM.length!==3){
    problem('binaural.roomDimsM','InvalidBinauralConfig','three values in 2.5..12 m, volume 30..250 m³');
   }else{
    let axesValid=true;
    settings.roomDimsM.forEach((dimension,index)=>{
     if(!Number.isFinite(dimension)||dimension<2.5||dimension>12){
      axesValid=false;
      problem(`binaural.roomDimsM.${index}`,'InvalidBinauralConfig','2.5..12');
     }
    });
    if(axesValid){
     const volume=settings.roomDimsM[0]*settings.roomDimsM[1]*settings.roomDimsM[2];
     if(!Number.isFinite(volume)||volume<30||volume>250){
      problem('binaural.roomDimsM','InvalidBinauralConfig','volume 30..250 m³');
     }
    }
   }
  }
  if(settings.lowLatencyMode!==undefined&&!['auto','standard','jit'].includes(settings.lowLatencyMode))
   problem('binaural.lowLatencyMode','InvalidBinauralConfig','auto | standard | jit');
  else if(settings.lowLatencyMode==='jit'&&settings.headTracking?.enabled!==true)
   problem('binaural.lowLatencyMode','InvalidBinauralConfig','auto | standard when headTracking.enabled is false');
  if(settings.sofaLibrary!==undefined){
   const entries=settings.sofaLibrary;
   if(!Array.isArray(entries)){
    problem('binaural.sofaLibrary','InvalidBinauralConfig','array');
   }else if(entries.length>256){
    problem('binaural.sofaLibrary','InvalidBinauralConfig','at most 256 entries');
   }else{
    for(const entry of entries){
     if(!entry||typeof entry!=='object'||Array.isArray(entry)){
      problem('binaural.sofaLibrary','InvalidBinauralConfig','object');
      continue;
     }
     if(Object.keys(entry).some(key=>!SOFA_LIBRARY_KEYS.has(key))){
      problem('binaural.sofaLibrary','UnknownField');
     }
     if(typeof entry.path!=='string'){
      problem('binaural.sofaLibrary.path','InvalidBinauralConfig','Local absolute .sofa path');
     }else if(!isSafeBinauralProfilePath(entry.path,'.sofa')){
      problem('binaural.sofaLibrary.path','InvalidDesktopPlaybackPath','Local absolute .sofa path');
     }
     if(typeof entry.role!=='string'||!SOFA_LIBRARY_ROLES.includes(entry.role)){
      problem('binaural.sofaLibrary.role','InvalidBinauralConfig','listener | reference-5128 | reference-711 | room | simulation | unknown');
     }
     for(const key of ['subjectId','dataset','license']){
      if(entry[key]!=null&&!isValidBinauralLabel(entry[key])){
       problem('binaural.sofaLibrary.'+key,'InvalidBinauralConfig','1..128 printable characters');
      }
     }
    }
   }
  }
  if(settings.crossfeed!==undefined){
   if(!settings.crossfeed||typeof settings.crossfeed!=='object'||Array.isArray(settings.crossfeed)){
    problem('binaural.crossfeed','InvalidBinauralConfig','object');
   }else{
    const crossfeedBounds=[
     ['angleDeg',15,45,'15..45'],
     ['feedDb',-12,0,'-12..0'],
     ['lowpassHz',400,1500,'400..1500'],
     ['itdUs',0,400,'0..400'],
    ];
    for(const [field,min,max,expected] of crossfeedBounds){
     const candidate=settings.crossfeed[field];
     if(candidate!==undefined&&(!Number.isFinite(candidate)||candidate<min||candidate>max))
      problem(`binaural.crossfeed.${field}`,'InvalidBinauralConfig',expected);
    }
   }
  }
  const trim=settings.decayTrimS;
  if(trim!=null&&(!Number.isFinite(trim)||trim<0||trim>3.4028234663852886e38||!settings.brirFile)){
   problem('binaural.decayTrimS','InvalidBinauralConfig',t('config.err.binauralDecayTrim'));
  }
 }
 if(settings?.headTracking!==undefined)checkHeadTracking(settings.headTracking,problem);
 for(const [key,suffix] of [['sofaFile',['.sofa']],['brirFile',['.wav','.sofa']]]){
  const path=settings?.[key];
  if(path==null||path===''){
   if(key==='brirFile'&&settings?.mode==='brir')problem('binaural.brirFile','BinauralBrirRequired');
  }else if(!suffix.some(ext=>isSafeBinauralProfilePath(path,ext)))problem('binaural.'+key,'InvalidDesktopPlaybackPath');
 }
 const calibration=value.outputProcessing?.headphoneCalibration;
 if(calibration!=null){
  if(typeof calibration!=='object'||Array.isArray(calibration)){
   problem('outputProcessing.headphoneCalibration','InvalidBinauralConfig','object or null');
  }else{
   const source=calibration.source??'bypass';
   if(!['bypass','model-5128','personal'].includes(source))
    problem('outputProcessing.headphoneCalibration.source','InvalidBinauralConfig','bypass | model-5128 | personal');
   if(calibration.compensationPolicy!==undefined&&!['auto','bypass-on-brir','force-apply'].includes(calibration.compensationPolicy))
    problem('outputProcessing.headphoneCalibration.compensationPolicy','InvalidBinauralConfig','auto | bypass-on-brir | force-apply');
   if(calibration.firFile!=null){
    if(typeof calibration.firFile!=='string'){
     problem('outputProcessing.headphoneCalibration.firFile','InvalidWave','Local absolute .wav FIR file');
    }else if(source!=='bypass'&&!calibration.firFile.trim()){
     problem('outputProcessing.headphoneCalibration.firFile','HptfFirRequired');
    }else if(!isSafeBinauralProfilePath(calibration.firFile,'.wav')){
     problem('outputProcessing.headphoneCalibration.firFile','InvalidWave','Local absolute .wav FIR file');
    }
   }else if(source!=='bypass'){
    problem('outputProcessing.headphoneCalibration.firFile','HptfFirRequired');
   }
   if(calibration.digest!=null&&calibration.digest!==''&&(typeof calibration.digest!=='string'||!/^[0-9a-f]{64}$/i.test(calibration.digest)))
    problem('outputProcessing.headphoneCalibration.digest','DigestMismatch');
   if(calibration.reference!=null&&!isValidBinauralLabel(calibration.reference))
    problem('outputProcessing.headphoneCalibration.reference','InvalidBinauralConfig','1..128 printable characters');
  }
 }
 return errors;
}
export function parseEqFilterText(text){
 const bands=[];
 const globalBands=[];
 const channelBands={};
 const unsupportedDirectives=[];
 let convolutionGlobalFile=null;
 const convolutionChannelFiles={};
 const relativeConvolutionPaths=[];
 let preampDb=null;
 let skipped=0;
 let truncated=0;
 let hasChannelDirectives=false;
 let activeScopes=['Global'];
 const lines=String(text??'').split(/\r?\n/);
 for(const rawLine of lines){
  const line=rawLine.trim();
  if(!line||line.startsWith('#')||line.startsWith('*'))continue;
  if(/^(?:notes|dated|equalis?er)\s*:/i.test(line))continue;
  if(/^(?:filter settings file|room eq v\S*|no measurement)$/i.test(line))continue;
  const channelMatch=line.match(/^Channel\s*:(.*)$/i);
  if(channelMatch){
   const rawChannels=channelMatch[1].trim();
   if(!rawChannels){
    unsupportedDirectives.push(line);
    continue;
   }
   const tokens=rawChannels.split(/\s+/);
   const resolved=[];
   let valid=true;
   for(const tok of tokens){
    const key=tok.toLowerCase();
    if(key==='all'){
     if(!resolved.includes('Global'))resolved.push('Global');
     continue;
    }
    const mapped=EQ_CHANNEL_ALIASES[key];
    if(!mapped){valid=false;break;}
    if(!resolved.includes(mapped))resolved.push(mapped);
   }
   if(!valid||resolved.length===0){
    unsupportedDirectives.push(line);
    continue;
   }
   if(!hasChannelDirectives){
    hasChannelDirectives=true;
    if(bands.length>0){
     globalBands.push(...bands);
     bands.length=0;
    }
   }
   activeScopes=resolved;
   continue;
  }
  const preampMatch=line.match(/^Preamp\s*:(.*)$/i);
  if(preampMatch){
   if(hasChannelDirectives&&(activeScopes.length!==1||activeScopes[0]!=='Global')){
    unsupportedDirectives.push(line);
    continue;
   }
   const tokens=preampMatch[1].trim().split(/\s+/).filter(Boolean);
   const parsedPreamp=parseNumericWithUnit(tokens,0,'dB');
   if(!parsedPreamp||parsedPreamp.nextIndex!==tokens.length||parsedPreamp.value<-24||parsedPreamp.value>24){
    unsupportedDirectives.push(line);
    continue;
   }
   const nextPreamp=Number(((preampDb??0)+parsedPreamp.value).toFixed(9))||0;
   if(nextPreamp<-24||nextPreamp>24){
    unsupportedDirectives.push(line);
    continue;
   }
   preampDb=nextPreamp;
   continue;
  }
  const convMatch=line.match(/^Convolution\s*:(.*)$/i);
  if(convMatch){
   let rawPath=convMatch[1].trim();
   if((rawPath.startsWith('"')&&rawPath.endsWith('"'))||(rawPath.startsWith("'")&&rawPath.endsWith("'"))){
    rawPath=rawPath.slice(1,-1).trim();
   }
   if(!rawPath){
    unsupportedDirectives.push(line);
    continue;
   }
   if(!isAbsoluteFilePath(rawPath)&&!relativeConvolutionPaths.includes(rawPath)){
    relativeConvolutionPaths.push(rawPath);
   }
   if(!hasChannelDirectives){
    convolutionGlobalFile=rawPath;
   }else{
    for(const scope of activeScopes){
     if(scope==='Global')convolutionGlobalFile=rawPath;
     else convolutionChannelFiles[scope]=rawPath;
    }
   }
   continue;
  }
  if(/^Filter\b/i.test(line)){
   const filterMatch=line.match(/^Filter(?:\s+\d+)?\s*:\s*(ON|OFF)\s+([A-Za-z0-9]+)(?:\s+(.*))?$/i);
   if(!filterMatch){skipped++;continue;}
   const enabled=filterMatch[1].toUpperCase()==='ON';
   const rawType=filterMatch[2].toUpperCase();
   if(rawType==='NONE')continue;
   const type=EQ_TYPE_ALIASES[rawType];
   if(!type){skipped++;continue;}
   const rest=(filterMatch[3]??'').trim();
   if(!rest){skipped++;continue;}
   const tokens=rest.split(/\s+/);
   let frequencyHz=null;
   let gainDb=null;
   let q=null;
   let invalid=false;
   for(let i=0;i<tokens.length;){
    const key=tokens[i].toLowerCase();
    if(key==='fc'){
     if(frequencyHz!==null){invalid=true;break;}
     const parsed=parseNumericWithUnit(tokens,i+1,'Hz');
     if(!parsed){invalid=true;break;}
     frequencyHz=parsed.value;
     i=parsed.nextIndex;
    }else if(key==='gain'){
     if(gainDb!==null){invalid=true;break;}
     const parsed=parseNumericWithUnit(tokens,i+1,'dB');
     if(!parsed){invalid=true;break;}
     gainDb=parsed.value;
     i=parsed.nextIndex;
    }else if(key==='q'){
     if(q!==null){invalid=true;break;}
     if(i+1>=tokens.length){invalid=true;break;}
     const parsedQ=parseStrictNumber(tokens[i+1]);
     if(parsedQ===null){invalid=true;break;}
     q=parsedQ;
     i+=2;
    }else{
     invalid=true;break;
    }
   }
   const defaultQ=type==='NO'?30:(type==='LS'||type==='HS'||type==='LP'||type==='HP')?0.707:1.41;
   const finalGain=gainDb===null?0:gainDb;
   const finalQ=q===null?defaultQ:q;
   if(invalid||frequencyHz===null||frequencyHz<10||frequencyHz>23900||finalGain<-24||finalGain>24||finalQ<0.1||finalQ>30){
    skipped++;
    continue;
   }
   const band={enabled,type,frequencyHz,gainDb:finalGain,q:finalQ};
   if(!hasChannelDirectives){
    if(bands.length>=EQ_MAX_BANDS){truncated++;continue;}
    bands.push(band);
   }else{
    for(const scope of activeScopes){
     const target=scope==='Global'?globalBands:(channelBands[scope]??=[]);
     if(target.length>=EQ_MAX_BANDS){truncated++;continue;}
     target.push({...band});
    }
   }
   continue;
  }
  if(/^[A-Za-z][A-Za-z0-9_-]*\s*:/.test(line)){
   unsupportedDirectives.push(line);
  }
 }
 return {
  preampDb,
  bands,
  hasChannelDirectives,
  globalBands,
  channelBands,
  convolution:{
   globalFile:convolutionGlobalFile,
   channelFiles:convolutionChannelFiles,
   relativePaths:relativeConvolutionPaths
  },
  skipped,
  truncated,
  unsupportedDirectives
 };
}
export const orders={olr:[0,1,2,3,4,5,6,7,8,9,10,11],'dvs-speakers':[0,2,1,5,4,7,6,3,10,8,9,11]};
export function getPath(object,path){return path.split('.').reduce((value,key)=>value?.[key],object);}
export function setPath(object,path,value){const keys=path.split('.');let target=object;for(const key of keys.slice(0,-1)){target[key]??={};target=target[key];}target[keys.at(-1)]=value;}
// Compare decimal values, not spelling or binary floating-point accuracy.
// Keep the exponent separate so large exponents never expand into strings.
export function decimalKey(text){
 const [mantissa,exponent='0']=text.toLowerCase().split('e');
 const [whole,fraction='']=mantissa.replace(/^[+-]/,'').split('.');
 const digits=(whole+fraction).replace(/^0+/,'');
 if(!digits)return '0';
 let end=digits.length;
 while(digits[end-1]==='0')end--;
 const power=Number(exponent)-fraction.length+digits.length-end;
 return (text.startsWith('-')?'-':'')+digits.slice(0,end)+'e'+power;
}
export function checkedNumber(text){
 const number=Number(text);
 const written=String(number);
 if(!Number.isFinite(number)||(text!==written&&decimalKey(text)!==decimalKey(written))){
  const error=Error(t('model.error.lossyNumber',{token:text.slice(0,64)}));
  error.code='LossyNumber';
  throw error;
 }
 return number;
}
// Inspect original tokens before using the parsed object. JSON.parse keeps
// only the last duplicate key and rounds numbers to JavaScript precision.
export function parseConfigJson(raw){
 const text=String(raw??'').replace(/^\uFEFF/,'');
 const config=JSON.parse(text),objects=[];
 for(const [token,colon] of text.matchAll(/[{}]|"(?:[^"\\]|\\.)*"(\s*:)?|-?\d+(?:\.\d+)?(?:[eE][+-]?\d+)?/g)){
  if(token==='{')objects.push(new Set());
  else if(token==='}')objects.pop();
  else if(colon){
   const key=JSON.parse(token.slice(0,-colon.length)),seen=objects.at(-1);
   if(seen.has(key)){
    const error=Error(t('model.error.duplicateJsonKey'));
    error.code='DuplicateField';
    throw error;
   }
   seen.add(key);
  }else if(token[0]!=='"')checkedNumber(token);
 }
 if(!config||Array.isArray(config)||typeof config!=='object')throw Error(t('config.error.jsonMustBeObject'));
 return config;
}
export function updateSourceSelection(value,backendChanged=false){
 const backend=value.outputBackend;
 if(backendChanged&&value.sourcePolicy!=='unified')value.sourcePolicy=backend==='aoip'?'active':'fixed';
 if((value.sourcePolicy==='unified'&&value.renderer==='lira')||(backend!=='aoip'&&value.sourcePolicy==='active'))value.sourcePolicy='fixed';
 if(value.sourcePolicy==='unified')value.sourceStream=0;
 else{
  delete value.unifiedSlotProfile;
  delete value.unifiedPrimaryPolicy;
 }
 if(value.pcmCapture?.routeToOutput&&(backend!=='wasapi'||value.sourcePolicy==='unified'))
  value.pcmCapture.routeToOutput=false;
 if(value.wasapiUpmix?.enabled&&(value.sourcePolicy!=='unified'||value.outputLayout!=='7.1.4'))
  value.wasapiUpmix.enabled=false;
 return value;
}
function headphoneSettings(settings={}){
 return {enabled:true,mode:'hybrid',equalLoudnessMatch:true,headRadiusMm:87.5,maxDirectObjects:16,hoaOrder:3,
  decoder:'bimagls',nearFieldDvf:true,
  externalization:0.65,rt60MidS:0.28,roomDimsM:[4.2,5,2.8],drrFrontProtectDb:3,drrFrComp:0,preferenceTiltDbPerOct:0,lfeGainDb:0,
  sofaFile:null,brirFile:null,decayTrimS:null,lowLatencyMode:'auto',...settings,
  crossfeed:{angleDeg:30,feedDb:-4.5,lowpassHz:700,itdUs:220,...settings?.crossfeed}};
}

// Device requests belong to the selected output, independently of the 48 kHz
// timeline used for the EQ, calibration delays and recorded source frames.
export function switchDeviceRate(next,previous,drafts={}){
 const key=value=>value.renderer==='binaural'&&value.outputBackend!=='aoip'
  ?(value.outputBackend==='wasapi'?'headphones-'+(value.wasapi?.mode??'shared'):'headphones-asio')
  :(value.outputBackend??'asio');
 const allowed=(id,rate)=>id==='asio'?Number.isFinite(rate)&&rate>=8000&&rate<=384000
  :id.startsWith('headphones-')?BINAURAL_DEVICE_RATES.includes(rate):rate===DSP_SAMPLE_RATE;
 const from=key(previous),to=key(next);
 if(from===to)return;
 const rates=drafts.rates??=new Map();
 if(allowed(from,next.sampleRate))rates.set(from,next.sampleRate);
 const preferred=rates.get(to)??next.sampleRate;
 next.sampleRate=allowed(to,preferred)?preferred:DSP_SAMPLE_RATE;
}

// An explicit renderer change migrates channel arrays. Editing raw JSON never does.
const stereoDspMaps=['outputProcessing.eq.channelBands','outputProcessing.convolution.channelFiles'];
export function switchRenderer(next,previous,drafts={}){
 const entering=next.renderer==='binaural';
 if(entering===(previous.renderer==='binaural'))return next;
 const wasapi=next.outputBackend==='wasapi';
 // Keep renderer-specific settings in this editor only. Never serialize an
 // inactive speaker map into a two-channel profile, or vice versa.
 const {outputProcessing,routing,channelOrder,binaural}=next;
 drafts[entering?'speakers':'headphones']=structuredClone({outputProcessing,routing,channelOrder,binaural});
 switchDeviceRate(next,previous,drafts);
 const restore=drafts[entering?'headphones':'speakers'];
 if(entering){
  const layout=next.preservedOutputLayout??next.outputLayout;
  migrateLayout(next,layout,'2.0');
  for(const path of stereoDspMaps){
   const map=getPath(next,path);
   for(const ch of Object.keys(map??{}))if(ch!=='L'&&ch!=='R')delete map[ch];
  }
  if(next.outputProcessing.limiter?.ceiling===0.99)next.outputProcessing.limiter.ceiling=HEADPHONE_CEILING;
  if(layout!=='7.1.4')next.preservedOutputLayout=layout;
  next.outputLayout='7.1.4';next.mode=null;
  if(next.lsac)next.lsac.enabled=false;
  next.binaural=headphoneSettings(restore?.binaural??next.binaural);next.binaural.enabled=true;
 }else{
  delete next.binaural;
  delete next.outputProcessing?.loudness;
  const layout=next.preservedOutputLayout??next.outputLayout;
  migrateLayout(next,'2.0',layout);
  if(wasapi){next.outputLayout='7.1.4';next.lsac??={filterFile:''};next.lsac.enabled=true;}
  else delete next.preservedOutputLayout;
 }
 if(restore){
  next.outputProcessing=structuredClone(restore.outputProcessing);
  next.routing=structuredClone(restore.routing);
  next.channelOrder=restore.channelOrder;
 }
 if(next.outputBackend!=='wasapi')delete next.outputProcessing?.loudness;
 return next;
}

export function prepare(config,id){
 const value=structuredClone(config);
 if(id==='playback'){
  value.outputBackend??='asio';value.sourcePolicy??='fixed';value.aoip??={interfaceIp:'',masterIp:'',mac:'',name:'Merula AoIP',prebufferFrames:960,txLatencyUs:4000,framesPerPacket:32};value.aoip.name??='Merula AoIP';value.aoip.prebufferFrames??=960;value.aoip.txLatencyUs??=4000;value.aoip.framesPerPacket??=32;
  value.recording??={};value.recording.pcm??=false;value.recording.telemetrySnapshots??=false;value.recording.rawStreamStats??=false;
  if(value.notebookFilterFile&&!value.lsac){
   value.lsac={enabled:true,filterFile:value.notebookFilterFile,virtualBass:value.notebookVirtualBass,loudness:value.outputProcessing?.loudness};
   delete value.notebookFilterFile;delete value.notebookVirtualBass;
   if(value.outputProcessing)delete value.outputProcessing.loudness;
   if(value.outputLayout==='2.0')value.outputLayout='7.1.4';
  }
  if(value.lsac?.enabled){
   value.lsac.virtualBass??={};
   const bass=value.lsac.virtualBass;bass.enabled??=false;bass.amount??=0.18;bass.highpassHz??=130;
  }
  value.outputLayout??='7.1.4';
  const inactiveLayout=value.outputBackend==='wasapi'&&value.preservedOutputLayout?value.preservedOutputLayout:value.outputLayout;
  const headphones=value.renderer==='binaural';
  if(headphones)value.binaural=headphoneSettings(value.binaural);
  const layoutCount=headphones?2:layoutFor(inactiveLayout).channels.length;
  if(!headphones&&(value.outputBackend==='wasapi'||value.lsac?.enabled)){
   value.lsac??={enabled:value.outputBackend==='wasapi',filterFile:''};
   value.lsac.trim??=(value.outputProcessing?.trim?.length===2?value.outputProcessing.trim.slice():[1,1]);
   value.lsac.delayFrames??=(value.outputProcessing?.delayFrames?.length===2?value.outputProcessing.delayFrames.slice():[0,0]);
   value.lsac.mute??=(value.outputProcessing?.mute?.length===2?value.outputProcessing.mute.map(Boolean):[false,false]);
   value.lsac.invert??=(value.outputProcessing?.invert?.length===2?value.outputProcessing.invert.map(Boolean):[false,false]);
  }
  if(value.renderer==='olr')value.renderer='roar';
  value.mode=headphones||value.renderer==='lira'?null:(value.mode??'olr');value.channelOrder??='olr';value.rendererDll??='';
  value.outputProcessing??={};value.outputProcessing.bypass??=false;
  value.outputProcessing.trim??=Array(layoutCount).fill(1);value.outputProcessing.delayFrames??=Array(layoutCount).fill(0);
  value.outputProcessing.mute??=Array(layoutCount).fill(false);value.outputProcessing.invert??=Array(layoutCount).fill(false);
  value.outputProcessing.limiter??={};
  for(const limiter of [value.outputProcessing.limiter,value.lsac?.limiter]){
   if(!limiter)continue;
   limiter.enabled??=true;limiter.ceiling??=headphones&&limiter===value.outputProcessing.limiter?HEADPHONE_CEILING:0.99;limiter.releaseMs??=50;limiter.lookaheadFrames??=48;
  }
  if(value.outputProcessing.eq&&typeof value.outputProcessing.eq==='object'){
   const eq=value.outputProcessing.eq;
   eq.enabled??=false;
   eq.preampDb??=0;
   eq.globalBands=Array.isArray(eq.globalBands)?eq.globalBands.map(normalizeEqBand):[];
   const nextChannelBands={};
   if(eq.channelBands&&typeof eq.channelBands==='object'){
    for(const [ch,list] of Object.entries(eq.channelBands)){
     if(Array.isArray(list))nextChannelBands[ch]=list.map(normalizeEqBand);
    }
   }
   eq.channelBands=nextChannelBands;
  }
  if(value.outputProcessing.convolution&&typeof value.outputProcessing.convolution==='object'){
   const conv=value.outputProcessing.convolution;
   conv.enabled??=false;
   conv.gainDb??=0;
   conv.globalFile=typeof conv.globalFile==='string'&&conv.globalFile.trim()?conv.globalFile:null;
   const nextChannelFiles={};
   if(conv.channelFiles&&typeof conv.channelFiles==='object'){
    for(const [ch,filePath] of Object.entries(conv.channelFiles)){
     if(typeof filePath==='string'&&filePath.trim())nextChannelFiles[ch]=filePath;
    }
   }
   conv.channelFiles=nextChannelFiles;
  }
  value.routing??={};value.routing.physicalChannels??=Array.from({length:layoutCount},(_,i)=>i);
  if(value.sampleRate===undefined||(!headphones&&value.sampleRate===null))value.sampleRate=DSP_SAMPLE_RATE;
  value.sourceStream??=0;value.bufferFrames??=0;value.master??=1;value.clockSync??=true;value.prebufferFrames??=0;value.drainTimeoutMs??=5000;
 }
 if(value.roarCustomLayout?.measurementFile==='')value.roarCustomLayout.measurementFile=null;
 return value;
}
export const MIN_LINEAR_GAIN=0;
// This is an input trim in dB, independent of the output unit selector.
// Step sizes govern gestures only. Typed values and stored presets are not rounded.
export const PCM_STEREO_GAIN=Object.freeze({min:-60,max:0,step:0.1,fine:0.01,reset:0,unit:'dB'});
export function validateStereoGainDb(value){
 if(value===undefined)return PCM_STEREO_GAIN.reset;
 if(!Number.isFinite(value)||value<PCM_STEREO_GAIN.min||value>PCM_STEREO_GAIN.max){
  throw Object.assign(Error(t('config.err.InvalidStereoGainDb')),{code:'InvalidStereoGainDb',field:'pcmCapture.stereoGainDb'});
 }
 return value;
}
export const MAX_LINEAR_GAIN=16;
export const MAX_GAIN_DB=20*Math.log10(MAX_LINEAR_GAIN);
export const MIN_DELAY_FRAMES=0;
export const MAX_DELAY_FRAMES=48000;
// A delay is always stored as whole frames on the 48 kHz DSP bus. The
// distance controls express that delay as propagation in air at 343 m/s.
export const DELAY_UNITS=Object.freeze({ms:1000,m:343,cm:34300,frames:DSP_SAMPLE_RATE});
export const MUTE_DB_TOKEN='-inf';
export function linearToDb(linear){
 const value=Number(linear);
 if(!Number.isFinite(value)||value<0)return Number.NaN;
 if(value===0)return -Infinity;
 return 20*Math.log10(value);
}
export function dbToLinear(db){
 if(db===-Infinity)return 0;
 const value=Number(db);
 if(!Number.isFinite(value))return Number.NaN;
 const linear=10**(value/20);
 return linear===0?0:linear;
}
export function framesToMs(frames,sampleRate=DSP_SAMPLE_RATE){
 const value=Number(frames);
 if(!Number.isFinite(value)||!Number.isFinite(sampleRate)||sampleRate<=0)return Number.NaN;
 const ms=(value*1000)/sampleRate;
 return ms===0?0:ms;
}
export function formatDbInput(linear){
 const value=Number(linear);
 if(!Number.isFinite(value)||value<0)return '';
 if(value===0)return MUTE_DB_TOKEN;
 const rounded=Math.round(linearToDb(value)*100)/100;
 return String(rounded===0?0:rounded);
}
export function formatMsInput(frames,sampleRate=DSP_SAMPLE_RATE){
 const value=Number(frames);
 if(!Number.isFinite(value))return '';
 const rounded=Math.round(framesToMs(value,sampleRate)*1000)/1000;
 return String(rounded===0?0:rounded);
}
export function formatDelayInput(frames,unit){
 if(unit==='frames')return String(Math.round(frames));
 if(unit==='ms')return formatMsInput(frames);
 // Both distances use the same tenth-of-a-millimetre resolution. Round
 // once before converting units so that 72 frames reads 0.5145 m / 51.45 cm.
 const tenthsMm=Math.round(frames*DELAY_UNITS.m*10000/DSP_SAMPLE_RATE);
 return String(tenthsMm/(unit==='m'?10000:100));
}
export function isMuteDbText(text){
 const normalized=String(text??'').trim().toLowerCase().replace(/^−/,'-').replace(/\s*db$/,'').trim();
 return normalized==='-inf'||normalized==='-infinity'||normalized==='-∞';
}
export function parseGainInput(text,unit='db'){
 const trimmed=String(text??'').trim();
 if(trimmed==='')throw Error(t('model.error.emptyNumber'));
 if(unit==='db'){
  if(isMuteDbText(trimmed))return 0;
  let db;
  try{db=numeric(trimmed);}catch{throw Error(t('model.error.invalidDb'));}
  if(db>MAX_GAIN_DB)throw Error(t('model.error.gainOutOfRange'));
  if(db===MAX_GAIN_DB)return MAX_LINEAR_GAIN;
  const linear=dbToLinear(db);
  if(!Number.isFinite(linear)||linear<=MIN_LINEAR_GAIN)throw Error(t('model.error.gainOutOfRange'));
  return linear;
 }
 const linear=numeric(trimmed,false);
 if(linear<MIN_LINEAR_GAIN||linear>MAX_LINEAR_GAIN)throw Error(t('model.error.gainOutOfRange'));
 return linear===0?0:linear;
}
export function parseDelayInput(text,unit='ms',sampleRate=DSP_SAMPLE_RATE){
 const trimmed=String(text??'').trim();
 if(trimmed==='')throw Error(t('model.error.emptyNumber'));
 if(unit!=='frames'){
  const value=numeric(trimmed);
  if(!Object.hasOwn(DELAY_UNITS,unit)||!Number.isFinite(sampleRate)||sampleRate<=0||
     value<0||value>MAX_DELAY_FRAMES*DELAY_UNITS[unit]/sampleRate)throw Error(t('model.error.delayOutOfRange'));
  return Math.round(value*sampleRate/DELAY_UNITS[unit]);
 }
 const frames=numeric(trimmed,true);
 if(frames<MIN_DELAY_FRAMES||frames>MAX_DELAY_FRAMES)throw Error(t('model.error.delayOutOfRange'));
 return frames===0?0:frames;
}
export function numeric(text,integer=false){
 const token=String(text??'').trim().replaceAll('−','-');
 if(token==='')throw Error(t('model.error.emptyNumber'));
 const invalid=integer?'model.error.invalidInteger':'model.error.invalidNumber';
 if(!/^[+-]?(?:\d+(?:\.\d+)?|\.\d+)(?:[eE][+-]?\d+)?$/.test(token))throw Error(t(invalid));
 const rawNumber=Number(token);
 if(integer&&Number.isFinite(rawNumber)&&!Number.isInteger(rawNumber))throw Error(t(invalid));
 const number=checkedNumber(token);
 if(integer&&!Number.isSafeInteger(number))throw Error(t(invalid));
 return number===0?0:number;
}
export function finish(value,{preserveInactive=false}={}){
 if(value.sourcePolicy==='unified'&&value.pcmCapture)delete value.pcmCapture.inputEndpointId;
 if(value.outputBackend!=='aoip'&&!value.aoip?.interfaceIp&&!value.aoip?.masterIp&&!value.aoip?.mac)value.aoip=null;
 if(value.pcmCapture?.enabled===false){
  if(value.pcmCapture.routeToOutput)value.pcmCapture.routeToOutput=false;
  if(value.wasapiUpmix?.enabled)value.wasapiUpmix.enabled=false;
  if(value.browserIdentity?.enabled)value.browserIdentity.enabled=false;
  if(value.pcmCapture.browserIdentity?.enabled)value.pcmCapture.browserIdentity.enabled=false;
 }
 if(value.wasapiUpmix?.cpuFallbackDll==='')value.wasapiUpmix.cpuFallbackDll=null;
 if(value.renderer==='binaural'){
  value.mode=null;
  if(value.binaural)for(const key of ['sofaFile','brirFile'])if(value.binaural[key]==='')value.binaural[key]=null;
  if(!preserveInactive){delete value.positionMapping;delete value.roarCustomLayout;}
 }else if(value.renderer==='lira'){value.mode=null;if(!preserveInactive){delete value.positionMapping;delete value.roarCustomLayout;}}else value.mode='olr';
 if(!preserveInactive&&value.channelOrder!=='custom'&&value.routing)delete value.routing.sourceChannelIndices;
 if(!preserveInactive&&value.outputBackend!=='wasapi'&&value.renderer!=='binaural')delete value.preservedOutputLayout;
 if(value.roarCustomLayout?.measurementFile==='')value.roarCustomLayout.measurementFile=null;
 if(value.outputProcessing?.eq&&typeof value.outputProcessing.eq==='object'){
  const eq=value.outputProcessing.eq;
  const cleanedChannels={};
  if(eq.channelBands&&typeof eq.channelBands==='object'){
   for(const [ch,list] of Object.entries(eq.channelBands)){
    if(Array.isArray(list)&&list.length>0)cleanedChannels[ch]=list;
   }
  }
  eq.channelBands=cleanedChannels;
  eq.globalBands=Array.isArray(eq.globalBands)?eq.globalBands:[];
 }
 if(value.outputProcessing?.convolution&&typeof value.outputProcessing.convolution==='object'){
  const conv=value.outputProcessing.convolution;
  conv.globalFile=typeof conv.globalFile==='string'&&conv.globalFile.trim()?conv.globalFile.trim():null;
  const cleanedFiles={};
  if(conv.channelFiles&&typeof conv.channelFiles==='object'){
   for(const [ch,filePath] of Object.entries(conv.channelFiles)){
    if(typeof filePath==='string'&&filePath.trim())cleanedFiles[ch]=filePath.trim();
   }
  }
  conv.channelFiles=cleanedFiles;
 }
 return value;
}

// Migrate only on an explicit layout choice; never silently reshape raw JSON.
export function migrateLayout(value,oldId,newId){
 const channels=id=>id==='2.0'?['L','R']:layoutFor(id).channels;
 const old=channels(oldId),next=channels(newId);
 const indices=value.channelOrder==='custom'?(value.routing?.sourceChannelIndices??old.map((_,i)=>i)):value.channelOrder==='dvs-speakers'?orders['dvs-speakers']:old.map((_,i)=>i);
 const devices=new Map(indices.map((source,slot)=>[old[source],value.routing?.physicalChannels?.[slot]??slot]));
 const used=new Set(next.filter(c=>devices.has(c)).map(c=>devices.get(c)));let available=0;
 const physical=next.map(c=>{if(devices.has(c))return devices.get(c);while(used.has(available))available++;used.add(available);return available++;});
 const trims=value.outputProcessing?.trim??old.map(()=>1),delays=value.outputProcessing?.delayFrames??old.map(()=>0);
 const mutes=value.outputProcessing?.mute??old.map(()=>false),inverts=value.outputProcessing?.invert??old.map(()=>false);
 value.outputProcessing??={};
 value.outputProcessing.trim=next.map(c=>old.includes(c)?trims[old.indexOf(c)]:1);
 value.outputProcessing.delayFrames=next.map(c=>old.includes(c)?delays[old.indexOf(c)]:0);
 value.outputProcessing.mute=next.map(c=>old.includes(c)?Boolean(mutes[old.indexOf(c)]):false);
 value.outputProcessing.invert=next.map(c=>old.includes(c)?Boolean(inverts[old.indexOf(c)]):false);
 value.outputLayout=newId;value.channelOrder='olr';value.routing={physicalChannels:physical};return value;
}

function canonicalize(value){
 if(Array.isArray(value))return value.map(canonicalize);
 if(value&&typeof value==='object'){
  const sorted={};
  for(const key of Object.keys(value).sort()){
   if(value[key]!==undefined)sorted[key]=canonicalize(value[key]);
  }
  return sorted;
 }
 return value;
}

function normalizedPlayback(config){
 const copy=finish(prepare(config,'playback'));
 // The form renders omitted paths as empty strings. Both select the
 // scheduler's install defaults, but any explicit module change is structural.
 if(copy.bridgeDll==='')delete copy.bridgeDll;
 if(copy.asioDll==='')delete copy.asioDll;
 if(copy.wasapi?.dllPath==='')delete copy.wasapi.dllPath;
 return copy;
}

// Keep a gain-only write as small as the loaded document. Materializing the
// form's implicit speaker map, limiter or EQ would change the native request.
export function preserveStereoGainEdit(saved,next){
 if(saved?.pcmCapture?.enabled!==true||next?.pcmCapture?.enabled!==true)return next;
 const gain=next.pcmCapture.stereoGainDb;
 if(gain===undefined)return next;
 const edited=structuredClone(saved);
 edited.pcmCapture.stereoGainDb=validateStereoGainDb(gain);
 const comparable=config=>JSON.stringify(canonicalize(normalizedPlayback(config)));
 return comparable(edited)===comparable(next)?edited:next;
}

export function stripLiveDspFields(config){
 const copy=normalizedPlayback(config);
 delete copy.master;
 if(copy.pcmCapture){
  delete copy.pcmCapture.stereoGainDb;
  // Missing and explicit true are the same default. A real policy change
  // changes the capture stream classifier and needs a new session.
  if(copy.pcmCapture.allowPaddedStereo===true)delete copy.pcmCapture.allowPaddedStereo;
  if(Object.keys(copy.pcmCapture).length===0)delete copy.pcmCapture;
 }
 if(copy.outputProcessing){
  delete copy.outputProcessing.bypass;
  delete copy.outputProcessing.trim;
  delete copy.outputProcessing.delayFrames;
  delete copy.outputProcessing.mute;
  delete copy.outputProcessing.invert;
  delete copy.outputProcessing.limiter;
  delete copy.outputProcessing.eq;
  delete copy.outputProcessing.convolution;
  // HpTF files and policy are staged by the running binaural renderer and can
  // be applied without restarting the session.
  delete copy.outputProcessing.headphoneCalibration;
  if(Object.keys(copy.outputProcessing).length===0)delete copy.outputProcessing;
 }
 if(copy.binaural){
  // Files are staged together by the native renderer. Only changing the
  // tracker transport or decoder needs a new headphone session.
  const {headTracking,enabled,decoder}=copy.binaural;
  copy.binaural={headTracking:{...HEAD_TRACKING_DEFAULTS,...headTracking},enabled,decoder};
 }
 if(copy.lsac){
  delete copy.lsac.gain;
  delete copy.lsac.limiter;
  delete copy.lsac.trim;
  delete copy.lsac.delayFrames;
  delete copy.lsac.mute;
  delete copy.lsac.invert;
 }
 return canonicalize(copy);
}

export function hasStructuralChanges(savedConfig,nextConfig){
 if(!savedConfig||!nextConfig)return false;
 return JSON.stringify(stripLiveDspFields(savedConfig))!==JSON.stringify(stripLiveDspFields(nextConfig));
}
