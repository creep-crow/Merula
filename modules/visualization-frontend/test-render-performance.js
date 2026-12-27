import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {listenerFaces} from './assets/toilet-wire.js';
import {projectViewPoint} from './view-camera.js';
import {getLanguage,setLanguage} from './i18n.js';

const schemaJson=JSON.parse(readFileSync(new URL('../../contracts/visualization/v0/schema.json',import.meta.url),'utf8'));
const silenceJson=JSON.parse(readFileSync(new URL('../../contracts/visualization/v0/fixtures/silence.json',import.meta.url),'utf8'));
const layout714Json=JSON.parse(readFileSync(new URL('../../contracts/visualization/v0/fixtures/layout.json',import.meta.url),'utf8'));
const capabilitiesJson=JSON.parse(readFileSync(new URL('../../contracts/visualization/v0/fixtures/capabilities.json',import.meta.url),'utf8'));
const negotiatedJson=JSON.parse(readFileSync(new URL('../../contracts/visualization/v0/fixtures/negotiated.json',import.meta.url),'utf8'));

class MockClassList {
  constructor(){this.set=new Set();}
  add(...names){for(const n of names)this.set.add(n);}
  remove(...names){for(const n of names)this.set.delete(n);}
  toggle(name,force){
    if(force===undefined){
      if(this.set.has(name)){this.set.delete(name);return false;}
      this.set.add(name);return true;
    }
    if(force)this.set.add(name);else this.set.delete(name);
    return Boolean(force);
  }
  contains(name){return this.set.has(name);}
}

class MockElement {
  constructor(tag='div',id=''){
    this.tagName=tag.toUpperCase();
    this.id=id;
    this.className='';
    this.classList=new MockClassList();
    this.dataset={};
    this.style={};
    this.attrs={};
    this.children=[];
    this.listeners={};
    this.textContent='';
    this.title='';
    this.value='';
    this.hidden=false;
    this.checked=false;
    this.open=false;
    this.clientWidth=800;
    this.clientHeight=600;
    this.width=800;
    this.height=600;
    this._gl=null;
  }
  append(...nodes){for(const n of nodes)this.children.push(n);}
  replaceChildren(...nodes){this.children=[...nodes];}
  setAttribute(k,v){this.attrs[k]=String(v);}
  getAttribute(k){return this.attrs[k]??null;}
  addEventListener(type,fn){(this.listeners[type]??=[]).push(fn);}
  dispatch(type,event={}){
    const ev={target:this,preventDefault(){},...event};
    const handler=this[`on${type}`];
    if(typeof handler==='function')handler(ev);
    for(const fn of this.listeners[type]??[])fn(ev);
  }
  click(){this.dispatch('click');}
  getBoundingClientRect(){return {left:0,top:0,width:this.clientWidth,height:this.clientHeight};}
  setPointerCapture(){}
  getContext(type){return type==='webgl2'?this._gl:null;}
  querySelector(selector){
    if(selector.startsWith('.')){
      const cls=selector.slice(1);
      const find=node=>{
        for(const child of node.children??[]){
          if(typeof child==='object'&&child){
            const classes=(child.className||'').split(/\s+/).filter(Boolean);
            if(classes.includes(cls)||child.classList?.contains(cls))return child;
            const nested=find(child);
            if(nested)return nested;
          }
        }
        return null;
      };
      const found=find(this);
      if(found)return found;
    }
    if(selector==='.meter-fill')return this._meterFill??(this._meterFill=new MockElement('div'));
    if(selector==='.value')return this._valueNode??(this._valueNode=new MockElement('div'));
    return null;
  }
  querySelectorAll(){return [];}
}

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
    clear(){draws.length=0;},
    uniform1i(){},
    uniform1f(){},
    bufferSubData(_,__,view){lastSubData=new Float32Array(view);},
    drawArrays(mode,first,count){draws.push({mode,first,count,data:lastSubData});},
  };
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

async function flushMicrotasks(turns=10){
  for(let i=0;i<turns;i++)await new Promise(resolve=>setImmediate(resolve));
}

async function runHarness({search='',hash='',enableLiveSocket=false}={}){
  const previousLanguage=getLanguage();
  setLanguage('en');
  const elements=new Map();
  const getEl=id=>{
    if(!elements.has(id))elements.set(id,new MockElement('div',id));
    return elements.get(id);
  };
  const gl=createMockWebGL2();
  const sceneEl=getEl('scene');
  sceneEl._gl=gl;
  getEl('endpoint').value='ws://127.0.0.1:8866/v1/telemetry';
  getEl('connection').hidden=true;
  getEl('navigationControls').hidden=true;
  getEl('loadReplay').hidden=true;
  getEl('replayBar').hidden=true;
  getEl('signalPath').hidden=true;
  getEl('signalPathDiagnostics').open=false;

  const sourceTag=new MockElement('div');
  const liveDot=new MockElement('span');
  const scenePanel=new MockElement('div');
  const modeButtons=['navigation','spectrum'].map(mode=>{const b=new MockElement('button');b.dataset.mode=mode;return b;});
  const viewButtons=['oblique','front','top','left'].map(v=>{const b=new MockElement('button');b.dataset.view=v;return b;});
  const windowButtons=[0,600,3600].map(w=>{const b=new MockElement('button');b.dataset.window=String(w);return b;});

  const storage=new Map();
  let rafCallback=null;
  let fakeNow=1000;
  const perfNowOrig=performance.now.bind(performance);
  const prior={
    document:globalThis.document,
    window:globalThis.window,
    location:globalThis.location,
    localStorage:globalThis.localStorage,
    matchMedia:globalThis.matchMedia,
    requestAnimationFrame:globalThis.requestAnimationFrame,
    devicePixelRatio:globalThis.devicePixelRatio,
    WebSocket:globalThis.WebSocket,
    fetch:globalThis.fetch,
    setTimeout:globalThis.setTimeout,
    clearTimeout:globalThis.clearTimeout,
    setInterval:globalThis.setInterval,
    clearInterval:globalThis.clearInterval,
    Element:globalThis.Element,
  };

  let nextTimerId=1;
  globalThis.setTimeout=()=>nextTimerId++;
  globalThis.clearTimeout=()=>{};
  globalThis.setInterval=()=>nextTimerId++;
  globalThis.clearInterval=()=>{};
  performance.now=()=>fakeNow;
  globalThis.devicePixelRatio=1;
  globalThis.Element=MockElement;
  globalThis.location={search,hash};
  globalThis.localStorage={
    getItem:k=>storage.has(k)?storage.get(k):null,
    setItem:(k,v)=>storage.set(k,String(v)),
  };
  globalThis.matchMedia=()=>({matches:false});
  globalThis.requestAnimationFrame=cb=>{rafCallback=cb;return 1;};
  globalThis.window={addEventListener(){}};
  const sockets=[];
  let channelDocQueries=0,channelNodeQueries=0;
  const origQuerySelector=MockElement.prototype.querySelector;
  const countChannelNodeQuery=function(selector){
    if(this.dataset?.channel!==undefined)channelNodeQueries++;
    return origQuerySelector.call(this,selector);
  };
  globalThis.WebSocket=class {
    static OPEN=1;
    constructor(url){this.url=String(url);this.readyState=0;this.sent=[];sockets.push(this);}
    send(data){this.sent.push(data);}
    close(){this.readyState=3;}
  };
  globalThis.fetch=async url=>{
    const s=String(url);
    if(s.endsWith('schema.json'))return {ok:true,status:200,json:async()=>structuredClone(schemaJson)};
    if(s.endsWith('fixtures/silence.json'))return {ok:true,status:200,json:async()=>structuredClone(silenceJson)};
    if(s.endsWith('fixtures/layout.json'))return {ok:true,status:200,json:async()=>structuredClone(layout714Json)};
    if(enableLiveSocket&&s.endsWith('/v1/capabilities'))return {ok:true,status:200,json:async()=>structuredClone(capabilitiesJson)};
    if(enableLiveSocket&&s.includes('/v1/routes/')&&s.endsWith('/layout'))return {ok:true,status:200,json:async()=>structuredClone(layout714Json)};
    return {ok:false,status:404,json:async()=>({})};
  };
  globalThis.document={
    hidden:false,
    fullscreenElement:null,
    documentElement:{lang:'en',dataset:{}},
    getElementById:getEl,
    createElement:tag=>{const el=new MockElement(tag);el.querySelector=countChannelNodeQuery;return el;},
    createTextNode:text=>({nodeValue:String(text)}),
    addEventListener(){},
    querySelector(selector){
      if(selector==='.source-tag')return sourceTag;
      if(selector==='.live-dot')return liveDot;
      if(selector==='.scene-panel')return scenePanel;
      const m=selector.match(/^\[data-channel="([^"]+)"\]$/);
      if(m){channelDocQueries++;return getEl('channels').children.find(ch=>ch?.dataset?.channel===m[1])??getEl(`channel:${m[1]}`);}
      return null;
    },
    querySelectorAll(selector){
      if(selector==='[data-mode]')return modeButtons;
      if(selector==='[data-view]')return viewButtons;
      if(selector==='[data-window]')return windowButtons;
      return [];
    },
  };

  // Track prepareListenerOccluders calls via iteration of listenerFaces.
  let occlusionCalls=0;
  const origFacesIterator=listenerFaces[Symbol.iterator];
  Object.defineProperty(listenerFaces,Symbol.iterator,{
    configurable:true,
    value(){
      occlusionCalls++;
      return origFacesIterator.call(listenerFaces);
    },
  });

  // Track DOM property writes and dataset writes on navigation elements.
  const domWrites={};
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

  const cleanup=()=>{
    delete listenerFaces[Symbol.iterator];
    performance.now=perfNowOrig;
    for(const [k,v] of Object.entries(prior))globalThis[k]=v;
    setLanguage(previousLanguage);
  };

  const token=`perf-${Date.now()}-${Math.random()}`;
  await import(`./app.js?${token}`);
  await flushMicrotasks(20);
  assert.equal(typeof rafCallback,'function','app.js registers animation loop');

  const setNow=nowMs=>{fakeNow=nowMs;};
  const tick=nowMs=>{
    fakeNow=nowMs;
    rafCallback(nowMs);
  };
  const resetDomWrites=()=>{for(const k of Object.keys(domWrites))domWrites[k]=0;};
  const totalDomWrites=()=>Object.values(domWrites).reduce((a,b)=>a+b,0);

  return {
    getEl,sceneEl,gl,viewButtons,domWrites,sockets,
    getOcclusionCalls:()=>occlusionCalls,
    resetOcclusionCalls:()=>{occlusionCalls=0;},
    getChannelQueries:()=>({doc:channelDocQueries,node:channelNodeQueries}),
    resetChannelQueries:()=>{channelDocQueries=0;channelNodeQueries=0;},
    resetDomWrites,totalDomWrites,setNow,tick,cleanup,
  };
}

// Test 1: Idle draw() skips prepareListenerOccluders; camera/aspect changes recompute immediately,
// and continuous motion keeps the 50ms throttle.
{
  const h=await runHarness();
  try{
    h.tick(1000);
    assert.equal(h.getOcclusionCalls(),1,'first frame computes listener occlusion once');

    // Advance 10 idle frames spaced 60ms apart (600ms total > 50ms throttle): zero occlusion calls.
    h.resetOcclusionCalls();
    for(let i=1;i<=10;i++)h.tick(1000+i*60);
    assert.equal(h.getOcclusionCalls(),0,'idle frames skip prepareListenerOccluders even across 50ms intervals');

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
    const expectedOrigin=projectViewPoint([0,0,0],{yaw:0,tilt:0,zoom:1},800/600);
    assert(Math.abs(expectedOrigin[0])<1e-9&&Math.abs(expectedOrigin[1])<1e-9,'front view origin projection sanity check');
  }finally{
    h.cleanup();
  }
}

// Test 4: Channel meter DOM caching avoids querySelector lookups on snapshots and refreshes cleanly on layout switches.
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

    const weakAnchorCount=()=>h.gl.draws
      .filter(d=>d.mode===h.gl.POINTS&&d.count>0&&Math.abs(d.data[2]-0.32)<1e-3&&Math.abs(d.data[3]-0.72)<1e-3&&Math.abs(d.data[4]-0.66)<1e-3)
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

    // Test 5: Slot eviction on generation bump, weak-echo eviction, scope reset, and layout rebuild.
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

    // Layout switch rebuilds channelDomById and still performs zero querySelector lookups.
    const layout51=structuredClone(layout714Json);
    layout51.layoutRevision='ideal51-v1';
    layout51.channels=layout51.channels.slice(0,6);
    ws.onmessage({data:JSON.stringify(layout51)});
    assert.equal(h.getEl('channels').children.length,6,'layout change rebuilds channel buttons');
    const snap51=makeSnapshot(2,'sess-B',0,[makeObj('sess-B',0,5,1,-45,14)],0.4);
    snap51.layoutRevision='ideal51-v1';
    snap51.taps['render-ready'].channels=snap51.taps['render-ready'].channels.slice(0,6);
    ws.onmessage({data:JSON.stringify(snap51)});
    const qAfterLayout=h.getChannelQueries();
    assert.equal(qAfterLayout.doc,0,'post-layout-change updateUI performs zero document channel queries');
    assert.equal(qAfterLayout.node,0,'post-layout-change updateUI performs zero node channel queries');
  }finally{
    h.cleanup();
  }
}

console.log('render performance and dirty-gating tests passed');
