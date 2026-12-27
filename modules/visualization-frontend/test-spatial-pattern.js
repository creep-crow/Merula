import assert from 'node:assert/strict';
import {existsSync,readFileSync} from 'node:fs';
import {MAX_STREAKS,SpatialPattern} from './spatial-pattern.js';

const object=(slot,position,db,sourceIdent=slot)=>({kind:'dynamic',objectKey:{sessionId:'test',streamEpoch:0,slot,generation:1},sourceIdent,spatial:{position,positionValid:true},meter:{rmsDbfs:db}});
const background=Array.from({length:12},(_,i)=>object(i+20,[18*Math.cos(i),1,18*Math.sin(i)],-100));
const frame=(seq,db=[-36,-45,-21],middle=[0,0,-6])=>({routeId:'test',sessionId:'test',streamEpoch:0,meterRevision:'a',sourceTimeUs:(seq+1)*100000,sourceSequenceRange:{start:seq*10,endExclusive:(seq+1)*10},taps:{'decoded-input':{quality:'live',snapshotComplete:true,objects:[...background,object(1,[0,-1,-12],db[0]),object(2,middle,db[1]),object(3,[0,0,.5],db[2])]}}});

let detector=new SpatialPattern();
assert.equal(detector.ingest(frame(0)).valid,false);
assert.equal(detector.ingest(frame(1)).valid,false);
let shape=detector.ingest(frame(2));
assert.equal(shape.valid,true);
assert.equal(shape.kind,'depth-chain');
assert.equal(shape.anchors.length,3);
assert.equal(shape.gradientValid,false,'强弱层差不是自动的单向衰减');
assert.equal(detector.ingest(frame(3,[-30,-40,-50])).gradientValid,false,'单帧梯度不足以标注传播');
detector.reset();
for(let i=0;i<3;i++)shape=detector.ingest(frame(i,[-30,-40,-50]));
assert.equal(shape.gradientValid,true,'连续单调的测得强度可单独标注');
assert.equal(detector.ingest(frame(3,[-30,-40,-50],[4,0,-6])).valid,false,'不共线时不得延续提示');
detector.reset();
assert.equal(detector.ingest(frame(8)).valid,false,'跳转和来源复位不得带入旧点列');

// Dense-scene regression: highest-scoring valid depth chain + bounded streaks.size
{
  const denseCount=160;
  const denseBackground=Array.from({length:denseCount+4},(_,i)=>object(1000+i,[18*Math.cos(i*2*Math.PI/(denseCount+4)),1,18*Math.sin(i*2*Math.PI/(denseCount+4))],-80));
  const nearCount=Math.floor(denseCount*0.4);
  const farMidCount=denseCount-nearCount;
  const denseCorridor=[];
  for(let i=0;i<farMidCount;i++){
    const z=-17.5+(i/(farMidCount-1))*15.5;
    const x=(((i*37)%100)-50)/50*0.4;
    const y=(((i*53)%100)-50)/50*0.4;
    denseCorridor.push(object(i+1,[x,y,z],-44+((i*17)%16)));
  }
  for(let i=0;i<nearCount;i++){
    const z=-0.8+(i/(nearCount-1))*1.6;
    const x=(((i*29)%100)-50)/50*0.3;
    const y=(((i*43)%100)-50)/50*0.3;
    denseCorridor.push(object(farMidCount+i+1,[x,y,z],-38+((i*13)%14)));
  }
  // Plant a perfectly collinear, loudest depth chain that must win best score
  const planted=[
    object(901,[0,0,-14],-10),
    object(902,[0,0,-7],-8),
    object(903,[0,0,0.5],-6),
  ];
  const denseObjects=[...denseBackground,...denseCorridor,...planted];
  const denseFrame=seq=>({
    routeId:'dense',sessionId:'dense',streamEpoch:0,meterRevision:'v1',
    sourceTimeUs:(seq+1)*50000,sourceSequenceRange:{start:seq*10,endExclusive:(seq+1)*10},
    taps:{'decoded-input':{quality:'live',snapshotComplete:true,objects:denseObjects}},
  });

  const denseDetector=new SpatialPattern();
  assert.equal(denseDetector.maxStreaks,MAX_STREAKS);
  for(let f=0;f<4;f++){
    shape=denseDetector.ingest(denseFrame(f));
    assert(denseDetector.streaks.size>0&&denseDetector.streaks.size<=denseDetector.maxStreaks,'dense scene streaks must stay capped at maxStreaks');
    for(const entry of denseDetector.streaks.values()){
      assert.equal('anchors' in entry,false,'streak entries must remain compact without anchors');
      assert.equal(typeof entry.frames,'number');
      assert.equal(typeof entry.score,'number');
    }
  }
  assert.equal(shape.valid,true);
  assert.equal(shape.kind,'depth-chain');
  assert.deepEqual(shape.anchors.map(a=>Number(a.key.split(':').at(-2))),[901,902,903],'dense scene must return the highest-scoring valid depth chain');
  assert.equal(shape.frames,4);
}

// Active-streak prioritization under tight streak cap
{
  const capped=new SpatialPattern({maxStreaks:2});
  const mkFrame=(seq,extraObjects=[])=>({
    routeId:'cap',sessionId:'cap',streamEpoch:0,meterRevision:'v1',
    sourceTimeUs:(seq+1)*50000,sourceSequenceRange:{start:seq*10,endExclusive:(seq+1)*10},
    taps:{'decoded-input':{quality:'live',snapshotComplete:true,objects:[
      ...background,
      object(1,[0,0,-12],-40),
      object(2,[0,0,-6],-36),
      object(3,[0,0,0.5],-32),
      ...extraObjects,
    ]}},
  });
  const loudDistractors=[
    object(10,[0.2,0,-13],-12),
    object(11,[0.2,0,-6.5],-10),
    object(12,[0.2,0,0.4],-8),
    object(13,[-0.2,0,-12.5],-11),
    object(14,[-0.2,0,-6.2],-9),
    object(15,[-0.2,0,0.6],-7),
  ];
  // Frame 0: only the original chain [1,2,3] is present
  assert.equal(capped.ingest(mkFrame(0)).valid,false);
  assert.equal(capped.streaks.size,1);
  // Frame 1: louder brand-new triples appear; active streak [1,2,3] must survive eviction
  assert.equal(capped.ingest(mkFrame(1,loudDistractors)).valid,false);
  assert.equal(capped.streaks.size,2);
  assert.equal(capped.streaks.has('test:0:1:1|test:0:2:1|test:0:3:1'),true,'active streak from previous frame must be prioritized over new triples');
  // Frame 2: active streak [1,2,3] reaches 3 frames and becomes valid
  const res=capped.ingest(mkFrame(2,loudDistractors));
  assert.equal(res.valid,true);
  assert.deepEqual(res.anchors.map(a=>Number(a.key.split(':').at(-2))),[1,2,3]);
  assert.equal(res.gradientValid,true);
  assert.equal(res.gradientDirection,'far-to-near-rising');
}

const replayRoot=new URL('../../build/wwise-visualization-replay/',import.meta.url);
const manifestUrl=new URL('manifest.json',replayRoot);
if(existsSync(manifestUrl)){
  const manifest=JSON.parse(readFileSync(manifestUrl,'utf8'));
  detector=new SpatialPattern();const active=[];for(const chunk of manifest.chunks){const frames=JSON.parse(readFileSync(new URL(chunk.file,replayRoot),'utf8'));for(const snapshot of frames){const candidate=detector.ingest(snapshot);if(candidate.valid)active.push({time:snapshot.sourceTimeUs/1e6,candidate});}}
  const last=active.at(-1);
  assert.equal(last.time,60);
  assert.deepEqual(last.candidate.anchors.map(a=>Number(a.key.split(':').at(-2))),[31,88,78]);
  assert.equal(last.candidate.gradientValid,false,'尾帧不是持续单向强度衰减');
  assert(active.length>10&&active.length<150,'形态提示应是选择性事件，不可覆盖整段');
  console.log(JSON.stringify({passed:true,activeFrames:active.length,lastSlots:last.candidate.anchors.map(a=>Number(a.key.split(':').at(-2))),lastDb:last.candidate.anchors.map(a=>+a.db.toFixed(1)),tailGradient:last.candidate.gradientValid}));
}else{
  console.log(JSON.stringify({passed:true,replaySkipped:true}));
}
