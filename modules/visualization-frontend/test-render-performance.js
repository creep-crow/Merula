// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
import assert from 'node:assert/strict';
import {listenerFaces} from './assets/toilet-wire.js';
import {readFileSync} from 'node:fs';
import {createViewProjector} from './view-camera.js';
import {ProjectedField} from './field-surface.js';
import {emitGrid,gridHeightAt} from './ground-grid.js';
import {rotation} from './navigation.js';
import {spectrumColor,stagePalette} from './stage-overlay.js';
import {MeterBank} from './meters.js';
import {WeakGeometryPool,WeakTopologyCache} from './weak-field.js';
import {MockElement,runAppHarness} from './test-app-harness.js';

const silenceJson=JSON.parse(readFileSync(new URL('../../contracts/visualization/v0/fixtures/silence.json',import.meta.url),'utf8'));
const layout714Json=JSON.parse(readFileSync(new URL('../../contracts/visualization/v0/fixtures/layout.json',import.meta.url),'utf8'));
const capabilitiesJson=JSON.parse(readFileSync(new URL('../../contracts/visualization/v0/fixtures/capabilities.json',import.meta.url),'utf8'));
const negotiatedJson=JSON.parse(readFileSync(new URL('../../contracts/visualization/v0/fixtures/negotiated.json',import.meta.url),'utf8'));

function createMockWebGL2(){
  const draws=[];
  let lastSubData=null;
  return {
    VERTEX_SHADER:0x8b31,
    FRAGMENT_SHADER:0x8b30,
    COMPILE_STATUS:0x8b81,
    LINK_STATUS:0x8b82,
    ARRAY_BUFFER:0x8892,
    DYNAMIC_DRAW:0x88e8,
    FLOAT:0x1406,
    BLEND:0x0be2,
    SRC_ALPHA:0x0302,
    ONE_MINUS_SRC_ALPHA:0x0303,
    COLOR_BUFFER_BIT:0x4000,
    LINES:0x0001,
    TRIANGLES:0x0004,
    POINTS:0x0000,
    draws,
    getExtension(){return null;},
    createShader(){return {};},
    shaderSource(){},
    compileShader(){},
    getShaderParameter(){return true;},
    getShaderInfoLog(){return '';},
    createProgram(){return {};},
    attachShader(){},
    linkProgram(){},
    getProgramParameter(){return true;},
    getProgramInfoLog(){return '';},
    useProgram(){},
    createBuffer(){return {};},
    bindBuffer(){},
    bufferData(){},
    getAttribLocation(){return 0;},
    enableVertexAttribArray(){},
    vertexAttribPointer(){},
    getUniformLocation(_,name){return name;},
    enable(){},
    blendFunc(){},
    viewport(){},
    clearColor(){},
    frames:0,
    clear(){this.frames++;draws.length=0;},
    uniform1i(){},
    uniform1f(){},
    bufferSubData(_,__,view,start=0,count=view.length){lastSubData=view.slice(start,start+count);},
    drawArrays(mode,first,count){draws.push({mode,first,count,data:lastSubData});},
  };
}

function createAnnotationCanvas(){
  const overlay=new MockElement('canvas');
  const frame={labels:[],boxes:[],triangles:0,callouts:[],paints:0,arcs:0};
  const ctx={
    setTransform(){},setLineDash(){},beginPath(){},moveTo(){},lineTo(){},
    arc(x,y,r){
      assert([x,y,r].every(Number.isFinite)&&r>=0,'finite projected point');
      frame.arcs++;
    },
    fill(){},stroke(){},fillRect(){},strokeText(){},
    clearRect(){
      frame.paints++;
      frame.labels.length=frame.boxes.length=frame.callouts.length=frame.triangles=0;
    },
    createRadialGradient(){return {addColorStop(){}};},
    createLinearGradient(){return {addColorStop(){}};},
    closePath(){frame.triangles++;},
    rect(x,y,w,h){frame.boxes.push([x+w/2,y+h/2]);},
    roundRect(x,y,w,h){frame.callouts.push([x,y,w,h]);},
    measureText(label){return {width:label.length*8};},
    fillText(label,x,y){
      assert(Number.isFinite(x)&&Number.isFinite(y),'annotation coordinates are finite');
      frame.labels.push(label);
    },
  };
  overlay.getContext=type=>type==='2d'?ctx:null;
  overlay.frame=frame;
  return overlay;
}

function trackPropertyWrites(obj,prop,counterMap,label){
  let value=obj[prop];
  Object.defineProperty(obj,prop,{
    configurable:true,
    enumerable:true,
    get(){return value;},
    set(next){
      counterMap[label]=(counterMap[label]||0)+1;
      value=next;
    },
  });
}

async function runHarness({search='',hash='',webgl=true,enableLiveSocket=false}={}){
  const gl=createMockWebGL2();
  const overlay=createAnnotationCanvas();
  const projection=createAnnotationCanvas();
  let rafCallback=null;
  let fakeNow=1000;
  const perfNowOrig=performance.now.bind(performance);
  const sockets=[];
  let channelDocQueries=0,channelNodeQueries=0;
  class TrackingWebSocket {
    static CONNECTING=0;
    static OPEN=1;
    static CLOSING=2;
    static CLOSED=3;
    constructor(url){this.url=String(url);this.readyState=TrackingWebSocket.CONNECTING;this.sent=[];sockets.push(this);}
    send(data){this.sent.push(data);}
    close(){this.readyState=TrackingWebSocket.CLOSED;}
  }
  let occlusionCalls=0;
  const origFacesIterator=listenerFaces[Symbol.iterator];
  const domWrites={};
  let sceneEl=null;

  const session=await runAppHarness({
    search,
    hash,
    locale:'en',
    WebSocket:TrackingWebSocket,
    fetchHandler:async url=>{
      if(enableLiveSocket&&url.endsWith('/v1/capabilities'))return {ok:true,status:200,json:async()=>structuredClone(capabilitiesJson)};
      if(enableLiveSocket&&url.includes('/v1/routes/')&&url.endsWith('/layout'))return {ok:true,status:200,json:async()=>structuredClone(layout714Json)};
      return {ok:false,status:404,json:async()=>({})};
    },
    requestAnimationFrame:cb=>{rafCallback=cb;return 1;},
    flushTurns:20,
    beforeImport({getEl}){
      sceneEl=getEl('scene');
      sceneEl._gl=gl;
      if(!webgl){
        sceneEl.getContext=projection.getContext;
        sceneEl.getContext('2d').canvas=sceneEl;
      }
      getEl('fallback').hidden=true;
      sceneEl.after=node=>assert.equal(node,overlay,'overlay shares the scene panel');
      const origQuerySelector=MockElement.prototype.querySelector;
      const countChannelNodeQuery=function(selector){
        if(this.dataset?.channel!==undefined)channelNodeQueries++;
        return origQuerySelector.call(this,selector);
      };
      globalThis.document.createElement=tag=>{
        if(tag==='canvas')return overlay;
        const el=new MockElement(tag);
        el.querySelector=countChannelNodeQuery;
        return el;
      };
      const origDocQuerySelector=globalThis.document.querySelector;
      globalThis.document.querySelector=selector=>{
        if(/^\[data-channel="([^"]+)"\]$/.test(selector))channelDocQueries++;
        return origDocQuerySelector.call(globalThis.document,selector);
      };
      performance.now=()=>fakeNow;

      // Track prepareListenerOccluders calls via iteration of listenerFaces.
      Object.defineProperty(listenerFaces,Symbol.iterator,{
        configurable:true,
        value(){
          occlusionCalls++;
          return origFacesIterator.call(listenerFaces);
        },
      });

      // Track DOM property writes and dataset writes on navigation elements.
      const headingStatus=getEl('headingStatus');
      const flowStatus=getEl('flowStatus');
      const energyStatus=getEl('energyStatus');
      const patternStatus=getEl('patternStatus');
      const headingNote=getEl('headingNote');
      trackPropertyWrites(headingStatus,'textContent',domWrites,'headingStatus.textContent');
      trackPropertyWrites(flowStatus,'textContent',domWrites,'flowStatus.textContent');
      trackPropertyWrites(energyStatus,'textContent',domWrites,'energyStatus.textContent');
      trackPropertyWrites(energyStatus,'title',domWrites,'energyStatus.title');
      trackPropertyWrites(patternStatus,'hidden',domWrites,'patternStatus.hidden');
      trackPropertyWrites(patternStatus,'textContent',domWrites,'patternStatus.textContent');
      trackPropertyWrites(headingNote,'textContent',domWrites,'headingNote.textContent');
      trackPropertyWrites(headingStatus.dataset,'relocations',domWrites,'headingStatus.dataset.relocations');
      trackPropertyWrites(headingStatus.dataset,'estimate',domWrites,'headingStatus.dataset.estimate');
      trackPropertyWrites(flowStatus.dataset,'flow',domWrites,'flowStatus.dataset.flow');
      trackPropertyWrites(patternStatus.dataset,'pattern',domWrites,'patternStatus.dataset.pattern');
    },
    afterCleanup(){
      delete listenerFaces[Symbol.iterator];
      performance.now=perfNowOrig;
    },
  });

  assert.equal(typeof rafCallback,'function','app.js registers animation loop');

  const setNow=nowMs=>{fakeNow=nowMs;};
  const tick=nowMs=>{
    fakeNow=nowMs;
    rafCallback(nowMs);
  };
  const resetDomWrites=()=>{for(const k of Object.keys(domWrites))domWrites[k]=0;};
  const totalDomWrites=()=>Object.values(domWrites).reduce((a,b)=>a+b,0);

  return {
    getEl:session.getEl,
    sceneEl,
    gl,
    viewButtons:session.viewButtons,
    modeButtons:session.modeButtons,
    overlay,
    projection,
    domWrites,
    sockets,
    getOcclusionCalls:()=>occlusionCalls,
    resetOcclusionCalls:()=>{occlusionCalls=0;},
    getChannelQueries:()=>({doc:channelDocQueries,node:channelNodeQueries}),
    resetChannelQueries:()=>{channelDocQueries=0;channelNodeQueries=0;},
    resetDomWrites,
    totalDomWrites,
    setNow,
    tick,
    cleanup:session.cleanup,
  };
}

// Test 1: Idle draw() skips prepareListenerOccluders; camera/aspect changes recompute immediately,
// and continuous motion keeps the 50ms throttle.
{
  const h=await runHarness();
  try{
    h.tick(1000);
    assert.equal(h.getOcclusionCalls(),1,'first frame computes listener occlusion once');
    assert.equal(h.overlay.frame.boxes.length,7,'the passive reference exposes all bed directions while offline');
    assert.equal(h.overlay.frame.triangles,4,'the passive reference exposes all height directions while offline');
    assert(!h.overlay.frame.labels.some(s=>s.includes('dBFS')),'the reference never invents energy readings');
    for(const label of ['0°','−30°','+30°','−90°','+90°','−110°','+110°','180°']){
      assert(h.overlay.frame.labels.includes(label),'reference azimuth '+label);
    }

    // Advance 10 idle frames spaced 60ms apart (600ms total > 50ms throttle): zero occlusion calls.
    h.resetOcclusionCalls();
    for(let i=1;i<=10;i++)h.tick(1000+i*60);
    assert.equal(h.getOcclusionCalls(),0,'idle frames skip prepareListenerOccluders even across 50ms intervals');
    assert.equal(h.gl.frames,1,'idle camera does not resubmit the stage');
    assert.equal(h.overlay.frame.paints,1,'idle camera does not redraw annotations');

    // Pointer drag changes camera yaw/tilt -> recomputes immediately on next draw (>=50ms since last).
    h.sceneEl.dispatch('pointerdown',{clientX:100,clientY:100,pointerId:1});
    h.sceneEl.dispatch('pointermove',{clientX:140,clientY:110,pointerId:1});
    h.tick(1660);
    assert.equal(h.getOcclusionCalls(),1,'camera drag recomputes listener occlusion immediately');

    // Continuous motion within 50ms is throttled.
    h.resetOcclusionCalls();
    h.sceneEl.dispatch('pointermove',{clientX:180,clientY:120,pointerId:1});
    h.tick(1695); // 35ms after 1660 (< 50ms)
    assert.equal(h.getOcclusionCalls(),0,'continuous drag within 50ms is throttled');

    // Once >=50ms elapses, pending dirty state recomputes even without further movement.
    h.sceneEl.dispatch('pointerup',{clientX:180,clientY:120,pointerId:1});
    h.tick(1730); // 70ms after 1660 (>= 50ms)
    assert.equal(h.getOcclusionCalls(),1,'pending camera change recomputes once 50ms throttle window elapses');

    // Subsequent idle frames stay at zero.
    h.resetOcclusionCalls();
    h.tick(1800);
    h.tick(1870);
    assert.equal(h.getOcclusionCalls(),0,'returns to zero occlusion calls once settled');

    // Zoom change via wheel recomputes immediately.
    h.resetOcclusionCalls();
    h.sceneEl.dispatch('wheel',{deltaY:-120});
    h.tick(1940);
    assert.equal(h.getOcclusionCalls(),1,'zoom change recomputes listener occlusion immediately');

    // Aspect ratio change recomputes immediately.
    h.resetOcclusionCalls();
    h.sceneEl.clientWidth=1200;
    h.sceneEl.clientHeight=600;
    h.tick(2010);
    assert.equal(h.getOcclusionCalls(),1,'aspect change recomputes listener occlusion immediately');

    // Keyboard orbit sets lastListenerOcclusion=-Infinity and recomputes immediately even <50ms later.
    h.resetOcclusionCalls();
    h.sceneEl.dispatch('keydown',{key:'ArrowLeft',shiftKey:false,ctrlKey:false,metaKey:false,altKey:false});
    h.tick(2045); // 35ms after 2010
    assert.equal(h.getOcclusionCalls(),1,'keyboard orbit recomputes listener occlusion immediately');
  }finally{
    h.cleanup();
  }
}

// Test 2: navigationStep() skips DOM property writes and JSON.stringify dataset writes on repeated idle ticks,
// and updates immediately on state changes.
{
  const h=await runHarness();
  try{
    // First navigationStep populates all DOM properties and JSON datasets.
    h.tick(1000);
    assert(h.domWrites['headingStatus.textContent']>=1,'initial tick writes headingStatus.textContent');
    assert(h.domWrites['flowStatus.dataset.flow']>=1,'initial tick writes dataset.flow');
    assert(h.domWrites['patternStatus.dataset.pattern']>=1,'initial tick writes dataset.pattern');
    assert(h.domWrites['headingStatus.dataset.estimate']>=1,'initial tick writes dataset.estimate');

    const initialFlow=JSON.parse(h.getEl('flowStatus').dataset.flow);
    const initialPattern=JSON.parse(h.getEl('patternStatus').dataset.pattern);
    const initialEstimate=JSON.parse(h.getEl('headingStatus').dataset.estimate);
    assert.equal(initialFlow.prediction,'none','dataset.flow JSON schema preserved');
    assert.equal(initialPattern.valid,false,'dataset.pattern JSON schema preserved');
    assert.equal(initialEstimate.algorithm,'weighted','dataset.estimate JSON schema preserved');

    // Repeated idle 20Hz ticks execute ZERO DOM writes and ZERO JSON.stringify calls for navigation datasets.
    h.resetDomWrites();
    let stringifyCalls=0;
    const origStringify=JSON.stringify;
    JSON.stringify=(...args)=>{stringifyCalls++;return origStringify(...args);};
    try{
      // Advance 5 idle 20Hz ticks (50ms each, avoiding 30-frame performance dataset dump).
      for(let i=1;i<=5;i++)h.tick(1000+i*50);
    }finally{
      JSON.stringify=origStringify;
    }
    assert.equal(h.totalDomWrites(),0,`idle navigationStep ticks write zero DOM properties (got ${JSON.stringify(h.domWrites)})`);
    assert.equal(stringifyCalls,0,'idle navigationStep ticks invoke zero JSON.stringify calls');

    // State change (manual pointer interaction -> headingNote switches to manual) updates immediately.
    h.sceneEl.dispatch('pointerdown',{clientX:50,clientY:50,pointerId:1});
    h.tick(1300);
    assert.equal(h.domWrites['headingNote.textContent'],1,'manual interaction updates headingNote immediately');
    assert.equal(h.domWrites['flowStatus.dataset.flow'],0,'unchanged dataset.flow is still skipped');
    assert.equal(h.domWrites['patternStatus.dataset.pattern'],0,'unchanged dataset.pattern is still skipped');
    assert.equal(h.domWrites['headingStatus.dataset.estimate'],0,'unchanged dataset.estimate is still skipped');
  }finally{
    h.cleanup();
  }
}

// Test 3: Demo mode with dynamic objects renders clouds, weak field, listener glyph, and updates occlusion when listenerFollow moves.
{
  const h=await runHarness({search:'?demo=1'});
  try{
    // Drive 15 frames of demo mode (1500ms) so objects, clouds, weak field, and navigation run.
    for(let i=0;i<15;i++)h.tick(1000+i*100);
    assert(h.gl.draws.length>0,'demo mode issues WebGL2 draw calls');
    assert(h.getOcclusionCalls()>1,'demo mode recomputes listener occlusion as listenerFollow pose moves');
    // Verify all emitted vertex coordinates are finite numbers.
    for(const d of h.gl.draws){
      if(!d.count)continue;
      for(let i=0;i<d.count*7;i++){
        assert(Number.isFinite(d.data[i]),`vertex buffer value ${i} is finite`);
      }
    }
    // Verify switching named view to 'front' projects origin to (0, 0).
    h.viewButtons[1].click(); // 'front'
    h.tick(2600);
    const expectedOrigin=createViewProjector({yaw:0,tilt:0,zoom:1},800/600)([0,0,0]);
    assert(Math.abs(expectedOrigin[0])<1e-9&&Math.abs(expectedOrigin[1])<1e-9,'front view origin projection sanity check');
  }finally{
    h.cleanup();
  }
}

// Test 4: geometry and tint use the same calibration as the instruments.
{
  const palette=[[.1,.09,.08],[.4,.39,.37],[.7,.68,.65],[.9,.86,.83]];
  for(const [db,index] of [[-100,0],[-60,0],[-24,1],[-12,2],[0,3],[6,3]]){
    const out=[0,0,0];
    spectrumColor(db,palette,out);
    assert(out.every((value,i)=>Math.abs(value-palette[index][i])<1e-12),'calibrated spectrum color at '+db);
  }
  for(const ref of [rotation(0,0),rotation(.4,-.32),rotation(-1,.21)]){
    let lines=0;
    emitGrid(ref,-.17,.25,-.18,.16,palette[2],([x,y,z],r,g,b,alpha)=>{
      assert(Math.abs(y-gridHeightAt(ref,-.17,x,z))<1e-12,'drop meets the actual pitched ground');
      assert(alpha>=0&&alpha<=.16,'grid stays behind the signal');
      lines++;
    });
    assert(lines>0&&lines%2===0&&lines<=1680,'bounded line pass');
  }
}

// Test 5: directional speakers, frozen picks and DPI-independent hit testing.
{
  const h=await runHarness({search:'?demo=1'});
  try{
    globalThis.devicePixelRatio=2;
    h.tick(1000);
    const frame=h.overlay.frame;
    assert.equal(h.overlay.getAttribute('aria-hidden'),'true');
    assert.equal(h.overlay.width,1600,'sharp text on a 2x display');
    assert.equal(h.sceneEl.width,1200,'the heavier WebGL pass stays capped at 1.5x');
    assert.equal(frame.boxes.length,7,'seven bottom speakers and no directional LFE');
    assert.equal(frame.triangles,4,'four elevated speakers');
    assert(!frame.labels.includes('LFE'));
    assert(frame.labels.some(label=>label.endsWith('°')),'azimuth scale uses projected ticks');
    h.modeButtons[1].click();
    h.tick(1100);
    assert(!frame.labels.some(label=>label.endsWith('°')),'switching mode clears the reticle');
    assert.equal(frame.boxes.length,7,'speaker picks remain in spectrum mode');
    const [clientX,clientY]=frame.boxes[0];
    h.getEl('pause').click();
    const frozen=h.gl.frames;
    for(const type of ['pointerdown','pointerup'])h.sceneEl.dispatch(type,{clientX,clientY,pointerId:1});
    assert.equal(h.gl.frames,frozen,'a frozen pick repaints only the annotation layer');
    assert.equal(frame.callouts.length,1);
    assert(frame.labels.some(s=>s.startsWith('L · −')&&s.endsWith('dBFS')),'picked FL speaker shows the measured level with a true minus');
    h.getEl('clearSelection').click();
    assert.equal(frame.callouts.length,0,'clearing a frozen pick releases its label');
    assert.equal(h.gl.frames,frozen);
  }finally{
    h.cleanup();
  }
}

// Density follows the same projected source position as the overlay. The
// low-frequency channel, unknown positions and old envelopes must stay dark.
{
  const field=new ProjectedField();
  const values=field.values;
  const camera=createViewProjector({yaw:.43,tilt:.52,zoom:1.08},1.9,.06);
  const source={
    kind:'dynamic',
    spatial:{positionValid:true,position:[.5,.3,-.5]},
    meter:{sampleCount:4800,rmsDbfs:-20,silent:false},
  };
  const positionAt=({object})=>object.spatial.position;
  const sample=(object,energy=.7,now=0)=>field.sample(
    camera,[{object,visualEnergy:energy}],layout714Json.channels,positionAt,now,
  );
  assert(sample(source));
  const frame=values.slice();
  const peak=Math.max(...frame);
  assert(peak>0&&peak<=.7*.7,'density is bounded by the squared display envelope');
  assert(sample(source,.7,2000));
  assert.deepEqual(values,frame,'a stationary source has no decorative drift');
  assert(sample({...source,spatial:{...source.spatial,position:[-.5,.3,-.5]}}));
  assert.notDeepEqual(values,frame,'the display follows the measured source vector');
  assert(sample(source,.35));
  assert(Math.abs(peak-4*Math.max(...values))<1e-6,'lower input energy dims the field');
  assert(sample({...source,kind:'static',staticType:2}),'static bed is placed by speaker direction');
  for(const silent of [
    {...source,kind:'static',staticType:16},
    {...source,spatial:{positionValid:false,position:null}},
    {...source,meter:{sampleCount:0,rmsDbfs:null,silent:false}},
    {...source,meter:{sampleCount:4800,rmsDbfs:null,silent:true}},
    {...source,meter:{sampleCount:4800,rmsDbfs:-60,silent:false}},
  ]){
    assert(!sample(silent));
    assert(values.every(v=>v===0),'no residual density on inaudible or non-directional input');
  }
  sample(source);
  assert(!field.sample(camera,null));
  assert.equal(values,field.values,'the projection reuses its fixed grid');
  assert(values.every(v=>v===0),'clears previous energy when disconnected');
}

// Test 6: the 2D path consumes the same projections, labels and hit targets.
{
  const h=await runHarness({search:'?demo=1',webgl:false});
  try{
    h.tick(1000);
    assert.equal(h.getEl('fallback').hidden,false,'announce the simplified view');
    assert.equal(h.gl.frames,0);
    assert(h.projection.frame.arcs>0,'project real object positions');
    assert.equal(h.overlay.frame.boxes.length,7);
    const first=h.overlay.frame.boxes[0];
    h.viewButtons[2].click();
    h.tick(1100);
    assert.notDeepEqual(h.overlay.frame.boxes[0],first,'named views use the shared camera');
    const before=h.projection.frame.arcs;
    h.modeButtons[1].click();
    h.tick(1200);
    assert(h.projection.frame.arcs>=before+1300,'software projection retains spectrum samples');
    const [clientX,clientY]=h.overlay.frame.boxes[0];
    for(const type of ['pointerdown','pointerup'])h.sceneEl.dispatch(type,{clientX,clientY,pointerId:3});
    h.tick(1300);
    assert(h.overlay.frame.labels.some(s=>s.startsWith('L · −')&&s.endsWith('dBFS')));
  }finally{
    h.cleanup();
  }
}

// Test 7: Channel meter DOM caching avoids querySelector lookups on snapshots, and slot/echo eviction stays O(1).
{
  const h=await runHarness({enableLiveSocket:true});
  try{
    assert.equal(h.sockets.length,1,'live harness opens one WebSocket');
    const ws=h.sockets[0];
    ws.readyState=1;
    ws.onopen();
    ws.onmessage({data:JSON.stringify(negotiatedJson)});
    h.resetChannelQueries();

    const makeSnapshot=(seq,sessionId,streamEpoch,objects,channelPeak=0.5)=>{
      const m=structuredClone(silenceJson);
      m.routeId='fixture-route';
      m.sessionId=sessionId;
      m.streamEpoch=streamEpoch;
      m.telemetrySeq=seq;
      m.sourceSequenceRange={start:seq*10,endExclusive:(seq+1)*10};
      m.audioSampleRange={start:seq*4800,endExclusive:(seq+1)*4800};
      m.sourceTimeUs=(seq+1)*100000;
      m.publishedTimeUs=m.sourceTimeUs+1000;
      for(const name of Object.keys(m.taps)){const tap=m.taps[name];tap.coverage={expectedSamples:4800,validSamples:4800,ratio:1};m.coverage[name]={...tap.coverage};}
      m.taps['decoded-input'].objects=objects;
      for(const ch of m.taps['render-ready'].channels){
        const mean=channelPeak*channelPeak/2;
        ch.meter={sampleCount:4800,sumSquares:mean*4800,meanSquare:mean,samplePeak:channelPeak,rmsDbfs:10*Math.log10(mean),peakDbfs:20*Math.log10(channelPeak),silent:false,overFullScale:channelPeak>1};
        ch.validDurationUs=100000;
      }
      return m;
    };

    const makeObj=(sessionId,streamEpoch,slot,generation,db=-48,r=15)=>{
      const rms=10**(db/20),peak=10**((db+6)/20);
      return {
        objectKey:{sessionId,streamEpoch,slot,generation},
        sourceIdent:100+slot,
        kind:'dynamic',
        staticType:null,
        spatial:{position:[r,0,0],positionValid:true,coordinateSystem:'listener-relative-x-right-y-up-z-back',provenance:'raw',units:'source-unverified',rendererPosition:[1,0,0],rendererTransform:'normalize-x-negz-y'},
        meter:{sampleCount:4800,sumSquares:rms*rms*4800,meanSquare:rms*rms,samplePeak:peak,rmsDbfs:db,peakDbfs:db+6,silent:false,overFullScale:false},
        activeDurationUs:100000,
        applicationName:null,
        sourceCategory:null,
      };
    };

    const bright=stagePalette(h.sceneEl).main;
    const weakAnchorCount=()=>h.gl.draws
      .filter(d=>d.mode===h.gl.POINTS&&d.count>0&&Math.abs(d.data[2]-bright[0])<1e-3&&Math.abs(d.data[3]-bright[1])<1e-3&&Math.abs(d.data[4]-bright[2])<1e-3&&d.data[5]<=0.22&&d.data[6]>=4&&d.data[6]<=9)
      .reduce((sum,d)=>sum+d.count,0);

    // Send 10 snapshots with 12 channels at controlled 100ms timestamps and verify ZERO channel querySelector calls.
    for(let seq=1;seq<=10;seq++){
      h.setNow(1000+seq*100);
      const objs=[
        makeObj('sess-A',0,1,1,-48,15),
        makeObj('sess-A',0,2,1,-46,16),
      ];
      ws.onmessage({data:JSON.stringify(makeSnapshot(seq,'sess-A',0,objs,seq===5?1.2:0.5))});
    }
    const qAfterSnapshots=h.getChannelQueries();
    assert.equal(qAfterSnapshots.doc,0,'updateUI performs zero document.querySelector([data-channel=...]) calls');
    assert.equal(qAfterSnapshots.node,0,'updateUI performs zero channel card node.querySelector(...) calls');

    // Verify cached DOM nodes were actually updated (including clip latch from seq===5).
    const flCard=h.getEl('channels').children.find(c=>c.dataset.channel==='FL');
    assert(flCard,'FL channel card exists');
    assert(flCard.classList.contains('clipped'),'cached FL channel card reflects clipped latch');

    // Bump generation on slot 1 from 1 -> 2: slot 1 gen 1 must be evicted, leaving exactly 2 objects in objectSelect.
    h.setNow(2100);
    ws.onmessage({data:JSON.stringify(makeSnapshot(11,'sess-A',0,[
      makeObj('sess-A',0,1,2,-48,15),
      makeObj('sess-A',0,2,1,-46,16),
    ]))});
    const optsAfterBump=h.getEl('objectSelect').children.slice(1).map(o=>o.value);
    assert.equal(optsAfterBump.length,2,'generation bump evicts prior slot entry without duplicates');
    assert(optsAfterBump.some(v=>v.endsWith(':0:1:2')),'new generation 2 for slot 1 is present');
    assert(!optsAfterBump.some(v=>v.endsWith(':0:1:1')),'old generation 1 for slot 1 was evicted');
    h.tick(2150);
    assert.equal(weakAnchorCount(),1,'slot 2 gen 1 is active in the weak-field render set while slot 1 gen 2 is still below dwell threshold');

    // Drop slot 2 so it enters weakEchoes (it has >=650ms dwell at outer radius), then render at a controlled
    // timestamp well within the 1s echo lifetime (age = 50ms) to verify the echo is actively rendered.
    h.setNow(2200);
    ws.onmessage({data:JSON.stringify(makeSnapshot(12,'sess-A',0,[
      makeObj('sess-A',0,1,2,-48,15),
    ]))});
    h.tick(2250);
    assert.equal(weakAnchorCount(),1,'dropped slot 2 gen 1 enters the weak-field render set as a live weak echo');

    // Re-introduce slot 2 with gen 2 while the old echo would still be alive (age = 150ms < 1s) and verify
    // both selector deduplication and that the old echo left the render set.
    h.setNow(2300);
    ws.onmessage({data:JSON.stringify(makeSnapshot(13,'sess-A',0,[
      makeObj('sess-A',0,1,2,-48,15),
      makeObj('sess-A',0,2,2,-46,16),
    ]))});
    const optsAfterReintroduce=h.getEl('objectSelect').children.slice(1).map(o=>o.value);
    assert.equal(optsAfterReintroduce.length,2,'re-introducing slot 2 with gen 2 keeps exact 2 entries');
    assert(optsAfterReintroduce.some(v=>v.endsWith(':0:2:2')),'slot 2 gen 2 is active');
    h.tick(2350);
    assert.equal(weakAnchorCount(),0,'re-introducing slot 2 with gen 2 evicts the prior weak echo from the render set before expiry');

    // Scope switch (new sessionId) clears slot index and objects cleanly.
    ws.onmessage({data:JSON.stringify(makeSnapshot(1,'sess-B',0,[
      makeObj('sess-B',0,5,1,-45,14),
    ]))});
    const optsAfterScope=h.getEl('objectSelect').children.slice(1).map(o=>o.value);
    assert.equal(optsAfterScope.length,1,'scope reset clears prior session objects and slot indexes');
    assert(optsAfterScope[0].includes('sess-B')&&optsAfterScope[0].endsWith(':0:5:1'),'new scope object is indexed cleanly');

    // Layout switch rebuilds channel bank and still performs zero querySelector lookups.
    const layout20=structuredClone(layout714Json);
    layout20.layoutRevision='ideal20-v1';
    layout20.channels=layout20.channels.slice(0,2);
    ws.onmessage({data:JSON.stringify(layout20)});
    const snap20=makeSnapshot(2,'sess-B',0,[makeObj('sess-B',0,5,1,-45,14)],0.4);
    snap20.layoutRevision='ideal20-v1';
    snap20.taps['render-ready'].channels=snap20.taps['render-ready'].channels.slice(0,2);
    ws.onmessage({data:JSON.stringify(snap20)});
    assert.equal(h.getEl('channels').children.length,2,'layout change rebuilds channel buttons');
    const qAfterLayout=h.getChannelQueries();
    assert.equal(qAfterLayout.doc,0,'post-layout-change updateUI performs zero document channel queries');
    assert.equal(qAfterLayout.node,0,'post-layout-change updateUI performs zero node channel queries');
  }finally{
    h.cleanup();
  }
}

// Quantized refresh timestamps must neither starve the scene nor throttle
// signal meters. After a long pause, skip missed periods instead of replaying them.
for(const hz of [60,75,120,144]){
  const h=await runHarness({search:'?demo=1'});
  const original=MeterBank.prototype.frame;
  let metered=0;
  MeterBank.prototype.frame=function(now){metered++;return original.call(this,now);};
  try{
    for(let tick=0;tick<hz*2;tick++){
      const time=1000+Math.round(tick*10000/hz)/10;
      h.tick(time);
      assert(h.gl.frames<=1+Math.floor((time-1000+.1)*.03),'never ahead of the 30 fps phase at '+hz+' Hz');
    }
    assert.equal(h.gl.frames,60,'two seconds of actual scene submissions at '+hz+' Hz');
    assert.equal(metered,2*hz,'meters follow every display tick at '+hz+' Hz');
    document.hidden=true;
    h.tick(3000);
    h.tick(3100);
    assert.equal(metered,2*hz,'no meter updates while hidden');
    assert.equal(h.gl.frames,60,'no hidden stage submissions');
    document.hidden=false;
    h.tick(5500);
    h.tick(5510);
    h.tick(5530);
    assert.equal(h.gl.frames,61,'no accumulated work after visibility resumes');
    h.tick(5533.3);
    assert.equal(h.gl.frames,62,'rounded 33.3 ms is a valid frame boundary');
    h.tick(8700);
    h.tick(8710);
    assert.equal(h.gl.frames,63,'a main-thread stall does not produce catch-up frames');
  }finally{
    MeterBank.prototype.frame=original;
    h.cleanup();
  }
}

// Weak-field topology cache skips rebuilds on unchanged 30 Hz frames, keeps
// 30 Hz filament motion alive, avoids geometry pool reallocations, and
// invalidates immediately on snapshot, haloKeys, weakEchoes, scope, or pause changes.
{
  const origRebuild=WeakTopologyCache.prototype.rebuild;
  const origGrowPoints=WeakGeometryPool.prototype.growPoints;
  const origGrowPaths=WeakGeometryPool.prototype.growPaths;
  let rebuildCalls=0,growPointsCalls=0,growPathsCalls=0;
  WeakTopologyCache.prototype.rebuild=function(...args){rebuildCalls++;return origRebuild.apply(this,args);};
  WeakGeometryPool.prototype.growPoints=function(...args){growPointsCalls++;return origGrowPoints.apply(this,args);};
  WeakGeometryPool.prototype.growPaths=function(...args){growPathsCalls++;return origGrowPaths.apply(this,args);};
  const h=await runHarness({enableLiveSocket:true});
  try{
    assert(h.sockets.length>=1,'live socket opened for weak-field cache test');
    const ws=h.sockets.at(-1);
    ws.onopen();
    ws.onmessage({data:JSON.stringify(negotiatedJson)});
    ws.onmessage({data:JSON.stringify(layout714Json)});
    const makeObj=(sessionId,slot,gen,db,pos)=>{
      const rms=10**(db/20),peak=10**((db+6)/20);
      const r=Math.hypot(...pos)||1;
      return {
        objectKey:{sessionId,streamEpoch:0,slot,generation:gen},
        sourceIdent:100+slot,kind:'dynamic',staticType:null,
        spatial:{position:pos,positionValid:true,coordinateSystem:'listener-relative-x-right-y-up-z-back',provenance:'raw',units:'source-unverified',rendererPosition:[pos[0]/r,-pos[2]/r,pos[1]/r],rendererTransform:'normalize-x-negz-y'},
        meter:{sampleCount:4800,sumSquares:rms*rms*4800,meanSquare:rms*rms,samplePeak:peak,rmsDbfs:db,peakDbfs:db+6,silent:false,overFullScale:false},
        activeDurationUs:100000,applicationName:null,sourceCategory:null,
      };
    };
    const makeSnap=(seq,sessionId,objects,events=[])=>{
      const m=structuredClone(silenceJson);
      m.routeId='fixture-route';
      m.sessionId=sessionId;m.streamEpoch=0;m.telemetrySeq=seq;
      m.sourceSequenceRange={start:seq*10,endExclusive:(seq+1)*10};
      m.audioSampleRange={start:seq*4800,endExclusive:(seq+1)*4800};
      m.sourceTimeUs=(seq+1)*100000;m.publishedTimeUs=m.sourceTimeUs+1000;
      for(const name of Object.keys(m.taps)){const tap=m.taps[name];tap.coverage={expectedSamples:4800,validSamples:4800,ratio:1};m.coverage[name]={...tap.coverage};}
      m.taps['decoded-input'].objects=objects;m.events=events;
      for(const ch of m.taps['render-ready'].channels){
        const mean=0.5*0.5/2;
        ch.meter={sampleCount:4800,sumSquares:mean*4800,meanSquare:mean,samplePeak:0.5,rmsDbfs:10*Math.log10(mean),peakDbfs:20*Math.log10(0.5),silent:false,overFullScale:false};
        ch.validDurationUs=100000;
      }
      return m;
    };
    const positions=Array.from({length:8},(_,i)=>{
      const a=i*Math.PI/4;
      return [Math.cos(a)*15,((i%3)-1)*2,Math.sin(a)*15];
    });
    // Ramp 12 snapshots so all 8 outer quiet sources are mature weak-field anchors.
    for(let seq=1;seq<=12;seq++){
      h.setNow(1000+seq*100);
      ws.onmessage({data:JSON.stringify(makeSnap(seq,'weak-A',positions.map((pos,i)=>makeObj('weak-A',i+1,1,-48,pos))))});
    }
    rebuildCalls=0;growPointsCalls=0;growPathsCalls=0;
    // First frame builds topology once; subsequent 30 Hz frames on the same snapshot must hit cache.
    h.tick(2350);
    assert.equal(rebuildCalls,1,'first frame on mature snapshot builds weak-field topology once');
    const linesAtT1=h.gl.draws.filter(d=>d.mode===h.gl.LINES).map(d=>Array.from(d.data));
    assert(linesAtT1.length>0,'weak-field emits line strokes on WebGL canvas');
    for(const t of [2384,2418,2452,2486]){
      h.tick(t);
    }
    assert.equal(rebuildCalls,1,'unchanged 30 Hz frames reuse cached weak-field topology without rebuilding');
    assert.equal(growPointsCalls,0,'steady-state 30 Hz frames perform zero geometry pool point reallocations');
    assert.equal(growPathsCalls,0,'steady-state 30 Hz frames perform zero geometry pool path reallocations');
    const linesAtT5=h.gl.draws.filter(d=>d.mode===h.gl.LINES).map(d=>Array.from(d.data));
    assert.equal(linesAtT5.length,linesAtT1.length,'cached frames preserve identical draw-call structure');
    const moved=linesAtT5.some((batch,bi)=>batch.some((val,vi)=>Math.abs(val-linesAtT1[bi][vi])>1e-4));
    assert(moved,'30 Hz filament swimming and flash animation continue during topology cache hits');

    // New telemetry snapshot invalidates cache immediately.
    h.setNow(2500);
    ws.onmessage({data:JSON.stringify(makeSnap(13,'weak-A',positions.map((pos,i)=>makeObj('weak-A',i+1,1,-48,pos))))});
    h.tick(2520);
    assert.equal(rebuildCalls,2,'new telemetry snapshot invalidates weak-field topology cache');

    // Onset halo appearance and expiry invalidate cache immediately (haloKeys change).
    h.setNow(2600);
    const haloObj=makeObj('weak-A',1,1,-48,positions[0]);
    const onsetEvent={
      eventId:'onset-1',objectKey:haloObj.objectKey,kind:'onset',
      sourceTimeUs:1500000,expiresTimeUs:1550000,spatial:haloObj.spatial,
      strength:.9,risePerSecond:25,endReason:null,exactEosSample:null,
    };
    ws.onmessage({data:JSON.stringify(makeSnap(14,'weak-A',positions.map((pos,i)=>makeObj('weak-A',i+1,1,-48,pos)),[onsetEvent]))});
    h.tick(2610);
    assert.equal(rebuildCalls,3,'active onset halo invalidates topology cache');
    // Advance past halo expiry (50 ms) on the same snapshot so haloKeys shrinks.
    h.tick(2680);
    assert.equal(rebuildCalls,4,'haloKeys expiry between snapshots invalidates topology cache');

    // Dropping a mature outer source creates a weak echo; echo ticks & expiry invalidate properly.
    h.setNow(2700);
    ws.onmessage({data:JSON.stringify(makeSnap(15,'weak-A',positions.slice(1).map((pos,i)=>makeObj('weak-A',i+2,1,-48,pos))))});
    h.tick(2720);
    assert.equal(rebuildCalls,5,'weak echo creation invalidates topology cache');

    // Pause toggle invalidates topology cache and subsequent paused redraws hit cache.
    const rebuildsBeforePause=rebuildCalls;
    h.getEl('pause').click();
    assert.equal(rebuildCalls,rebuildsBeforePause+1,'pause toggle invalidates topology cache and rebuilds once');
    h.tick(2760);
    assert.equal(rebuildCalls,rebuildsBeforePause+1,'subsequent paused tick hits topology cache without rebuilding');
    h.getEl('pause').click();

    // Scope switch invalidates topology cache immediately.
    const rebuildsBeforeScope=rebuildCalls;
    h.setNow(2800);
    ws.onmessage({data:JSON.stringify(makeSnap(1,'weak-B',[makeObj('weak-B',9,1,-48,[15,0,0])]))});
    h.tick(2820);
    assert.equal(rebuildCalls,rebuildsBeforeScope+1,'scope switch invalidates topology cache');
  }finally{
    WeakTopologyCache.prototype.rebuild=origRebuild;
    WeakGeometryPool.prototype.growPoints=origGrowPoints;
    WeakGeometryPool.prototype.growPaths=origGrowPaths;
    h.cleanup();
  }
}

console.log('render performance, 30 Hz cadence, calibration and dirty-gating tests passed');
