// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {polarPosition,signedAngle,updateAzimuth,closestPoint,stepPoint,channelFrame,sceneFrame,matchingLayout} from './azimuth.js';

for (const [v,az,el] of [
  [[0,0,-1],0,0], [[1,0,0],90,0], [[-1,0,0],-90,0], [[0,0,1],180,0],
  [[0,1,0],null,90], [[1,1,0],90,45], [[-1,-1,0],-90,-45],
]) {
  assert.equal(polarPosition(v).azimuth, az);
  assert.equal(polarPosition(v).elevation, el);
}
for (const v of [null,[],[0,0,0],[0,0,NaN]]) assert.equal(polarPosition(v), null);
assert.equal(signedAngle(null), '–');
assert.equal(signedAngle(-0.01), '0.0°');
assert.equal(signedAngle(-12.34), '−12.3°');
assert.equal(signedAngle(90), '+90.0°');

const elements = new Map();
globalThis.document = {getElementById(id){
  if (!elements.has(id)) elements.set(id, {
    getAttribute(key){return this[key];},
    setAttribute(key,value){this[key]=value;},
  });
  return elements.get(id);
}};
const az = 56*Math.PI/180, el = 22*Math.PI/180;
const v = [Math.sin(az)*Math.cos(el),Math.sin(el),-Math.cos(az)*Math.cos(el)].map(x=>x*1.54);
const state = {
  layout:null, snapshot:{}, selected:'object',
  objects:new Map([
    ['object',{object:{kind:'dynamic',objectKey:{slot:4},spatial:{positionValid:true,position:v}}}],
    ['unlocated',{object:{kind:'dynamic',spatial:{positionValid:false}}}],
    ['sub',{object:{kind:'static',staticType:16}}],
    ['bed',{object:{kind:'static',staticType:2}}],
  ]),
};
const p = updateAzimuth(state);
assert.equal(signedAngle(p.elevation),'+22.0°');
assert.equal(p.radius.toFixed(2),'1.54');
assert.equal(elements.get('azimuthValue').textContent,'OBJ 04 · +56.0°');
assert.equal(elements.get('locatedCount').textContent,'2 located');
assert.equal(elements.get('azimuthCursor').visibility,'visible');
assert.ok(p.x>0 && p.y<0);
state.selected='sub';
assert.equal(updateAzimuth(state),null);
assert.equal(elements.get('azimuthCursor').visibility,'hidden');
state.objects.clear();
updateAzimuth(state);
assert.equal(elements.get('azimuthDots').d,'');

const fixture=name=>JSON.parse(readFileSync(new URL('../../contracts/visualization/v0/fixtures/'+name+'.json',import.meta.url),'utf8'));
const layout=fixture('layout'), snapshot=fixture('live-six-axis'), history=fixture('history-partial-600');
const objects=new Map(snapshot.taps['decoded-input'].objects.map(object=>{
  const {sessionId,streamEpoch,slot,generation}=object.objectKey;
  return [JSON.stringify([sessionId,streamEpoch,slot,generation]),{object}];
}));
const keys=[...objects.keys()];
const targets=new Map();
const view={mode:'navigation',snapshot,history,layout,window:0,objects,selected:keys[2]};
const render=()=>updateAzimuth(view,targets);
const label=()=>elements.get('azimuthValue').textContent;
assert.equal(closestPoint(targets,0,0),null);
assert.equal(stepPoint(targets,null,1),null);
assert.equal(render().elevation,90);
assert.equal(label(),'OBJ 02 · –');
assert.deepEqual([...targets.keys()],keys.slice(0,6),'missing and zero vectors have no azimuth target');
assert.equal(closestPoint(targets,0,0),keys[2],'tie at zenith and nadir uses stable source order');
view.selected=stepPoint(targets,view.selected,1);
assert.equal(render().elevation,-90);
assert.equal(label(),'OBJ 03 · –');
assert.equal(closestPoint(targets,45,0,1),keys[0]);
assert.equal(closestPoint(targets,-45,0,1),keys[1]);
assert.equal(closestPoint(targets,0,45,1),keys[4]);
assert.equal(closestPoint(targets,0,-45,1),keys[5]);
assert.equal(closestPoint(targets,49,0,4),null,'pick radius excludes the boundary');
assert.equal(closestPoint(targets,49,0,4.1),keys[0]);
assert.equal(stepPoint(targets,keys[5],1),keys[0]);
assert.equal(stepPoint(targets,keys[0],-1),keys[5]);
assert.equal(stepPoint(targets,keys[6],-1),keys[5]);
assert.equal(stepPoint(targets,null,1),keys[0]);

objects.set('sub',{object:{kind:'static',objectKey:{slot:15},staticType:16}});
objects.set('height',{object:{kind:'static',objectKey:{slot:17},staticType:512}});
objects.set('moving',{object:{kind:'dynamic',objectKey:{slot:16},staticType:null,spatial:{positionValid:true,position:v}}});
view.selected='height';
const upper=render();
assert.equal(label(),'OBJ 17 · −30.0°');
assert.equal(closestPoint(targets,upper.x,upper.y,1),'height');
assert.equal(closestPoint(targets,p.x,p.y,1),'moving','a dynamic slot numbered 16 is directional');
assert.equal(targets.has('sub'),false);
view.layout={...layout,routeId:'different-route'};
render();
assert.equal(label(),'OBJ 17 · −45.0°','a stale layout cannot override canonical input bed directions');
view.layout=layout;

view.mode='spectrum';
view.selected='FL';
render();
const speakerIds=['FL','FR','C','SL','SR','BL','BR','TFL','TFR','TBL','TBR'];
assert.deepEqual([...targets.keys()],speakerIds,'mode changes replace all previous targets and omit LFE');
assert.equal(elements.get('locatedCount').textContent,'11 directional');
assert.equal(label(),'L · −30.0°');
assert.equal(stepPoint(targets,'C',1),'SL');
assert.equal(stepPoint(targets,'FL',-1),'TBR');
const names=['L','R','C','Ls','Rs','Lrs','Rrs','Ltf','Rtf','Ltr','Rtr'];
for(const [i,id] of speakerIds.entries()){
  view.selected=id;
  const point=render();
  assert.equal(label(),names[i]+' · '+signedAngle(point.azimuth));
  assert.equal(closestPoint(targets,point.x,point.y,1),id,'hit testing retains the telemetry ID');
}
view.selected='LFE';
assert.equal(render(),null);
assert.equal(elements.get('azimuthRay').d,'');
assert.equal(label(),'');

view.selected='FL';
for(const stale of [{routeId:'other-route'},{layoutRevision:'other-revision'}]){
  view.history={...history,...stale};
  view.window=600;
  assert.equal(channelFrame(view),view.history);
  assert.equal(sceneFrame(view),view.history);
  assert.equal(render(),null);
  assert.equal(targets.size,0);
  assert.equal(elements.get('azimuthPicker').disabled,true);
  assert.equal(elements.get('azimuthDots').d,'');
  assert.equal(elements.get('azimuthCursor').visibility,'hidden');
  view.window=0;
  assert.equal(sceneFrame(view),snapshot,'a cached import does not replace the selected snapshot');
  assert.ok(render());
  view.window=3600;
  assert.equal(sceneFrame(view),snapshot,'a different requested window cannot display stale history');
  view.window=600;
  view.mode='navigation';
  assert.equal(sceneFrame(view),snapshot);
  assert.equal(channelFrame(view),view.history,'meter bank keeps its own window in navigation');
  view.mode='spectrum';
}
view.history=history;
const frozen=Object.assign(Object.create(view),{layout,snapshot,objects:structuredClone(objects)});
view.snapshot={...snapshot,routeId:'changed'};
view.layout={...layout,routeId:'changed'};
assert.equal(matchingLayout(frozen,sceneFrame(frozen)),layout);
assert.ok(updateAzimuth(frozen,targets),'frozen scene keeps the matching historical layout');
assert.equal(render(),null);
view.window=0;
assert.equal(sceneFrame(frozen),snapshot);
assert.ok(updateAzimuth(frozen,targets));
view.layout=layout;
view.snapshot=null;
assert.equal(render(),null);
assert.equal(elements.get('locatedCount').textContent,'Waiting for data');
view.window=600;
assert.ok(render(),'history-only import supplies directional speaker targets');
view.mode='navigation';
assert.equal(render(),null);
assert.equal(targets.size,0,'history has no source objects');
delete globalThis.document;
console.log('PASS azimuth projection, keyboard and pointer selection, channel aliases, LFE and scoped layout history');
