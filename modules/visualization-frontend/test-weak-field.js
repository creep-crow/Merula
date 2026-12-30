import assert from 'node:assert/strict';
import {updateWeakField,selectWeakAnchors,buildWeakNetwork,weakNetworkBlocks,weakBlockFlash,weakConnectionBrightness,weakFilamentBrightness,WeakInertia,WeakGeometryPool,WeakTopologyCache,growWeakFilaments,growWeakFilamentsInto,exploreWeakConnection,exploreWeakConnectionInto,swimWeakPointsInPlace,swimWeakPointsInPlaceFlat,createWeakEcho,sampleWeakEcho,sampleWeakEchoInto,emitWeakMembraneBetween,emitWeakMembraneBetweenFlat,emitWeakMembraneFromFilaments,emitWeakMembraneFromFilamentsFlat} from './weak-field.js';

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
const candidates=Array.from({length:90},(_,slot)=>({slot,p:[slot*.13,0,0],mix:1,dwell:1800}));
const anchors=selectWeakAnchors(candidates);
assert(anchors.length<=20,'the field has bounded anchor cost');
assert(anchors.every((a,i)=>anchors.slice(i+1).every(b=>Math.hypot(...a.p.map((x,j)=>x-b.p[j]))>=.18-1e-9)),'seeds stay distinct');
const edges=buildWeakNetwork(anchors);
assert(edges.length>0&&edges.length<=20,'nearby sustained seeds form a bounded network');
assert(edges.every(([i,j])=>Math.hypot(...anchors[i].p.map((x,k)=>x-anchors[j].p[k]))<.86));
const blocks=weakNetworkBlocks(anchors,edges);
assert.equal(blocks.length,edges.length);
assert(blocks.every(b=>Number.isInteger(b.block)&&b.block>=0));
assert(weakBlockFlash(0,3,3)!==weakBlockFlash(1,3,3),'network patches illuminate at different phases');
assert(weakConnectionBrightness(0,0,null)>weakConnectionBrightness(.5,0,null)*5,'both source ends outshine the resting middle');
assert.equal(weakConnectionBrightness(0,0,null),weakConnectionBrightness(1,0,null),'both ends carry the same gradient');
assert(weakConnectionBrightness(.5,1,null)<weakConnectionBrightness(0,0,null),'patch flash preserves the dark middle');
assert(weakConnectionBrightness(.5,0,.5)>weakConnectionBrightness(.5,0,null)*7,'the moving current briefly lights the middle');
assert(weakConnectionBrightness(.5,0,.2)<weakConnectionBrightness(.5,0,.5)*.2,'current illumination stays local to its position');
assert(weakFilamentBrightness(0)>weakFilamentBrightness(.2)&&weakFilamentBrightness(.2)>weakFilamentBrightness(.5),'free paths fade away from a measured source');
assert(weakFilamentBrightness(.2,{outward:true})<weakFilamentBrightness(.2),'outward tips stay darker than equally distant inward paths');
assert(weakFilamentBrightness(.2,{branch:true})<weakFilamentBrightness(0),'a lateral starts dimmer because it begins away from the source');
assert.equal(buildWeakNetwork([{p:[0,0,0],mix:1,dwell:1800},{p:[2,0,0],mix:1,dwell:1800}]).length,0,'far objects do not connect');
const young=growWeakFilaments([1,0,0],7,.2),mature=growWeakFilaments([1,0,0],7,1);
const reach=path=>Math.hypot(...path.points.at(-1).map((x,i)=>x-path.points[0][i]));
assert.equal(young.length,3,'young field begins with three inward trunks');
assert(mature.length>young.length&&mature.some(path=>path.branch),'laterals sprout as the field grows');
assert(reach(mature[0])>reach(young[0])*2,'trunk extends over time');
assert(mature.every(path=>path.points.every(p=>p.every(Number.isFinite))),'all paths are finite');
assert(mature.some(path=>!path.branch&&!path.outward&&path.points.slice(2,-2).some(p=>Math.abs(p[0]-1)>.02)),'trunks curve through depth');
assert(mature.filter(path=>!path.branch&&!path.outward).every(path=>Math.hypot(...path.points.at(-1))<Math.hypot(...path.points[0])),'main trunks bend toward the interior');
assert(mature.filter(path=>!path.branch&&!path.outward).every(path=>Math.hypot(...path.points.at(-1))>.45),'inward growth does not collapse onto the listener');
const mixed=Array.from({length:30},(_,seed)=>growWeakFilaments([1,0,0],seed,1));
const outward=mixed.flat().filter(path=>path.outward),inward=mixed.flat().filter(path=>!path.branch&&!path.outward);
assert.equal(inward.length,90,'every peripheral seed retains three inward trunks');
assert(outward.length>=30&&outward.length<=60,'every mature peripheral seed grows one or two outward feelers');
assert(inward.length>outward.length,'inward paths remain the dominant layer');
assert(mixed.every(paths=>paths.filter(path=>path.outward).length>=1&&paths.filter(path=>path.outward).length<=2),'each mature peripheral node has one or two outward feelers');
assert(growWeakFilaments([.25,0,0],7,1).every(path=>!path.outward),'nearby nodes do not sprout outward feelers');
assert(outward.every(path=>Math.hypot(...path.points.at(-1))>Math.hypot(...path.points[0])),'short feelers grow outward');
assert(outward.every(path=>reach(path)<Math.min(...inward.map(reach))),'outward feelers remain shorter than inward trunks');
assert.deepEqual(growWeakFilaments([0,0,0],7,1),[],'zero direction makes no filament');
const searching=exploreWeakConnection([1,0,0],[1.6,0,0],7,.4),joined=exploreWeakConnection([1,0,0],[1.6,0,0],7,1);
assert(!searching.connected&&searching.left.at(-1)[0]<searching.right[0][0],'fronts have a gap while growing');
assert(joined.connected&&joined.left.at(-1)[0]===joined.right[0][0],'fronts meet');
assert(joined.points.slice(2,-2).some(p=>Math.hypot(p[1],p[2])>.04),'the joined route curves away from the chord');
assert(Math.hypot(...joined.points[0].map((x,i)=>x-[1,0,0][i]))<1e-9);
assert(Math.hypot(...joined.points.at(-1).map((x,i)=>x-[1.6,0,0][i]))<1e-9);
const other=exploreWeakConnection([1,0,0],[1,0.6,0],9,1);
assert(other.points[Math.floor(other.points.length/2)][0]<1,'local connection bows inward');
const collectMembraneBetween=(pathA,pathB,outer,options={})=>{
  const triangles=[];
  emitWeakMembraneBetween(pathA,pathB,outer,(x0,y0,z0,a0,x1,y1,z1,a1,x2,y2,z2,a2)=>{
    triangles.push([{p:[x0,y0,z0],alpha:a0},{p:[x1,y1,z1],alpha:a1},{p:[x2,y2,z2],alpha:a2}]);
  },options);
  return triangles;
};
const collectMembraneFromFilaments=(paths,outer,growth=1)=>{
  const triangles=[];
  emitWeakMembraneFromFilaments(paths,outer,growth,(x0,y0,z0,a0,x1,y1,z1,a1,x2,y2,z2,a2)=>{
    triangles.push([{p:[x0,y0,z0],alpha:a0},{p:[x1,y1,z1],alpha:a1},{p:[x2,y2,z2],alpha:a2}]);
  });
  return triangles;
};
const swimPoint=(point,roots,time,outer,maturity=1,inertia=null)=>swimWeakPointsInPlace([[...point]],roots,time,outer,maturity,inertia)[0];
assert.equal(collectMembraneBetween(joined.points,other.points,.4).length,0,'near paths have no enclosing sheet');
assert.equal(collectMembraneBetween(joined.points,other.points,.9).length,0,'a wide right-angle wedge cannot form a pocket');
const sibling=exploreWeakConnection([1,0,0],[1.5,.1,.1],12,1);
const sheet=collectMembraneBetween(joined.points,sibling.points,.9);
assert(sheet.length>0&&sheet.every(triangle=>triangle.length===3),'nearby connected routes support a bounded membrane');
assert(sheet.every(triangle=>triangle.every(({p,alpha})=>p.every(Number.isFinite)&&alpha>=0&&alpha<=.08)),'membrane stays shallow and translucent');
assert.equal(collectMembraneBetween(joined.points,sibling.points.map(p=>p.map((x,i)=>x+(i===0?.1:0))),.9).length,0,'membrane requires a shared measured anchor');
assert.equal(collectMembraneBetween(joined.points,sibling.points.map((p,i)=>i>5?[p[0],-p[1],-p[2]]:p),.9).length,0,'a folding strip is rejected');
const solo=growWeakFilaments([1,0,0],1,1);
assert(collectMembraneFromFilaments(solo,.9).length>0,'a mature single node can form a sheet from its own fork');
const mainOnly=solo.filter(path=>!path.branch&&!path.outward),coreSheet=collectMembraneFromFilaments(mainOnly,.9);
assert(coreSheet.length>0&&coreSheet.some(face=>face.some(({p})=>Math.hypot(...p.map((x,i)=>x-[1,0,0][i]))<1e-9)),'the self membrane starts at the measured core, without a lateral branch');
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
const swimBridge=exploreWeakConnection([1,0,0],[1,.6,0],9,1).points;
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
assert(echo&&sampleWeakEcho(echo,1500000).p[0]>1,'outer disappearance continues the previous direction for 0.5 s');
assert(sampleWeakEcho(echo,1750000).mix<sampleWeakEcho(echo,1500000).mix,'the echo fades after prediction');
assert(sampleWeakEcho(echo,1750000).reach<sampleWeakEcho(echo,1500000).reach,'the echo contracts');
assert.equal(sampleWeakEcho(echo,2000000),null,'the echo expires after its exit');
assert.equal(createWeakEcho({p:[.5,0,0],from:[.4,0,0],intervalMs:100,weakField:{active:true,outer:.4,mix:.8},slot:8,startUs:0}),null,'near objects have no peripheral echo');

// In-place swimming and streaming membrane emission contracts.
{
  const lag=new WeakInertia();
  for(let i=0;i<10;i++)lag.step([.8,-.4,.3],[.25,.4,-.15],.05);
  const roots2=[[1,0,0],[1,.6,0]];
  const bridgePts=exploreWeakConnection([1,0,0],[1,.6,0],9,1,2.5).points;
  const inPlaceNoLag=bridgePts.map(p=>[...p]);
  const returnedNoLag=swimWeakPointsInPlace(inPlaceNoLag,roots2,4.2,.9,1);
  assert.equal(returnedNoLag,inPlaceNoLag,'swimWeakPointsInPlace returns the same array reference');
  assert.deepEqual(inPlaceNoLag[0],bridgePts[0],'swimWeakPointsInPlace preserves bridge start anchor');
  assert.deepEqual(inPlaceNoLag.at(-1),bridgePts.at(-1),'swimWeakPointsInPlace preserves bridge end anchor');
  assert(inPlaceNoLag.slice(1,-1).some((p,i)=>Math.hypot(p[0]-bridgePts[i+1][0],p[1]-bridgePts[i+1][1],p[2]-bridgePts[i+1][2])>.001),'swimWeakPointsInPlace deforms interior bridge points');
  const inPlaceLag=bridgePts.map(p=>[...p]);
  const returnedLag=swimWeakPointsInPlace(inPlaceLag,roots2,4.2,.9,1,lag);
  assert.equal(returnedLag,inPlaceLag,'swimWeakPointsInPlace with inertia returns the same array reference');
  assert.deepEqual(inPlaceLag[0],bridgePts[0],'swimWeakPointsInPlace with inertia preserves bridge start anchor');
  assert.deepEqual(inPlaceLag.at(-1),bridgePts.at(-1),'swimWeakPointsInPlace with inertia preserves bridge end anchor');
  assert(inPlaceLag.slice(1,-1).some((p,i)=>Math.hypot(p[0]-inPlaceNoLag[i+1][0],p[1]-inPlaceNoLag[i+1][1],p[2]-inPlaceNoLag[i+1][2])>.001),'swimWeakPointsInPlace with inertia shifts interior points relative to unlagged swim');
  const unchanged=bridgePts.map(p=>[...p]);
  swimWeakPointsInPlace(unchanged,roots2,4.2,.4,1,lag);
  assert.deepEqual(unchanged,bridgePts,'swimWeakPointsInPlace leaves inner paths untouched');
  swimWeakPointsInPlace(unchanged,roots2,4.2,.9,0,lag);
  assert.deepEqual(unchanged,bridgePts,'swimWeakPointsInPlace leaves reduced-motion paths untouched');

  let betweenCount=0;
  const okBetween=emitWeakMembraneBetween(joined.points,sibling.points,.9,()=>{betweenCount++;});
  assert.equal(okBetween,true,'emitWeakMembraneBetween returns true when triangles are emitted');
  assert.equal(betweenCount,sheet.length,'emitWeakMembraneBetween emits expected triangle count');
  assert.equal(emitWeakMembraneBetween(joined.points,other.points,.4,()=>{throw Error('unexpected triangle');}),false,'emitWeakMembraneBetween returns false when nothing is emitted');

  let filamentCount=0;
  const okFilaments=emitWeakMembraneFromFilaments(mainOnly,.9,1,()=>{filamentCount++;});
  assert.equal(okFilaments,true,'emitWeakMembraneFromFilaments returns true when triangles are emitted');
  assert.equal(filamentCount,coreSheet.length,'emitWeakMembraneFromFilaments emits expected triangle count');
  assert.equal(emitWeakMembraneFromFilaments(mainOnly,.9,0,()=>{throw Error('unexpected triangle');}),false,'emitWeakMembraneFromFilaments returns false when nothing is emitted');

  assert.deepEqual(growWeakFilaments(null,7,1),[],'null origin makes no filament');
  assert.deepEqual(growWeakFilaments([NaN,0,0],7,1),[],'non-finite origin makes no filament');
  assert.equal(exploreWeakConnection([1,0,0],[1,0,0],7,1).points.length,0,'coincident endpoints produce empty connection');
}

// Flat TypedArray pool numerical parity (<= 1e-5) and steady-state zero-reallocation contracts.
{
  const TOL=1e-5;
  const nearEqual=(a,b,msg)=>assert(Math.abs(a-b)<=TOL,`${msg}: expected ${a} ~= ${b} (diff ${Math.abs(a-b)})`);
  const pool=new WeakGeometryPool();
  const lag=new WeakInertia();
  for(let i=0;i<10;i++)lag.step([.7,-.35,.25],[.2,.35,-.12],.05);

  // 1. growWeakFilamentsInto + swimWeakPointsInPlaceFlat + emitWeakMembraneFromFilamentsFlat
  for(const [origin,seed,reach,phase,outer] of [
    [[1,0,0],1,1,2.3,.9],
    [[.8,.45,-.5],7,.85,5.1,.85],
    [[.25,0,0],4,.5,1.2,.4],
    [[0,1,0],12,1.1,3.7,.95],
  ]){
    const refPaths=growWeakFilaments(origin,seed,reach,phase);
    pool.reset();
    const added=growWeakFilamentsInto(pool,origin[0],origin[1],origin[2],seed,reach,phase);
    assert.equal(added,refPaths.length,'growWeakFilamentsInto produces identical path count');
    const rootCoords=new Float32Array([origin[0],origin[1],origin[2],0,0,0]);
    for(let p=0;p<added;p++){
      const refPts=swimWeakPointsInPlace(refPaths[p].points,[origin],phase,outer,1,lag);
      const off=pool.pathOffsets[p],len=pool.pathLengths[p],flag=pool.pathFlags[p];
      assert.equal(len,refPts.length,'flat filament path length matches reference');
      assert.equal((flag&1)!==0,Boolean(refPaths[p].branch),'flat branch flag matches');
      assert.equal((flag&2)!==0,Boolean(refPaths[p].outward),'flat outward flag matches');
      assert.equal(pool.pathTrunks[p],refPaths[p].trunk,'flat trunk index matches');
      swimWeakPointsInPlaceFlat(pool.coords,off,len,rootCoords,1,phase,outer,1,lag);
      for(let i=0;i<len;i++){
        const o=(off+i)*3;
        nearEqual(pool.coords[o],refPts[i][0],`filament x[${p}][${i}]`);
        nearEqual(pool.coords[o+1],refPts[i][1],`filament y[${p}][${i}]`);
        nearEqual(pool.coords[o+2],refPts[i][2],`filament z[${p}][${i}]`);
      }
    }
    const refTris=[],flatTris=[];
    const refOk=emitWeakMembraneFromFilaments(refPaths,outer,1,(...v)=>refTris.push(v));
    const flatOk=emitWeakMembraneFromFilamentsFlat(pool,0,added,outer,1,(...v)=>flatTris.push(v));
    assert.equal(flatOk,refOk,'emitWeakMembraneFromFilamentsFlat return matches');
    assert.equal(flatTris.length,refTris.length,'emitWeakMembraneFromFilamentsFlat triangle count matches');
    for(let i=0;i<refTris.length;i++){
      for(let k=0;k<12;k++)nearEqual(flatTris[i][k],refTris[i][k],`self-membrane tri[${i}][${k}]`);
    }
  }
  assert.equal(growWeakFilamentsInto(pool,NaN,0,0,7,1,0),0,'growWeakFilamentsInto rejects non-finite origin');
  assert.equal(growWeakFilamentsInto(pool,0,0,0,7,1,0),0,'growWeakFilamentsInto rejects zero origin');

  // 2. exploreWeakConnectionInto + swimWeakPointsInPlaceFlat + emitWeakMembraneBetweenFlat (normal & reversed)
  pool.reset();
  const aPt=[1,0,0],bPt=[1.5,.1,.1],cPt=[1.6,0,0];
  const refConn1=exploreWeakConnection(aPt,cPt,7,1,2.5);
  const refConn2=exploreWeakConnection(aPt,bPt,12,1,2.5);
  const refConn2Rev=exploreWeakConnection(bPt,aPt,12,1,2.5);
  swimWeakPointsInPlace(refConn1.points,[aPt,cPt],2.5,.9,1,lag);
  swimWeakPointsInPlace(refConn2.points,[aPt,bPt],2.5,.9,1,lag);
  swimWeakPointsInPlace(refConn2Rev.points,[bPt,aPt],2.5,.9,1,lag);
  const out1={offset:0,length:0,grown:0,connected:false};
  const out2={offset:0,length:0,grown:0,connected:false};
  const out2Rev={offset:0,length:0,grown:0,connected:false};
  exploreWeakConnectionInto(pool,aPt[0],aPt[1],aPt[2],cPt[0],cPt[1],cPt[2],7,1,2.5,out1);
  exploreWeakConnectionInto(pool,aPt[0],aPt[1],aPt[2],bPt[0],bPt[1],bPt[2],12,1,2.5,out2);
  exploreWeakConnectionInto(pool,bPt[0],bPt[1],bPt[2],aPt[0],aPt[1],aPt[2],12,1,2.5,out2Rev);
  assert.equal(out1.connected,refConn1.connected,'flat connection connected flag matches');
  assert.equal(out1.grown+1,refConn1.left.length,'flat connection left length matches');
  const rootsAC=new Float32Array([...aPt,...cPt]),rootsAB=new Float32Array([...aPt,...bPt]),rootsBA=new Float32Array([...bPt,...aPt]);
  swimWeakPointsInPlaceFlat(pool.coords,out1.offset,out1.length,rootsAC,2,2.5,.9,1,lag);
  swimWeakPointsInPlaceFlat(pool.coords,out2.offset,out2.length,rootsAB,2,2.5,.9,1,lag);
  swimWeakPointsInPlaceFlat(pool.coords,out2Rev.offset,out2Rev.length,rootsBA,2,2.5,.9,1,lag);
  for(let i=0;i<out1.length;i++){
    const o=(out1.offset+i)*3;
    nearEqual(pool.coords[o],refConn1.points[i][0],`conn1 x[${i}]`);
    nearEqual(pool.coords[o+1],refConn1.points[i][1],`conn1 y[${i}]`);
    nearEqual(pool.coords[o+2],refConn1.points[i][2],`conn1 z[${i}]`);
  }
  const refBetween=[],flatBetween=[];
  const okRefB=emitWeakMembraneBetween(refConn1.points,refConn2.points,.9,(...v)=>refBetween.push(v));
  const okFlatB=emitWeakMembraneBetweenFlat(pool.coords,out1.offset,out1.length,false,out2.offset,out2.length,false,.9,(...v)=>flatBetween.push(v));
  assert.equal(okFlatB,okRefB,'emitWeakMembraneBetweenFlat return matches');
  assert.equal(flatBetween.length,refBetween.length,'emitWeakMembraneBetweenFlat triangle count matches');
  for(let i=0;i<refBetween.length;i++){
    for(let k=0;k<12;k++)nearEqual(flatBetween[i][k],refBetween[i][k],`between tri[${i}][${k}]`);
  }
  // Reversed pathB must match [...points].reverse() without allocating a reversed array.
  const refRev=[],flatRev=[];
  const okRefRev=emitWeakMembraneBetween(refConn1.points,[...refConn2Rev.points].reverse(),.9,(...v)=>refRev.push(v));
  const okFlatRev=emitWeakMembraneBetweenFlat(pool.coords,out1.offset,out1.length,false,out2Rev.offset,out2Rev.length,true,.9,(...v)=>flatRev.push(v));
  assert.equal(okFlatRev,okRefRev,'reversed emitWeakMembraneBetweenFlat return matches');
  assert.equal(flatRev.length,refRev.length,'reversed emitWeakMembraneBetweenFlat triangle count matches');
  for(let i=0;i<refRev.length;i++){
    for(let k=0;k<12;k++)nearEqual(flatRev[i][k],refRev[i][k],`reversed between tri[${i}][${k}]`);
  }
  const emptyConn={offset:9,length:9,grown:9,connected:true};
  exploreWeakConnectionInto(pool,1,0,0,1,0,0,7,1,0,emptyConn);
  assert.equal(emptyConn.length,0,'coincident flat connection is empty');

  // 3. sampleWeakEchoInto parity
  const echoOut={p:[0,0,0],mix:0,outer:0,dwell:0,slot:0,reach:1,echo:false};
  const refEcho=sampleWeakEcho(echo,1500000);
  assert.equal(sampleWeakEchoInto(echo,1500000,echoOut),true,'sampleWeakEchoInto returns true while active');
  for(let k=0;k<3;k++)nearEqual(echoOut.p[k],refEcho.p[k],`echo p[${k}]`);
  nearEqual(echoOut.mix,refEcho.mix,'echo mix');
  nearEqual(echoOut.reach,refEcho.reach,'echo reach');
  assert.equal(echoOut.slot,refEcho.slot,'echo slot');
  assert.equal(sampleWeakEchoInto(echo,2000000,echoOut),false,'sampleWeakEchoInto returns false when expired');

  // 4. WeakTopologyCache parity + steady-state zero-reallocation regression test
  const denseCandidates=Array.from({length:40},(_,i)=>{
    const angle=i*2.39996,r=.72+.35*((i%7)/6);
    return {p:[Math.cos(angle)*r,((i%5)-2)*.14,Math.sin(angle)*r],mix:.4+.55*((i%11)/10),dwell:1850,outer:.85,slot:i+1};
  });
  const refAnchors=selectWeakAnchors(denseCandidates);
  const refEdges=buildWeakNetwork(refAnchors);
  const refBlocks=weakNetworkBlocks(refAnchors,refEdges);
  const topo=new WeakTopologyCache();
  topo.rebuild(denseCandidates,denseCandidates.length);
  assert.equal(topo.anchors.length,refAnchors.length,'WeakTopologyCache anchor count matches');
  for(let i=0;i<refAnchors.length;i++)assert.equal(topo.anchors[i].slot,refAnchors[i].slot,`anchor[${i}] slot matches`);
  assert.equal(topo.edgeCount,refBlocks.length,'WeakTopologyCache edge count matches');
  for(let e=0;e<refBlocks.length;e++){
    assert.equal(topo.edgeI[e],refBlocks[e].i,`edge[${e}].i matches`);
    assert.equal(topo.edgeJ[e],refBlocks[e].j,`edge[${e}].j matches`);
    assert.equal(topo.edgeBlock[e],refBlocks[e].block,`edge[${e}].block matches`);
    assert.equal(topo.edgeComponent[e],refBlocks[e].component,`edge[${e}].component matches`);
  }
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
