import assert from 'node:assert/strict';
import {mapPosition,referenceScale,cloudDepthStyle,burstOffset,staticBedDirection} from './visual-space.js';
const length=p=>Math.hypot(...p);
const stereo=[{staticType:2,direction:[-1,0,0]},{staticType:4,direction:[1,0,0]}];
assert.deepEqual(staticBedDirection(2,stereo),[-1,0,0]);
assert.equal(staticBedDirection(16,stereo),null);
assert.equal(staticBedDirection(0x4d500006,stereo),null);
for(const type of [8,32,64,128,256,512,1024,2048,4096,8192,16384,32768,65536,131072,262144,524288,0x4d500001,0x4d500002,0x4d500003,0x4d500004,0x4d500005]){
  assert.ok(Math.abs(length(staticBedDirection(type,stereo))-1)<1e-12);
}
const lowerLeft=staticBedDirection(8192,stereo),lowerRearRight=staticBedDirection(65536,stereo);
assert.ok(lowerLeft[0]<0&&lowerLeft[1]<0&&lowerLeft[2]<0);
assert.ok(lowerRearRight[0]>0&&lowerRearRight[1]<0&&lowerRearRight[2]>0);
assert.equal(staticBedDirection(131072,stereo)[2],1);
assert.equal(staticBedDirection(0x4d500003,stereo)[1],1);
const near=mapPosition([1,2,-3],4),far=mapPosition([4,8,-12],4);
assert(length(far)>length(near));
for(let i=0;i<3;i++)assert(Math.abs(near[i]/length(near)-far[i]/length(far))<1e-12);
assert.deepEqual(mapPosition([0,0,0],4),[0,0,0]);
assert.equal(mapPosition(null,4),null);
assert.equal(referenceScale([]),null);
const objects=[1,2,8].map(r=>({kind:'dynamic',spatial:{positionValid:true,position:[0,0,r]}}));
assert.equal(referenceScale(objects),2);
const innerCloud=cloudDepthStyle(.1),outerCloud=cloudDepthStyle(.85);
assert(innerCloud.opacity<outerCloud.opacity*.4&&innerCloud.size<outerCloud.size&&innerCloud.spread<outerCloud.spread,'near-centre clouds should be smaller and dimmer');
assert.deepEqual(outerCloud,{opacity:1,size:1,spread:1},'outer clouds retain their original profile');
for(let i=0;i<18;i++){
  assert.equal(length(burstOffset(i,0)),0);
  assert(length(burstOffset(i,.5))>length(burstOffset(i,.1)));
  assert(length(burstOffset(i,1))<.36);
}
console.log('PASS direction-preserving non-shell mapping, origin/unknown, fixed scale selection and local expanding burst');
