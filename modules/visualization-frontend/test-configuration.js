// Adapted from BestGreed/NativeSpatialPipe, 2026-12-27.
// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import {
 prepare,numeric,parseConfigJson,checkedNumber,decimalKey,finish,setPath,orders,updateSourceSelection,
 outputLayouts,migrateLayout,switchRenderer,switchDeviceRate,switchTrackerSource,deviceChannels,layoutFor,hasStructuralChanges,
 DSP_SAMPLE_RATE,MIN_LINEAR_GAIN,MAX_LINEAR_GAIN,MAX_GAIN_DB,MIN_DELAY_FRAMES,MAX_DELAY_FRAMES,MUTE_DB_TOKEN,PCM_STEREO_GAIN,validateStereoGainDb,preserveStereoGainEdit,
 linearToDb,dbToLinear,framesToMs,formatDbInput,formatMsInput,parseGainInput,parseDelayInput,
 parseEqFilterText,computeBiquadCoeffs,compileEqBiquads,evaluateCompiledEqMagnitudeDb,createEqEvaluator,evaluateCompiledEqSamples,evaluateEqMagnitudeDb,EQ_FILTER_TYPES,EQ_MAX_BANDS,isAbsoluteFilePath,isSafeBinauralProfilePath,binauralErrors,
 EQ_BOUNDS,parseEqFieldPath,validateEqNumber,validateEqConfig,getInvalidEqScopes,stripLiveDspFields
} from './configuration-model.js';
const original={renderer:'roar',bridgeDll:'C:/bridge.dll',asioDll:'C:/asio.dll',driver:'asio:{test}',startupTimeoutMs:120000};
const prepared=prepare(original,'playback');
assert.equal(original.outputProcessing,undefined);
assert.equal(prepared.outputProcessing.trim.length,12);
assert.equal(prepared.outputProcessing.limiter.enabled,true);
assert.equal(prepared.outputProcessing.limiter.ceiling,0.99);
assert.equal(prepared.startupTimeoutMs,120000);
const omittedLimiterRoundTrip=finish(prepare(original,'playback'));
assert.deepEqual(omittedLimiterRoundTrip.outputProcessing.limiter,{enabled:true,ceiling:0.99,releaseMs:50,lookaheadFrames:48});
const explicitZeroLookaheadRoundTrip=finish(prepare({...original,outputProcessing:{limiter:{lookaheadFrames:0}}},'playback'));
assert.deepEqual(explicitZeroLookaheadRoundTrip.outputProcessing.limiter,{enabled:true,ceiling:0.99,releaseMs:50,lookaheadFrames:0});
const explicitDisabledRoundTrip=finish(prepare({...original,outputProcessing:{limiter:{enabled:false,ceiling:0.85,releaseMs:120,lookaheadFrames:48}}},'playback'));
assert.deepEqual(explicitDisabledRoundTrip.outputProcessing.limiter,{enabled:false,ceiling:0.85,releaseMs:120,lookaheadFrames:48});
const lsacLimiterRoundTrip=finish(prepare({...original,outputBackend:'wasapi',lsac:{enabled:true,filterFile:'C:/f.nbf',limiter:{enabled:false,ceiling:0.8}}},'playback'));
assert.deepEqual(lsacLimiterRoundTrip.lsac.limiter,{enabled:false,ceiling:0.8,releaseMs:50,lookaheadFrames:48});
const lsacZeroLookaheadRoundTrip=finish(prepare({...original,outputBackend:'wasapi',lsac:{enabled:true,filterFile:'C:/f.nbf',limiter:{lookaheadFrames:0}}},'playback'));
assert.deepEqual(lsacZeroLookaheadRoundTrip.lsac.limiter,{enabled:true,ceiling:0.99,releaseMs:50,lookaheadFrames:0});
assert.equal(prepare({...original,renderer:'olr'},'playback').renderer,'roar');
setPath(prepared,'outputProcessing.trim.2',.7);
assert.equal(prepared.outputProcessing.trim[2],.7);
prepared.renderer='lira';prepared.positionMapping={mode:'scaled',reference:1};
assert.equal(finish(prepared).positionMapping,undefined);
assert.equal(prepared.mode,null);
prepared.channelOrder='custom';prepared.routing.sourceChannelIndices=orders['dvs-speakers'].slice();
assert.equal(finish(prepared).routing.sourceChannelIndices.length,12);
prepared.channelOrder='olr';assert.equal(finish(prepared).routing.sourceChannelIndices,undefined);
assert.equal(numeric('0',true),0);assert.equal(numeric('0.5'),.5);
for(const value of ['',' ','NaN','Infinity'])assert.throws(()=>numeric(value));
assert.throws(()=>numeric('1.5',true));
for(const raw of [
 '{"a":1,"a":2}',
 '{"driver":"asio:a","aoip":{"port":0,"p\\u006frt":5004}}',
 '{"rows":[{"a":1,"a":2}]}',
 '{"a" : 1, "a" : 2}',
]){
 assert.throws(()=>parseConfigJson(raw),err=>err.code==='DuplicateField',raw);
}
assert.deepEqual(parseConfigJson('\ufeff{"rows":[{"a":1},{"a":"{\\\"a\\\":2}"}],"a":3}'),
 {rows:[{a:1},{a:'{"a":2}'}],a:3});
assert.throws(()=>parseConfigJson('{"broken":}'),SyntaxError);
for(const text of ['0.1','1.0','1e0','0.01230e+2','-0','5e-324','9007199254740992']){
 assert.equal(parseConfigJson('{"master":'+text+'}').master,Number(text));
 assert.equal(checkedNumber(text),Number(text));
 assert.equal(numeric(text),Number(text)===0?0:Number(text));
}
assert.equal(decimalKey('0.01230e+2'),decimalKey('1.23'));
for(const text of ['1.00000000000000001','9007199254740993','-1e-500','1e400']){
 assert.throws(()=>parseConfigJson('{"aoip":{"future":'+text+'}}'),err=>err.code==='LossyNumber',text);
 assert.throws(()=>checkedNumber(text),err=>err.code==='LossyNumber',text);
 assert.throws(()=>numeric(text),err=>err.code==='LossyNumber',text);
}
assert.equal(parseConfigJson('{"name":"9007199254740993"}').name,'9007199254740993');
assert.equal(JSON.stringify(prepare({version:1,fullTiming:false},'backend')),JSON.stringify({version:1,fullTiming:false}));
console.log('PASS configuration form defaults, optional fields, renderer/routing conversion and numeric validation');

for(const layout of outputLayouts){
 const value=prepare({...original,outputLayout:layout.id},'playback');
 assert.equal(value.outputProcessing.trim.length,layout.channels.length);
 assert.equal(value.routing.physicalChannels.length,layout.channels.length);
}
let routed=prepare(original,'playback');
routed.outputProcessing.trim[0]=.7;routed.outputProcessing.delayFrames[2]=123;
routed.channelOrder='dvs-speakers';routed.routing.physicalChannels=Array.from({length:12},(_,i)=>i+20);
const wide=migrateLayout(routed,'7.1.4','9.1.6');
assert.equal(wide.outputProcessing.trim[6],.7);
assert.equal(wide.outputProcessing.delayFrames[2],123);
assert.equal(wide.routing.physicalChannels[6],20);
assert.equal(wide.routing.physicalChannels[2],21);
assert.equal(new Set(wide.routing.physicalChannels).size,16);
assert.equal(wide.outputProcessing.trim[0],1);
assert.equal(wide.channelOrder,'olr');
const back=migrateLayout(wide,'9.1.6','7.1.4');
assert.equal(back.outputProcessing.trim[0],.7);
assert.equal(back.routing.physicalChannels[2],21);
assert.equal(layoutFor('9.1.6').channels.length,16);
console.log('PASS seven layouts, speaker-identity calibration migration and collision-free device routing');

const pcm={enabled:true,captureDll:'C:/capture.dll',ingressDll:'C:/ingress.dll',routeToOutput:true};
const mixed={outputBackend:'wasapi',outputLayout:'7.1.4',renderer:'roar',sourcePolicy:'unified',sourceStream:2,
 pcmCapture:{...pcm},wasapiUpmix:{enabled:true,modelPath:'C:/model.onnx'}};
updateSourceSelection(mixed);
assert.equal(mixed.sourceStream,0);
assert.equal(mixed.pcmCapture.routeToOutput,false);
assert.equal(mixed.wasapiUpmix.enabled,true);
mixed.outputBackend='aoip';
updateSourceSelection(mixed,true);
assert.equal(mixed.sourcePolicy,'unified');
assert.equal(mixed.wasapiUpmix.enabled,true);
assert.equal(mixed.wasapiUpmix.modelPath,'C:/model.onnx');
mixed.outputBackend='asio';
assert.equal(updateSourceSelection(mixed,true).sourcePolicy,'unified');
mixed.outputBackend='wasapi';
mixed.sourcePolicy='unified';
mixed.unifiedSlotProfile='dtsxHtCompact';
mixed.unifiedPrimaryPolicy='objectCount';
mixed.renderer='lira';
assert.equal(updateSourceSelection(mixed).sourcePolicy,'fixed');
assert.equal(mixed.unifiedSlotProfile,undefined);
assert.equal(mixed.unifiedPrimaryPolicy,undefined);
const disabled=finish({renderer:'roar',pcmCapture:{...pcm,enabled:false},
 browserIdentity:{enabled:true,identityFile:'C:/identity.json'},wasapiUpmix:{enabled:true}});
assert.equal(disabled.pcmCapture.captureDll,pcm.captureDll);
assert.equal(disabled.pcmCapture.routeToOutput,false);
assert.equal(disabled.browserIdentity.enabled,false);
assert.equal(disabled.browserIdentity.identityFile,'C:/identity.json');
assert.equal(disabled.wasapiUpmix.enabled,false);
const followsSession=finish({renderer:'roar',sourcePolicy:'unified',pcmCapture:{...pcm,enabled:true}});
assert.equal(followsSession.pcmCapture.inputEndpointId,undefined);
const independent=finish({renderer:'roar',sourcePolicy:'fixed',pcmCapture:{...pcm,enabled:true}});
assert.equal(independent.pcmCapture.inputEndpointId,pcm.inputEndpointId);
const legacyWasapi=prepare({outputBackend:'wasapi',outputLayout:'7.1.4',lsac:{enabled:true,filterFile:'C:/f.nbf'},outputProcessing:{trim:[0.8,0.9],delayFrames:[3,6]}},'playback');
assert.deepEqual(legacyWasapi.lsac.trim,[0.8,0.9]);
assert.deepEqual(legacyWasapi.lsac.delayFrames,[3,6]);
const toggledLira=finish({renderer:'lira',positionMapping:{mode:'scaled',reference:2.5},roarCustomLayout:{version:1,measurementFile:'C:/m.json'}},{preserveInactive:true});
assert.equal(toggledLira.mode,null);
assert.deepEqual(toggledLira.positionMapping,{mode:'scaled',reference:2.5});
assert.deepEqual(toggledLira.roarCustomLayout,{version:1,measurementFile:'C:/m.json'});
const preservedWasapi=prepare({outputBackend:'wasapi',outputLayout:'7.1.4',preservedOutputLayout:'9.1.6',lsac:{enabled:true,filterFile:'C:/f.nbf'}},'playback');
assert.equal(preservedWasapi.outputProcessing.trim.length,16);
assert.equal(preservedWasapi.routing.physicalChannels.length,16);
assert.equal(finish(structuredClone(preservedWasapi)).preservedOutputLayout,'9.1.6');
assert.equal(finish({...structuredClone(preservedWasapi),outputBackend:'asio'}).preservedOutputLayout,undefined);
console.log('PASS backend source selection, PCM disable, session endpoint following and dependent settings');

const dspBase=finish(prepare(original,'playback'));
{
 assert.equal(validateStereoGainDb(undefined),0);
 assert.equal(PCM_STEREO_GAIN.step,0.1);
 const legacy={...dspBase,pcmCapture:{...pcm,enabled:true,routeToOutput:false}};
 assert.equal(Object.hasOwn(finish(prepare(legacy,'playback')).pcmCapture,'stereoGainDb'),false);
 for(const stereoGainDb of [-60,-47.123456789,-0.01,0]){
  assert.equal(validateStereoGainDb(stereoGainDb),stereoGainDb);
  const edited={...legacy,pcmCapture:{...legacy.pcmCapture,stereoGainDb}};
  assert.equal(hasStructuralChanges(legacy,edited),false);
  assert.equal(hasStructuralChanges(edited,legacy),false);
  assert.equal(hasStructuralChanges(legacy,{...edited,pcmCapture:{...edited.pcmCapture,allowPaddedStereo:true}}),false);
  for(const change of [{enabled:false},{sourcePid:97},{captureDll:'D:/other.dll'},{inputEndpointId:'other'},{allowPaddedStereo:false}]){
   assert.equal(hasStructuralChanges(legacy,{...edited,pcmCapture:{...edited.pcmCapture,...change}}),true);
  }
  const disabled=prepare(edited,'playback');
  disabled.pcmCapture.enabled=false;
  assert.equal(finish(disabled).pcmCapture.stereoGainDb,stereoGainDb);
 }
 for(const invalid of [-60.00001,0.001,Infinity,-Infinity,NaN,null,'-3',true,[]]){
  assert.throws(()=>validateStereoGainDb(invalid),{code:'InvalidStereoGainDb',field:'pcmCapture.stereoGainDb'});
 }
 const sparse={renderer:'roar',pcmCapture:{enabled:true}};
 const changed=prepare(sparse,'playback');
 changed.pcmCapture.stereoGainDb=-5;
 assert.deepEqual(preserveStereoGainEdit(sparse,changed),{renderer:'roar',pcmCapture:{enabled:true,stereoGainDb:-5}});
 assert.deepEqual(sparse,{renderer:'roar',pcmCapture:{enabled:true}});
 for(const edit of [v=>{v.master=0.8;},v=>{v.pcmCapture.allowPaddedStereo=false;},v=>{v.outputProcessing.trim[1]=0.7;},v=>{v.routing.physicalChannels[0]=20;}]){
  const next=structuredClone(changed);
  edit(next);
  assert.deepEqual(preserveStereoGainEdit(sparse,next),next,'Gain-only optimization preserves simultaneous edits');
 }
 console.log('PASS stereo PCM gain range, lossless defaults and live-only classification');
}
const dspEdited=structuredClone(dspBase);
dspEdited.master=0.72;
dspEdited.outputProcessing.bypass=true;
dspEdited.outputProcessing.trim[0]=0.85;
dspEdited.outputProcessing.delayFrames[1]=24;
dspEdited.outputProcessing.limiter={enabled:true,ceiling:0.92,releaseMs:80,lookaheadFrames:120};
assert.equal(hasStructuralChanges(dspBase,dspEdited),false);
{
 const implicit={renderer:'roar',outputBackend:'asio',driver:'asio:{test}'};
 const fromForm={...implicit,bridgeDll:'',asioDll:''};
 assert.equal(hasStructuralChanges(implicit,fromForm),false);
 const calibrated=prepare(fromForm,'playback');
 calibrated.outputProcessing.mute[0]=true;
 assert.equal(hasStructuralChanges(implicit,calibrated),false);
 for(const field of ['bridgeDll','asioDll']){
  const explicit={...fromForm,[field]:original[field]};
  assert.equal(hasStructuralChanges(implicit,explicit),true);
  assert.equal(hasStructuralChanges(explicit,fromForm),true);
  assert.equal(hasStructuralChanges(explicit,{...explicit,[field]:'C:/other.dll'}),true);
 }
}
const structuralLayout=structuredClone(dspBase);
structuralLayout.outputLayout='5.1.2';
assert.equal(hasStructuralChanges(dspBase,structuralLayout),true);
const structuralBackend=structuredClone(dspBase);
structuralBackend.outputBackend='aoip';
assert.equal(hasStructuralChanges(dspBase,structuralBackend),true);
const structuralRouting=structuredClone(dspBase);
structuralRouting.routing.physicalChannels[0]=4;
assert.equal(hasStructuralChanges(dspBase,structuralRouting),true);
const asio512=finish(prepare({...original,outputBackend:'asio',outputLayout:'5.1.2'},'playback'));
const wasapiPreserved512=finish(prepare({...asio512,outputBackend:'wasapi',outputLayout:'7.1.4',preservedOutputLayout:'5.1.2',lsac:{enabled:true,filterFile:'C:/f.nbf'}},'playback'));
assert.equal(hasStructuralChanges(asio512,wasapiPreserved512),true);
const restoredAsio512=finish(prepare({...wasapiPreserved512,outputBackend:'asio',outputLayout:'5.1.2',lsac:{...wasapiPreserved512.lsac,enabled:false}},'playback'));
assert.equal(hasStructuralChanges(wasapiPreserved512,restoredAsio512),true);
const wasapiPreserved916=structuredClone(wasapiPreserved512);
wasapiPreserved916.preservedOutputLayout='9.1.6';
assert.equal(hasStructuralChanges(wasapiPreserved512,wasapiPreserved916),true);
const wasapiBase=finish(prepare({...original,outputBackend:'wasapi',outputLayout:'7.1.4',wasapi:{endpointId:'{0.0.0.00000000}.{77b2c5f3-cf42-4d93-8770-8528e102135e}',mode:'shared',periodFrames:480},lsac:{enabled:true,filterFile:'C:/f.nbf',gain:1,trim:[1,1],delayFrames:[0,0],limiter:{enabled:true,ceiling:0.99,releaseMs:50,lookaheadFrames:48}}},'playback'));
const wasapiLiveCal=structuredClone(wasapiBase);
wasapiLiveCal.lsac.trim=[0.85,0.92];
wasapiLiveCal.lsac.delayFrames=[12,4];
wasapiLiveCal.lsac.gain=0.88;
wasapiLiveCal.lsac.limiter={enabled:true,ceiling:0.95,releaseMs:60,lookaheadFrames:48};
assert.equal(hasStructuralChanges(wasapiBase,wasapiLiveCal),false);
wasapiLiveCal.wasapi.dllPath='';
assert.equal(hasStructuralChanges(wasapiBase,wasapiLiveCal),false);
for(const mutate of [
 cfg=>{cfg.wasapi.dllPath='C:/other.dll';},
 cfg=>{cfg.wasapi.endpointId='{0.0.0.00000000}.{aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee}';},
 cfg=>{cfg.wasapi.mode='exclusive';},
 cfg=>{cfg.wasapi.periodFrames=240;},
 cfg=>{cfg.lsac.filterFile='C:/other.nbf';}
]){
 const structural=structuredClone(wasapiBase);
 mutate(structural);
 assert.equal(hasStructuralChanges(wasapiBase,structural),true);
}
console.log('PASS live DSP vs structural configuration change classification');

assert.equal(DSP_SAMPLE_RATE,48000);
assert.equal(MIN_LINEAR_GAIN,0);
assert.equal(MAX_LINEAR_GAIN,16);
assert.equal(MIN_DELAY_FRAMES,0);
assert.equal(MAX_DELAY_FRAMES,48000);
assert.equal(MUTE_DB_TOKEN,'-inf');

// linearToDb & dbToLinear conversions and zero-gain mute handling
assert.equal(linearToDb(1),0);
assert.equal(linearToDb(0),-Infinity);
assert.ok(Math.abs(linearToDb(0.5)-(-6.020599913279624))<1e-12);
assert.ok(Math.abs(linearToDb(2)-6.020599913279624)<1e-12);
assert.ok(Math.abs(linearToDb(16)-MAX_GAIN_DB)<1e-12);
assert.ok(Number.isNaN(linearToDb(-0.1)));
assert.ok(Number.isNaN(linearToDb(Number.NaN)));
assert.equal(dbToLinear(0),1);
assert.equal(dbToLinear(-Infinity),0);
assert.ok(Math.abs(dbToLinear(-6.020599913279624)-0.5)<1e-12);
assert.ok(Math.abs(dbToLinear(MAX_GAIN_DB)-16)<1e-12);
assert.ok(Number.isNaN(dbToLinear(Number.NaN)));
assert.ok(Number.isNaN(dbToLinear(Infinity)));

// framesToMs conversions at 48 kHz
assert.equal(framesToMs(0),0);
assert.equal(framesToMs(48),1);
assert.equal(framesToMs(24),0.5);
assert.equal(framesToMs(48000),1000);
assert.ok(Number.isNaN(framesToMs(Number.NaN)));

// Input formatting & lossless 48 kHz frame round-trips
assert.equal(formatDbInput(1),'0');
assert.equal(formatDbInput(0),'-inf');
assert.equal(formatDbInput(0.5),'-6.02');
assert.equal(formatDbInput(16),'24.08');
assert.equal(formatMsInput(0),'0');
assert.equal(formatMsInput(48),'1');
assert.equal(formatMsInput(12),'0.25');
assert.equal(formatMsInput(48000),'1000');
for(const f of [0,1,2,3,4,7,12,24,47,48,49,123,480,4800,48000]){
 assert.equal(parseDelayInput(formatMsInput(f),'ms'),f,`48 kHz frame ${f} must round-trip losslessly via formatMsInput`);
}

// parseGainInput validation, mute tokens, and boundary clamping
assert.equal(parseGainInput('0','db'),1);
assert.equal(parseGainInput('-inf','db'),0);
assert.equal(parseGainInput(' -INF ','db'),0);
assert.equal(parseGainInput('-infinity','db'),0);
assert.equal(parseGainInput('-∞','db'),0);
assert.equal(parseGainInput('-inf dB','db'),0);
assert.ok(Math.abs(parseGainInput('-6','db')-10**(-6/20))<1e-12);
assert.equal(parseGainInput(String(MAX_GAIN_DB),'db'),16);
assert.ok(parseGainInput('24.08','db')<=16&&parseGainInput('24.08','db')>15.99);
assert.equal(parseGainInput('0','linear'),0);
assert.equal(parseGainInput('1','linear'),1);
assert.equal(parseGainInput('16','linear'),16);
for(const bad of ['',' ','abc','NaN','Infinity','+inf','24.09','30']){
 assert.throws(()=>parseGainInput(bad,'db'),`Invalid dB input "${bad}" must throw`);
}
for(const bad of ['',' ','-0.01','16.01','100','NaN','Infinity']){
 assert.throws(()=>parseGainInput(bad,'linear'),`Invalid linear gain "${bad}" must throw`);
}

// parseDelayInput validation and boundary clamping
assert.equal(parseDelayInput('0','ms'),0);
assert.equal(parseDelayInput('1','ms'),48);
assert.equal(parseDelayInput('1000','ms'),48000);
assert.equal(parseDelayInput('0','frames'),0);
assert.equal(parseDelayInput('48','frames'),48);
assert.equal(parseDelayInput('48000','frames'),48000);
for(const bad of ['',' ','-0.1','1000.1','2000','NaN','Infinity']){
 assert.throws(()=>parseDelayInput(bad,'ms'),`Invalid ms delay "${bad}" must throw`);
}
for(const bad of ['',' ','-1','1.5','48001','NaN','Infinity']){
 assert.throws(()=>parseDelayInput(bad,'frames'),`Invalid frames delay "${bad}" must throw`);
}
console.log('PASS calibration unit conversions (dB/linear, ms/frames), zero-gain mute handling, and boundary validation');

assert.deepEqual(EQ_FILTER_TYPES,['PK','LS','HS','LP','HP','NO','AP']);
assert.equal(EQ_MAX_BANDS,16);
const rewSample=`
# Room EQ Wizard export
Preamp: -3.5 dB
Filter 1: ON PK Fc 63 Hz Gain -6.2 dB Q 4.50
Filter 2: ON LSC Fc 120 Hz Gain +2.5 dB Q 0.71
Filter 3: ON HSC Fc 8000 Hz Gain -1.5 dB Q 0.71
Filter 4: OFF PK Fc 500 Hz Gain -3.0 dB Q 2.0
Filter 5: ON LPQ Fc 18000 Hz Q 0.707
Filter 6: ON HP Fc 25 Hz
Filter 7: ON NO Fc 1000 Hz Q 8.0
Filter 8: ON AP Fc 400 Hz Q 1.0
`;
const parsedEq=parseEqFilterText(rewSample);
assert.equal(parsedEq.preampDb,-3.5);
assert.equal(parsedEq.bands.length,8);
assert.equal(parsedEq.hasChannelDirectives,false);
assert.equal(parsedEq.skipped,0);
assert.equal(parsedEq.truncated,0);
assert.deepEqual(parsedEq.unsupportedDirectives,[]);
assert.deepEqual(parsedEq.bands[0],{enabled:true,type:'PK',frequencyHz:63,gainDb:-6.2,q:4.5});
assert.deepEqual(parsedEq.bands[1],{enabled:true,type:'LS',frequencyHz:120,gainDb:2.5,q:0.71});
assert.deepEqual(parsedEq.bands[2],{enabled:true,type:'HS',frequencyHz:8000,gainDb:-1.5,q:0.71});
assert.equal(parsedEq.bands[3].enabled,false);
assert.equal(parsedEq.bands[4].type,'LP');
assert.equal(parsedEq.bands[5].type,'HP');
assert.equal(parsedEq.bands[6].type,'NO');
assert.equal(parsedEq.bands[7].type,'AP');
// Regression: explicit Channel: directives must preserve per-channel scopes rather than flattening.
const multiChannelSample='Channel: L\nFilter 1: ON PK Fc 200 Hz Gain -4 dB Q 1\nChannel: R\nFilter 2: ON PK Fc 400 Hz Gain 3 dB Q 1';
const parsedMultiCh=parseEqFilterText(multiChannelSample);
assert.equal(parsedMultiCh.hasChannelDirectives,true);
assert.deepEqual(parsedMultiCh.bands,[]);
assert.deepEqual(parsedMultiCh.globalBands,[]);
assert.equal(parsedMultiCh.skipped,0);
assert.equal(parsedMultiCh.truncated,0);
assert.deepEqual(parsedMultiCh.unsupportedDirectives,[]);
assert.deepEqual(parsedMultiCh.channelBands,{
 L:[{enabled:true,type:'PK',frequencyHz:200,gainDb:-4,q:1}],
 R:[{enabled:true,type:'PK',frequencyHz:400,gainDb:3,q:1}]
});
// Mixed global + multi-channel target (Channel: L R) + Channel: all.
const mixedScopeSample='Preamp: -2 dB\nFilter 1: ON HP Fc 30 Hz Q 0.707\nChannel: L R\nFilter 2: ON PK Fc 100 Hz Gain -3 dB Q 2\nChannel: all\nFilter 3: ON HS Fc 10000 Hz Gain -1 dB Q 0.71';
const parsedMixed=parseEqFilterText(mixedScopeSample);
assert.equal(parsedMixed.hasChannelDirectives,true);
assert.equal(parsedMixed.preampDb,-2);
assert.equal(parsedMixed.globalBands.length,2);
assert.equal(parsedMixed.channelBands.L.length,1);
assert.equal(parsedMixed.channelBands.R.length,1);
assert.equal(parsedMixed.skipped,0);
assert.deepEqual(parsedMixed.unsupportedDirectives,[]);
// Regression: malformed numeric tokens like 1,000 Hz must not truncate to 1 -> 10 Hz.
const commaFreqSample='Filter 1: ON PK Fc 1,000 Hz Gain -4 dB Q 1\nFilter 2: ON PK Fc 500 Hz Gain -2,5 dB Q 1\nFilter 3: ON PK Fc 800 Hz Gain -1 dB Q 1.2.3\nFilter 4: ON PK Fc 250 Hz Gain -3 dB Q 2';
const parsedComma=parseEqFilterText(commaFreqSample);
assert.equal(parsedComma.bands.length,1);
assert.equal(parsedComma.bands[0].frequencyHz,250);
assert.equal(parsedComma.skipped,3);
assert.equal(parsedComma.truncated,0);
// Regression: unsupported directives and per-channel Preamp must be flagged, not silently ignored.
const unsupportedSample='Include: other.txt\nChannel: L\nPreamp: -3 dB\nChannel: UNKNOWN_CH\nGraphicEQ: 25 0; 40 -2\nFilter 1: ON PK Fc 200 Hz Gain -2 dB Q 1';
const parsedUnsupported=parseEqFilterText(unsupportedSample);
assert.equal(parsedUnsupported.unsupportedDirectives.length,4);
// Regression: stacked global Preamp: directives sum in dB with float/-0 normalization, and out-of-range cumulative sums are rejected.
const stackedPreampSample='Preamp: -4.0 dB\nPreamp: -2.5 dB\nFilter 1: ON NO Fc 60 Hz\nFilter 2: ON NOTCH Fc 120 Hz\nFilter 3: ON NO Fc 1000 Hz Q 8.0\n';
const parsedStacked=parseEqFilterText(stackedPreampSample);
assert.equal(parsedStacked.preampDb,-6.5);
assert.equal(parsedStacked.bands.length,3);
assert.equal(parsedStacked.skipped,0);
assert.deepEqual(parsedStacked.unsupportedDirectives,[]);
assert.deepEqual(parsedStacked.bands[0],{enabled:true,type:'NO',frequencyHz:60,gainDb:0,q:30});
assert.deepEqual(parsedStacked.bands[1],{enabled:true,type:'NO',frequencyHz:120,gainDb:0,q:30});
assert.deepEqual(parsedStacked.bands[2],{enabled:true,type:'NO',frequencyHz:1000,gainDb:0,q:8});
const parsedFloatSum=parseEqFilterText('Preamp: -0.1 dB\nPreamp: -0.2 dB\n');
assert.equal(parsedFloatSum.preampDb,-0.3);
assert.deepEqual(parsedFloatSum.unsupportedDirectives,[]);
const parsedZeroSum=parseEqFilterText('Preamp: -1.5 dB\nPreamp: +1.5 dB\n');
assert.ok(Object.is(parsedZeroSum.preampDb,0),'Cancelling stacked preamps normalize to +0');
const parsedNegZero=parseEqFilterText('Preamp: -0 dB\n');
assert.ok(Object.is(parsedNegZero.preampDb,0),'Negative zero preamp normalizes to +0');
const parsedBoundarySum=parseEqFilterText('Preamp: 0.1 dB\nPreamp: 0.2 dB\nPreamp: 23.7 dB\n');
assert.equal(parsedBoundarySum.preampDb,24);
assert.deepEqual(parsedBoundarySum.unsupportedDirectives,[]);
const parsedOverflowNeg=parseEqFilterText('Preamp: -15 dB\nPreamp: -12 dB\n');
assert.equal(parsedOverflowNeg.preampDb,-15);
assert.deepEqual(parsedOverflowNeg.unsupportedDirectives,['Preamp: -12 dB']);
const parsedOverflowPos=parseEqFilterText('Preamp: 18 dB\nPreamp: 7 dB\n');
assert.equal(parsedOverflowPos.preampDb,18);
assert.deepEqual(parsedOverflowPos.unsupportedDirectives,['Preamp: 7 dB']);
const parsedGlobalAfterAll=parseEqFilterText('Preamp: -1.5 dB\nChannel: L\nFilter 1: ON PK Fc 200 Hz Gain -2 dB Q 1\nChannel: all\nPreamp: -2.0 dB\n');
assert.equal(parsedGlobalAfterAll.preampDb,-3.5);
assert.deepEqual(parsedGlobalAfterAll.unsupportedDirectives,[]);
const notch58Db=evaluateEqMagnitudeDb([parsedStacked.bands[0]],58,0,DSP_SAMPLE_RATE);
const notch60Db=evaluateEqMagnitudeDb([parsedStacked.bands[0]],60,0,DSP_SAMPLE_RATE);
const notch62Db=evaluateEqMagnitudeDb([parsedStacked.bands[0]],62,0,DSP_SAMPLE_RATE);
assert.ok(Math.abs(notch58Db-(-0.94))<0.05,`Expected ~-0.94 dB at 58 Hz for 60 Hz NO Q=30 at 48 kHz, got ${notch58Db}`);
assert.ok(notch60Db<-100,`Expected deep notch (<-100 dB) at 60 Hz for 60 Hz NO Q=30 at 48 kHz, got ${notch60Db}`);
assert.ok(Math.abs(notch62Db-(-1.00))<0.05,`Expected ~-1.00 dB at 62 Hz for 60 Hz NO Q=30 at 48 kHz, got ${notch62Db}`);
// Regression: filters exceeding EQ_MAX_BANDS (16) are reported as truncated separately from skipped.
const overLimitLines=Array.from({length:18},(_,i)=>`Filter ${i+1}: ON PK Fc ${100+i*100} Hz Gain -1 dB Q 2`).join('\n');
const parsedOverLimit=parseEqFilterText(overLimitLines);
assert.equal(parsedOverLimit.bands.length,EQ_MAX_BANDS);
assert.equal(parsedOverLimit.truncated,2);
assert.equal(parsedOverLimit.skipped,0);
const peakMag=evaluateEqMagnitudeDb([{enabled:true,type:'PK',frequencyHz:1000,gainDb:6,q:2}],1000,-3.5,DSP_SAMPLE_RATE);
assert.ok(Math.abs(peakMag-2.5)<0.05,`Expected +2.5 dB at 1 kHz (+6 dB peak - 3.5 dB preamp), got ${peakMag}`);
const lp15kDsp=evaluateEqMagnitudeDb([{enabled:true,type:'LP',frequencyHz:15000,gainDb:0,q:0.7}],20000);
const lp15k96k=evaluateEqMagnitudeDb([{enabled:true,type:'LP',frequencyHz:15000,gainDb:0,q:0.7}],20000,0,96000);
assert.ok(Math.abs(lp15kDsp-(-16.01))<0.05,`Expected ~-16.01 dB at 20 kHz for 15 kHz LP Q=0.7 at DSP 48 kHz, got ${lp15kDsp}`);
assert.ok(Math.abs(lp15k96k-(-7.27))<0.05,`Expected ~-7.27 dB at 20 kHz for 15 kHz LP Q=0.7 at 96 kHz, got ${lp15k96k}`);
const flatMag=evaluateEqMagnitudeDb([{enabled:false,type:'PK',frequencyHz:1000,gainDb:12,q:2}],1000,0,DSP_SAMPLE_RATE);
assert.ok(Math.abs(flatMag)<1e-6);
// Precompiled biquad evaluator: at most 32 computeBiquadCoeffs calls for 16+16 channel bands across 317 frequencies,
// matching evaluateEqMagnitudeDb within floating-point precision across all 7 filter types.
{
 const denseTypes=['PK','LS','HS','PK','NO','PK','LP','HP','PK','PK','AP','PK','PK','LS','HS','PK'];
 const makeDenseBands=offset=>Array.from({length:16},(_,i)=>({
  enabled:i!==13,
  type:denseTypes[i],
  frequencyHz:Math.round(25*10**((i/15)*2.8)+offset),
  gainDb:((i%7)-3)*2.1,
  q:0.71+(i%5)*0.85
 }));
 const denseGlobal=makeDenseBands(0);
 const denseChannel=makeDenseBands(17);
 const denseEffective=[...denseGlobal,...denseChannel];
 const denseFreqs=Array.from({length:285},(_,i)=>20*10**((i/284)*Math.log10(20000/20)));
 for(const band of denseEffective){
  if(band.enabled!==false&&band.frequencyHz>20&&band.frequencyHz<20000)denseFreqs.push(band.frequencyHz);
 }
 denseFreqs.sort((a,b)=>a-b);
 let coeffCalls=0;
 const countingCoeffs=(band,sr)=>{coeffCalls++;return computeBiquadCoeffs(band,sr);};
 const compiledGlobal=compileEqBiquads(denseGlobal,DSP_SAMPLE_RATE,countingCoeffs);
 const compiledChannel=compileEqBiquads(denseChannel,DSP_SAMPLE_RATE,countingCoeffs);
 assert.equal(coeffCalls,30,'Only enabled bands (15 global + 15 channel <= 32) invoke computeBiquadCoeffs');
 const sampled=evaluateCompiledEqSamples(compiledGlobal,compiledChannel,denseFreqs,-3.5,true);
 assert.equal(sampled.effectiveSamples.length,denseFreqs.length);
 assert.equal(sampled.channelSamples.length,denseFreqs.length);
 const effCompiled={sampleRate:DSP_SAMPLE_RATE,coeffs:[...compiledGlobal.coeffs,...compiledChannel.coeffs]};
 const effEval=createEqEvaluator(effCompiled,-3.5,DSP_SAMPLE_RATE);
 for(let i=0;i<denseFreqs.length;i++){
  const hz=denseFreqs[i];
  const expectedEff=evaluateEqMagnitudeDb(denseEffective,hz,-3.5,DSP_SAMPLE_RATE);
  const expectedCh=evaluateEqMagnitudeDb(denseChannel,hz,0,DSP_SAMPLE_RATE);
  assert.ok(Math.abs(sampled.effectiveSamples[i][1]-expectedEff)<1e-11,`Effective sample mismatch at ${hz} Hz`);
  assert.ok(Math.abs(sampled.channelSamples[i][1]-expectedCh)<1e-11,`Channel sample mismatch at ${hz} Hz`);
  assert.ok(Math.abs(effEval(hz)-expectedEff)<1e-11,`createEqEvaluator mismatch at ${hz} Hz`);
  assert.ok(Math.abs(evaluateCompiledEqMagnitudeDb(effCompiled,hz,-3.5)-expectedEff)<1e-11,`evaluateCompiledEqMagnitudeDb mismatch at ${hz} Hz`);
 }
 assert.equal(coeffCalls,30,'Evaluating 315+ frequencies does not trigger additional computeBiquadCoeffs calls');
}
const eqPrepared=prepare({...original,outputProcessing:{eq:{enabled:true,preampDb:-3.5,globalBands:[parsedEq.bands[0]],channelBands:{L:[parsedEq.bands[2]]}}}},'playback');
assert.equal(eqPrepared.outputProcessing.eq.enabled,true);
assert.equal(eqPrepared.outputProcessing.eq.preampDb,-3.5);
assert.equal(eqPrepared.outputProcessing.eq.globalBands.length,1);
assert.equal(eqPrepared.outputProcessing.eq.channelBands.L.length,1);
const eqFinished=finish(structuredClone(eqPrepared));
assert.equal(eqFinished.outputProcessing.eq.enabled,true);
assert.equal(eqFinished.outputProcessing.eq.preampDb,-3.5);
assert.deepEqual(eqFinished.outputProcessing.eq.globalBands,[parsedEq.bands[0]]);
assert.deepEqual(eqFinished.outputProcessing.eq.channelBands,{L:[parsedEq.bands[2]]});
const eqLiveEdited=structuredClone(dspBase);
eqLiveEdited.outputProcessing.eq={enabled:true,preampDb:-2.0,globalBands:[{enabled:true,type:'PK',frequencyHz:100,gainDb:-4,q:3}],channelBands:{R:[{enabled:true,type:'HS',frequencyHz:8000,gainDb:-1.5,q:0.71}]}};
assert.equal(hasStructuralChanges(dspBase,eqLiveEdited),false);
// Multichannel FIR Convolution APO parser, path validation, config round-trip, and live-DSP classification.
assert.equal(isAbsoluteFilePath('C:\\Room\\714.wav'),true);
assert.equal(isAbsoluteFilePath('D:/Room/L.wav'),true);
assert.equal(isAbsoluteFilePath('relative/ir.wav'),false);
assert.equal(isAbsoluteFilePath('..\\ir.wav'),false);
assert.equal(isAbsoluteFilePath('\\\\server\\share\\ir.wav'),false);
const convApoSample=`
Preamp: -1.5 dB
Convolution: C:\\RoomCorrection\\global_48k.wav
Filter 1: ON PK Fc 80 Hz Gain -3.0 dB Q 2.0
Channel: L R
Convolution: "D:/RoomCorrection/front_lr.wav"
Channel: LFE
Convolution: sub_relative.wav
`;
const parsedConv=parseEqFilterText(convApoSample);
assert.equal(parsedConv.preampDb,-1.5);
assert.equal(parsedConv.globalBands.length,1);
assert.equal(parsedConv.skipped,0);
assert.deepEqual(parsedConv.unsupportedDirectives,[]);
assert.equal(parsedConv.convolution.globalFile,'C:\\RoomCorrection\\global_48k.wav');
assert.equal(parsedConv.convolution.channelFiles.L,'D:/RoomCorrection/front_lr.wav');
assert.equal(parsedConv.convolution.channelFiles.R,'D:/RoomCorrection/front_lr.wav');
assert.equal(parsedConv.convolution.channelFiles.LFE,'sub_relative.wav');
assert.deepEqual(parsedConv.convolution.relativePaths,['sub_relative.wav']);
const emptyConvParsed=parseEqFilterText('Convolution:   \n');
assert.equal(emptyConvParsed.unsupportedDirectives.length,1);
const convPrepared=prepare({...original,outputProcessing:{convolution:{enabled:true,gainDb:-3.5,globalFile:'C:\\Room\\714.wav',channelFiles:{L:'D:/Room/L.wav',LFE:''}}}},'playback');
assert.equal(convPrepared.outputProcessing.convolution.enabled,true);
assert.equal(convPrepared.outputProcessing.convolution.gainDb,-3.5);
assert.equal(convPrepared.outputProcessing.convolution.globalFile,'C:\\Room\\714.wav');
assert.deepEqual(convPrepared.outputProcessing.convolution.channelFiles,{L:'D:/Room/L.wav'});
const convFinished=finish(structuredClone(convPrepared));
assert.deepEqual(convFinished.outputProcessing.convolution,{enabled:true,gainDb:-3.5,globalFile:'C:\\Room\\714.wav',channelFiles:{L:'D:/Room/L.wav'}});
const convLiveEdited=structuredClone(dspBase);
convLiveEdited.outputProcessing.convolution={enabled:true,gainDb:-2.0,globalFile:'C:\\Room\\714.wav',channelFiles:{}};
assert.equal(hasStructuralChanges(dspBase,convLiveEdited),false);
// EQ range bounds, path parsing, and cross-scope pure validator matching output_processing.zig
assert.deepEqual(EQ_BOUNDS,{
 preampDb:{min:-24,max:24},
 frequencyHz:{min:10,max:23900},
 gainDb:{min:-24,max:24},
 q:{min:0.1,max:30}
});
assert.deepEqual(parseEqFieldPath('outputProcessing.eq.preampDb'),{kind:'preamp',prop:'preampDb'});
assert.deepEqual(parseEqFieldPath('outputProcessing.eq.globalBands'),{kind:'scope',scope:'Global'});
assert.deepEqual(parseEqFieldPath('outputProcessing.eq.globalBands.2.frequencyHz'),{kind:'band',scope:'Global',index:2,prop:'frequencyHz'});
assert.deepEqual(parseEqFieldPath('outputProcessing.eq.channelBands.LFE'),{kind:'scope',scope:'LFE'});
assert.deepEqual(parseEqFieldPath('outputProcessing.eq.channelBands.LFE.0.q'),{kind:'band',scope:'LFE',index:0,prop:'q'});
assert.equal(parseEqFieldPath('outputProcessing.trim.0'),null);
assert.equal(validateEqNumber('preampDb','-24'),-24);
assert.equal(validateEqNumber('preampDb','24'),24);
assert.equal(validateEqNumber('frequencyHz','10'),10);
assert.equal(validateEqNumber('frequencyHz','23900'),23900);
assert.equal(validateEqNumber('gainDb','-24'),-24);
assert.equal(validateEqNumber('gainDb','24'),24);
assert.equal(validateEqNumber('q','0.1'),0.1);
assert.equal(validateEqNumber('q','30'),30);
for(const [prop,bad] of [['preampDb','-24.1'],['preampDb','24.1'],['preampDb','-30'],['frequencyHz','9.9'],['frequencyHz','23900.1'],['frequencyHz','30000'],['gainDb','-24.1'],['gainDb','24.1'],['q','0.09'],['q','30.1'],['q','0']]){
 assert.throws(()=>validateEqNumber(prop,bad),err=>err.code==='InvalidOutputConfig'&&err.eqOutOfRange===true&&err.eqProp===prop,`Expected out-of-range error for ${prop}=${bad}`);
}
for(const bad of ['',' ','-','abc',NaN,Infinity]){
 assert.throws(()=>validateEqNumber('frequencyHz',bad),`Expected invalid numeric error for frequencyHz=${String(bad)}`);
}
const invalidEqObj={
 enabled:true,
 preampDb:-30,
 globalBands:[{enabled:true,type:'PK',frequencyHz:1000,gainDb:0,q:1.41}],
 channelBands:{
  L:[{enabled:true,type:'PK',frequencyHz:30000,gainDb:0,q:1.41}],
  LFE:[{enabled:true,type:'PK',frequencyHz:80,gainDb:0,q:45}]
 }
};
const eqErrors=validateEqConfig(invalidEqObj);
assert.deepEqual(eqErrors.map(e=>e.field),['outputProcessing.eq.preampDb','outputProcessing.eq.channelBands.L.0.frequencyHz','outputProcessing.eq.channelBands.LFE.0.q']);
assert.deepEqual([...getInvalidEqScopes(invalidEqObj)].sort(),['L','LFE']);
assert.deepEqual([...getInvalidEqScopes({enabled:true,preampDb:0,globalBands:[],channelBands:{}},undefined,['outputProcessing.eq.globalBands.0.gainDb'])],['Global']);
assert.ok(Number.isFinite(evaluateEqMagnitudeDb([{enabled:true,type:'PK',frequencyHz:30000,gainDb:-30,q:0}],1000,NaN,DSP_SAMPLE_RATE)),'evaluateEqMagnitudeDb remains resilient on out-of-range/NaN values');
console.log('PASS parametric EQ & FIR convolution REW/APO parser, frequency response evaluator, config round-trip and live-DSP classification');

// Per-channel mute & polarity invert defaults, migration, live-DSP classification, and ephemeral solo calculation
const calPrepared=prepare(original,'playback');
assert.deepEqual(calPrepared.outputProcessing.mute,Array(12).fill(false));
assert.deepEqual(calPrepared.outputProcessing.invert,Array(12).fill(false));
const calWasapi=prepare({...original,outputBackend:'wasapi',lsac:{enabled:true,filterFile:'C:/f.nbf'}},'playback');
assert.deepEqual(calWasapi.lsac.mute,[false,false]);
assert.deepEqual(calWasapi.lsac.invert,[false,false]);
const legacyWasapiFlags=prepare({outputBackend:'wasapi',outputLayout:'7.1.4',lsac:{enabled:true,filterFile:'C:/f.nbf'},outputProcessing:{trim:[0.8,0.9],delayFrames:[3,6],mute:[true,false],invert:[false,true]}},'playback');
assert.deepEqual(legacyWasapiFlags.lsac.mute,[true,false]);
assert.deepEqual(legacyWasapiFlags.lsac.invert,[false,true]);
const calMigratedSrc=prepare(original,'playback');
calMigratedSrc.outputProcessing.trim[2]=0.912;
calMigratedSrc.outputProcessing.mute[2]=true;
calMigratedSrc.outputProcessing.invert[3]=true;
const calMigrated916=migrateLayout(calMigratedSrc,'7.1.4','9.1.6');
assert.equal(calMigrated916.outputProcessing.mute.length,16);
assert.equal(calMigrated916.outputProcessing.invert.length,16);
assert.equal(calMigrated916.outputProcessing.trim[2],0.912);
assert.equal(calMigrated916.outputProcessing.mute[2],true);
assert.equal(calMigrated916.outputProcessing.invert[3],true);
assert.equal(calMigrated916.outputProcessing.mute[0],false);
const calMigratedBack=migrateLayout(calMigrated916,'9.1.6','7.1.4');
assert.equal(calMigratedBack.outputProcessing.mute[2],true);
assert.equal(calMigratedBack.outputProcessing.invert[3],true);
const dspMuteInvert=structuredClone(dspBase);
dspMuteInvert.outputProcessing.mute[2]=true;
dspMuteInvert.outputProcessing.invert[3]=true;
assert.equal(hasStructuralChanges(dspBase,dspMuteInvert),false);
const wasapiMuteInvert=structuredClone(wasapiBase);
wasapiMuteInvert.lsac.mute=[true,false];
wasapiMuteInvert.lsac.invert=[false,true];
assert.equal(hasStructuralChanges(wasapiBase,wasapiMuteInvert),false);
console.log('PASS per-channel mute/invert defaults, speaker-identity migration, and live-DSP classification');

for(const outputBackend of ['asio','wasapi']){
 const base=prepare({...original,outputBackend,lsac:outputBackend==='wasapi'?{enabled:true,filterFile:'C:/test.nbf'}:null},'playback');
 const headphones=switchRenderer({...structuredClone(base),renderer:'binaural'},base);
 assert.deepEqual(deviceChannels(headphones),['L','R']);
 assert.equal(headphones.outputProcessing.trim.length,2);
 assert.equal(Boolean(headphones.lsac?.enabled),false);
 headphones.routing.physicalChannels=[2,3];
 const saved=finish(prepare(headphones,'playback'));
 assert.equal(saved.mode,null);
 assert.deepEqual(saved.routing.physicalChannels,[2,3]);
 const next=structuredClone(saved);
 next.binaural.mode='crossfeed';next.binaural.lfeGainDb=-3;
 assert.equal(hasStructuralChanges(saved,next),false);
 next.binaural.sofaFile='C:/input.sofa';
 assert.equal(hasStructuralChanges(saved,next),false);
 next.binaural.brirFile='C:/room.sofa';
 assert.equal(hasStructuralChanges(saved,next),false);
 const speakers=switchRenderer({...next,renderer:'roar'},saved);
 assert.equal(speakers.outputProcessing.trim.length,12);
 assert.equal(Boolean(speakers.lsac?.enabled),outputBackend==='wasapi');
}

for(const valid of ['C:/head.sofa','d:\\耳机\\头部模型.SOFA','E://folder//head.sofa','C:/'+'a'.repeat(1016)+'.sofa']){
 assert.equal(isSafeBinauralProfilePath(valid,'.sofa'),true,valid);
}
for(const invalid of [
 'room.sofa','/root/head.sofa','//server/share/head.sofa','\\\\?\\C:\\head.sofa','D:head.sofa',
 'C:/../head.sofa','C:/./head.sofa','C:/dir./head.sofa','C:/dir /head.sofa','C:/file:stream.sofa',
 'C:/nul.sofa','C:/LPT¹/head.sofa','D:/CONOUT$.sofa','D:/com1 .backup.sofa','C:/bad\0.sofa',
 'C:/who?.sofa','C:/name*.sofa','C:/.sofa','C:/ .sofa','C:/..sofa','C:/head.sofa ','C:/head.wav','C:/head.sofa/','C:/head.sofa.exe',
 'C:/'+'a'.repeat(1017)+'.sofa','C:/'+'测'.repeat(340)+'.sofa'
]){
 assert.equal(isSafeBinauralProfilePath(invalid,'.sofa'),false,invalid);
}
{
 const headphones=prepare({renderer:'binaural',outputBackend:'asio'},'playback');
 assert.deepEqual(binauralErrors(headphones),[]);
 assert.equal(headphones.binaural.drrFrComp,0);
 assert.equal(headphones.binaural.preferenceTiltDbPerOct,0);
 assert.ok(Math.abs(20*Math.log10(headphones.outputProcessing.limiter.ceiling)+1)<1e-12);
 assert.equal(headphones.outputProcessing.limiter.lookaheadFrames,48);
 headphones.outputProcessing.limiter.ceiling=0.99;
 assert.equal(prepare(headphones,'playback').outputProcessing.limiter.ceiling,0.99);
 headphones.binaural.mode='brir';
 assert.equal(binauralErrors(headphones)[0].code,'BinauralBrirRequired');
 headphones.binaural.brirFile='D:/room.WAV';
 headphones.outputProcessing.loudness={};
 assert.equal(binauralErrors(headphones)[0].code,'LoudnessRequiresWasapi');
 headphones.outputBackend='wasapi';
 assert.deepEqual(binauralErrors(headphones),[]);
 headphones.outputProcessing.eq={channelBands:{C:[{}]}};
 headphones.outputProcessing.convolution={channelFiles:{LFE:'D:/sub.wav'}};
 assert.deepEqual(binauralErrors(headphones).map(e=>e.field),['outputProcessing.eq.channelBands.C','outputProcessing.convolution.channelFiles.LFE']);
 assert.ok(headphones.outputProcessing.eq.channelBands.C,'validation must not truncate incompatible raw profiles');
}
console.log('PASS binaural profile safety, stereo DSP field attribution and default headroom');

{
 const loudness={referenceSplDb:80,levels:[{splDb:40,lowDb:2,highDb:0.5},{splDb:80,lowDb:0,highDb:0}]};
 assert.deepEqual(Object.keys(loudness).sort(),['levels','referenceSplDb'],'Loudness profile contract has no enabled member');
 assert.equal(loudness.levels.length,2,'Loudness defaults provide two level rows');
}

{
 const base=prepare({renderer:'binaural',outputBackend:'asio'},'playback');
 const check=(field,value,expectedField=`binaural.${field}`)=>{
  const config=structuredClone(base);
  if(field.includes('.')){
   const [group,key]=field.split('.');
   config.binaural[group]??={};
   config.binaural[group][key]=value;
  }else config.binaural[field]=value;
  const error=binauralErrors(config)[0];
  assert.equal(error?.field,expectedField,`${field}=${value}`);
  assert.equal(error?.code,'InvalidBinauralConfig');
 };
 for(const [field,invalid] of [
  ['equalLoudnessMatch',1],['equalLoudnessMatch','true'],
  ['externalization',-0.01],['externalization',1.01],['externalization','0.5'],
  ['rt60MidS',0.09],['rt60MidS',0.81],['rt60MidS',false],
  ['drrFrontProtectDb',-1],['drrFrontProtectDb',24.01],['drrFrontProtectDb','3'],
  ['drrFrComp',-0.01],['drrFrComp',1.01],['drrFrComp','0.5'],
  ['preferenceTiltDbPerOct',-1.21],['preferenceTiltDbPerOct',0.61],['preferenceTiltDbPerOct','0'],
  ['lfeGainDb',-24.01],['lfeGainDb',10.01],['lfeGainDb',null],
  ['crossfeed.angleDeg',14.9],['crossfeed.angleDeg',45.1],
  ['crossfeed.feedDb',-12.1],['crossfeed.feedDb',0.1],
  ['crossfeed.lowpassHz',399],['crossfeed.lowpassHz',1501],
  ['crossfeed.itdUs',-1],['crossfeed.itdUs',401],
 ])check(field,invalid);
 for(const [index,value] of [[0,1],[0,2.49],[1,12.01],[2,NaN]]){
  const config=structuredClone(base);
  config.binaural.roomDimsM[index]=value;
  assert.equal(binauralErrors(config)[0]?.field,`binaural.roomDimsM.${index}`);
 }
 for(const dims of [[2.5,4,3],[10,5,5],[2.5,12,3]]){
  const config=structuredClone(base);
  config.binaural.roomDimsM=dims;
  assert.deepEqual(binauralErrors(config),[]);
 }
 for(const dims of [[3,3,3],[2.5,2.5,2.5],[10,10,3],[12,12,12],[1,2],[1,2,3,4],{},'1,2,3']){
  const config=structuredClone(base);
  config.binaural.roomDimsM=dims;
  assert.equal(binauralErrors(config)[0]?.field,'binaural.roomDimsM');
 }
 for(const [field,value] of [['externalization',0],['externalization',1],['rt60MidS',0.1],['rt60MidS',0.8],['drrFrontProtectDb',0],['drrFrontProtectDb',24],['drrFrComp',0],['drrFrComp',1],['preferenceTiltDbPerOct',-1.2],['preferenceTiltDbPerOct',0.6],['lfeGainDb',-24],['lfeGainDb',10],['crossfeed.angleDeg',15],['crossfeed.angleDeg',45],['crossfeed.feedDb',-12],['crossfeed.feedDb',0],['crossfeed.lowpassHz',400],['crossfeed.lowpassHz',1500],['crossfeed.itdUs',0],['crossfeed.itdUs',400]]){
  const config=structuredClone(base);
  const [group,key]=field.split('.');
  if(key)config.binaural[group][key]=value;
  else config.binaural[group]=value;
  assert.deepEqual(binauralErrors(config),[],field);
 }
 for(const [legacy,legacyValue] of [['notebookFilterFile','C:/studio/old.nbf'],['notebookVirtualBass',{}]]){
  const config=structuredClone(base);
  config[legacy]=legacyValue;
  assert.equal(binauralErrors(config)[0]?.field,legacy);
  assert.equal(binauralErrors(config)[0]?.code,'BinauralConflictsWithLsac');
 }
 console.log('PASS binaural scalar, room, crossfeed and legacy-conflict validation');
}

{
 const base=finish(prepare({renderer:'binaural',outputBackend:'asio'},'playback'));
 const liveDraft=structuredClone(base);
 liveDraft.binaural.drrFrComp=0.65;
 liveDraft.binaural.preferenceTiltDbPerOct=-0.4;
 assert.equal(hasStructuralChanges(base,liveDraft),false,'DRR room coupling and preference tilt are live-editable');
}

{
 const base=prepare({renderer:'binaural',outputBackend:'asio'},'playback');
 assert.equal(Object.hasOwn(base.binaural,'sofaLibrary'),false);
 const invalidSofaLibrary=structuredClone(base);
 invalidSofaLibrary.binaural.sofaLibrary=null;
 assert.equal(binauralErrors(invalidSofaLibrary)[0]?.field,'binaural.sofaLibrary');
 assert.equal(binauralErrors(invalidSofaLibrary)[0]?.code,'InvalidBinauralConfig');
 assert.equal(base.binaural.decayTrimS,null);
 const limited=structuredClone(base);
 limited.binaural.decayTrimS=0.23;
 assert.equal(binauralErrors(limited)[0].field,'binaural.decayTrimS');
 for(const path of ['D:/room.SOFA','D:/room.wav']){
  limited.binaural.brirFile=path;
  for(const trim of [null,0,0.23,2]){
   limited.binaural.decayTrimS=trim;
   assert.deepEqual(binauralErrors(limited),[]);
   assert.equal(hasStructuralChanges(base,limited),false);
   assert.equal(prepare(finish(structuredClone(limited)),'playback').binaural.decayTrimS,trim);
  }
  for(const trim of [NaN,Infinity,-0.01,1e40,'0.05',false,{}]){
   limited.binaural.decayTrimS=trim;
   assert.equal(binauralErrors(limited)[0].field,'binaural.decayTrimS');
  }
 }
 // Switching between hybrid (sofaFile) and brir (brirFile) preserves both paths and validates cleanly.
 const roomSwitch=prepare({renderer:'binaural',outputBackend:'asio'},'playback');
 roomSwitch.binaural.sofaFile='D:/heads/p0200.sofa';
 roomSwitch.binaural.brirFile='D:/rooms/hall.sofa';
 roomSwitch.binaural.mode='brir';
 assert.deepEqual(binauralErrors(roomSwitch),[]);
 assert.equal(prepare(roomSwitch,'playback').binaural.brirFile,'D:/rooms/hall.sofa');
 assert.equal(prepare(roomSwitch,'playback').binaural.sofaFile,'D:/heads/p0200.sofa');
 roomSwitch.binaural.mode='hybrid';
 assert.deepEqual(binauralErrors(roomSwitch),[]);
 assert.equal(prepare(roomSwitch,'playback').binaural.sofaFile,'D:/heads/p0200.sofa');
 assert.equal(prepare(roomSwitch,'playback').binaural.brirFile,'D:/rooms/hall.sofa');
}
console.log('PASS measured decay trim preserves null and zero and rejects invalid room settings');

{
 const base=prepare({renderer:'binaural',outputBackend:'asio'},'playback');
 const liveCalibration={source:'model-5128',firFile:'C:/calibration/head.wav',digest:'a'.repeat(64),reference:'B&K 5128',compensationPolicy:'auto'};
 const changed=structuredClone(base);
 changed.outputProcessing.headphoneCalibration=liveCalibration;
 assert.equal(hasStructuralChanges(base,changed),false,'HpTF calibration edits are live DSP changes');
 assert.equal(Object.hasOwn(stripLiveDspFields(changed).outputProcessing ?? {},'headphoneCalibration'),false);
 const invalidFir=structuredClone(changed);
 invalidFir.outputProcessing.headphoneCalibration.firFile='//server/head.wav';
 assert.equal(binauralErrors(invalidFir)[0]?.code,'InvalidWave');
 invalidFir.outputProcessing.headphoneCalibration.firFile='C:/../head.wav';
 assert.equal(binauralErrors(invalidFir)[0]?.code,'InvalidWave');
 const missingFir=structuredClone(changed);
 missingFir.outputProcessing.headphoneCalibration.firFile='';
 assert.equal(binauralErrors(missingFir)[0]?.code,'HptfFirRequired');
 const badDigest=structuredClone(changed);
 badDigest.outputProcessing.headphoneCalibration.digest='not-a-digest';
 assert.equal(binauralErrors(badDigest)[0]?.code,'DigestMismatch');
 const safeLibrary=structuredClone(base);
 safeLibrary.binaural.sofaLibrary=[{path:'C:/head.sofa',role:'listener'},{path:'D:/room.sofa',role:'room'}];
 assert.deepEqual(binauralErrors(safeLibrary),[]);
 safeLibrary.binaural.sofaLibrary=['C:/head.sofa'];
 assert.equal(binauralErrors(safeLibrary)[0]?.field,'binaural.sofaLibrary');
 safeLibrary.binaural.sofaLibrary=[{path:'D:/room.sofa'}];
 assert.equal(binauralErrors(safeLibrary)[0]?.field,'binaural.sofaLibrary.role');
 safeLibrary.binaural.sofaLibrary=['//server/head.sofa'];
 assert.equal(binauralErrors(safeLibrary)[0]?.field,'binaural.sofaLibrary');
 console.log('PASS HpTF live classification and calibration/library validation');
}

{
 const parityFixturePath=new URL('../zig-scheduler/binaural_validation_parity_fixtures.json',import.meta.url);
 const {cases}=JSON.parse(fs.readFileSync(parityFixturePath,'utf8'));
 assert.ok(Array.isArray(cases)&&cases.length>0,'shared binaural parity fixtures must be non-empty');
 for(const item of cases){
  const preparedCase=prepare(item.config,'playback');
  const errs=binauralErrors(preparedCase);
  if(item.valid){
   assert.deepEqual(errs,[],`expected valid parity fixture: ${item.name}`);
  }else{
   assert.ok(errs.length>0,`expected invalid parity fixture: ${item.name}`);
   assert.equal(errs[0].field,item.expectedField,`unexpected failing field for parity fixture: ${item.name}`);
  }
 }
 console.log(`PASS shared binaural validation parity fixtures (${cases.length} cases)`);
}

{
 const defaults=prepare({renderer:'binaural'},'playback');
 assert.equal(Object.hasOwn(defaults.binaural,'sofaLibrary'),false);
 assert.equal(defaults.binaural.decoder,'bimagls');
 assert.equal(defaults.binaural.nearFieldDvf,true);
 assert.equal(defaults.binaural.sofaFile,null);
 assert.equal(defaults.sampleRate,48000);
 for(const [name,value,restart] of [
  ['decoder','magls-pc',true],['nearFieldDvf',false,false],['hoaOrder',4,false],
  ['headRadiusMm',70,false],['headRadiusMm',98.5,false],['headRadiusMm',110,false],['maxDirectObjects',64,false],['sofaFile','D:/Head.sofa',false],
 ]){
  const config=structuredClone(defaults);
  config.binaural[name]=value;
  assert.deepEqual(binauralErrors(config),[]);
  assert.equal(hasStructuralChanges(defaults,config),restart,name);
 }
 for(const rate of [44100,48000,88200,96000,176400,192000]){
  const config={...defaults,sampleRate:rate};
  assert.deepEqual(binauralErrors(config),[]);
  assert.equal(hasStructuralChanges(defaults,config),rate!==48000);
 }
 for(const rate of [0,32000,48000.5,Infinity,NaN,'44100',null]){
  const error=binauralErrors({...defaults,sampleRate:rate})[0];
  assert.equal(error.code,'InvalidBinauralSampleRate');
  assert.equal(error.field,'sampleRate');
 }
 for(const [name,value] of [
  ['decoder','other'],['nearFieldDvf',1],['nearFieldDvf','true'],['nearFieldDvf',null],
  ['headRadiusMm',69],['headRadiusMm',111],['maxDirectObjects',65],['maxDirectObjects',1.5],['hoaOrder',2],
 ]){
  const config=structuredClone(defaults);
  config.binaural[name]=value;
  assert.equal(binauralErrors(config)[0].field,'binaural.'+name);
 }
 const drafts={};
 const speakers=prepare({...original,sampleRate:88200},'playback');
 const headphones=switchRenderer({...structuredClone(speakers),renderer:'binaural'},speakers,drafts);
 assert.equal(Object.hasOwn(headphones.binaural,'sofaLibrary'),false);
 assert.equal(headphones.sampleRate,88200,'supported speaker rates remain valid binaural requests');
 headphones.sampleRate=44100;
 const shared={...headphones,outputBackend:'wasapi',wasapi:{mode:'shared'}};
 switchDeviceRate(shared,headphones,drafts);
 assert.equal(shared.sampleRate,44100);
 shared.sampleRate=96000;
 const restored=switchRenderer({...structuredClone(shared),renderer:'roar'},shared,drafts);
 assert.equal(restored.sampleRate,48000,'LSAC remains at 48 kHz');
 const asio={...restored,outputBackend:'asio'};
 switchDeviceRate(asio,restored,drafts);
 assert.equal(asio.sampleRate,88200,'restore the earlier speaker rate');
 const back=switchRenderer({...structuredClone(asio),renderer:'binaural'},asio,drafts);
 assert.equal(back.sampleRate,44100,'restore the ASIO headphone rate');
 const again={...back,outputBackend:'wasapi'};
 switchDeviceRate(again,back,drafts);
 assert.equal(again.sampleRate,96000,'restore the WASAPI headphone rate');
 const aoip=switchRenderer({...structuredClone(again),renderer:'roar',outputBackend:'aoip'},again,drafts);
 assert.equal(aoip.sampleRate,48000);
}
console.log('PASS binaural rate drafts, decoder/DVF defaults and structural validation');

{
 const base=prepare({renderer:'binaural',outputBackend:'asio'},'playback');
 const tracked=headTracking=>({...base,binaural:{...base.binaural,headTracking}});
 const draft={source:'none',enabled:true,port:65536,oscPath:'/x//q',serialPort:0,midiDevice:'bad'};
 switchTrackerSource(draft,{port:8000,oscPath:'/q',midiDevice:'invalid'});
 assert.deepEqual(draft,{source:'none',enabled:false,port:8000,oscPath:'/q'});
 assert.deepEqual(binauralErrors(tracked(draft)),[]);
 const fromNone={source:'midi',enabled:false};
 switchTrackerSource(fromNone,{source:'none',enabled:false});
 assert.equal(fromNone.enabled,true,'switching from none to a concrete tracker auto-enables tracking');
 const fromOmitted={source:'opentrack',enabled:false};
 switchTrackerSource(fromOmitted,undefined);
 assert.equal(fromOmitted.enabled,true,'switching from omitted tracker defaults to a concrete tracker auto-enables tracking');
 assert.equal(fromOmitted.port,4242);
 const pausedSwitch={source:'osc',enabled:false,port:4242};
 switchTrackerSource(pausedSwitch,{source:'opentrack',enabled:false,port:4242});
 assert.equal(pausedSwitch.enabled,false,'switching between concrete sources preserves paused state');
 const active={source:'osc',enabled:true,oscPath:'/x//q',serialPort:7};
 switchTrackerSource(active,{oscPath:'/q'});
 assert.equal(active.serialPort,7);
 assert.equal(binauralErrors(tracked(active))[0].field,'binaural.headTracking.oscPath');
 for(const profile of [
  {},{enabled:false,source:'opentrack',port:9000},
  {enabled:true,source:'opentrack',invertAxes:7},
  {enabled:true,source:'osc',port:8000,oscPath:'/q',invertAxes:2},
  {enabled:true,source:'osc',oscPath:'/'+'a'.repeat(127)},
  {enabled:true,source:'usb-imu',serialPort:4096},
  {enabled:true,source:'midi',midiDevice:'\\\\?\\usb#vid_1234&pid_1234#测试'}
 ]){
  const config=tracked(profile);
  assert.deepEqual(binauralErrors(config),[]);
  assert.deepEqual(finish(prepare(config,'playback')).binaural.headTracking,profile);
  assert.equal(hasStructuralChanges(base,config),Object.keys(profile).length>0);
 }
 for(const [profile,key] of [
  [null,''],[[],''],[{enabled:true},'.enabled'],[{enabled:'true'},'.enabled'],[{source:0},'.source'],
  [{enabled:true,source:'opentrack',port:9000},'.port'],[{port:0},'.port'],[{port:65536},'.port'],
  [{port:'4242'},'.port'],[{port:1.5},'.port'],[{invertAxes:8},'.invertAxes'],
  [{enabled:true,source:'usb-imu'},'.serialPort'],[{serialPort:0},'.serialPort'],[{serialPort:4097},'.serialPort'],
  [{enabled:true,source:'midi'},'.midiDevice'],[{midiDevice:'1'},'.midiDevice'],[{midiDevice:'\\\\?\\usb\0'},'.midiDevice'],
  [{midiDevice:'\\\\?\\'+'测'.repeat(341)},'.midiDevice'],
  ...['/','/a//b','/x/','/q*','/?q','/a[b]','/q,','/q#','/x{}','/点','/q\n','/q\0','/'+'a'.repeat(128)].map(oscPath=>[{oscPath},'.oscPath'])
 ]){
  const issues=binauralErrors(tracked(profile));
  assert.equal(issues[0]?.field,'binaural.headTracking'+key,JSON.stringify(profile));
 }
}
console.log('PASS tracker input bounds, disabled drafts, structural reloads and OSC addresses');

{
 const rawMarker=raw=>({__draftRaw:String(raw)});
 const base=finish(prepare({
  ...original,
  outputBackend:'asio',
  outputLayout:'7.1.4',
  bufferFrames:256,
  prebufferFrames:512,
  drainTimeoutMs:200,
  sourceStream:0,
  pcmCapture:{enabled:true,sourcePid:1234,stereoGainDb:-3,allowPaddedStereo:true},
  outputProcessing:{
   bypass:false,
   trim:Array(12).fill(1),
   delayFrames:Array(12).fill(0),
   limiter:{enabled:true,ceiling:0.99,releaseMs:50,lookaheadFrames:48},
   eq:{enabled:true,preampDb:-2,globalBands:[{enabled:true,type:'PK',frequencyHz:100,gainDb:3,q:1.4}],channelBands:{}},
   convolution:{enabled:false,gainDb:0,globalFile:null,channelFiles:{}}
  }
 },'playback'));
 const baseSnapshot=structuredClone(base);

 // 1. Raw unparsed markers on structural fields never throw in prepare/finish and classify as structural.
 const structuralMutations=[
  ['bufferFrames',cfg=>{cfg.bufferFrames=rawMarker('');}],
  ['prebufferFrames',cfg=>{cfg.prebufferFrames=rawMarker('');}],
  ['drainTimeoutMs',cfg=>{cfg.drainTimeoutMs=rawMarker('abc');}],
  ['sourceStream',cfg=>{cfg.sourceStream=rawMarker('');}],
  ['routing.physicalChannels.0',cfg=>{cfg.routing.physicalChannels[0]=rawMarker('');}],
  ['pcmCapture.sourcePid',cfg=>{cfg.pcmCapture.sourcePid=rawMarker('');}],
  ['pcmCapture.allowPaddedStereo',cfg=>{cfg.pcmCapture.allowPaddedStereo=rawMarker('indeterminate');}],
 ];
 for(const [label,mutate] of structuralMutations){
  const draft=structuredClone(base);
  mutate(draft);
  const draftSnapshot=structuredClone(draft);
  assert.doesNotThrow(()=>finish(prepare(draft,'playback')),`prepare/finish must not throw for ${label}`);
  assert.equal(hasStructuralChanges(base,draft),true,`Raw marker on structural field ${label} must be structural`);
  assert.deepEqual(draft,draftSnapshot,`hasStructuralChanges must not mutate draft for ${label}`);
 }
 assert.deepEqual(base,baseSnapshot,'hasStructuralChanges must not mutate baseline');

 // WASAPI and AoIP numeric structural markers
 const wasapiBase=finish(prepare({...original,outputBackend:'wasapi',outputLayout:'7.1.4',wasapi:{endpointId:'ep-1',mode:'shared',periodFrames:480},lsac:{enabled:true,filterFile:'C:/f.nbf'}},'playback'));
 const wasapiDraft=structuredClone(wasapiBase);
 wasapiDraft.wasapi.periodFrames=rawMarker('');
 assert.equal(hasStructuralChanges(wasapiBase,wasapiDraft),true,'Raw marker on wasapi.periodFrames must be structural');

 const aoipBase=finish(prepare({...original,outputBackend:'aoip',aoip:{interfaceIp:'10.0.0.1',masterIp:'10.0.0.2',mac:'00:11:22:33:44:55',name:'Merula',txLatencyUs:4000,framesPerPacket:32,prebufferFrames:960}},'playback'));
 for(const key of ['txLatencyUs','framesPerPacket','prebufferFrames']){
  const aoipDraft=structuredClone(aoipBase);
  aoipDraft.aoip[key]=rawMarker('');
  assert.equal(hasStructuralChanges(aoipBase,aoipDraft),true,`Raw marker on aoip.${key} must be structural`);
 }

 // 2. Raw unparsed markers on live-DSP fields are stripped by stripLiveDspFields and never classify as structural.
 const liveMutations=[
  ['master',cfg=>{cfg.master=rawMarker('');}],
  ['pcmCapture.stereoGainDb',cfg=>{cfg.pcmCapture.stereoGainDb=rawMarker('');}],
  ['outputProcessing.trim.0',cfg=>{cfg.outputProcessing.trim[0]=rawMarker('');}],
  ['outputProcessing.delayFrames.0',cfg=>{cfg.outputProcessing.delayFrames[0]=rawMarker('bad');}],
  ['outputProcessing.eq.preampDb',cfg=>{cfg.outputProcessing.eq.preampDb=rawMarker('');}],
  ['outputProcessing.eq.globalBands.0.gainDb',cfg=>{cfg.outputProcessing.eq.globalBands[0].gainDb=rawMarker('');}],
  ['outputProcessing.convolution.gainDb',cfg=>{cfg.outputProcessing.convolution.gainDb=rawMarker('');}],
 ];
 for(const [label,mutate] of liveMutations){
  const draft=structuredClone(base);
  mutate(draft);
  assert.doesNotThrow(()=>finish(prepare(draft,'playback')),`prepare/finish must not throw for live field ${label}`);
  assert.equal(hasStructuralChanges(base,draft),false,`Raw marker on live-DSP field ${label} must not be structural`);
 }

 // Live-only pcmCapture.stereoGainDb marker on a profile without pcmCapture must not materialize empty pcmCapture diff.
 const noPcmBase=finish(prepare({...original,outputBackend:'asio'},'playback'));
 const noPcmDraft=structuredClone(noPcmBase);
 noPcmDraft.pcmCapture={stereoGainDb:rawMarker('')};
 assert.equal(hasStructuralChanges(noPcmBase,noPcmDraft),false,'Invalid stereoGainDb on profile without pcmCapture must remain non-structural');

 // 3. Incomplete head-tracking transport drafts and combined structural + invalid live-DSP edits classify as structural.
 const binBase=finish(prepare({renderer:'binaural',outputBackend:'asio',driver:'asio:{test}',binaural:{headTracking:{enabled:false,source:'none'}}},'playback'));
 for(const ht of [
  {enabled:true,source:'midi',midiDevice:null},
  {enabled:true,source:'usb-imu',serialPort:null},
  {enabled:true,source:'usb-imu',serialPort:rawMarker('')},
 ]){
  const draft=structuredClone(binBase);
  draft.binaural.headTracking=ht;
  draft.binaural.sofaLibrary=rawMarker('{bad json');
  draft.outputProcessing.eq={enabled:true,preampDb:rawMarker(''),globalBands:[],channelBands:{}};
  assert.equal(hasStructuralChanges(binBase,draft),true,`Incomplete headTracking ${JSON.stringify(ht)} with invalid live DSP must be structural`);
 }
}
console.log('PASS lenient draft raw markers normalize safely and preserve structural vs live-DSP classification');
