import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import vm from 'node:vm';
import {listenerLines,listenerFaces,listenerConeFaces,listenerCore} from './assets/toilet-wire.js';
import {ListenerFollow,listenerBoundsCenter,listenerTransform} from './listener-follow.js';
import {MockElement,flushMicrotasks,runAppHarness} from './test-app-harness.js';
import {setLanguage} from './i18n.js';

const indexHtml=readFileSync(new URL('./index.html',import.meta.url),'utf8');
const appJs=readFileSync(new URL('./app.js',import.meta.url),'utf8');
const shellJs=readFileSync(new URL('./shell.js',import.meta.url),'utf8');
const shellCss=readFileSync(new URL('./shell.css',import.meta.url),'utf8');
const configurationCss=readFileSync(new URL('./configuration.css',import.meta.url),'utf8');
const observatoryCss=readFileSync(new URL('./observatory.css',import.meta.url),'utf8');
const webHostZig=readFileSync(new URL('../zig-scheduler/web_host.zig',import.meta.url),'utf8');
const backendZig=readFileSync(new URL('../zig-scheduler/backend.zig',import.meta.url),'utf8');

const silenceJson=JSON.parse(readFileSync(new URL('../../contracts/visualization/v0/fixtures/silence.json',import.meta.url),'utf8'));
const overFullScaleJson=JSON.parse(readFileSync(new URL('../../contracts/visualization/v0/fixtures/over-full-scale.json',import.meta.url),'utf8'));
const historyPartial600Json=JSON.parse(readFileSync(new URL('../../contracts/visualization/v0/fixtures/history-partial-600.json',import.meta.url),'utf8'));
const layout714Json=JSON.parse(readFileSync(new URL('../../contracts/visualization/v0/fixtures/layout.json',import.meta.url),'utf8'));
const capabilitiesTemplate=JSON.parse(readFileSync(new URL('../../contracts/visualization/v0/fixtures/capabilities.json',import.meta.url),'utf8'));
const layout51Json={
  ...layout714Json,
  routeId:'route-b',
  layoutRevision:'ideal51-v1',
  channels:layout714Json.channels.slice(0,6),
};

// 1. Static HTML / copy / listener glyph contracts.
assert.ok(appJs.includes("source:'socket'"),'app.js initializes state.source to socket');
assert.ok(appJs.includes("location.hash==='#demo'||query.get('demo')==='1'"),'app.js opts into demo only via #demo or ?demo=1');
assert.ok(indexHtml.includes('<section id="liveBar"'),'index.html renders inline #liveBar');
for(const id of ['liveReconnect','liveDisconnect','liveEditEndpoint','liveSwitchDemo','liveConnectLive']){
  assert.ok(indexHtml.includes(`id="${id}"`),`#liveBar includes #${id} control`);
}
assert.ok(indexHtml.includes('<section id="navigationControls" class="navigation-controls" hidden>'),'#navigationControls is hidden on initial load');
assert.ok(indexHtml.includes('<button id="loadReplay" hidden>'),'#loadReplay starts hidden');
assert.ok(!appJs.includes('prepare-replay.py'),'app.js does not show prepare-replay.py error to end users');
assert.ok(!indexHtml.includes('马桶'),'index.html contains no toilet references');
assert.ok(indexHtml.includes('监听者高度'),'#saveView tooltip refers to listener elevation');
assert.ok(!indexHtml.includes('NAVIGATION PROTOTYPE 0.3'),'footer contains no prototype version badge');
assert.ok(listenerLines.length>100&&listenerFaces.length>100&&listenerConeFaces.length>=2,'listener glyph has geometric ring and cone');
assert.equal(listenerCore.length,3,'listener core is a 3D point');
const minZ=Math.min(...listenerLines.flatMap(([a,b])=>[a[2],b[2]]));
assert.ok(minZ<-.25,'forward directional cone points toward -Z');
const follow=new ListenerFollow();
for(let i=0;i<15;i++)follow.step([1,0,-1],1.2,.05);
assert.ok(Math.abs(follow.yaw)<=3*Math.PI/180&&Math.abs(follow.pitch)<=3.5*Math.PI/180&&Math.abs(follow.roll)<=4*Math.PI/180,'ListenerFollow stays within subtle degree bounds');
const center=listenerBoundsCenter(listenerLines);
assert.ok(listenerTransform(center,follow,.2)(center).every(Number.isFinite),'listenerTransform produces finite coordinates');
assert.ok(indexHtml.includes('<div id="signalPathSummary"></div>'),'#signalPath renders visible summary container');
assert.ok(indexHtml.includes('<details id="signalPathDiagnostics" class="signal-path-details">'),'#signalPath wraps full counters in collapsed <details>');
assert.ok(!indexHtml.includes('<details id="signalPathDiagnostics" class="signal-path-details" open'),'#signalPathDiagnostics defaults to collapsed');

// 2. Zig web-host static routing contract: HEAD support + query stripping only on static routes.
assert.ok(backendZig.includes('pub fn sendHead('),'backend.zig exposes sendHead for bodyless HEAD responses');
assert.ok(webHostZig.includes('fn staticRoutePath(path: []const u8) []const u8'),'web_host.zig defines staticRoutePath helper');
assert.ok(webHostZig.includes('backend.staticFile(ctx.root, staticRoutePath(path))'),'web_host.zig strips query string only when serving static files');
assert.ok(webHostZig.includes('std.mem.eql(u8, method, "HEAD")'),'web_host.zig handles HEAD requests for static resources');
const apiCheckPos=webHostZig.indexOf('std.mem.startsWith(u8, path, "/api/")');
const staticCheckPos=webHostZig.indexOf('backend.staticFile(ctx.root, staticRoutePath(path))');
assert.ok(apiCheckPos>0&&staticCheckPos>apiCheckPos,'API routes are matched before staticRoutePath strips query strings');

// 3. Behavioral harness executing real app.js startup, replay probing, edit-endpoint, and generation races.
function deferred(){
  let resolve,reject;
  const promise=new Promise((res,rej)=>{resolve=res;reject=rej;});
  return {promise,resolve,reject};
}

async function runAppSession({search='',hash='',fetchHandler,autoOpenSocket=true,onSocket=null,locale='zh'}){
  const sockets=[];
  class MockWebSocket {
    static CONNECTING=0;
    static OPEN=1;
    static CLOSING=2;
    static CLOSED=3;
    constructor(url){
      this.url=String(url);
      this.readyState=MockWebSocket.CONNECTING;
      this.sent=[];
      this.closed=false;
      sockets.push(this);
      if(onSocket){
        onSocket(this);
      }else if(autoOpenSocket){
        queueMicrotask(()=>{
          if(this.closed)return;
          this.readyState=MockWebSocket.OPEN;
          this.onopen?.();
        });
      }
    }
    send(data){this.sent.push(data);}
    close(){this.closed=true;this.readyState=MockWebSocket.CLOSED;}
  }

  const timers=new Map(),intervals=new Map();
  const scheduledDelays=[];
  const noticeHistory=[];
  const offlineClassHistory=[];
  const windowListeners={};

  const session=await runAppHarness({
    search,
    hash,
    locale,
    fetchHandler,
    WebSocket:MockWebSocket,
    beforeImport({getEl}){
      globalThis.window.addEventListener=(type,fn)=>{(windowListeners[type]??=[]).push(fn);};
      const noticeEl=getEl('notice');
      let noticeText='';
      Object.defineProperty(noticeEl,'textContent',{
        get(){return noticeText;},
        set(v){noticeText=String(v);noticeHistory.push(noticeText);},
        configurable:true,
      });
      const liveBarEl=getEl('liveBar');
      const origToggle=liveBarEl.classList.toggle.bind(liveBarEl.classList);
      liveBarEl.classList.toggle=(name,force)=>{
        const res=origToggle(name,force);
        if(name==='offline')offlineClassHistory.push(res);
        return res;
      };
      globalThis.setTimeout=(fn,delay=0)=>{const id=Symbol('timeout');timers.set(id,{fn,delay});scheduledDelays.push(delay);return id;};
      globalThis.clearTimeout=(id)=>{timers.delete(id);};
      globalThis.setInterval=(fn,delay)=>{const id=Symbol('interval');intervals.set(id,{fn,delay});return id;};
      globalThis.clearInterval=id=>{intervals.delete(id);};
    },
  });

  const fireNextTimeout=async()=>{
    const next=timers.entries().next();
    if(next.done)return false;
    const [id,{fn}]=next.value;
    timers.delete(id);
    fn();
    await flushMicrotasks();
    return true;
  };

  return {
    getEl:session.getEl,
    sockets,
    modeButtons:session.modeButtons,
    windowButtons:session.windowButtons,
    cleanup:session.cleanup,
    timers,
    scheduledDelays,
    noticeHistory,
    offlineClassHistory,
    fireNextTimeout,
    async dispatchWindow(type,event){
      for(const fn of windowListeners[type]??[])await fn(event);
      await flushMicrotasks();
    },
    async pollSignalPath(){
      const update=[...intervals.values()].find(timer=>timer.delay===1000);
      assert.ok(update,'signal path polling is active');
      await update.fn();
    },
  };
}

function makeCaps(routeId){
  return {
    ...structuredClone(capabilitiesTemplate),
    routes:[{...structuredClone(capabilitiesTemplate.routes[0]),routeId}],
  };
}

// Scenario A: Unified `/` (no hash) defaults to live without probing replay on startup, and discovers replay via GET when #connection opens even when HEAD returns 405.
{
  const seen=[];
  const session=await runAppSession({
    search:'',
    hash:'',
    fetchHandler:async(url,method)=>{
      seen.push(`${method} ${url}`);
      if(url==='/replay/manifest.json'){
        if(method==='HEAD')return {ok:false,status:405,json:async()=>({error:'ControlNotExposed'})};
        return {ok:true,status:200,json:async()=>({durationUs:60000000})};
      }
      if(url.endsWith('/v1/capabilities'))return {ok:true,status:200,json:async()=>makeCaps('native-route')};
      if(url.endsWith('/layout'))return {ok:true,status:200,json:async()=>structuredClone(layout714Json)};
      if(url.endsWith('/signal-path'))return {ok:false,status:404,json:async()=>null};
      throw new Error(`Unexpected fetch ${method} ${url}`);
    },
  });
  try{
    assert.equal(seen.filter(entry=>entry.endsWith('/replay/manifest.json')).length,0,'does not fetch /replay/manifest.json on initial page load');
    assert.equal(session.getEl('loadReplay').hidden,true,'keeps #loadReplay hidden until #connection opens');
    assert.equal(session.getEl('navigationControls').hidden,true,'keeps #navigationControls hidden on unified / live launch');
    assert.equal(session.sockets.length,1,'opens live WebSocket on unified / without #live hash');
    assert.equal(session.getEl('liveStatus').textContent,'已连接','reports connected state on /');

    // Opening #connection lazily probes /replay/manifest.json once via GET.
    session.getEl('settings').click();
    await flushMicrotasks();
    assert.ok(seen.includes('GET /replay/manifest.json'),'probes /replay/manifest.json with GET when #connection opens (compatible with Zig web-host)');
    assert.ok(!seen.includes('HEAD /replay/manifest.json'),'does not rely on HEAD for /replay/manifest.json');
    assert.equal(session.getEl('loadReplay').hidden,false,'reveals #loadReplay when manifest exists');

    session.getEl('closeConnection').click();
    session.getEl('settings').click();
    await flushMicrotasks();
    assert.equal(seen.filter(entry=>entry.endsWith('/replay/manifest.json')).length,1,'probes /replay/manifest.json at most once across drawer toggles');
  }finally{session.cleanup();}
}

// The device layout alone cannot tell ASIO headphones from WASAPI or LSAC.
for(const [backend,adapter,metrics] of [
  ['asio','Binaural',{mode:1,direct:16,overflow:3,beds:16,fading:1,age_us:1250,ild_db:-2.25,ic:0.625}],
  ['wasapi','Binaural',{mode:0,direct:0,overflow:0,beds:0,fading:0,age_us:0,ild_db:0,ic:0}],
  ['wasapi','LSAC',{mode:2,direct:99}],
  ['asio','Binaural',null],
  ['asio','Binaural',{mode:'1',direct:-1,overflow:1.5,beds:null,fading:2,age_us:-1,ild_db:'3',ic:1.5}],
  [null,'Binaural',{mode:2}],
]){
  const status={
    rendererLayout:'7.1.4',deviceLayout:'2.0',outputBackend:backend,
    adapter,binauralMetrics:metrics,rendererInstances:1,input:{spatialBlocks:[1,2]},
    binauralSettings:{profile:'user-sofa',decoder:'magls-pc',nearFieldDvf:false},
    // Deliberately include a stale sidecar in non-WASAPI replies.
    output:{state:'running',stats:{writtenFrames:480,mode:'shared'},loudness:{hardwareAttenuationDb:-3},
      spatialAudio:{format:'WindowsSonic',maxDynamicObjects:16,countMismatch:false,doubleSpatialization:true}},
  };
  if(metrics?.mode===1){
    status.postDsp={frames:48000,overFrames:0,peak:0.5,maxPeak:0.875};
    Object.assign(status,{sourceSampleRate:48000,configuredDeviceSampleRate:96000,
      requestedDeviceSampleRate:96000,deviceRatePolicy:'exact',deviceSampleRate:44100,
      deviceRateMismatch:true,deviceBufferFrames:441,rendererDelayFrames:48,
      resamplerLookaheadSourceFrames:144,resamplerLookaheadMs:3});
    Object.assign(status.output,{state:'playing',sourceFrames:960,sourceSeconds:0.02,writtenFrames:1401,writtenSeconds:0.02});
  }else if(metrics?.mode===0){
    status.postDsp={frames:96000,overFrames:3,peak:1.01,maxPeak:1.25};
    Object.assign(status,{sourceSampleRate:48000,configuredDeviceSampleRate:48000,requestedDeviceSampleRate:null,
      deviceRatePolicy:'system-mix',deviceSampleRate:96000,deviceBufferFrames:192,
      rendererDelayFrames:48,resamplerLookaheadSourceFrames:0,resamplerLookaheadMs:0});
    Object.assign(status.output,{sourceFrames:0,sourceSeconds:0,writtenFrames:0,writtenSeconds:0});
  }
  const session=await runAppSession({
    locale:'en',
    fetchHandler:async url=>{
      if(url.endsWith('/v1/capabilities'))return {ok:true,json:async()=>makeCaps('native-route')};
      if(url.endsWith('/layout'))return {ok:true,json:async()=>({...layout714Json,routeId:'native-route',layoutRevision:'ideal20-v1',layoutId:'nsp-layout20',channels:layout714Json.channels.slice(0,2)})};
      if(url.endsWith('/signal-path'))return {ok:true,json:async()=>status};
      return {ok:false,status:404};
    },
  });
  try{
    assert.equal(session.getEl('signalPath').hidden,false);
    const pathPanel=session.getEl('signalPath');
    const diagPanel=session.getEl('signalPathDiagnostics');
    pathPanel.open=true;
    pathPanel.dispatch('toggle');
    diagPanel.open=true;
    diagPanel.dispatch('toggle');
    const readRows=id=>new Map(session.getEl(id).children.map(row=>row.children.map(cell=>cell.textContent)));
    const rows=readRows('signalPathRows');
    const chain=readRows('signalPathSummary').get('Output chain');
    const peakRow=session.getEl('signalPathSummary').children.find(row=>row.children[0].textContent==='Post-DSP sample peak');
    assert.ok(peakRow);
    if(metrics?.mode===1){
      assert.equal(peakRow.children[1].textContent,'−6.0 dBFS');
      assert.equal(peakRow.children[1].className,'');
      assert.equal(rows.get('Session peak after DSP'),'−1.2 dBFS');
      assert.equal(rows.get('Output frames above 0 dBFS'),'0');
    }else if(metrics?.mode===0){
      assert.equal(peakRow.children[1].className,'tone-clip');
      assert.equal(rows.get('Output frames above 0 dBFS'),'3');
      assert.equal(rows.get('Session peak after DSP'),'+1.9 dBFS');
    }else{
      assert.equal(peakRow.children[1].textContent,'Unavailable');
      assert.equal(rows.has('Output frames above 0 dBFS'),false);
    }
    assert.equal(rows.get('Output chain'),chain);
    assert.equal(rows.has('WASAPI'),backend==='wasapi');
    const doubleSpatial=backend==='wasapi'&&adapter==='Binaural';
    assert.equal(session.getEl('signalSpatialWarning').hidden,!doubleSpatial);
    assert.equal(rows.has('Windows spatial sound'),doubleSpatial);
    assert.equal(readRows('signalPathSummary').has('Windows spatial sound'),doubleSpatial);
    if(doubleSpatial){
      assert.equal(rows.get('Windows spatial sound'),'Windows Sonic');
      assert.equal(readRows('signalPathSummary').get('Windows spatial sound'),'Windows Sonic');
    }
    assert.equal(rows.has('Device attenuation'),backend==='wasapi');
    assert.equal(chain.includes('ASIO'),backend==='asio');
    assert.equal(chain.includes('WASAPI'),backend==='wasapi');
    if(backend==='wasapi')assert.equal(rows.get('WASAPI'),'Running');
    if(adapter==='LSAC'){
      assert.ok(chain.includes('LSAC'));
      assert.equal(rows.has('Tracker input'),false);
      assert.equal(rows.has('Interaural correlation'),false);
      assert.equal(rows.has('Head profile'),false);
      assert.equal(rows.get('Device frames written'),'480');
      assert.equal(rows.get('Reported device rate'),'Unavailable');
      assert.equal(rows.has('Renderer reference delay'),false);
      assert.equal(rows.has('Output resampler lookahead'),false);
    }else if(metrics?.mode===1){
      assert.ok(chain.includes('Hybrid spatial'));
      assert.equal(rows.get('Head profile'),'Custom SOFA');
      assert.equal(rows.get('Ambisonic decoder'),'MagLS-PC');
      assert.equal(rows.get('Near-field compensation (DVF)'),'Disabled');
      assert.equal(rows.get('Source / DSP rate'),'48,000 Hz');
      assert.equal(rows.get('Device request'),'96,000 Hz');
      assert.equal(rows.get('Reported device rate'),'44,100 Hz (differs from request)');
      assert.equal(rows.get('Device buffer'),'441 frames · 10.00 ms');
      assert.equal(rows.get('Renderer reference delay'),'48 source frames · 1.00 ms');
      assert.equal(rows.get('Output resampler lookahead'),'144 source frames · 3.00 ms');
      assert.equal(rows.get('Source frames'),'960 · 0.020 s');
      assert.equal(rows.get('Device frames written'),(1401).toLocaleString()+' · 0.020 s');
      assert.match(session.getEl('signalPathDiagMeta').textContent,/44,100 Hz/);
      assert.equal(rows.get('Direct / overflow / bed channels'),'16 / 3 / 16');
      assert.equal(rows.get('Mode crossfade'),'Active');
      assert.equal(rows.get('Tracker input'),'No status received','legacy reply omits headTracking');
      assert.equal(rows.has('Published pose age'),false);
      assert.equal(rows.get('Rendered pose age'),'1250 µs');
      assert.equal(rows.get('Interaural level difference'),'−2.25 dB');
      assert.equal(rows.get('Interaural correlation'),'0.625');
    }else if(metrics?.mode===0){
      assert.ok(chain.includes('Reference crossfeed'));
      assert.equal(rows.has('Head profile'),false,'hybrid settings must not be reported as an active crossfeed stage');
      assert.equal(rows.get('Device request'),'Follow Windows mix rate');
      assert.equal(rows.get('Reported device rate'),'96,000 Hz');
      assert.equal(rows.get('Device buffer'),'192 frames · 2.00 ms');
      assert.equal(rows.get('Renderer reference delay'),'48 source frames · 1.00 ms');
      assert.equal(rows.get('Output resampler lookahead'),'0 source frames · 0.00 ms');
      assert.equal(rows.get('Source frames'),'0 · 0.000 s');
      assert.equal(rows.get('Device frames written'),'0 · 0.000 s');
      assert.equal(rows.get('Direct / overflow / bed channels'),'0 / 0 / 0');
      assert.equal(rows.get('Mode crossfade'),'Idle');
      assert.equal(rows.get('Rendered pose age'),'Unavailable');
      assert.equal(rows.get('Interaural level difference'),'0.00 dB');
      assert.equal(rows.get('Interaural correlation'),'0.000');
    }else if(!metrics){
      assert.equal(rows.get('Binaural headphones'),'Waiting for samples');
      assert.equal(rows.get('Reported device rate'),'Unavailable');
      assert.equal(rows.has('Device frames written'),false);
      assert.ok(!chain.includes('Reference crossfeed'));
    }else{
      assert.ok(chain.includes(metrics.mode===2?'Measured room':'Binaural headphones'));
      assert.equal(rows.get('Direct / overflow / bed channels'),'– / – / –');
      for(const key of ['Rendered pose age','Mode crossfade','Interaural level difference','Interaural correlation']){
        assert.equal(rows.get(key),'Unavailable',key);
      }
    }
  }finally{session.cleanup();}
}

// Refresh the same panel through startup, a failed publication, stale input,
// recovery and an expired report. Never substitute the renderer's pose age.
for(const locale of ['en','zh']){
  const zh=locale==='zh';
  const input=zh?'头追输入':'Tracker input';
  const publication=zh?'已发布的头姿距今':'Published pose age';
  const rendered=zh?'渲染采用的头姿距今':'Rendered pose age';
  const accepted=zh?'收到／已发布的姿态':'Poses received / published';
  const losses=zh?'拒收／丢弃':'Rejected / dropped';
  const missing=zh?'不可用':'Unavailable';
  const status={adapter:'Binaural',outputBackend:'asio',headTracking:null,binauralMetrics:null};
  const sample={source:'midi',fresh:true,fault:null,ageUs:0,received:103,rejected:2,published:100,dropped:1};
  let expired=false;
  const session=await runAppSession({
    locale,
    fetchHandler:async url=>{
      if(url.endsWith('/v1/capabilities'))return {ok:true,json:async()=>makeCaps('native-route')};
      if(url.endsWith('/layout'))return {ok:true,json:async()=>structuredClone(layout714Json)};
      if(url.endsWith('/signal-path')&&!expired)return {ok:true,json:async()=>structuredClone(status)};
      return {ok:false,status:404};
    },
  });
  try{
    const pathPanel=session.getEl('signalPath');
    const diagPanel=session.getEl('signalPathDiagnostics');
    pathPanel.open=true;
    pathPanel.dispatch('toggle');
    diagPanel.open=true;
    diagPanel.dispatch('toggle');
    const cells=()=>new Map(session.getEl('signalPathRows').children.map(({children:[key,value]})=>[key.textContent,value]));
    const read=key=>cells().get(key)?.textContent;
    const update=async changes=>{
      status.headTracking={...sample,...changes};
      await session.pollSignalPath();
      assert.doesNotMatch([...cells().values()].map(cell=>cell.textContent).join(' '),/private|\[object Object\]|NaN/);
    };
    assert.equal(read(input),zh?'未激活或未上报':'Inactive or unreported');
    assert.equal(read(accepted),undefined);
    await update({source:'usb-imu',fresh:false,fault:'noData',ageUs:null,received:0,rejected:0,published:0,dropped:0});
    assert.equal(read(input),zh?'CCTrack · 等待数据':'CCTrack · Waiting for data');
    assert.equal(read(publication),missing);
    assert.equal(read(rendered),missing);
    assert.equal(read(accepted),'0 / 0');
    status.binauralMetrics={mode:1,age_us:1250};
    for(const [source,fault,label] of [
      ['opentrack','socket',zh?'OpenTrack · UDP 端口不可用':'OpenTrack · UDP port unavailable'],
      ['osc','publish',zh?'Bridgehead OSC · 姿态提交失败':'Bridgehead OSC · Pose rejected'],
      ['midi','device',zh?'USB-MIDI · 设备不可用':'USB-MIDI · Device unavailable'],
      ['midi','stale',zh?'USB-MIDI · 数据已过期':'USB-MIDI · Data stale'],
    ]){
      await update({source,fault,fresh:false,ageUs:100000});
      assert.equal(read(input),label);
      assert.equal(cells().get(input).className,'tone-warn');
      assert.equal(read(publication),'100000 µs');
      assert.equal(read(rendered),'1250 µs');
    }
    await update({ageUs:100001});
    assert.equal(read(input),zh?'USB-MIDI · 数据已过期':'USB-MIDI · Data stale');
    await update({midiDevice:'private'});
    assert.equal(read(input),zh?'USB-MIDI · 接收中':'USB-MIDI · Receiving');
    assert.equal(cells().get(input).className,'');
    assert.equal(read(accepted),'103 / 100');
    assert.equal(read(losses),'2 / 1');
    assert.equal(read(publication),'0 µs');
    assert.equal(read(rendered),'1250 µs');
    await update({fault:'private',received:'private',ageUs:-1,rejected:1.25,dropped:false});
    assert.equal(read(accepted),'– / 100');
    assert.equal(read(losses),'– / –');
    assert.equal(read(publication),missing);
    await update({source:'private'});
    assert.equal(read(input),zh?'未收到状态':'No status received');
    assert.equal(read(accepted),undefined);
    await update({});
    expired=true;
    await session.pollSignalPath();
    assert.equal(session.getEl('signalPath').hidden,true);
    expired=false;
    status.adapter='LSAC';
    await session.pollSignalPath();
    assert.equal(session.getEl('signalPath').hidden,false);
    assert.equal(read(input),undefined);
    assert.equal(read(rendered),undefined);
  }finally{session.cleanup();}
}

// Scenario B: Missing replay manifest is not probed until drawer open and keeps #loadReplay hidden; ?dev=1 reveals #loadReplay in live mode without fetching.
{
  let replayRequests=0;
  const session=await runAppSession({
    search:'',
    hash:'',
    fetchHandler:async(url)=>{
      if(url==='/replay/manifest.json'){replayRequests++;return {ok:false,status:404,json:async()=>({error:'NotFound'})};}
      return {ok:false,status:503,json:async()=>({})};
    },
  });
  try{
    assert.equal(replayRequests,0,'does not fetch /replay/manifest.json on startup when manifest is missing');
    assert.equal(session.getEl('loadReplay').hidden,true,'keeps #loadReplay hidden before drawer open');
    session.getEl('settings').click();
    await flushMicrotasks();
    assert.equal(replayRequests,1,'probes /replay/manifest.json once when #connection opens');
    assert.equal(session.getEl('loadReplay').hidden,true,'keeps #loadReplay hidden when manifest is missing');
  }finally{session.cleanup();}
}
{
  let replayFetched=false;
  let capsFetched=0;
  const session=await runAppSession({
    search:'?dev=1',
    hash:'',
    fetchHandler:async(url)=>{
      if(url==='/replay/manifest.json'){replayFetched=true;return {ok:false,status:404,json:async()=>({})};}
      if(url.endsWith('/v1/capabilities')){capsFetched++;return {ok:false,status:503,json:async()=>({})};}
      return {ok:false,status:404,json:async()=>({})};
    },
  });
  try{
    assert.equal(session.getEl('loadReplay').hidden,false,'?dev=1 reveals #loadReplay even when manifest is absent');
    assert.equal(replayFetched,false,'?dev=1 does not need to fetch manifest to show #loadReplay');
    session.getEl('settings').click();
    await flushMicrotasks();
    assert.equal(replayFetched,false,'?dev=1 still does not fetch manifest when #connection opens');
    assert.equal(capsFetched,1,'?dev=1 stays in live telemetry mode');
    assert.equal(session.getEl('navigationControls').hidden,true,'?dev=1 keeps #navigationControls hidden');
  }finally{session.cleanup();}
}

// Scenario C: ?demo=1 and #demo enter demo mode without connecting live.
for(const entry of [{search:'?demo=1',hash:''},{search:'',hash:'#demo'}]){
  let capsFetched=0;
  const session=await runAppSession({
    ...entry,
    fetchHandler:async(url)=>{
      if(url==='/replay/manifest.json')return {ok:false,status:404,json:async()=>({})};
      if(url.endsWith('/v1/capabilities')){capsFetched++;return {ok:false,status:503,json:async()=>({})};}
      return {ok:false,status:404,json:async()=>({})};
    },
  });
  try{
    assert.equal(capsFetched,0,`demo entry (${entry.search||entry.hash}) skips live capabilities fetch`);
    assert.equal(session.getEl('navigationControls').hidden,false,`demo entry (${entry.search||entry.hash}) reveals #navigationControls`);
    assert.equal(session.getEl('liveConnectLive').hidden,false,`demo entry (${entry.search||entry.hash}) shows Connect Live action`);
  }finally{session.cleanup();}
}

// Scenario D: Edit Endpoint while initial connection A is still pending -> clicking #connect connects directly to B (not disconnect!).
{
  const pendingA=deferred();
  const capsRequests=[];
  const session=await runAppSession({
    search:'',
    hash:'',
    fetchHandler:async(url)=>{
      if(url==='/replay/manifest.json')return {ok:false,status:404,json:async()=>({})};
      if(url==='http://127.0.0.1:8866/v1/capabilities'){
        capsRequests.push(url);
        return pendingA.promise;
      }
      if(url==='http://127.0.0.1:9999/v1/capabilities'){
        capsRequests.push(url);
        return {ok:true,status:200,json:async()=>makeCaps('route-b')};
      }
      if(url==='http://127.0.0.1:9999/v1/routes/route-b/layout'){
        return {ok:true,status:200,json:async()=>structuredClone(layout51Json)};
      }
      if(url==='http://127.0.0.1:9998/v1/capabilities'){
        capsRequests.push(url);
        return {ok:true,status:200,json:async()=>makeCaps('route-c')};
      }
      if(url==='http://127.0.0.1:9998/v1/routes/route-c/layout'){
        return {ok:true,status:200,json:async()=>structuredClone(layout714Json)};
      }
      if(url.endsWith('/signal-path'))return {ok:false,status:404,json:async()=>null};
      throw new Error(`Unexpected fetch ${url}`);
    },
  });
  try{
    assert.equal(capsRequests.length,1,'initial live launch sends 1 capabilities request to endpoint A');
    assert.equal(session.getEl('connect').textContent,'连接','while connecting to A, #connect button says 连接');
    session.getEl('liveEditEndpoint').click();
    assert.equal(session.getEl('connection').hidden,false,'Edit Endpoint opens #connection');
    assert.equal(session.getEl('endpoint').focused,true,'Edit Endpoint focuses #endpoint');
    session.getEl('endpoint').value='ws://127.0.0.1:9999/v1/telemetry';
    session.getEl('endpoint').dispatch('input');
    assert.equal(session.getEl('connect').textContent,'连接','editing endpoint keeps #connect labeled 连接');
    session.getEl('connect').click();
    await flushMicrotasks();
    assert.equal(capsRequests.length,2,'clicking #connect immediately issues request #2 to endpoint B');
    assert.equal(capsRequests[1],'http://127.0.0.1:9999/v1/capabilities');
    assert.equal(session.sockets.length,1,'opens WebSocket to endpoint B');
    assert.equal(session.sockets[0].url,'ws://127.0.0.1:9999/v1/telemetry');
    assert.equal(session.getEl('liveStatus').textContent,'已连接','connects to B instead of disconnecting');
    assert.equal(session.getEl('connect').textContent,'断开','once connected to B, #connect label switches to 断开');

    // Editing endpoint while connected flips #connect back to 连接 and submits directly to C.
    session.getEl('endpoint').value='ws://127.0.0.1:9998/v1/telemetry';
    session.getEl('endpoint').dispatch('input');
    assert.equal(session.getEl('connect').textContent,'连接','editing endpoint while connected flips #connect label to 连接');
    session.getEl('connect').click();
    await flushMicrotasks();
    assert.equal(capsRequests.length,3,'submitting edited endpoint while connected immediately connects to C');
    assert.equal(session.sockets.at(-1).url,'ws://127.0.0.1:9998/v1/telemetry');
    assert.equal(session.getEl('connect').textContent,'断开','connected to C shows 断开');

    // Clicking #connect when unchanged disconnects cleanly.
    session.getEl('connect').click();
    await flushMicrotasks();
    assert.equal(session.getEl('liveStatus').textContent,'已断开','clicking 断开 disconnects active endpoint');
    assert.equal(session.getEl('connect').textContent,'连接','after disconnect #connect shows 连接');
  }finally{session.cleanup();}
}

// Scenario E: Generation race guard – delayed layout resolve and delayed failure from stale connection A do not corrupt B.
{
  const delayedLayoutA=deferred();
  const delayedErrorC=deferred();
  const session=await runAppSession({
    search:'',
    hash:'',
    fetchHandler:async(url)=>{
      if(url==='/replay/manifest.json')return {ok:false,status:404,json:async()=>({})};
      if(url==='http://127.0.0.1:8866/v1/capabilities')return {ok:true,status:200,json:async()=>makeCaps('route-a')};
      if(url==='http://127.0.0.1:8866/v1/routes/route-a/layout')return delayedLayoutA.promise;
      if(url==='http://127.0.0.1:9999/v1/capabilities')return {ok:true,status:200,json:async()=>makeCaps('route-b')};
      if(url==='http://127.0.0.1:9999/v1/routes/route-b/layout')return {ok:true,status:200,json:async()=>structuredClone(layout51Json)};
      if(url==='http://127.0.0.1:9997/v1/capabilities')return delayedErrorC.promise;
      if(url==='http://127.0.0.1:9996/v1/capabilities')return {ok:true,status:200,json:async()=>makeCaps('route-d')};
      if(url==='http://127.0.0.1:9996/v1/routes/route-d/layout')return {ok:true,status:200,json:async()=>structuredClone(layout51Json)};
      if(url.endsWith('/signal-path'))return {ok:false,status:404,json:async()=>null};
      throw new Error(`Unexpected fetch ${url}`);
    },
  });
  try{
    // A is now waiting on delayedLayoutA. Switch to B (6-channel 5.1 layout) via Reconnect.
    session.getEl('endpoint').value='ws://127.0.0.1:9999/v1/telemetry';
    session.getEl('liveReconnect').click();
    await flushMicrotasks();
    assert.equal(session.sockets.length,1);
    assert.equal(session.sockets[0].url,'ws://127.0.0.1:9999/v1/telemetry');
    assert.equal(session.getEl('liveStatus').textContent,'已连接');
    assert.equal(session.getEl('channelCaption').textContent,'6 声道','connected to B with 6-channel layout');

    // Now resolve A's delayed 12-channel layout response.
    delayedLayoutA.resolve({ok:true,status:200,json:async()=>structuredClone(layout714Json)});
    await flushMicrotasks();
    assert.equal(session.sockets.length,1,'stale A does not open a second WebSocket');
    assert.equal(session.sockets[0].url,'ws://127.0.0.1:9999/v1/telemetry','WebSocket remains pointed at B');
    assert.equal(session.getEl('channelCaption').textContent,'6 声道','stale A layout does not overwrite B layout');
    assert.equal(session.getEl('liveStatus').textContent,'已连接');

    // Now start C (which will fail later), immediately switch to D (which connects), then reject C.
    session.getEl('endpoint').value='ws://127.0.0.1:9997/v1/telemetry';
    session.getEl('liveReconnect').click();
    await flushMicrotasks();
    session.getEl('endpoint').value='ws://127.0.0.1:9996/v1/telemetry';
    session.getEl('liveReconnect').click();
    await flushMicrotasks();
    assert.equal(session.sockets.at(-1).url,'ws://127.0.0.1:9996/v1/telemetry');
    assert.equal(session.getEl('liveStatus').textContent,'已连接');

    delayedErrorC.reject(new Error('stale-c-network-failure'));
    await flushMicrotasks();
    assert.equal(session.getEl('liveStatus').textContent,'已连接','stale C failure does not mark D disconnected');
    assert.ok(!session.getEl('liveDetail').textContent.includes('stale-c-network-failure'),'stale C error does not overwrite D status detail');
    assert.ok(!session.getEl('notice').textContent.includes('stale-c-network-failure'),'stale C error does not overwrite D notice');
  }finally{session.cleanup();}
}

// Scenario F: Offline startup caps at 5 automatic /v1/capabilities attempts with exponential backoff, plain error copy, no flicker, and offline overlay controls.
{
  let capsRequests=0;
  const session=await runAppSession({
    search:'',
    hash:'',
    fetchHandler:async(url)=>{
      if(url==='/replay/manifest.json')return {ok:false,status:404,json:async()=>({})};
      if(url.endsWith('/v1/capabilities')){capsRequests++;throw new TypeError('Failed to fetch');}
      return {ok:false,status:404,json:async()=>({})};
    },
  });
  try{
    assert.equal(capsRequests,1,'initial offline startup sends 1 capabilities request');
    assert.ok(!session.getEl('liveDetail').textContent.includes('Failed to fetch'),'#liveDetail never surfaces raw Failed to fetch');
    assert.ok(!session.getEl('notice').textContent.includes('Failed to fetch'),'#notice never surfaces raw Failed to fetch');
    assert.equal(session.getEl('offlineOverlay').hidden,false,'offline overlay is visible when disconnected with no snapshot');
    const noticesAfterFirstDisconnect=session.noticeHistory.length;
    const offlineStateBeforeRetries=session.offlineClassHistory.length;

    while(await session.fireNextTimeout()){}

    assert.equal(capsRequests,5,'offline startup makes at most 5 automatic /v1/capabilities requests');
    assert.deepEqual(session.scheduledDelays,[2000,4000,8000,16000],'exponential backoff delays increase from 2s to 16s across startup retries');
    assert.equal(session.timers.size,0,'no further automatic retry timer is scheduled after cap');
    assert.equal(session.noticeHistory.length,noticesAfterFirstDisconnect+1,'#notice announces only on first disconnect and when automatic retries pause');
    assert.ok(session.offlineClassHistory.slice(offlineStateBeforeRetries).every(Boolean),'.live-bar.offline stays true without flickering during retry attempts');

    // Clicking Retry now in offline overlay resets the attempt counter and triggers a new request.
    session.getEl('offlineRetryNow').click();
    await flushMicrotasks();
    assert.equal(capsRequests,6,'clicking Retry now resets attempts and issues a fresh capabilities request');
    assert.equal(session.timers.size,1,'fresh retry schedules a new backoff timer');

    // Clicking Switch to Demo hides the offline overlay immediately and cancels timers.
    session.getEl('offlineSwitchDemo').click();
    await flushMicrotasks();
    assert.equal(session.getEl('offlineOverlay').hidden,true,'offline overlay hides immediately when Demo mode starts');
    assert.equal(session.timers.size,0,'switching to Demo cancels pending reconnect timer');
  }finally{session.cleanup();}
}

// Scenario G: Stop retrying cancels pending reconnect timer before any WebSocket opens (via both #liveDisconnect and #connect).
{
  let capsRequests=0;
  const session=await runAppSession({
    search:'',
    hash:'',
    fetchHandler:async(url)=>{
      if(url==='/replay/manifest.json')return {ok:false,status:404,json:async()=>({})};
      if(url.endsWith('/v1/capabilities')){capsRequests++;throw new TypeError('Failed to fetch');}
      return {ok:false,status:404,json:async()=>({})};
    },
  });
  try{
    assert.equal(session.sockets.length,0,'no WebSocket opened while offline');
    assert.equal(session.timers.size,1,'pending reconnect timer is active');
    assert.equal(session.getEl('liveDisconnect').hidden,false,'#liveDisconnect (Stop retrying) is visible while retrying before socket opens');
    assert.equal(session.getEl('liveDisconnect').textContent,'停止重连','#liveDisconnect shows Stop retrying label');
    assert.equal(session.getEl('connect').textContent,'停止重连','#connect can cancel pending reconnect before socket opens');

    // Cancel via #liveDisconnect.
    session.getEl('liveDisconnect').click();
    await flushMicrotasks();
    assert.equal(session.timers.size,0,'clicking #liveDisconnect cancels pending reconnect timer immediately');
    assert.equal(session.getEl('liveDisconnect').hidden,true,'#liveDisconnect hides once retrying is stopped');
    assert.equal(session.getEl('connect').textContent,'连接','#connect returns to Connect once retrying is stopped');

    // Restart and cancel via #connect.
    session.getEl('liveReconnect').click();
    await flushMicrotasks();
    assert.equal(capsRequests,2);
    assert.equal(session.timers.size,1,'pending reconnect timer scheduled again');
    assert.equal(session.getEl('connect').textContent,'停止重连','#connect shows Stop retrying again');
    session.getEl('connect').click();
    await flushMicrotasks();
    assert.equal(session.timers.size,0,'clicking #connect cancels pending reconnect timer without opening a socket');
  }finally{session.cleanup();}
}

// Scenario H: Socket disconnect backs off through 2s, 4s, 8s, 16s, 30s and caps at 5 attempts.
{
  let allowConnect=true;
  let capsRequests=0;
  const session=await runAppSession({
    search:'',
    hash:'',
    fetchHandler:async(url)=>{
      if(url==='/replay/manifest.json')return {ok:false,status:404,json:async()=>({})};
      if(url.endsWith('/v1/capabilities')){
        capsRequests++;
        if(!allowConnect)throw new TypeError('Failed to fetch');
        return {ok:true,status:200,json:async()=>makeCaps('native-route')};
      }
      if(url.endsWith('/layout'))return {ok:true,status:200,json:async()=>structuredClone(layout714Json)};
      if(url.endsWith('/signal-path'))return {ok:false,status:404,json:async()=>null};
      return {ok:false,status:404,json:async()=>({})};
    },
  });
  try{
    assert.equal(session.sockets.length,1);
    assert.equal(session.getEl('offlineOverlay').hidden,true,'offline overlay hides when live telemetry connects');
    allowConnect=false;
    capsRequests=0;
    session.scheduledDelays.length=0;
    session.sockets[0].onclose();
    await flushMicrotasks();
    while(await session.fireNextTimeout()){}
    assert.equal(capsRequests,5,'socket disconnect caps automatic reconnect attempts at 5');
    assert.deepEqual(session.scheduledDelays,[2000,4000,8000,16000,30000],'socket disconnect exponential backoff reaches 30s');
  }finally{session.cleanup();}
}

// Scenario I: Repeated WebSocket error + close before open preserves failure count, uses bounded delays, leaves no timers at the cap, and recovers via Retry now in both zh and en.
for(const expected of [
  {
    locale:'zh',
    firstCountdown:'服务已断开 · 重试倒计时 2s (2 / 5)',
    pausedDetail:'服务已断开 · 已暂停自动重试 (已尝试 5 次)',
    retryNow:'立即重试',
    stopRetrying:'停止重连',
    connected:'已连接',
  },
  {
    locale:'en',
    firstCountdown:'Service disconnected · Retrying in 2s (2 / 5)',
    pausedDetail:'Service disconnected · Auto-retry paused (tried 5)',
    retryNow:'Retry now',
    stopRetrying:'Stop retrying',
    connected:'Connected',
  },
]){
  let allowOpen=false;
  let capsRequests=0;
  const session=await runAppSession({
    search:'',
    hash:'',
    locale:expected.locale,
    onSocket:ws=>{
      queueMicrotask(()=>{
        if(ws.closed)return;
        if(allowOpen){
          ws.readyState=1;
          ws.onopen?.();
        }else{
          ws.onerror?.({});
          ws.readyState=3;
          ws.onclose?.({code:1006,wasClean:false});
        }
      });
    },
    fetchHandler:async(url)=>{
      if(url==='/replay/manifest.json')return {ok:false,status:404,json:async()=>({})};
      if(url.endsWith('/v1/capabilities')){capsRequests++;return {ok:true,status:200,json:async()=>makeCaps('native-route')};}
      if(url.endsWith('/layout'))return {ok:true,status:200,json:async()=>structuredClone(layout714Json)};
      if(url.endsWith('/signal-path'))return {ok:false,status:404,json:async()=>null};
      return {ok:false,status:404,json:async()=>({})};
    },
  });
  try{
    assert.equal(capsRequests,1,`[${expected.locale}] initial WebSocket handshake failure sends 1 capabilities request`);
    assert.equal(session.sockets.length,1,`[${expected.locale}] initial WebSocket handshake failure creates 1 socket`);
    const noticesAfterFirstFailure=session.noticeHistory.length;
    assert.equal(session.timers.size,1,`[${expected.locale}] initial WebSocket handshake failure schedules first retry timer`);
    assert.equal(session.getEl('liveDetail').textContent,expected.firstCountdown,`[${expected.locale}] #liveDetail renders localized countdown and pre-open retry counter`);
    assert.equal(session.getEl('liveDisconnect').hidden,false,`[${expected.locale}] #liveDisconnect is visible while pre-open retries are scheduled`);
    assert.equal(session.getEl('liveDisconnect').textContent,expected.stopRetrying,`[${expected.locale}] #liveDisconnect shows localized Stop retrying label`);
    assert.equal(session.getEl('liveReconnect').textContent,expected.retryNow,`[${expected.locale}] #liveReconnect shows localized Retry now label`);

    while(await session.fireNextTimeout()){}

    assert.equal(capsRequests,5,`[${expected.locale}] repeated error + close before open caps at 5 automatic attempts`);
    assert.equal(session.sockets.length,5,`[${expected.locale}] creates 5 WebSocket attempts before pausing`);
    assert.deepEqual(session.scheduledDelays,[2000,4000,8000,16000],`[${expected.locale}] repeated error + close before open uses bounded exponential backoff delays`);
    assert.equal(session.timers.size,0,`[${expected.locale}] no reconnect timers remain scheduled at the cap`);
    assert.equal(session.getEl('liveDetail').textContent,expected.pausedDetail,`[${expected.locale}] #liveDetail shows localized paused status at the cap`);
    assert.equal(session.getEl('notice').textContent,expected.pausedDetail,`[${expected.locale}] #notice announces localized paused state at the cap`);
    assert.equal(session.noticeHistory.length,noticesAfterFirstFailure+1,`[${expected.locale}] #notice announces only on first failure and when paused at the cap`);
    assert.equal(session.getEl('liveDisconnect').hidden,true,`[${expected.locale}] #liveDisconnect hides once automatic retries are paused`);

    // Manual Retry now while still failing before open resets the pre-open failure counter and resumes backoff from 2s (2 / 5).
    session.getEl('liveReconnect').click();
    await flushMicrotasks();
    assert.equal(capsRequests,6,`[${expected.locale}] manual Retry now resets pre-open failure counter and retries immediately`);
    assert.equal(session.sockets.length,6,`[${expected.locale}] manual Retry now creates a fresh WebSocket attempt`);
    assert.equal(session.timers.size,1,`[${expected.locale}] manual Retry now schedules a fresh backoff timer`);
    assert.equal(session.scheduledDelays.at(-1),2000,`[${expected.locale}] manual Retry now resets backoff delay to 2000ms`);
    assert.equal(session.getEl('liveDetail').textContent,expected.firstCountdown,`[${expected.locale}] manual Retry now resets localized counter to 2 / 5`);
    assert.equal(session.getEl('liveDisconnect').hidden,false,`[${expected.locale}] #liveDisconnect reappears after manual Retry now`);
    assert.equal(session.getEl('liveDisconnect').textContent,expected.stopRetrying,`[${expected.locale}] #liveDisconnect restores localized Stop retrying label`);

    // Recovery via Retry now resets counters and connects when WebSocket opens.
    allowOpen=true;
    session.getEl('liveReconnect').click();
    await flushMicrotasks();
    assert.equal(capsRequests,7,`[${expected.locale}] Retry now after recovery issues a fresh capabilities request`);
    assert.equal(session.sockets.length,7,`[${expected.locale}] Retry now opens a new WebSocket`);
    assert.equal(session.getEl('liveStatus').textContent,expected.connected,`[${expected.locale}] Retry now recovers to localized connected state once WebSocket opens`);
    assert.equal(session.getEl('offlineOverlay').hidden,true,`[${expected.locale}] offline overlay hides upon recovery`);
    assert.equal(session.timers.size,0,`[${expected.locale}] no reconnect timers remain after recovery`);
  }finally{session.cleanup();}
}

// Scenario J: Per-channel peak bars, 0 dBFS clamping, clip latching, history overFullScale derivation, inspector rows, reset, and epoch switch history invalidation.
{
  assert.ok(indexHtml.includes('id="clipSummary"'),'index.html includes #clipSummary badge');
  assert.ok(indexHtml.includes('id="resetClip"'),'index.html includes #resetClip button');

  const historyOverFullScale={
    ...structuredClone(historyPartial600Json),
    routeId:'fixture-route',
    sessionId:'fixture-session',
    streamEpoch:1,
    channels:historyPartial600Json.channels.map(ch=>ch.channelId==='FL'?{...ch,samplePeak:2}:ch),
  };
  const historyNoData={
    ...structuredClone(historyPartial600Json),
    routeId:'fixture-route',
    sessionId:'fixture-session',
    streamEpoch:1,
    requestedWindowSeconds:3600,
    requestedRangeUs:{start:0,endExclusive:3600000000},
    actualRangeUs:null,
    coverage:{expectedSamples:172800000,validSamples:0,ratio:0},
    channels:historyPartial600Json.channels.map(ch=>({...ch,sumSquares:0,validSamples:0,samplePeak:null,meanSquare:null,energyIntegral:0,contribution:0})),
  };
  let historyFetchCount=0;
  let pendingHistoryFetch=null;

  const session=await runAppSession({
    search:'',
    hash:'',
    fetchHandler:async(url)=>{
      if(url==='/replay/manifest.json')return {ok:false,status:404,json:async()=>({})};
      if(url.endsWith('/v1/capabilities'))return {ok:true,status:200,json:async()=>makeCaps('fixture-route')};
      if(url.endsWith('/layout'))return {ok:true,status:200,json:async()=>structuredClone(layout714Json)};
      if(url.includes('/history?window=600')){
        historyFetchCount++;
        if(historyFetchCount===1)return {ok:true,status:200,json:async()=>structuredClone(historyOverFullScale)};
        pendingHistoryFetch=deferred();
        return pendingHistoryFetch.promise;
      }
      if(url.includes('/history?window=3600'))return {ok:true,status:200,json:async()=>structuredClone(historyNoData)};
      if(url.endsWith('/signal-path'))return {ok:false,status:404,json:async()=>null};
      throw new Error(`Unexpected fetch ${url}`);
    },
  });
  try{
    const ws=session.sockets[0];
    assert.ok(ws,'live WebSocket opened');
    const sendMsg=payload=>ws.onmessage({data:JSON.stringify(payload)});
    const inspectorRows=()=>Object.fromEntries(
      session.getEl('inspector').children.map(row=>[row.children[0].textContent,row.children[1].textContent]),
    );
    const channelNode=id=>session.getEl('channels').children.find(ch=>ch.dataset.channel===id);

    sendMsg({
      schemaVersion:'0.1.0',
      messageType:'negotiated',
      routeId:'fixture-route',
      mode:'both',
      publishRateHz:10,
      bands:['all'],
    });
    sendMsg(structuredClone(overFullScaleJson));

    const fl=channelNode('FL');
    const fr=channelNode('FR');
    assert.ok(fl.querySelector('.meter-zero-line'),'channel meter renders 0 dBFS reference line');
    assert.equal(fl.querySelector('.meter-fill').style.transform,'scaleY(1)','RMS fill clamps to 100% when > 0 dBFS');
    assert.equal(fl.querySelector('.meter-peak').hidden,false,'FL peak bar is visible');
    assert.equal(fl.querySelector('.meter-peak').style.transform,'translateY(-100%)','FL peak bar clamps to 100% at 0 dBFS');
    assert.equal(fl.querySelector('.peak-value').textContent,'+6.0','FL prints exact positive peak dBFS');
    assert.equal(fl.getAttribute('aria-describedby'),'channel-rms-FL channel-peak-FL');
    assert.equal(fl.querySelector('.meter-rms').id,'channel-rms-FL');
    assert.equal(fl.querySelector('.meter-pk').id,'channel-peak-FL');
    assert.equal(fl.querySelector('.meter-rms-label').textContent.trim(),'RMS dBFS');
    assert.equal(fl.querySelector('.meter-pk-label').textContent.trim(),'峰值保持 dBFS');
    assert.equal(fl.classList.contains('clipped'),true,'FL latches .clipped class');
    assert.equal(fl.querySelector('.clip-badge').hidden,false,'FL reveals CLIP badge');
    assert.equal(fl.querySelector('.channel-role').hidden,true,'FL hides role tag while CLIP badge is shown');
    assert.equal(session.getEl('clipSummary').hidden,false,'panel clip summary badge is visible');
    assert.equal(session.getEl('clipSummary').textContent,'1 路 ≥ 0 dBFS','panel clip summary counts clipped channels');
    assert.equal(session.getEl('resetClip').disabled,false,'Reset clip button is enabled');

    assert.equal(fr.querySelector('.meter-peak').hidden,true,'silent channel FR hides peak marker');
    assert.equal(fr.classList.contains('clipped'),false,'silent channel FR is not clipped');
    assert.equal(fr.querySelector('.peak-value').textContent,'−∞','silent channel FR has no latched peak');

    // Select FL and inspect clipping rows.
    fl.click();
    let rows=inspectorRows();
    assert.equal(rows['采样峰值'],'+6.0 dBFS','inspector shows signed positive Sample peak');
    assert.equal(rows['峰值保持'],'+6.0 dBFS','inspector shows Peak hold');
    assert.equal(rows['DSP 前电平'],'达到或超过 0 dBFS','inspector shows Over 0 dBFS clipping status');
    assert.equal(rows['满刻度及以上快照'],'1','inspector shows live Snapshots ≥ 0 dBFS count');

    // Second clipped snapshot in same scope increments live Snapshots ≥ 0 dBFS count.
    const secondClip=structuredClone(overFullScaleJson);
    secondClip.telemetrySeq=1;
    secondClip.sourceSequenceRange={start:5,endExclusive:10};
    secondClip.audioSampleRange={start:2400,endExclusive:4800};
    secondClip.sourceTimeUs=100000;
    secondClip.publishedTimeUs=101000;
    sendMsg(secondClip);
    rows=inspectorRows();
    assert.equal(rows['满刻度及以上快照'],'2','multiple clipped snapshots increment live Snapshots ≥ 0 dBFS count');

    // Subsequent silent snapshot in same scope preserves prior clip latch while hiding transient peak marker.
    const quietNext=structuredClone(silenceJson);
    quietNext.telemetrySeq=2;
    quietNext.sourceSequenceRange={start:10,endExclusive:15};
    quietNext.audioSampleRange={start:4800,endExclusive:7200};
    quietNext.sourceTimeUs=150000;
    quietNext.publishedTimeUs=151000;
    sendMsg(quietNext);

    assert.equal(fl.querySelector('.meter-peak').hidden,false,'quiet snapshot retains peak marker during hold on FL');
    assert.equal(fl.classList.contains('clipped'),true,'FL preserves .clipped latch across silent snapshot');
    assert.equal(fl.querySelector('.peak-value').textContent,'+6.0','FL preserves peak-hold readout');
    assert.equal(session.getEl('clipSummary').textContent,'1 路 ≥ 0 dBFS','panel clip count stays latched');
    rows=inspectorRows();
    assert.equal(rows['满刻度及以上快照'],'2','silent snapshot does not alter latched Snapshots ≥ 0 dBFS count');

    // Snapshot with sampleCount === 0 hides peak marker while preserving prior clip latch.
    const noDataNext=structuredClone(quietNext);
    noDataNext.telemetrySeq=3;
    noDataNext.sourceSequenceRange={start:15,endExclusive:20};
    noDataNext.audioSampleRange={start:7200,endExclusive:9600};
    noDataNext.sourceTimeUs=200000;
    noDataNext.publishedTimeUs=201000;
    noDataNext.coverage['render-ready']={expectedSamples:2400,validSamples:0,ratio:0};
    noDataNext.droppedBlocks['render-ready']=5;
    noDataNext.taps['render-ready'].quality='gap';
    noDataNext.taps['render-ready'].coverage={expectedSamples:2400,validSamples:0,ratio:0};
    noDataNext.taps['render-ready'].droppedBlocks=5;
    noDataNext.taps['render-ready'].snapshotComplete=false;
    for(const ch of noDataNext.taps['render-ready'].channels){
      ch.validDurationUs=0;
      ch.meter={sampleCount:0,sumSquares:0,meanSquare:null,samplePeak:null,rmsDbfs:null,peakDbfs:null,silent:false,overFullScale:false};
    }
    sendMsg(noDataNext);
    const center=channelNode('C');
    assert.equal(center.querySelector('.meter-peak').hidden,true,'sampleCount === 0 hides peak marker');
    assert.equal(center.querySelector('.value').textContent,'无数据','sampleCount === 0 shows no data');
    assert.equal(fl.classList.contains('clipped'),true,'sampleCount === 0 preserves prior clip latch on FL');

    // Click Reset clip to clear latches.
    session.getEl('resetClip').click();
    assert.equal(fl.classList.contains('clipped'),false,'Reset clip clears .clipped on FL');
    assert.equal(fl.querySelector('.clip-badge').hidden,true,'Reset clip hides CLIP badge');
    assert.equal(fl.querySelector('.channel-role').hidden,false,'Reset clip restores role tag');
    assert.equal(fl.querySelector('.peak-value').textContent,'–','Reset clip clears peak-hold readout');
    assert.equal(session.getEl('clipSummary').hidden,true,'Reset clip hides panel clip summary');
    assert.equal(session.getEl('resetClip').disabled,true,'Reset clip disables itself after reset');
    rows=inspectorRows();
    assert.equal(rows['峰值保持'],'– dBFS','inspector clears Peak hold after reset');
    assert.equal(rows['DSP 前电平'],'不可用','a reset does not turn a missing sample into a safe level');
    assert.equal(rows['满刻度及以上快照'],'0','inspector resets Snapshots ≥ 0 dBFS to 0');

    // Re-latch clip then verify scope change (streamEpoch change) clears it.
    const clipAgain=structuredClone(overFullScaleJson);
    clipAgain.telemetrySeq=4;
    clipAgain.sourceSequenceRange={start:20,endExclusive:25};
    clipAgain.audioSampleRange={start:9600,endExclusive:12000};
    clipAgain.sourceTimeUs=250000;
    clipAgain.publishedTimeUs=251000;
    sendMsg(clipAgain);
    assert.equal(fl.classList.contains('clipped'),true,'FL re-latches on new clipping snapshot');

    const newScope=structuredClone(silenceJson);
    newScope.streamEpoch=1;
    newScope.telemetrySeq=0;
    sendMsg(newScope);
    assert.equal(fl.classList.contains('clipped'),false,'scope change clears prior clip latch');
    assert.equal(session.getEl('clipSummary').hidden,true,'scope change hides clip summary');

    // History window derives peakDbfs and overFullScale from samplePeak, reporting >=1 for clipped channels and 0/unavailable otherwise.
    session.windowButtons[1].click();
    await flushMicrotasks();
    fl.click();
    assert.equal(fl.classList.contains('clipped'),true,'history window derives overFullScale from samplePeak > 1');
    assert.equal(fl.querySelector('.meter-peak').hidden,false,'history window displays peak marker');
    assert.equal(fl.querySelector('.meter-peak').style.transform,'translateY(-100%)','history peak marker clamps at 100%');
    assert.equal(fl.querySelector('.peak-value').textContent,'+6.0','history peak readout shows signed positive dBFS');
    assert.equal(session.getEl('clipSummary').textContent,'1 路 ≥ 0 dBFS','history clip summary reflects overFullScale channels');
    rows=inspectorRows();
    assert.equal(rows['DSP 前电平'],'达到或超过 0 dBFS','inspector shows Over 0 dBFS for clipped history channel');
    assert.equal(rows['峰值保持'],'+6.0 dBFS','inspector shows derived history Peak hold');
    assert.equal(rows['满刻度及以上快照'],'≥1','clipped history channel reports ≥1 instead of exact count 1');

    fr.click();
    rows=inspectorRows();
    assert.equal(rows['满刻度及以上快照'],'0','unclipped history channel with valid samples reports 0');

    // History window with no valid samples reports unavailable clip count.
    session.windowButtons[2].click();
    await flushMicrotasks();
    fl.click();
    rows=inspectorRows();
    assert.equal(rows['满刻度及以上快照'],'不可用','history channel with no peak data reports unavailable');

    // Re-select clipped 600s history window, then switch streamEpoch: incompatible history must be invalidated.
    historyFetchCount=0;
    session.windowButtons[1].click();
    await flushMicrotasks();
    assert.equal(session.windowButtons[1].getAttribute('aria-pressed'),'true','600s history window button is active before epoch switch');
    assert.equal(fl.classList.contains('clipped'),true,'FL shows clipped state from epoch 1 history before switch');

    const epochTwo=structuredClone(silenceJson);
    epochTwo.streamEpoch=2;
    epochTwo.telemetrySeq=0;
    sendMsg(epochTwo);
    assert.equal(session.windowButtons[0].getAttribute('aria-pressed'),'true','epoch switch while history is selected resets window back to live');
    assert.equal(session.windowButtons[1].getAttribute('aria-pressed'),'false','epoch switch deactivates prior history window button');
    assert.equal(fl.classList.contains('clipped'),false,'epoch switch clears clipped state from old epoch history');
    assert.equal(fl.querySelector('.peak-value').textContent,'−∞','epoch switch clears peak-hold readout from old epoch history');
    assert.equal(session.getEl('clipSummary').hidden,true,'epoch switch hides clip summary from old epoch history');
    fl.click();
    rows=inspectorRows();
    assert.equal(rows['DSP 前电平'],'正常','inspector shows clean status for new epoch');
    assert.equal(rows['满刻度及以上快照'],'0','inspector shows 0 clipped snapshots for new epoch');

    // In-flight history fetch from epoch 2 is discarded when epoch 3 arrives before response resolves.
    session.windowButtons[1].click();
    await flushMicrotasks();
    assert.ok(pendingHistoryFetch,'in-flight history fetch started for epoch 2');
    const epochThree=structuredClone(silenceJson);
    epochThree.streamEpoch=3;
    epochThree.telemetrySeq=0;
    sendMsg(epochThree);
    pendingHistoryFetch.resolve({
      ok:true,
      status:200,
      json:async()=>({...structuredClone(historyOverFullScale),streamEpoch:2}),
    });
    await flushMicrotasks();
    assert.equal(session.windowButtons[0].getAttribute('aria-pressed'),'true','stale in-flight history response does not reactivate history window');
    assert.equal(fl.classList.contains('clipped'),false,'stale in-flight clipped history does not bleed into epoch 3');
  }finally{session.cleanup();}
}

// A snapshot and an imported history window can belong to different routes.
// Only the layout matching the active view may supply spatial coordinates.
{
  const session=await runAppSession({
    search:'?demo=1&mode=spectrum',locale:'en',
    fetchHandler:async()=>({ok:false,status:404,json:async()=>({})}),
  });
  try{
    const {getEl,modeButtons:[navigation,spectrum],windowButtons:[instant,tenMinutes]}=session;
    const load=(...messages)=>getEl('file').onchange({target:{files:messages.map(message=>{
      const data=JSON.stringify(message);
      return {size:data.length,text:async()=>data};
    })}});
    const text=id=>getEl(id).textContent;
    const select=id=>getEl('objectSelect').dispatch('change',{target:{value:id}});
    const inspector=()=>Object.fromEntries(getEl('inspector').children.map(row=>row.children.map(node=>node.textContent)));
    const history={...historyPartial600Json,routeId:'archive-route',channels:[...historyPartial600Json.channels].reverse()};
    const archiveLayout={...layout714Json,routeId:history.routeId};
    await load(layout714Json,silenceJson,history);
    assert.equal(text('layoutLabel'),'Unknown layout · Channel table');
    assert.equal(text('locatedCount'),'0 directional');
    assert.equal(getEl('azimuthPicker').disabled,true);
    assert.equal(text('coverageTitle'),'Window coverage');
    assert.equal(text('coverage'),'0.3%');
    assert.match(text('footerState'),/^archive-route /);
    assert.equal(getEl('channels').children[0].dataset.channel,'TBR','unmatched layout cannot reorder the history table');
    select('FL');
    assert.equal(inspector().Spatialization,'Unknown');
    assert.equal(inspector().RMS,'−3.0 dBFS','unmatched history still supplies measured channel energy');
    assert.equal(text('azimuthValue'),'');
    select('LFE');
    assert.equal(inspector().Spatialization,'Non-directional');
    select('FL');
    navigation.click();
    assert.equal(text('layoutLabel'),'7.1.4 · Ideal');
    assert.equal(text('coverage'),'100%');
    assert.match(text('footerState'),/^fixture-route /);
    assert.equal(inspector().Spatialization,'Unknown','meter bank remains on the history window');
    spectrum.click();
    assert.equal(text('layoutLabel'),'Unknown layout · Channel table');
    getEl('pause').click();
    instant.click();
    assert.equal(text('layoutLabel'),'7.1.4 · Ideal');
    assert.equal(text('coverageTitle'),'Coverage');
    assert.equal(text('locatedCount'),'11 directional');
    assert.equal(text('azimuthValue'),'L · −30.0°');
    assert.equal(inspector().Spatialization,'Ideal direction');
    assert.equal(inspector().RMS,'−∞ dBFS');
    assert.equal(getEl('channels').children[0].dataset.channel,'FL');
    tenMinutes.click();
    assert.equal(text('layoutLabel'),'Unknown layout · Channel table','cached import can be reselected while paused');
    await load(archiveLayout);
    assert.equal(text('layoutLabel'),'Unknown layout · Channel table','pause retains its frozen layout');
    getEl('pause').click();
    assert.equal(text('layoutLabel'),'7.1.4 · Ideal','matching history wins over the unrelated snapshot');
    assert.equal(text('azimuthValue'),'L · −30.0°');
    assert.equal(inspector().Spatialization,'Ideal direction');
    instant.click();
    assert.equal(text('layoutLabel'),'Unknown layout · Channel table');
    assert.equal(text('azimuthValue'),'');
    assert.equal(inspector().Spatialization,'Unknown');
    await load(archiveLayout,history);
    assert.equal(instant.disabled,true,'history-only imports do not fabricate a snapshot');
    assert.equal(text('locatedCount'),'11 directional');
    getEl('azimuthPicker').dispatch('keydown',{key:'ArrowRight'});
    assert.equal(getEl('objectSelect').value,'FL');
    getEl('azimuthPicker').dispatch('keydown',{key:'ArrowLeft'});
    assert.equal(getEl('objectSelect').value,'TBR');
    navigation.click();
    assert.equal(getEl('azimuthPicker').disabled,true);
    assert.equal(getEl('objectSelect').disabled,true);
  }finally{session.cleanup();}
}

// Pending requests never replace a frozen view until validated. Returning to
// the snapshot invalidates any later response for the abandoned window.
{
  const first=deferred(),second=deferred();
  const session=await runAppSession({
    search:'?demo=1&mode=spectrum',locale:'en',
    fetchHandler:async url=>{
      if(url.endsWith('history-partial-600.json'))return first.promise;
      if(url.endsWith('history-silent-3600.json'))return second.promise;
      return {ok:false,status:404,json:async()=>({})};
    },
  });
  try{
    const {getEl,windowButtons:[instant,tenMinutes,hour]}=session;
    getEl('pause').click();
    getEl('azimuthPicker').click();
    tenMinutes.click();
    assert.equal(tenMinutes.getAttribute('aria-busy'),'true');
    assert.equal(instant.getAttribute('aria-pressed'),'true');
    assert.equal(getEl('sceneContext').textContent,'Channel energy view');
    assert.equal(getEl('azimuthValue').textContent,'L · −30.0°');
    first.resolve({ok:true,json:async()=>structuredClone(historyPartial600Json)});
    await flushMicrotasks();
    assert.equal(tenMinutes.getAttribute('aria-pressed'),'true');
    assert.equal(getEl('coverage').textContent,'0.3%');
    assert.equal(getEl('sceneContext').textContent,'10 min · Channel energy');
    hour.click();
    assert.equal(getEl('historyNote').textContent,'Loading history…');
    assert.equal(tenMinutes.getAttribute('aria-pressed'),'true');
    assert.equal(getEl('coverage').textContent,'0.3%');
    assert.equal(getEl('azimuthValue').textContent,'L · −30.0°');
    instant.click();
    second.resolve({ok:true,json:async()=>JSON.parse(readFileSync(new URL('../../contracts/visualization/v0/fixtures/history-silent-3600.json',import.meta.url),'utf8'))});
    await flushMicrotasks();
    assert.equal(hour.getAttribute('aria-busy'),'false');
    assert.equal(instant.getAttribute('aria-pressed'),'true');
    assert.equal(getEl('sceneContext').textContent,'Channel energy view');
    assert.equal(getEl('coverage').textContent,'100%');
    assert.equal(getEl('azimuthValue').textContent,'L · −30.0°');
  }finally{session.cleanup();}
}

// Scenario K: Responsive layout, mobile .top-status.source-tag relocation, unwrapped #headingStatus, non-overlapping .scale ticks, and 740px .signal-inspector compaction.
{
  // Verify shell.js relocates Observatory's .top-status div into #shellActions on mobile and restores it before #shellMenu on desktop.
  for(const kind of ['observatory','configuration']){
    let isCompact=true;
    let changeHandler=null;
    let domReady=null;
    const relocated=[];
    const themeToggle={setAttribute(){},addEventListener(){}};
    const toggle={
      attrs:{},
      setAttribute(k,v){this.attrs[k]=String(v);},
      addEventListener(){},
      focus(){},
      contains(){return false;},
      before(node){relocated.push(['before-toggle',node]);},
    };
    const tools={
      inert:false,
      contains(){return false;},
      prepend(node){relocated.push(['prepend-tools',node]);},
    };
    const statusNode=kind==='configuration'?{tagName:'DETAILS',open:true}:{tagName:'DIV'};
    const sandbox={
      document:{
        documentElement:{dataset:{},classList:{toggle(){},remove(){}}},
        getElementById(id){
          if(id==='themeToggle')return themeToggle;
          if(id==='shellMenu')return toggle;
          if(id==='shellActions')return tools;
          if(id==='sessionDetails')return kind==='configuration'?statusNode:null;
          return null;
        },
        querySelector(sel){
          if(sel==='.merula-topbar > .top-status'&&kind==='observatory')return statusNode;
          return null;
        },
        addEventListener(type,fn){if(type==='DOMContentLoaded')domReady=fn;},
      },
      window:{addEventListener(){}},
      localStorage:{getItem(){return null;},setItem(){}},
      matchMedia(query){
        if(query==='(max-width: 767px)'){
          return {
            get matches(){return isCompact;},
            addEventListener(type,fn){if(type==='change')changeHandler=fn;},
          };
        }
        return {matches:false};
      },
      setTimeout,
      clearTimeout,
    };
    vm.runInNewContext(shellJs,sandbox);
    domReady();
    assert.deepEqual(relocated[0],['prepend-tools',statusNode],`${kind}: mobile prepends status into #shellActions`);
    if(kind==='configuration')assert.equal(statusNode.open,false,'configuration: closes #sessionDetails on sync');
    else assert.equal('open' in statusNode,false,'observatory: does not add open property to div.top-status');
    isCompact=false;
    changeHandler();
    assert.deepEqual(relocated[1],['before-toggle',statusNode],`${kind}: desktop restores status before #shellMenu`);
  }

  // Shared mobile .shell-actions .top-status rule lives in shell.css, not duplicated in configuration.css.
  assert.match(shellCss,/\.shell-actions\s+\.top-status\s*\{[^}]*display:\s*flex/,'shell.css exposes .top-status inside mobile #shellActions');
  assert.doesNotMatch(configurationCss,/\.shell-actions\s+\.top-status\s*\{/,'configuration.css relies on shared shell.css mobile .top-status rule');

  // Observatory CSS contracts: unwrapped #headingStatus, non-overlapping .scale ticks, compact 740px inspector, and scroll fade.
  const summaryValueRule=observatoryCss.match(/\.signal-inspector\s+summary\s*>\s*:nth-child\(2\)\s*\{[^}]*\}/)?.[0]??'';
  assert.ok(summaryValueRule,'observatory.css defines .signal-inspector summary > :nth-child(2)');
  assert.match(summaryValueRule,/white-space:\s*normal/,'#headingStatus wraps cleanly');
  assert.doesNotMatch(summaryValueRule,/text-overflow:\s*ellipsis|white-space:\s*nowrap/,'#headingStatus does not truncate with ellipsis');
  assert.match(observatoryCss,/#headingPanel\s*>\s*summary\s*\{[^}]*align-items:\s*flex-start/,'#headingPanel > summary aligns Motion label and chevron to top');

  const scaleRule=observatoryCss.match(/^\s*\.scale\s*\{[^}]*\}/m)?.[0]??'';
  assert.match(scaleRule,/grid-template-columns:\s*40fr\s+30fr\s+20fr\s+10fr\s+auto\s+auto/,'.scale gives 0 and dBFS explicit non-zero auto columns');
  assert.doesNotMatch(observatoryCss,/\.scale\s+span[^{]*\{[^}]*text-indent:\s*-/,'.scale removes negative text-indent shifts that collided -6 and 0');
  assert.match(observatoryCss,/\.scale\s+i\s*\{[^}]*grid-column:\s*1\s*\/\s*5/,'.scale gradient bar spans the four proportional dBFS intervals');

  assert.match(observatoryCss,/@media\s*\(min-width:\s*768px\)\s*and\s*\(max-height:\s*740px\)\s*\{/,'.signal-inspector has compact height breakpoint at max-height: 740px');
  assert.match(observatoryCss,/\.signal-inspector\[data-scroll-more="true"\]::after\s*\{[^}]*linear-gradient/,'.signal-inspector shows bottom scroll-affordance fade when overflowing');
}

// Parallel init() static JSON fetches verified deterministically via deferred() gates.
{
  const initUrls=[
    '/contracts/visualization/v0/schema.json',
    '/contracts/visualization/v0/fixtures/silence.json',
    '/contracts/visualization/v0/fixtures/layout.json',
  ];
  const gates=Object.fromEntries(initUrls.map(url=>[url,deferred()]));
  let inFlight=0,maxInFlight=0;
  const seenInitUrls=new Set();
  const session=await runAppHarness({
    search:'?demo=1',
    locale:'en',
    fetchHandler:async()=>({ok:false,status:404,json:async()=>({})}),
    beforeImport(){
      const baseFetch=globalThis.fetch;
      globalThis.fetch=async(input,init)=>{
        const url=String(input);
        if(url in gates){
          seenInitUrls.add(url);
          inFlight++;
          maxInFlight=Math.max(maxInFlight,inFlight);
          try{
            await gates[url].promise;
            return await baseFetch(input,init);
          }finally{
            inFlight--;
          }
        }
        return baseFetch(input,init);
      };
    },
  });
  try{
    assert.equal(seenInitUrls.size,3,'init() fetches schema.json, fixtures/silence.json, and fixtures/layout.json');
    assert.equal(inFlight,3,'init() holds all three startup JSON fetches in flight simultaneously before any resolves');
    assert.equal(maxInFlight,3,'init() dispatches all three startup JSON fetches concurrently');
    for(const url of initUrls)gates[url].resolve();
    await flushMicrotasks();
    assert.equal(inFlight,0,'init() settles all three startup JSON fetches');
    assert.equal(session.getEl('layoutLabel').textContent,'7.1.4 · Ideal','init() validates layout after concurrent fetches resolve');
  }finally{
    for(const url of initUrls)gates[url].resolve();
    session.cleanup();
  }
}

// Parallel loadReplay() fetches (with and without ?voice=probe), ordered assertion messages, and replayGeneration cancellation.
{
  const validManifest={
    replayVersion:1,
    dataOrigin:'measured',
    playbackKind:'recorded-source-offline-rerender',
    frameRateHz:10,
    frameCount:1,
    framesPerChunk:10,
    durationUs:100000,
    chunks:[{file:'chunk-000.json',firstFrame:0,frames:1,bytes:1024}],
  };
  const validVoiceCandidates={
    version:1,
    label:'speech-candidate',
    frameRateHz:10,
    frameCount:1,
    analyzedTracks:1,
    intervalsBySlot:{},
  };
  const validChunk=[{...structuredClone(silenceJson),telemetrySeq:0}];

  // 1. With ?voice=probe: lazy probe via #settings opens #loadReplay, then manifest, layout, and voice-candidates are fetched concurrently.
  {
    const gates={
      '/replay/manifest.json':deferred(),
      '/replay/layout.json':deferred(),
      '/replay/voice-candidates.json':deferred(),
    };
    let inFlight=0,maxInFlight=0;
    const session=await runAppSession({
      search:'?demo=1&voice=probe',
      locale:'en',
      fetchHandler:async(url)=>{
        if(url in gates){
          inFlight++;
          maxInFlight=Math.max(maxInFlight,inFlight);
          try{return await gates[url].promise;}
          finally{inFlight--;}
        }
        if(url==='/replay/chunk-000.json')return {ok:true,status:200,json:async()=>structuredClone(validChunk)};
        return {ok:false,status:404,json:async()=>({})};
      },
    });
    try{
      assert.equal(maxInFlight,0,'init() does not probe /replay/manifest.json on startup');
      // Open #connection via #settings to trigger the one-time lazy probeReplayAvailability().
      session.getEl('settings').onclick();
      await flushMicrotasks(2);
      assert.equal(maxInFlight,1,'opening #settings triggers lazy probeReplayAvailability() GET /replay/manifest.json');
      gates['/replay/manifest.json'].resolve({ok:true,status:200,json:async()=>structuredClone(validManifest)});
      await flushMicrotasks();
      assert.equal(session.getEl('loadReplay').hidden,false,'lazy probe reveals #loadReplay when manifest is available');

      inFlight=0;maxInFlight=0;
      gates['/replay/manifest.json']=deferred();
      gates['/replay/layout.json']=deferred();
      gates['/replay/voice-candidates.json']=deferred();

      const loadPromise=session.getEl('loadReplay').onclick();
      await flushMicrotasks(2);
      assert.equal(maxInFlight,3,'loadReplay() with ?voice=probe dispatches manifest, layout, and voice-candidates concurrently');
      gates['/replay/manifest.json'].resolve({ok:true,status:200,json:async()=>structuredClone(validManifest)});
      gates['/replay/layout.json'].resolve({ok:true,status:200,json:async()=>structuredClone(layout714Json)});
      gates['/replay/voice-candidates.json'].resolve({ok:true,status:200,json:async()=>structuredClone(validVoiceCandidates)});
      await loadPromise;
      await flushMicrotasks();
      assert.equal(session.getEl('replayBar').hidden,false,'loadReplay() reveals #replayBar after concurrent fetches succeed');
      assert.ok(session.noticeHistory.some(msg=>/voice/i.test(msg)),'loadReplay() emits voice candidates loaded notice');
    }finally{session.cleanup();}
  }

  // 2. Without ?voice=probe: manifest and layout fetched concurrently; voice-candidates is not fetched.
  {
    const gates={
      '/replay/manifest.json':deferred(),
      '/replay/layout.json':deferred(),
    };
    let inFlight=0,maxInFlight=0,voiceRequested=false;
    const session=await runAppSession({
      search:'?demo=1&dev=1',
      locale:'en',
      fetchHandler:async(url)=>{
        if(url==='/replay/voice-candidates.json'){voiceRequested=true;return {ok:false,status:404,json:async()=>({})};}
        if(url in gates){
          inFlight++;
          maxInFlight=Math.max(maxInFlight,inFlight);
          try{return await gates[url].promise;}
          finally{inFlight--;}
        }
        if(url==='/replay/chunk-000.json')return {ok:true,status:200,json:async()=>structuredClone(validChunk)};
        return {ok:false,status:404,json:async()=>({})};
      },
    });
    try{
      const loadPromise=session.getEl('loadReplay').onclick();
      await flushMicrotasks(2);
      assert.equal(maxInFlight,2,'loadReplay() without ?voice=probe dispatches manifest and layout concurrently');
      assert.equal(voiceRequested,false,'loadReplay() without ?voice=probe does not fetch voice-candidates.json');
      gates['/replay/manifest.json'].resolve({ok:true,status:200,json:async()=>structuredClone(validManifest)});
      gates['/replay/layout.json'].resolve({ok:true,status:200,json:async()=>structuredClone(layout714Json)});
      await loadPromise;
      await flushMicrotasks();
      assert.equal(session.getEl('replayBar').hidden,false,'loadReplay() completes without voice probe');
    }finally{session.cleanup();}
  }

  // 3. Ordered assertion messages preserved when multiple replay files fail simultaneously.
  for(const [label,search,responses,expectedPattern] of [
    ['manifest missing before layout missing','?demo=1&dev=1',{manifest:{ok:false,status:404,json:async()=>({})},layout:{ok:false,status:404,json:async()=>({})}},/replay|manifest|not found|unavailable/i],
    ['origin mismatch before layout missing','?demo=1&dev=1',{manifest:{ok:true,status:200,json:async()=>({...validManifest,dataOrigin:'synthetic'})},layout:{ok:false,status:404,json:async()=>({})}},/measured|origin|recorded/i],
    ['layout missing before voice labels missing','?demo=1&dev=1&voice=probe',{manifest:{ok:true,status:200,json:async()=>structuredClone(validManifest)},layout:{ok:false,status:404,json:async()=>({})},voice:{ok:false,status:404,json:async()=>({})}},/layout/i],
  ]){
    const session=await runAppSession({
      search,
      locale:'en',
      fetchHandler:async(url)=>{
        if(url==='/replay/manifest.json')return responses.manifest;
        if(url==='/replay/layout.json')return responses.layout;
        if(url==='/replay/voice-candidates.json')return responses.voice;
        return {ok:false,status:404,json:async()=>({})};
      },
    });
    try{
      await session.getEl('loadReplay').onclick();
      await flushMicrotasks();
      assert.match(session.getEl('notice').textContent,expectedPattern,`Ordered replay assertion preserved (${label})`);
    }finally{session.cleanup();}
  }

  // 4. replayGeneration stale-load cancellation when user switches source mid-fetch.
  {
    const manifestGate=deferred(),layoutGate=deferred();
    const session=await runAppSession({
      search:'?demo=1&dev=1',
      locale:'en',
      fetchHandler:async(url)=>{
        if(url==='/replay/manifest.json')return manifestGate.promise;
        if(url==='/replay/layout.json')return layoutGate.promise;
        if(url==='/replay/chunk-0.json')return {ok:true,status:200,json:async()=>[structuredClone(silenceJson)]};
        return {ok:false,status:404,json:async()=>({})};
      },
    });
    try{
      const staleLoad=session.getEl('loadReplay').onclick();
      await flushMicrotasks(2);
      // Cancel replay by switching to demo mode while replay fetches are in flight.
      session.getEl('liveSwitchDemo').click();
      await flushMicrotasks(2);
      manifestGate.resolve({ok:true,status:200,json:async()=>structuredClone(validManifest)});
      layoutGate.resolve({ok:true,status:200,json:async()=>structuredClone(layout714Json)});
      await staleLoad;
      await flushMicrotasks();
      assert.equal(session.getEl('replayBar').hidden,true,'Stale loadReplay() response is ignored after replayGeneration advances');
    }finally{session.cleanup();}
  }
}

// Scenario L: Steady-state 10 Hz live telemetry benchmark and regression guard for cached DOM handles,
// dirty-checked writes, memoized URL origin parsing, layout lookup map, and deferred inspector scroll sync.
{
  const sockets=[];
  class LiveBenchWebSocket {
    static CONNECTING=0;
    static OPEN=1;
    static CLOSING=2;
    static CLOSED=3;
    constructor(url){
      this.url=String(url);
      this.readyState=LiveBenchWebSocket.CONNECTING;
      this.sent=[];
      sockets.push(this);
      queueMicrotask(()=>{
        this.readyState=LiveBenchWebSocket.OPEN;
        this.onopen?.();
      });
    }
    send(data){this.sent.push(data);}
    close(){this.readyState=LiveBenchWebSocket.CLOSED;}
  }

  let querySelectorCalls=0;
  let urlAllocations=0;
  let layoutGeometryReads=0;
  const domWrites={};
  const rafQueue=[];
  const resizeCallbacks=[];
  let inspectorScrollHeight=900;
  let inspectorClientHeight=400;
  let inspectorScrollTop=0;
  const inspectorRail=new MockElement('aside');
  Object.defineProperties(inspectorRail,{
    scrollHeight:{get(){layoutGeometryReads++;return inspectorScrollHeight;},configurable:true},
    clientHeight:{get(){layoutGeometryReads++;return inspectorClientHeight;},configurable:true},
    scrollTop:{get(){layoutGeometryReads++;return inspectorScrollTop;},set(v){inspectorScrollTop=v;},configurable:true},
  });

  const OrigURL=globalThis.URL;
  const OrigResizeObserver=globalThis.ResizeObserver;
  class TrackingURL extends OrigURL {
    constructor(...args){
      urlAllocations++;
      super(...args);
    }
  }
  class TrackingResizeObserver {
    constructor(cb){this.cb=cb;this.targets=[];}
    observe(target){this.targets.push(target);resizeCallbacks.push({target,cb:this.cb});}
    disconnect(){}
  }

  function trackProp(obj,prop,label){
    let val=obj[prop];
    Object.defineProperty(obj,prop,{
      configurable:true,
      enumerable:true,
      get(){return val;},
      set(next){domWrites[label]=(domWrites[label]||0)+1;val=next;},
    });
  }
  function trackClassList(el,label){
    const origToggle=el.classList.toggle.bind(el.classList);
    el.classList.toggle=(name,force)=>{
      domWrites[`${label}.classList.${name}`]=(domWrites[`${label}.classList.${name}`]||0)+1;
      return origToggle(name,force);
    };
  }
  function trackDatasetProp(el,prop,label){
    let val=el.dataset[prop];
    Object.defineProperty(el.dataset,prop,{
      configurable:true,
      enumerable:true,
      get(){return val;},
      set(next){domWrites[`${label}.dataset.${prop}`]=(domWrites[`${label}.dataset.${prop}`]||0)+1;val=next;},
    });
  }

  const session=await runAppHarness({
    search:'',
    hash:'',
    locale:'en',
    WebSocket:LiveBenchWebSocket,
    requestAnimationFrame:cb=>{rafQueue.push(cb);return rafQueue.length;},
    fetchHandler:async url=>{
      if(url.endsWith('/v1/capabilities'))return {ok:true,status:200,json:async()=>makeCaps('fixture-route')};
      if(url.endsWith('/layout'))return {ok:true,status:200,json:async()=>structuredClone(layout714Json)};
      if(url.endsWith('/signal-path'))return {ok:false,status:404,json:async()=>null};
      return {ok:false,status:404,json:async()=>({})};
    },
    beforeImport({getEl,sourceTag,liveDot}){
      globalThis.URL=TrackingURL;
      globalThis.ResizeObserver=TrackingResizeObserver;
      const baseQuerySelector=globalThis.document.querySelector.bind(globalThis.document);
      globalThis.document.querySelector=selector=>{
        querySelectorCalls++;
        if(selector==='.signal-inspector')return inspectorRail;
        return baseQuerySelector(selector);
      };
      // Track writes on status bar, summary header, channel metadata, upmix, and inspector elements.
      for(const id of [
        'liveStatus','liveDetail','liveEndpoint','sourceAddress','liveReconnect','liveDisconnect',
        'connect','inputQuality','outputQuality','layoutLabel','sourceLabel','quality','objectCount',
        'coverageTitle','coverage','drops','footerState','channelLayout','channelCaption','clipSummary',
        'historyNote','selectionTitle','pcmUpmixedBedStatus',
      ]){
        trackProp(getEl(id),'textContent',`${id}.textContent`);
      }
      for(const id of [
        'offlineOverlay','demo','liveEndpoint','liveBarSep','liveDetail','liveReconnect','liveDisconnect',
        'liveEditEndpoint','liveSwitchDemo','liveConnectLive','connect','clipSummary','objectDetails',
        'pcmUpmixedBed','pcmUpmixedBedRows',
      ]){
        trackProp(getEl(id),'hidden',`${id}.hidden`);
      }
      for(const id of ['connect','resetClip','objectSelect','clearSelection']){
        trackProp(getEl(id),'disabled',`${id}.disabled`);
      }
      trackProp(getEl('quality'),'title','quality.title');
      trackClassList(getEl('liveBar'),'liveBar');
      trackClassList(sourceTag,'sourceTag');
      trackClassList(liveDot,'liveDot');
      trackClassList(getEl('inspector'),'inspector');
      trackClassList(getEl('historyNote'),'historyNote');
      trackDatasetProp(sourceTag,'state','sourceTag');
      trackDatasetProp(getEl('inputQuality'),'quality','inputQuality');
      trackDatasetProp(getEl('outputQuality'),'quality','outputQuality');
      trackDatasetProp(getEl('notice'),'tone','notice');
    },
    afterCleanup(){
      globalThis.URL=OrigURL;
      globalThis.ResizeObserver=OrigResizeObserver;
    },
  });

  const resetCounters=()=>{
    querySelectorCalls=0;
    urlAllocations=0;
    layoutGeometryReads=0;
    for(const k of Object.keys(domWrites))domWrites[k]=0;
  };
  const totalDomWrites=()=>Object.values(domWrites).reduce((a,b)=>a+b,0);
  const flushNonLoopRafs=()=>{
    // Drain any scroll-sync rAF callbacks (distinct from the main init loop).
    const pending=[];
    for(let i=rafQueue.length-1;i>=0;i--){
      if(rafQueue[i].name!=='loop')pending.unshift(rafQueue.splice(i,1)[0]);
    }
    for(const cb of pending)cb(performance.now());
    return pending.length;
  };

  try{
    const ws=sockets[0];
    assert.ok(ws,'benchmark session opens live WebSocket');
    ws.onmessage({data:JSON.stringify({
      schemaVersion:'0.1.0',
      messageType:'negotiated',
      routeId:'fixture-route',
      mode:'both',
      publishRateHz:10,
      bands:['all'],
    })});

    const makeSteadySnapshot=seq=>{
      const m=structuredClone(silenceJson);
      m.routeId='fixture-route';
      m.sessionId='steady-session';
      m.streamEpoch=0;
      m.telemetrySeq=seq;
      m.sourceSequenceRange={start:seq*10,endExclusive:(seq+1)*10};
      m.audioSampleRange={start:seq*4800,endExclusive:(seq+1)*4800};
      m.sourceTimeUs=(seq+1)*100000;
      m.publishedTimeUs=m.sourceTimeUs+1000;
      for(const name of Object.keys(m.taps)){
        const tap=m.taps[name];
        tap.coverage={expectedSamples:4800,validSamples:4800,ratio:1};
        m.coverage[name]={...tap.coverage};
      }
      for(const ch of m.taps['render-ready'].channels){
        ch.meter={sampleCount:4800,sumSquares:0,meanSquare:0,samplePeak:0,rmsDbfs:null,peakDbfs:null,silent:true,overFullScale:false};
        ch.validDurationUs=100000;
      }
      const objRms=0.1,objPeak=0.2;
      m.taps['decoded-input'].objects=[{
        objectKey:{sessionId:'steady-session',streamEpoch:0,slot:1,generation:1},
        sourceIdent:101,
        kind:'dynamic',
        staticType:null,
        spatial:{position:[1,0,-1],positionValid:true,coordinateSystem:'listener-relative-x-right-y-up-z-back',provenance:'raw',units:'source-unverified',rendererPosition:[Math.SQRT1_2,Math.SQRT1_2,0],rendererTransform:'normalize-x-negz-y'},
        meter:{sampleCount:4800,sumSquares:objRms*objRms*4800,meanSquare:objRms*objRms,samplePeak:objPeak,rmsDbfs:10*Math.log10(objRms*objRms),peakDbfs:20*Math.log10(objPeak),silent:false,overFullScale:false},
        activeDurationUs:100000,
        applicationName:'MerulaBench',
        sourceCategory:null,
      }];
      return m;
    };

    // Warm up with first snapshot and flush initial deferred scroll sync.
    ws.onmessage({data:JSON.stringify(makeSteadySnapshot(0))});
    assert.equal(session.getEl('objectCount').textContent,'1','warmup snapshot is accepted and renders 1 active object');
    flushNonLoopRafs();
    assert.equal(inspectorRail.dataset.scrollMore,'true','initial deferred scroll check marks overflowing inspectorRail');

    // Run 20 steady-state 10 Hz snapshots with identical metadata.
    resetCounters();
    const rafsBefore=rafQueue.length;
    for(let seq=1;seq<=20;seq++){
      ws.onmessage({data:JSON.stringify(makeSteadySnapshot(seq))});
    }
    assert.equal(querySelectorCalls,0,'steady-state 10 Hz snapshots execute 0 document.querySelector calls');
    assert.equal(urlAllocations,0,'steady-state 10 Hz snapshots allocate 0 new URL instances');
    assert.equal(layoutGeometryReads,0,'steady-state 10 Hz snapshots execute 0 inspectorRail layout geometry reads');
    assert.equal(rafQueue.length-rafsBefore,0,'steady-state 10 Hz snapshots schedule 0 inspector scroll rAFs');
    assert.equal(totalDomWrites(),0,`steady-state 10 Hz snapshots execute 0 redundant DOM writes (got ${JSON.stringify(domWrites)})`);

    // Select object -> inspector updates synchronously, schedules at most 1 rAF even across repeated snapshots.
    const objKey=session.getEl('objectSelect').children[1].value;
    assert.ok(objKey,'object option is populated');
    resetCounters();
    session.getEl('objectSelect').dispatch('change',{target:{value:objKey}});
    assert.equal(session.getEl('inspector').children.length,4,'selecting object updates inspector rows immediately');
    assert.equal(layoutGeometryReads,0,'selection update defers inspectorRail geometry reads off synchronous updateUI path');
    // Second identical snapshot before rAF fires must not schedule a duplicate rAF.
    ws.onmessage({data:JSON.stringify(makeSteadySnapshot(21))});
    assert.equal(flushNonLoopRafs(),1,'selection/row-count change schedules at most one rAF fallback check');
    assert.ok(layoutGeometryReads>0,'deferred rAF check reads inspectorRail geometry');

    // Steady-state snapshots with object selected still perform 0 querySelector, 0 URL, 0 layout reads, 0 status bar writes.
    resetCounters();
    for(let seq=22;seq<=26;seq++){
      ws.onmessage({data:JSON.stringify(makeSteadySnapshot(seq))});
    }
    assert.equal(querySelectorCalls,0,'selected steady-state snapshots execute 0 document.querySelector calls');
    assert.equal(urlAllocations,0,'selected steady-state snapshots allocate 0 new URL instances');
    assert.equal(layoutGeometryReads,0,'selected steady-state snapshots execute 0 inspectorRail layout geometry reads');
    assert.equal(totalDomWrites(),0,`selected steady-state snapshots execute 0 redundant DOM writes (got ${JSON.stringify(domWrites)})`);

    // Verify scroll, ResizeObserver, and toggle listeners update inspectorRail.dataset.scrollMore accurately.
    inspectorScrollTop=inspectorScrollHeight-inspectorClientHeight;
    inspectorRail.dispatch('scroll');
    assert.equal(inspectorRail.dataset.scrollMore,undefined,'scrolling to bottom clears dataset.scrollMore');

    inspectorScrollTop=0;
    inspectorRail.dispatch('scroll');
    assert.equal(inspectorRail.dataset.scrollMore,'true','scrolling back up restores dataset.scrollMore');

    inspectorClientHeight=950;
    for(const entry of resizeCallbacks)if(entry.target===inspectorRail)entry.cb();
    assert.equal(inspectorRail.dataset.scrollMore,undefined,'ResizeObserver clears dataset.scrollMore when inspector no longer overflows');

    inspectorClientHeight=400;
    inspectorRail.dispatch('toggle');
    assert.equal(inspectorRail.dataset.scrollMore,'true','toggle listener restores dataset.scrollMore when content overflows');

    // Clear selection -> inspector text restores cleanly (proving inspectorText cache invalidation after rows()).
    session.getEl('clearSelection').click();
    assert.ok(session.getEl('inspector').textContent.length>0,'clearing selection restores empty inspector prompt text');
    assert.equal(flushNonLoopRafs(),1,'clearing selection schedules deferred scroll check');

    // Dynamic locale switch invalidates cached text cleanly.
    setLanguage('zh');
    ws.onmessage({data:JSON.stringify(makeSteadySnapshot(27))});
    assert.equal(session.getEl('liveStatus').textContent,'已连接','locale change invalidates cached liveStatus text');
    assert.equal(session.getEl('channelCaption').textContent,'12 声道','locale change invalidates cached channelCaption text');
  }finally{
    session.cleanup();
  }
}

// Scenario: Observatory Signal path inline head-tracking controls, Ctrl+Alt+H shortcut, crossfeed gating, and typed faultDetail.
{
  const recenterCalls=[];
  let statusRecenteredUs=null;
  let signalPathPayload={
    rendererLayout:'7.1.4',deviceLayout:'2.0',outputBackend:'wasapi',
    adapter:'Binaural',binauralMetrics:{mode:1,direct:8,overflow:0,beds:12,fading:0,age_us:500,ild_db:0,ic:0.8},
    rendererInstances:1,input:{spatialBlocks:[1]},
    binauralSettings:{mode:'hrtf',profile:'sadie-h7',decoder:'magls-pc',nearFieldDvf:false},
    headTracking:{source:'opentrack',fresh:true,fault:null,faultDetail:null,recenteredUs:null,frames:100,dropped:0},
    output:{state:'playing',stats:{writtenFrames:480,mode:'shared'}},
  };
  const session=await runAppSession({
    locale:'en',
    fetchHandler:async(url,method,options)=>{
      if(url.endsWith('/v1/capabilities'))return {ok:true,status:200,json:async()=>makeCaps('native-route')};
      if(url.endsWith('/layout'))return {ok:true,status:200,json:async()=>structuredClone(layout714Json)};
      if(url.endsWith('/signal-path'))return {ok:true,status:200,json:async()=>structuredClone(signalPathPayload)};
      if(url==='/api/web/bootstrap')return {ok:true,status:200,json:async()=>({token:'obs-tok'})};
      if(url==='/api/web/status')return {
        ok:true,status:200,
        json:async()=>({backend:{sessionState:'running',session:{id:'obs-sess-1',headTrackingStatus:{fresh:true,fault:null,recenteredUs:statusRecenteredUs}}}}),
      };
      if(url==='/api/web/head-tracking/recenter'){
        assert.equal(method,'POST');
        assert.equal(options?.headers?.['X-NSP-Token'],'obs-tok');
        recenterCalls.push(JSON.parse(options?.body??'{}'));
        return {ok:true,status:200,json:async()=>({queued:true,revisionUs:9000+recenterCalls.length})};
      }
      throw new Error(`Unexpected fetch ${method} ${url}`);
    },
  });
  try{
    const trackingBar=session.getEl('signalPathTracking');
    const recenterBtn=session.getEl('signalPathRecenter');
    const feedback=session.getEl('signalPathTrackingFeedback');
    assert.equal(trackingBar.hidden,false,'signal-path tracking bar is visible when head tracking is active');
    assert.equal(trackingBar.dataset.tone,'live');
    assert.equal(recenterBtn.disabled,false,'recenter button is enabled when tracking is fresh in HRTF mode');

    // Click recenter -> POSTs to /api/web/head-tracking/recenter and confirms when status catches up
    statusRecenteredUs=9001;
    await recenterBtn.onclick();
    await flushMicrotasks();
    assert.deepEqual(recenterCalls,[{sessionId:'obs-sess-1'}]);
    await session.fireNextTimeout();
    assert.match(feedback.textContent,/Forward direction set/);

    // Ctrl+Alt+H shortcut respects input-focus guards and triggers recenter on non-input targets
    let prevented=0;
    const baseShortcut={key:'h',ctrlKey:true,altKey:true,target:{tagName:'BODY'},preventDefault(){prevented++;}};
    for(const ignore of [{repeat:true},{isComposing:true},{target:{tagName:'INPUT'}},{target:{tagName:'SELECT'}},{target:{isContentEditable:true}}]){
      await session.dispatchWindow('keydown',{...baseShortcut,...ignore});
    }
    assert.equal(prevented,0,'input-focus and repeat guards ignore Ctrl+Alt+H');
    statusRecenteredUs=9002;
    await session.dispatchWindow('keydown',baseShortcut);
    assert.equal(prevented,1,'Ctrl+Alt+H triggers recenter from Observatory');
    assert.equal(recenterCalls.length,2);
    await session.fireNextTimeout();

    // Typed faultDetail surfaces warning tone and specific cause in both tracking bar and diagnostics
    signalPathPayload={
      ...signalPathPayload,
      headTracking:{source:'opentrack',fresh:false,fault:'socket',faultDetail:'udpPortInUse',recenteredUs:null,frames:0,dropped:0},
    };
    await session.pollSignalPath();
    assert.equal(trackingBar.dataset.tone,'warn');
    assert.equal(recenterBtn.disabled,true);
    assert.match(feedback.textContent,/UDP port is already in use/);

    // Crossfeed mode disables recenter with fixed-forward copy
    signalPathPayload={
      ...signalPathPayload,
      binauralMetrics:{...signalPathPayload.binauralMetrics,mode:0},
      binauralSettings:{...signalPathPayload.binauralSettings,mode:'crossfeed'},
      headTracking:{source:'opentrack',fresh:true,fault:null,faultDetail:null,recenteredUs:null,frames:100,dropped:0},
    };
    await session.pollSignalPath();
    assert.equal(trackingBar.dataset.tone,'');
    assert.equal(recenterBtn.disabled,true);
    assert.match(feedback.textContent,/Crossfeed stays fixed/);
  }finally{
    session.cleanup();
  }
}

// Scenario: Collapsed signal-path disclosures defer summary/diagnostics DOM writes and flush immediately on toggle or programmatic open.
{
  let pollTick=0;
  let failFetch=false;
  const makeSignalPathPayload=tick=>({
    rendererLayout:'7.1.4',
    deviceLayout:'2.0',
    outputBackend:'wasapi',
    adapter:'Binaural',
    deviceSampleRate:48000,
    binauralMetrics:{mode:1,direct:8,overflow:0,beds:12,fading:0,age_us:500+tick,ild_db:-1.5,ic:0.75},
    binauralSettings:{mode:'hrtf',profile:'sadie-h7',decoder:'magls-pc',nearFieldDvf:false},
    headTracking:{source:'opentrack',fresh:true,fault:null,faultDetail:null,recenteredUs:null,frames:100+tick,dropped:0},
    rendererInstances:1,
    input:{spatialBlocks:[100+tick*10],pcmBlocks:50+tick,pcmUpmixLoaded:false,discardedBlocks:0,queueRejected:0},
    output:{state:'running',spatialAudio:tick>=2?{format:'WindowsSonic',maxDynamicObjects:16,countMismatch:false,doubleSpatialization:true}:null,stats:{writtenFrames:480*(tick+1),mode:'shared'}},
    postDsp:{frames:48000*(tick+1),overFrames:0,peak:tick===0?0.5:0.75,maxPeak:0.875},
  });
  const session=await runAppSession({
    locale:'en',
    fetchHandler:async url=>{
      if(url.endsWith('/v1/capabilities'))return {ok:true,status:200,json:async()=>makeCaps('native-route')};
      if(url.endsWith('/layout'))return {ok:true,status:200,json:async()=>structuredClone(layout714Json)};
      if(url.endsWith('/signal-path')){
        if(failFetch)throw new Error('network error');
        return {ok:true,status:200,json:async()=>makeSignalPathPayload(pollTick)};
      }
      if(url==='/api/web/bootstrap')return {ok:true,status:200,json:async()=>({token:'obs-tok'})};
      if(url==='/api/web/head-tracking/recenter')return {ok:true,status:200,json:async()=>({queued:true,revisionUs:9100})};
      return {ok:false,status:404};
    },
  });
  try{
    const pathPanel=session.getEl('signalPath');
    const diagPanel=session.getEl('signalPathDiagnostics');
    const summaryEl=session.getEl('signalPathSummary');
    const diagMetaEl=session.getEl('signalPathDiagMeta');
    const rowsEl=session.getEl('signalPathRows');
    const previewEl=session.getEl('signalPathPreview');
    const warningEl=session.getEl('signalSpatialWarning');
    const trackingBar=session.getEl('signalPathTracking');

    assert.equal(pathPanel.hidden,false,'signalPath is visible');
    assert.equal(pathPanel.open,false,'signalPath starts closed under compact viewport');
    assert.equal(diagPanel.open,false,'signalPathDiagnostics starts closed');
    assert.equal(summaryEl.children.length,0,'initial collapsed poll does not populate signalPathSummary');
    assert.equal(diagMetaEl.textContent,'','initial collapsed poll does not populate signalPathDiagMeta');
    assert.equal(rowsEl.children.length,0,'initial collapsed poll does not populate signalPathRows');
    assert.match(previewEl.textContent,/WASAPI.*−6\.0 dBFS/,'visible preview updates while collapsed');
    assert.equal(trackingBar.hidden,false,'tracking bar still updates while collapsed');

    let summaryMutations=0;
    let rowsMutations=0;
    const origSummaryReplace=summaryEl.replaceChildren.bind(summaryEl);
    summaryEl.replaceChildren=(...nodes)=>{summaryMutations++;return origSummaryReplace(...nodes);};
    const origSummaryAppend=summaryEl.append.bind(summaryEl);
    summaryEl.append=(...nodes)=>{summaryMutations++;return origSummaryAppend(...nodes);};
    const origRowsReplace=rowsEl.replaceChildren.bind(rowsEl);
    rowsEl.replaceChildren=(...nodes)=>{rowsMutations++;return origRowsReplace(...nodes);};
    const origRowsAppend=rowsEl.append.bind(rowsEl);
    rowsEl.append=(...nodes)=>{rowsMutations++;return origRowsAppend(...nodes);};

    // Poll multiple ticks while both disclosures stay collapsed.
    for(const tick of [1,2,3]){
      pollTick=tick;
      await session.pollSignalPath();
    }
    assert.equal(summaryMutations,0,'zero signalPathSummary DOM mutations across collapsed poll ticks');
    assert.equal(rowsMutations,0,'zero signalPathRows DOM mutations across collapsed poll ticks');
    assert.equal(diagMetaEl.textContent,'','signalPathDiagMeta remains untouched while signalPath is closed');
    assert.equal(warningEl.hidden,false,'spatial audio warning still updates while collapsed');
    assert.match(previewEl.textContent,/WASAPI.*−2\.5 dBFS/,'preview tracks latest collapsed poll tick');

    // Opening outer signalPath flushes summary & diagMeta immediately with accurate Active state, leaving signalPathRows untouched.
    pathPanel.open=true;
    pathPanel.dispatch('toggle');
    assert.ok(summaryMutations>0,'toggle open populates signalPathSummary immediately');
    assert.equal(rowsMutations,0,'signalPathRows stays untouched while signalPathDiagnostics is still closed');
    assert.match(diagMetaEl.textContent,/WASAPI.*48,000 Hz/,'toggle open populates signalPathDiagMeta');
    const summaryMap=new Map(summaryEl.children.map(row=>row.children.map(cell=>cell.textContent)));
    assert.match(summaryMap.get('Spatial stream'),/Active.*130/,'snapshotted previous preserves exact Active state on deferred flush');
    assert.equal(summaryMap.get('Windows spatial sound'),'Windows Sonic');

    // Another poll tick with same spatial count while diagnostics stays closed updates summary to Idle without touching signalPathRows.
    await session.pollSignalPath();
    assert.equal(rowsMutations,0,'signalPathRows remains untouched across polls while diagnostics is closed');
    const idleSummaryMap=new Map(summaryEl.children.map(row=>row.children.map(cell=>cell.textContent)));
    assert.match(idleSummaryMap.get('Spatial stream'),/Idle.*130/,'summary updates to Idle on unchanged count');

    // Opening signalPathDiagnostics immediately flushes signalPathRows with accurate Idle state.
    diagPanel.open=true;
    diagPanel.dispatch('toggle');
    assert.ok(rowsMutations>0,'toggle open on signalPathDiagnostics populates signalPathRows immediately');
    const diagMap=new Map(rowsEl.children.map(row=>row.children.map(cell=>cell.textContent)));
    assert.match(diagMap.get('Spatial stream'),/Idle.*130/,'diagnostics flush uses snapshotted previous');
    assert.equal(diagMap.get('Device frames written'),(480*4).toLocaleString());

    // Closing both disclosures and opening via Ctrl+Alt+H flushes summary programmatically.
    diagPanel.open=false;
    diagPanel.dispatch('toggle');
    pathPanel.open=false;
    pathPanel.dispatch('toggle');
    summaryEl.replaceChildren();
    summaryMutations=0;
    rowsMutations=0;
    pollTick=4;
    await session.pollSignalPath();
    assert.equal(summaryMutations,0,'closed signalPath skips summary mutations after close');
    assert.equal(rowsMutations,0,'closed diagnostics skips rows mutations after close');
    await session.dispatchWindow('keydown',{key:'h',ctrlKey:true,altKey:true,target:{tagName:'BODY'},preventDefault(){}});
    assert.equal(pathPanel.open,true,'Ctrl+Alt+H opens signalPath');
    assert.ok(summaryMutations>0,'Ctrl+Alt+H programmatically flushes signalPathSummary');
    assert.equal(rowsMutations,0,'Ctrl+Alt+H does not touch closed signalPathDiagnostics');

    // Fetch error clears cached state so toggling open afterwards does not render stale rows.
    pathPanel.open=false;
    pathPanel.dispatch('toggle');
    summaryEl.replaceChildren();
    rowsEl.replaceChildren();
    summaryMutations=0;
    rowsMutations=0;
    failFetch=true;
    await session.pollSignalPath();
    assert.equal(pathPanel.hidden,true,'fetch error hides signalPath');
    pathPanel.open=true;
    pathPanel.dispatch('toggle');
    diagPanel.open=true;
    diagPanel.dispatch('toggle');
    assert.equal(summaryMutations,0,'no stale summary flushed after fetch error');
    assert.equal(rowsMutations,0,'no stale diagnostics flushed after fetch error');
  }finally{
    session.cleanup();
  }
}

console.log('PASS live-default telemetry, unified / routing, lazy replay GET probe, Zig static HEAD/query contract, consistent #connect, generation race guards, bounded backoff, cancelable retries, offline overlay, channel meter peak/clip latches, paused history layouts, responsive Observatory layout contracts, parallel init/loadReplay fetches, and 10 Hz DOM-cache/scroll-sync regression benchmark');
