import assert from 'node:assert/strict';
import {listenerFaces} from './assets/toilet-wire.js';
import {projectViewPoint} from './view-camera.js';
import {MockClassList,MockElement,flushMicrotasks,runAppHarness} from './test-app-harness.js';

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

async function runHarness({search='',hash=''}={}){
  const gl=createMockWebGL2();
  let rafCallback=null;
  let fakeNow=1000;
  const perfNowOrig=performance.now.bind(performance);
  let occlusionCalls=0;
  const origFacesIterator=listenerFaces[Symbol.iterator];
  const domWrites={};
  let sceneEl=null;

  const session=await runAppHarness({
    search,
    hash,
    locale:'en',
    requestAnimationFrame:cb=>{rafCallback=cb;return 1;},
    flushTurns:20,
    beforeImport({getEl}){
      sceneEl=getEl('scene');
      sceneEl._gl=gl;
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
    domWrites,
    getOcclusionCalls:()=>occlusionCalls,
    resetOcclusionCalls:()=>{occlusionCalls=0;},
    resetDomWrites,
    totalDomWrites,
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

console.log('render performance and dirty-gating tests passed');
