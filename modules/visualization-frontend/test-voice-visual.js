// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
import assert from 'node:assert/strict';
import {isVoiceCategory,isVoiceVisualCategory,visualLayer,voiceArcVisible,voiceArcRadius,voiceArcSegments,writeVoiceArcSegments} from './voice-visual.js';

assert(isVoiceCategory('voice')&&isVoiceCategory('speech'));
assert(!isVoiceCategory(null)&&!isVoiceCategory('music')&&!isVoiceCategory('speech-candidate'));
assert(isVoiceVisualCategory('speech-candidate'));
assert.equal(visualLayer({kind:'dynamic',sourceCategory:'voice'}),'voice');
assert.equal(visualLayer({kind:'dynamic',sourceCategory:'speech-candidate'}),'voice');
assert.equal(visualLayer({kind:'dynamic',sourceCategory:null}),'ordinary');
assert.equal(visualLayer({kind:'static',sourceCategory:'voice'}),'ordinary');
assert(voiceArcVisible({kind:'dynamic',sourceCategory:'voice'},.2));
assert(!voiceArcVisible({kind:'dynamic',sourceCategory:'voice'},0));
assert(voiceArcRadius(-18)>voiceArcRadius(-48),'stronger voices get a larger arc');
assert.equal(voiceArcSegments([0,0,0],.3).length,0);
const segments=voiceArcSegments([0,0,1],.3,1);
assert.equal(segments.length,32,'the two short arcs cost 16 segments each');
assert(segments.every(s=>s.a.every(Number.isFinite)&&s.b.every(Number.isFinite)));
for(let i=0;i<16;i++){
  assert(Math.abs(segments[i].a[2]-1)<1e-10,'the visible cue passes through the source plane');
  assert(Math.abs(Math.hypot(...segments[i].a.slice(0,2))-.3)<1e-10,'the measured radius stays fixed');
  assert(Math.abs(segments[i].a[0]+segments[i+16].a[0])<1e-10,'arcs face opposite directions');
  assert(Math.abs(segments[i].a[1]+segments[i+16].a[1])<1e-10);
}
assert.deepEqual(voiceArcSegments([1,0,0],.3,1,[0,0,0]),[]);

// writeVoiceArcSegments flat-buffer equivalence, reuse, and edge-case checks.
{
  const out=new Float64Array(32*7);
  const cases=[
    {center:[0,0,1],radius:.3,roll:1,normal:[0,0,1]},
    {center:[1.2,-.4,-.8],radius:.22,roll:.37,normal:[.3,-.5,.8]},
    {center:[-.7,.9,.4],radius:.18,roll:-.6,normal:[0,1,0]},
    {center:[.5,.5,-.5],radius:.4,roll:0,normal:[0,-.9999,.01]},
  ];
  for(const {center,radius,roll,normal} of cases){
    const expected=voiceArcSegments(center,radius,roll,normal);
    const count=writeVoiceArcSegments(center,radius,roll,normal,out);
    assert.equal(count,32,'valid voice arc writes 32 segments');
    assert.equal(expected.length,count);
    for(let i=0;i<count;i++){
      const o=i*7;
      for(let k=0;k<3;k++){
        assert(Math.abs(out[o+k]-expected[i].a[k])<1e-12,`segment ${i} a[${k}] matches voiceArcSegments`);
        assert(Math.abs(out[o+3+k]-expected[i].b[k])<1e-12,`segment ${i} b[${k}] matches voiceArcSegments`);
      }
      assert(Math.abs(out[o+6]-expected[i].opacity)<1e-12,`segment ${i} opacity matches voiceArcSegments`);
    }
  }
  const f32=new Float32Array(32*7);
  assert.equal(writeVoiceArcSegments([1,2,-3],.25,.5,[.2,.4,.9],f32),32,'Float32Array target is supported');
  assert(f32.every(Number.isFinite),'Float32Array target contains only finite values');

  for(const [center,radius,roll,normal,buf] of [
    [[0,0,0],.3,0,[0,0,1],out],
    [null,.3,0,[0,0,1],out],
    [[NaN,1,0],.3,0,[0,0,1],out],
    [[1,0,0],0,0,[0,0,1],out],
    [[1,0,0],-.2,0,[0,0,1],out],
    [[1,0,0],NaN,0,[0,0,1],out],
    [[1,0,0],Infinity,0,[0,0,1],out],
    [[1,0,0],.3,NaN,[0,0,1],out],
    [[1,0,0],.3,0,[0,0,0],out],
    [[1,0,0],.3,0,null,out],
    [[1,0,0],.3,0,[0,NaN,1],out],
    [[1,0,0],.3,0,[0,0,1],null],
    [[1,0,0],.3,0,[0,0,1],new Float64Array(10)],
  ]){
    assert.equal(writeVoiceArcSegments(center,radius,roll,normal,buf),0,'invalid input returns 0 segments');
  }
}
console.log('voice-visual tests passed');
