import assert from 'node:assert/strict';
import {updateWeakField,weakBlockFlash,weakConnectionBrightness,weakFilamentBrightness,WeakInertia,WeakGeometryPool,WeakTopologyCache,growWeakFilamentsInto,exploreWeakConnectionInto,swimWeakPointsInPlaceFlat,createWeakEcho,sampleWeakEchoInto,emitWeakMembraneBetweenFlat,emitWeakMembraneFromFilamentsFlat} from './weak-field.js';

const object=(db,r=15,valid=true,crest=10)=>({spatial:{position:[r,0,0],positionValid:valid},meter:{rmsDbfs:db,peakDbfs:db===null?null:db+crest}});
let prior=null;
for(let i=0;i<6;i++){
  const weak=updateWeakField(prior,object(-49),100,!!prior,15);
  assert.equal(weak.active,false,'a brief quiet sound must remain a point');
  prior={weakField:weak};
}
let weak=updateWeakField(prior,object(-49),100,true,15);
assert.equal(weak.active,true,'continuous quiet activity enters the outer field');
for(let i=0;i<4;i++)weak=updateWeakField({weakField:weak},object(-49),100,true,15);
assert(weak.mix>.35,'the field fades in');
assert.equal(updateWeakField({weakField:weak},object(-29),100,true,15).active,false,'loud sound exits the weak layer');
assert.equal(updateWeakField({weakField:weak},object(-49),100,false,15).active,false,'a continuity break resets classification');
assert.equal(updateWeakField({weakField:weak},object(-49,0),100,true,15).active,false,'invalid radius cannot be an outer anchor');
assert.equal(updateWeakField({weakField:weak},object(-49,15,false),100,true,15).active,false,'invalid position cannot be an outer anchor');
let near=null;for(let i=0;i<8;i++)near=updateWeakField({weakField:near},object(-49,6),100,i>0,15);
assert(near.active&&near.mix>.1&&near.outer<.5,'near quiet sources keep filaments but not a membrane');
assert.equal(updateWeakField({weakField:weak},object(null),100,true,15).active,false,'silence does not sustain the weak field');
assert.equal(updateWeakField({weakField:weak},object(-49,15,true,24),100,true,15).active,false,'an impulsive peak leaves the sustained layer');
const transient=updateWeakField({weakField:weak},object(-49),100,true,15,true);
assert.deepEqual([transient.active,transient.dwell,transient.mix],[false,0,0],'an onset halo immediately removes its node from the weak network');
let afterTransient=transient;
for(let i=0;i<6;i++)afterTransient=updateWeakField({weakField:afterTransient},object(-49),100,true,15);
assert.equal(afterTransient.active,false,'a former transient must earn a fresh continuous dwell');
afterTransient=updateWeakField({weakField:afterTransient},object(-49),100,true,15);
assert.equal(afterTransient.active,true,'a genuinely sustained source can rejoin after the transient');
const readFlatPoints=(coords,offset,length)=>{
  const pts=new Array(length);
  for(let i=0;i<length;i++){const o=(offset+i)*3;pts[i]=[coords[o],coords[o+1],coords[o+2]];}
  return pts;
};
const packPoints=points=>{
  const coords=new Float32Array(points.length*3);
  for(let i=0;i<points.length;i++){const o=i*3;coords[o]=points[i][0];coords[o+1]=points[i][1];coords[o+2]=points[i][2];}
  return coords;
};
const growFilaments=(origin,seed,reach,phase=0)=>{
  if(!origin||origin.length!==3)return [];
  const pool=new WeakGeometryPool();
  const count=growWeakFilamentsInto(pool,origin[0],origin[1],origin[2],seed,reach,phase);
  const paths=[];
  for(let p=0;p<count;p++){
    const flag=pool.pathFlags[p];
    paths.push({
      points:readFlatPoints(pool.coords,pool.pathOffsets[p],pool.pathLengths[p]),
      branch:(flag&1)!==0,
      outward:(flag&2)!==0,
      trunk:pool.pathTrunks[p],
    });
  }
  return paths;
};
const exploreConnection=(a,b,seed,reach,phase=0)=>{
  const pool=new WeakGeometryPool();
  const out={offset:0,length:0,grown:0,connected:false};
  exploreWeakConnectionInto(pool,a[0],a[1],a[2],b[0],b[1],b[2],seed,reach,phase,out);
  if(out.length===0)return {left:[],right:[],connected:false,points:[]};
  const points=readFlatPoints(pool.coords,out.offset,out.length);
  const steps=out.length-1;
  return {left:points.slice(0,out.grown+1),right:points.slice(steps-out.grown),connected:out.connected,points};
};
const swimPoint=(point,roots,time,outer,maturity=1,inertia=null)=>{
  const coords=packPoints([point]);
  const rootCoords=packPoints(roots);
  swimWeakPointsInPlaceFlat(coords,0,1,rootCoords,roots.length,time,outer,maturity,inertia);
  return [coords[0],coords[1],coords[2]];
};
const sampleEcho=(echo,nowUs)=>{
  const out={p:[0,0,0],mix:0,outer:0,dwell:0,slot:0,reach:1,echo:false};
  return sampleWeakEchoInto(echo,nowUs,out)?out:null;
};
const collectMembraneBetween=(pathA,pathB,outer,options)=>{
  const coords=new Float32Array((pathA.length+pathB.length)*3);
  for(let i=0;i<pathA.length;i++){const o=i*3;coords[o]=pathA[i][0];coords[o+1]=pathA[i][1];coords[o+2]=pathA[i][2];}
  for(let i=0;i<pathB.length;i++){const o=(pathA.length+i)*3;coords[o]=pathB[i][0];coords[o+1]=pathB[i][1];coords[o+2]=pathB[i][2];}
  const triangles=[];
  emitWeakMembraneBetweenFlat(coords,0,pathA.length,false,pathA.length,pathB.length,false,outer,(x0,y0,z0,a0,x1,y1,z1,a1,x2,y2,z2,a2)=>{
    triangles.push([{p:[x0,y0,z0],alpha:a0},{p:[x1,y1,z1],alpha:a1},{p:[x2,y2,z2],alpha:a2}]);
  },options);
  return triangles;
};
const collectMembraneFromFilaments=(paths,outer,growth=1)=>{
  const pool=new WeakGeometryPool();
  for(const path of paths){
    const offset=pool.reservePoints(path.points.length);
    for(let i=0;i<path.points.length;i++){
      const o=(offset+i)*3;
      pool.coords[o]=path.points[i][0];pool.coords[o+1]=path.points[i][1];pool.coords[o+2]=path.points[i][2];
    }
    const flags=(path.branch?1:0)|(path.outward?2:0);
    pool.pushPath(offset,path.points.length,flags,path.trunk||0);
  }
  const triangles=[];
  emitWeakMembraneFromFilamentsFlat(pool,0,pool.pathCount,outer,growth,(x0,y0,z0,a0,x1,y1,z1,a1,x2,y2,z2,a2)=>{
    triangles.push([{p:[x0,y0,z0],alpha:a0},{p:[x1,y1,z1],alpha:a1},{p:[x2,y2,z2],alpha:a2}]);
  });
  return triangles;
};

const candidates=Array.from({length:90},(_,slot)=>({slot,p:[slot*.13,0,0],mix:1,dwell:1800}));
const topology=new WeakTopologyCache();
topology.rebuild(candidates,candidates.length);
const anchors=topology.anchors;
assert(anchors.length<=20,'the field has bounded anchor cost');
assert(anchors.every((a,i)=>anchors.slice(i+1).every(b=>Math.hypot(...a.p.map((x,j)=>x-b.p[j]))>=.18-1e-9)),'seeds stay distinct');
assert(topology.edgeCount>0&&topology.edgeCount<=20,'nearby sustained seeds form a bounded network');
const degreeCount=new Int32Array(anchors.length);
for(let e=0;e<topology.edgeCount;e++){
  const i=topology.edgeI[e],j=topology.edgeJ[e];
  const dist=Math.hypot(...anchors[i].p.map((x,k)=>x-anchors[j].p[k]));
  assert(dist>=.16&&dist<=.86,'connected seeds stay within local distance bounds');
  degreeCount[i]++;degreeCount[j]++;
  assert(Number.isInteger(topology.edgeBlock[e])&&topology.edgeBlock[e]>=0,'edge block index is a non-negative integer');
  assert(topology.edgeComponent[e]>=0,'edge component is valid');
}
assert(degreeCount.every(d=>d<=3),'anchor degree stays bounded at 3');
assert(weakBlockFlash(0,3,3)!==weakBlockFlash(1,3,3),'network patches illuminate at different phases');
assert(weakConnectionBrightness(0,0,null)>weakConnectionBrightness(.5,0,null)*5,'both source ends outshine the resting middle');
assert.equal(weakConnectionBrightness(0,0,null),weakConnectionBrightness(1,0,null),'both ends carry the same gradient');
assert(weakConnectionBrightness(.5,1,null)<weakConnectionBrightness(0,0,null),'patch flash preserves the dark middle');
assert(weakConnectionBrightness(.5,0,.5)>weakConnectionBrightness(.5,0,null)*7,'the moving current briefly lights the middle');
assert(weakConnectionBrightness(.5,0,.2)<weakConnectionBrightness(.5,0,.5)*.2,'current illumination stays local to its position');
assert(weakFilamentBrightness(0)>weakFilamentBrightness(.2)&&weakFilamentBrightness(.2)>weakFilamentBrightness(.5),'free paths fade away from a measured source');
assert(weakFilamentBrightness(.2,{outward:true})<weakFilamentBrightness(.2),'outward tips stay darker than equally distant inward paths');
assert(weakFilamentBrightness(.2,{branch:true})<weakFilamentBrightness(0),'a lateral starts dimmer because it begins away from the source');
const farTopo=new WeakTopologyCache();
farTopo.rebuild([{p:[0,0,0],mix:1,dwell:1800},{p:[2,0,0],mix:1,dwell:1800}],2);
assert.equal(farTopo.edgeCount,0,'far objects do not connect');
const young=growFilaments([1,0,0],7,.2),mature=growFilaments([1,0,0],7,1);
const reach=path=>Math.hypot(...path.points.at(-1).map((x,i)=>x-path.points[0][i]));
assert.equal(young.length,3,'young field begins with three inward trunks');
assert(mature.length>young.length&&mature.some(path=>path.branch),'laterals sprout as the field grows');
assert(reach(mature[0])>reach(young[0])*2,'trunk extends over time');
assert(mature.every(path=>path.points.every(p=>p.every(Number.isFinite))),'all paths are finite');
assert(mature.some(path=>!path.branch&&!path.outward&&path.points.slice(2,-2).some(p=>Math.abs(p[0]-1)>.02)),'trunks curve through depth');
assert(mature.filter(path=>!path.branch&&!path.outward).every(path=>Math.hypot(...path.points.at(-1))<Math.hypot(...path.points[0])),'main trunks bend toward the interior');
assert(mature.filter(path=>!path.branch&&!path.outward).every(path=>Math.hypot(...path.points.at(-1))>.45),'inward growth does not collapse onto the listener');
const mixed=Array.from({length:30},(_,seed)=>growFilaments([1,0,0],seed,1));
const outward=mixed.flat().filter(path=>path.outward),inward=mixed.flat().filter(path=>!path.branch&&!path.outward);
assert.equal(inward.length,90,'every peripheral seed retains three inward trunks');
assert(outward.length>=30&&outward.length<=60,'every mature peripheral seed grows one or two outward feelers');
assert(inward.length>outward.length,'inward paths remain the dominant layer');
assert(mixed.every(paths=>paths.filter(path=>path.outward).length>=1&&paths.filter(path=>path.outward).length<=2),'each mature peripheral node has one or two outward feelers');
assert(growFilaments([.25,0,0],7,1).every(path=>!path.outward),'nearby nodes do not sprout outward feelers');
assert(outward.every(path=>Math.hypot(...path.points.at(-1))>Math.hypot(...path.points[0])),'short feelers grow outward');
assert(outward.every(path=>reach(path)<Math.min(...inward.map(reach))),'outward feelers remain shorter than inward trunks');
assert.deepEqual(growFilaments([0,0,0],7,1),[],'zero direction makes no filament');
const searching=exploreConnection([1,0,0],[1.6,0,0],7,.4),joined=exploreConnection([1,0,0],[1.6,0,0],7,1);
assert(!searching.connected&&searching.left.at(-1)[0]<searching.right[0][0],'fronts have a gap while growing');
assert(joined.connected&&joined.left.at(-1)[0]===joined.right[0][0],'fronts meet');
assert(joined.points.slice(2,-2).some(p=>Math.hypot(p[1],p[2])>.04),'the joined route curves away from the chord');
assert(Math.hypot(...joined.points[0].map((x,i)=>x-[1,0,0][i]))<1e-6);
assert(Math.hypot(...joined.points.at(-1).map((x,i)=>x-[1.6,0,0][i]))<1e-6);
const other=exploreConnection([1,0,0],[1,0.6,0],9,1);
assert(other.points[Math.floor(other.points.length/2)][0]<1,'local connection bows inward');
assert.equal(collectMembraneBetween(joined.points,other.points,.4).length,0,'near paths have no enclosing sheet');
assert.equal(collectMembraneBetween(joined.points,other.points,.9).length,0,'a wide right-angle wedge cannot form a pocket');
const sibling=exploreConnection([1,0,0],[1.5,.1,.1],12,1);
const sheet=collectMembraneBetween(joined.points,sibling.points,.9);
assert(sheet.length>0&&sheet.every(triangle=>triangle.length===3),'nearby connected routes support a bounded membrane');
assert(sheet.every(triangle=>triangle.every(({p,alpha})=>p.every(Number.isFinite)&&alpha>=0&&alpha<=.08)),'membrane stays shallow and translucent');
assert.equal(collectMembraneBetween(joined.points,sibling.points.map(p=>p.map((x,i)=>x+(i===0?.1:0))),.9).length,0,'membrane requires a shared measured anchor');
assert.equal(collectMembraneBetween(joined.points,sibling.points.map((p,i)=>i>5?[p[0],-p[1],-p[2]]:p),.9).length,0,'a folding strip is rejected');
const solo=growFilaments([1,0,0],1,1);
assert(collectMembraneFromFilaments(solo,.9).length>0,'a mature single node can form a sheet from its own fork');
const mainOnly=solo.filter(path=>!path.branch&&!path.outward),coreSheet=collectMembraneFromFilaments(mainOnly,.9);
assert(coreSheet.length>0&&coreSheet.some(face=>face.some(({p})=>Math.hypot(...p.map((x,i)=>x-[1,0,0][i]))<1e-6)),'the self membrane starts at the measured core, without a lateral branch');
assert.equal(collectMembraneFromFilaments(solo.filter(path=>path.branch),.9).length,0,'a branch alone cannot start a membrane');
assert.equal(collectMembraneFromFilaments(solo,.4).length,0,'nearby forks do not form sheets');
assert.equal(collectMembraneFromFilaments(mainOnly,.9,0).length,0,'the membrane remains hidden before the source matures');
const halfSheet=collectMembraneFromFilaments(mainOnly,.9,.5);
assert(halfSheet.length>0,'the core sheet can appear partway through growth');
const farthest=sheet=>Math.max(...sheet.flatMap(face=>face.map(({p})=>Math.hypot(...p.map((x,i)=>x-[1,0,0][i])))));
assert(farthest(halfSheet)<farthest(coreSheet),'the membrane expands outward from the source');
const swimRoot=[1,0,0],swimTip=mature[0].points.at(-1);
assert.deepEqual(swimPoint(swimRoot,[swimRoot],12,.9,1),swimRoot,'swimming leaves the measured source point fixed');
assert.deepEqual(swimPoint(swimTip,[swimRoot],12,.4,1),swimTip,'nearby filaments remain still');
assert.deepEqual(swimPoint(swimTip,[swimRoot],12,.9,0),swimTip,'reduced motion disables swimming');
const swumA=swimPoint(swimTip,[swimRoot],0,.9,1),swumB=swimPoint(swimTip,[swimRoot],8,.9,1);
assert(Math.hypot(...swumA.map((x,i)=>x-swumB[i]))>.005,'a mature peripheral tip changes location over time');
assert(Math.hypot(...swumB.map((x,i)=>x-swimTip[i]))<.095,'swimming stays within a small visual radius');
const swimBridge=exploreConnection([1,0,0],[1,.6,0],9,1).points;
assert.deepEqual(swimPoint(swimBridge[0],[[1,0,0],[1,.6,0]],8,.9,1),swimBridge[0],'bridge starts at its source');
assert.deepEqual(swimPoint(swimBridge.at(-1),[[1,0,0],[1,.6,0]],8,.9,1),swimBridge.at(-1),'bridge ends at its source');
const inertia=new WeakInertia();
for(let i=0;i<10;i++)inertia.step([1,-.5,.4],[.3,.5,.2],.05);
assert(inertia.translation.some(x=>Math.abs(x)>.001)&&inertia.rotation.some(x=>Math.abs(x)>.001),'motion drives a bounded six-channel visual lag');
assert.deepEqual(swimPoint(swimRoot,[swimRoot],12,.9,1,inertia),swimRoot,'inertia cannot displace a measured source');
assert.deepEqual(swimPoint(swimTip,[swimRoot],12,.4,1,inertia),swimTip,'inner paths do not inherit peripheral lag');
assert.deepEqual(swimPoint(swimTip,[swimRoot],12,.9,0,inertia),swimTip,'reduced motion disables the visual lag');
const lagged=swimPoint(swimTip,[swimRoot],12,.9,1,inertia),unlagged=swimPoint(swimTip,[swimRoot],12,.9,1);
assert(Math.hypot(...lagged.map((x,i)=>x-unlagged[i]))>.001,'a mature outer path follows motion');
assert(Math.hypot(...lagged.map((x,i)=>x-unlagged[i]))<.08,'the follow remains subtle');
for(let i=0;i<16;i++)inertia.step([100,100,100],[100,100,100],.05,{enabled:false});
assert(Math.hypot(...inertia.translation,...inertia.rotation)<.003,'manual or untrusted motion returns smoothly to rest');
const echo=createWeakEcho({p:[1,0,0],from:[.9,0,0],intervalMs:100,weakField:{active:true,outer:.8,mix:.8},slot:7,startUs:1000000});
assert(echo&&sampleEcho(echo,1500000).p[0]>1,'outer disappearance continues the previous direction for 0.5 s');
assert(sampleEcho(echo,1750000).mix<sampleEcho(echo,1500000).mix,'the echo fades after prediction');
assert(sampleEcho(echo,1750000).reach<sampleEcho(echo,1500000).reach,'the echo contracts');
assert.equal(sampleEcho(echo,2000000),null,'the echo expires after its exit');
assert.equal(createWeakEcho({p:[.5,0,0],from:[.4,0,0],intervalMs:100,weakField:{active:true,outer:.4,mix:.8},slot:8,startUs:0}),null,'near objects have no peripheral echo');

// Direct flat TypedArray pool contracts, reversed-path equivalence, and steady-state zero-reallocation.
{
  const TOL=1e-6;
  const nearEqual=(a,b,msg)=>assert(Math.abs(a-b)<=TOL,`${msg}: expected ${a} ~= ${b} (diff ${Math.abs(a-b)})`);
  const pool=new WeakGeometryPool();
  const lag=new WeakInertia();
  for(let i=0;i<10;i++)lag.step([.8,-.4,.3],[.25,.4,-.15],.05);

  // 1. In-place flat swimming contracts
  const roots2=new Float32Array([1,0,0,1,.6,0]);
  const bridgeOut={offset:0,length:0,grown:0,connected:false};
  exploreWeakConnectionInto(pool,1,0,0,1,.6,0,9,1,2.5,bridgeOut);
  const bridgeOrig=readFlatPoints(pool.coords,bridgeOut.offset,bridgeOut.length);
  const noLagBuf=pool.coords.slice(bridgeOut.offset*3,(bridgeOut.offset+bridgeOut.length)*3);
  swimWeakPointsInPlaceFlat(noLagBuf,0,bridgeOut.length,roots2,2,4.2,.9,1);
  const noLagPts=readFlatPoints(noLagBuf,0,bridgeOut.length);
  assert.deepEqual(noLagPts[0],bridgeOrig[0],'swimWeakPointsInPlaceFlat preserves bridge start anchor');
  assert.deepEqual(noLagPts.at(-1),bridgeOrig.at(-1),'swimWeakPointsInPlaceFlat preserves bridge end anchor');
  assert(noLagPts.slice(1,-1).some((p,i)=>Math.hypot(p[0]-bridgeOrig[i+1][0],p[1]-bridgeOrig[i+1][1],p[2]-bridgeOrig[i+1][2])>.001),'swimWeakPointsInPlaceFlat deforms interior bridge points');
  const lagBuf=pool.coords.slice(bridgeOut.offset*3,(bridgeOut.offset+bridgeOut.length)*3);
  swimWeakPointsInPlaceFlat(lagBuf,0,bridgeOut.length,roots2,2,4.2,.9,1,lag);
  const lagPts=readFlatPoints(lagBuf,0,bridgeOut.length);
  assert.deepEqual(lagPts[0],bridgeOrig[0],'swimWeakPointsInPlaceFlat with inertia preserves bridge start anchor');
  assert.deepEqual(lagPts.at(-1),bridgeOrig.at(-1),'swimWeakPointsInPlaceFlat with inertia preserves bridge end anchor');
  assert(lagPts.slice(1,-1).some((p,i)=>Math.hypot(p[0]-noLagPts[i+1][0],p[1]-noLagPts[i+1][1],p[2]-noLagPts[i+1][2])>.001),'swimWeakPointsInPlaceFlat with inertia shifts interior points relative to unlagged swim');
  const unchangedBuf=pool.coords.slice(bridgeOut.offset*3,(bridgeOut.offset+bridgeOut.length)*3);
  swimWeakPointsInPlaceFlat(unchangedBuf,0,bridgeOut.length,roots2,2,4.2,.4,1,lag);
  assert.deepEqual(readFlatPoints(unchangedBuf,0,bridgeOut.length),bridgeOrig,'swimWeakPointsInPlaceFlat leaves inner paths untouched');
  swimWeakPointsInPlaceFlat(unchangedBuf,0,bridgeOut.length,roots2,2,4.2,.9,0,lag);
  assert.deepEqual(readFlatPoints(unchangedBuf,0,bridgeOut.length),bridgeOrig,'swimWeakPointsInPlaceFlat leaves reduced-motion paths untouched');

  // 2. growWeakFilamentsInto + swimWeakPointsInPlaceFlat + emitWeakMembraneFromFilamentsFlat
  for(const [origin,seed,reachVal,phase,outer] of [
    [[1,0,0],1,1,2.3,.9],
    [[.8,.45,-.5],7,.85,5.1,.85],
    [[.25,0,0],4,.5,1.2,.4],
    [[0,1,0],12,1.1,3.7,.95],
  ]){
    pool.reset();
    const added=growWeakFilamentsInto(pool,origin[0],origin[1],origin[2],seed,reachVal,phase);
    assert(added>=3,'growWeakFilamentsInto emits at least three trunk paths for valid origins');
    const rootCoords=new Float32Array([origin[0],origin[1],origin[2]]);
    let trunkCount=0;
    for(let p=0;p<added;p++){
      const off=pool.pathOffsets[p],len=pool.pathLengths[p],flag=pool.pathFlags[p];
      assert(len>=2,'each flat filament path has at least two points');
      if(flag===0)trunkCount++;
      swimWeakPointsInPlaceFlat(pool.coords,off,len,rootCoords,1,phase,outer,1,lag);
      for(let i=0;i<len;i++){
        const o=(off+i)*3;
        assert(Number.isFinite(pool.coords[o])&&Number.isFinite(pool.coords[o+1])&&Number.isFinite(pool.coords[o+2]),'swum flat filament coords remain finite');
      }
    }
    assert.equal(trunkCount,3,'each origin produces three inward trunks');
    let triCount=0;
    const emitted=emitWeakMembraneFromFilamentsFlat(pool,0,added,outer,1,(x0,y0,z0,a0,x1,y1,z1,a1,x2,y2,z2,a2)=>{
      assert([x0,y0,z0,a0,x1,y1,z1,a1,x2,y2,z2,a2].every(Number.isFinite),'self-membrane triangle values are finite');
      triCount++;
    });
    if(outer<.5){
      assert.equal(emitted,false,'emitWeakMembraneFromFilamentsFlat returns false for inner origins');
      assert.equal(triCount,0,'no triangles emitted for inner origins');
    }else{
      assert.equal(emitted,triCount>0,'emitWeakMembraneFromFilamentsFlat return matches triangle emission');
    }
  }
  assert.equal(emitWeakMembraneFromFilamentsFlat(pool,0,pool.pathCount,.9,0,()=>{throw Error('unexpected triangle');}),false,'emitWeakMembraneFromFilamentsFlat returns false when growth is zero');
  assert.equal(growWeakFilamentsInto(pool,NaN,0,0,7,1,0),0,'growWeakFilamentsInto rejects non-finite origin');
  assert.equal(growWeakFilamentsInto(pool,0,0,0,7,1,0),0,'growWeakFilamentsInto rejects zero origin');
  assert.equal(growWeakFilamentsInto(pool,1,0,0,7,0,0),0,'growWeakFilamentsInto rejects non-positive reach');

  // 3. exploreWeakConnectionInto + emitWeakMembraneBetweenFlat (streaming & reversed-path equivalence)
  pool.reset();
  const aPt=[1,0,0],bPt=[1.5,.1,.1],cPt=[1.6,0,0];
  const out1={offset:0,length:0,grown:0,connected:false};
  const out2={offset:0,length:0,grown:0,connected:false};
  const out2Rev={offset:0,length:0,grown:0,connected:false};
  exploreWeakConnectionInto(pool,aPt[0],aPt[1],aPt[2],cPt[0],cPt[1],cPt[2],7,1,2.5,out1);
  exploreWeakConnectionInto(pool,aPt[0],aPt[1],aPt[2],bPt[0],bPt[1],bPt[2],12,1,2.5,out2);
  exploreWeakConnectionInto(pool,bPt[0],bPt[1],bPt[2],aPt[0],aPt[1],aPt[2],12,1,2.5,out2Rev);
  assert.equal(out1.connected,true,'flat connection joins at full reach');
  assert.equal(out1.length,19,'flat connection has 19 vertices');
  const rootsAC=new Float32Array([...aPt,...cPt]),rootsAB=new Float32Array([...aPt,...bPt]),rootsBA=new Float32Array([...bPt,...aPt]);
  swimWeakPointsInPlaceFlat(pool.coords,out1.offset,out1.length,rootsAC,2,2.5,.9,1,lag);
  swimWeakPointsInPlaceFlat(pool.coords,out2.offset,out2.length,rootsAB,2,2.5,.9,1,lag);
  swimWeakPointsInPlaceFlat(pool.coords,out2Rev.offset,out2Rev.length,rootsBA,2,2.5,.9,1,lag);
  const fwdTris=[];
  const okBetween=emitWeakMembraneBetweenFlat(pool.coords,out1.offset,out1.length,false,out2.offset,out2.length,false,.9,(...v)=>fwdTris.push(v));
  assert.equal(okBetween,true,'emitWeakMembraneBetweenFlat returns true when triangles are emitted');
  assert(fwdTris.length>0,'emitWeakMembraneBetweenFlat emits triangles for nearby connected routes');
  assert.equal(emitWeakMembraneBetweenFlat(pool.coords,out1.offset,out1.length,false,out2.offset,out2.length,false,.4,()=>{throw Error('unexpected triangle');}),false,'emitWeakMembraneBetweenFlat returns false when nothing is emitted');

  // Reversed pathB flag on an inverted flat copy must match forward pathB identically.
  const revOut2Offset=pool.reservePoints(out2.length);
  for(let i=0;i<out2.length;i++){
    const src=(out2.offset+out2.length-1-i)*3,dst=(revOut2Offset+i)*3;
    pool.coords[dst]=pool.coords[src];
    pool.coords[dst+1]=pool.coords[src+1];
    pool.coords[dst+2]=pool.coords[src+2];
  }
  const flagRevTris=[];
  const okFlagRev=emitWeakMembraneBetweenFlat(pool.coords,out1.offset,out1.length,false,revOut2Offset,out2.length,true,.9,(...v)=>flagRevTris.push(v));
  assert.equal(okFlagRev,true,'reversed emitWeakMembraneBetweenFlat emits triangles when anchors align after reversal');
  assert.equal(flagRevTris.length,fwdTris.length,'reversed emitWeakMembraneBetweenFlat triangle count matches forward path');
  for(let i=0;i<fwdTris.length;i++){
    for(let k=0;k<12;k++)nearEqual(flagRevTris[i][k],fwdTris[i][k],`reversed between tri[${i}][${k}]`);
  }
  // Reversed pathB flag on b->a route must match an explicitly reversed flat copy of b->a.
  const manualRevOffset=pool.reservePoints(out2Rev.length);
  for(let i=0;i<out2Rev.length;i++){
    const src=(out2Rev.offset+out2Rev.length-1-i)*3,dst=(manualRevOffset+i)*3;
    pool.coords[dst]=pool.coords[src];
    pool.coords[dst+1]=pool.coords[src+1];
    pool.coords[dst+2]=pool.coords[src+2];
  }
  const manualRevTris=[],flagRev2Tris=[];
  const okManualRev=emitWeakMembraneBetweenFlat(pool.coords,out1.offset,out1.length,false,manualRevOffset,out2Rev.length,false,.9,(...v)=>manualRevTris.push(v));
  const okFlagRev2=emitWeakMembraneBetweenFlat(pool.coords,out1.offset,out1.length,false,out2Rev.offset,out2Rev.length,true,.9,(...v)=>flagRev2Tris.push(v));
  assert.equal(okFlagRev2,okManualRev,'reversed b->a emitWeakMembraneBetweenFlat return matches explicit reversal');
  assert.equal(flagRev2Tris.length,manualRevTris.length,'reversed b->a emitWeakMembraneBetweenFlat triangle count matches explicit reversal');
  for(let i=0;i<manualRevTris.length;i++){
    for(let k=0;k<12;k++)nearEqual(flagRev2Tris[i][k],manualRevTris[i][k],`reversed b->a between tri[${i}][${k}]`);
  }
  const emptyConn={offset:9,length:9,grown:9,connected:true};
  exploreWeakConnectionInto(pool,1,0,0,1,0,0,7,1,0,emptyConn);
  assert.equal(emptyConn.length,0,'coincident flat connection is empty');
  assert.equal(emptyConn.connected,false,'coincident flat connection is not connected');
  exploreWeakConnectionInto(pool,NaN,0,0,1,0,0,7,1,0,emptyConn);
  assert.equal(emptyConn.length,0,'non-finite flat connection is empty');

  // 4. sampleWeakEchoInto direct contract
  const echoOut={p:[0,0,0],mix:0,outer:0,dwell:0,slot:0,reach:1,echo:false};
  assert.equal(sampleWeakEchoInto(echo,999999,echoOut),false,'sampleWeakEchoInto returns false before startUs');
  assert.equal(sampleWeakEchoInto(echo,1500000,echoOut),true,'sampleWeakEchoInto returns true while active');
  assert(echoOut.p[0]>1,'sampleWeakEchoInto advances position along motion');
  assert.equal(echoOut.slot,7,'sampleWeakEchoInto preserves slot');
  assert.equal(echoOut.dwell,2000,'sampleWeakEchoInto sets sustained dwell');
  assert.equal(echoOut.echo,true,'sampleWeakEchoInto marks output as echo');
  assert.equal(sampleWeakEchoInto(echo,2000000,echoOut),false,'sampleWeakEchoInto returns false when expired');

  // 5. WeakTopologyCache invariants + steady-state zero-reallocation regression test
  const denseCandidates=Array.from({length:40},(_,i)=>{
    const angle=i*2.39996,r=.72+.35*((i%7)/6);
    return {p:[Math.cos(angle)*r,((i%5)-2)*.14,Math.sin(angle)*r],mix:.4+.55*((i%11)/10),dwell:1850,outer:.85,slot:i+1};
  });
  const topo=new WeakTopologyCache();
  topo.rebuild(denseCandidates,denseCandidates.length);
  assert(topo.anchors.length>0&&topo.anchors.length<=20,'WeakTopologyCache enforces anchor bound');
  for(let i=0;i<topo.anchors.length;i++){
    for(let j=i+1;j<topo.anchors.length;j++){
      const a=topo.anchors[i].p,b=topo.anchors[j].p;
      assert(Math.hypot(a[0]-b[0],a[1]-b[1],a[2]-b[2])>=.18-1e-9,'WeakTopologyCache enforces anchor spacing');
    }
  }
  assert(topo.edgeCount>0&&topo.edgeCount<=20,'WeakTopologyCache enforces edge bound');
  const denseDegree=new Int32Array(topo.anchors.length);
  for(let e=0;e<topo.edgeCount;e++){
    const i=topo.edgeI[e],j=topo.edgeJ[e];
    const a=topo.anchors[i].p,b=topo.anchors[j].p;
    const dist=Math.hypot(a[0]-b[0],a[1]-b[1],a[2]-b[2]);
    assert(dist>=.16&&dist<=.86,'WeakTopologyCache edge distance stays within bounds');
    denseDegree[i]++;denseDegree[j]++;
    assert(Number.isInteger(topo.edgeBlock[e])&&topo.edgeBlock[e]>=0,'WeakTopologyCache edgeBlock is valid');
    assert(topo.edgeComponent[e]>=1,'WeakTopologyCache edgeComponent is valid');
  }
  assert(denseDegree.every(d=>d<=3),'WeakTopologyCache enforces max degree 3');
  const steadyPool=new WeakGeometryPool();
  const coordsRef=steadyPool.coords,offsetsRef=steadyPool.pathOffsets,lengthsRef=steadyPool.pathLengths;
  const edgeIRef=topo.edgeI,edgeJRef=topo.edgeJ,anchorsRef=topo.anchors,proposalsRef=topo.proposals;
  const connOut={offset:0,length:0,grown:0,connected:false},rootsBuf=new Float32Array(6);
  for(let frame=0;frame<20;frame++){
    topo.rebuild(denseCandidates,denseCandidates.length);
    steadyPool.reset();
    const t=frame/30;
    for(let ai=0;ai<topo.anchors.length;ai++){
      const a=topo.anchors[ai];
      const sp=steadyPool.pathCount,pc=growWeakFilamentsInto(steadyPool,a.p[0],a.p[1],a.p[2],a.slot,1,t);
      rootsBuf[0]=a.p[0];rootsBuf[1]=a.p[1];rootsBuf[2]=a.p[2];
      for(let p=sp;p<sp+pc;p++)swimWeakPointsInPlaceFlat(steadyPool.coords,steadyPool.pathOffsets[p],steadyPool.pathLengths[p],rootsBuf,1,t,a.outer,1,lag);
      emitWeakMembraneFromFilamentsFlat(steadyPool,sp,pc,a.outer,.5,()=>{});
    }
    for(let e=0;e<topo.edgeCount;e++){
      const a=topo.anchors[topo.edgeI[e]],b=topo.anchors[topo.edgeJ[e]];
      exploreWeakConnectionInto(steadyPool,a.p[0],a.p[1],a.p[2],b.p[0],b.p[1],b.p[2],a.slot*37+b.slot*19,1,t,connOut);
      rootsBuf[0]=a.p[0];rootsBuf[1]=a.p[1];rootsBuf[2]=a.p[2];rootsBuf[3]=b.p[0];rootsBuf[4]=b.p[1];rootsBuf[5]=b.p[2];
      swimWeakPointsInPlaceFlat(steadyPool.coords,connOut.offset,connOut.length,rootsBuf,2,t,.85,1,lag);
    }
  }
  assert.equal(steadyPool.coords,coordsRef,'steady-state geometry pool does not reallocate coords');
  assert.equal(steadyPool.pathOffsets,offsetsRef,'steady-state geometry pool does not reallocate pathOffsets');
  assert.equal(steadyPool.pathLengths,lengthsRef,'steady-state geometry pool does not reallocate pathLengths');
  assert.equal(topo.edgeI,edgeIRef,'steady-state topology cache does not reallocate edgeI');
  assert.equal(topo.edgeJ,edgeJRef,'steady-state topology cache does not reallocate edgeJ');
  assert.equal(topo.anchors,anchorsRef,'steady-state topology cache reuses anchors array');
  assert.equal(topo.proposals,proposalsRef,'steady-state topology cache reuses proposals array');
}
console.log('weak-field tests passed');
