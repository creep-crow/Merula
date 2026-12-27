// Static input beds may contain more speakers than a two-channel output.
// Match BedChannel::direction (positive azimuth is left, Y up, Z back).
const inputDirections=new Map();
for(const [type,azimuth,elevation] of [
  [2,30,0],[4,-30,0],[8,0,0],[32,90,0],[64,-90,0],[128,135,0],[256,-135,0],
  [512,45,45],[1024,-45,45],[2048,135,45],[4096,-135,45],
  [8192,45,-30],[16384,-45,-30],[32768,135,-30],[65536,-135,-30],[131072,180,0],
  [262144,30,0],[524288,-30,0],
  [0x4d500001,15,0],[0x4d500002,-15,0],[0x4d500003,0,90],[0x4d500004,0,45],[0x4d500005,180,45],
]){
  const az=azimuth*Math.PI/180,el=elevation*Math.PI/180;
  inputDirections.set(type,[-Math.sin(az)*Math.cos(el),Math.sin(el),-Math.cos(az)*Math.cos(el)]);
}
export function staticBedDirection(type,channels){
  if(type===16)return null; // LFE is non-directional.
  return channels?.find(channel=>channel.staticType===type)?.direction??inputDirections.get(type)??null;
}
// Artistic depth mapping, independent of inference and audio renderer coordinates.
export function referenceScale(objects){
  const radii=objects.filter(o=>o.kind==='dynamic'&&o.spatial.positionValid).map(o=>Math.hypot(...o.spatial.position)).filter(r=>r>1e-6).sort((a,b)=>a-b);
  return radii.length?radii[Math.floor(radii.length*.5)]:null;
}
export function mapPosition(p,scale){
  if(!p||!p.every(Number.isFinite))return null;
  const r=Math.hypot(...p);if(r<1e-6)return [0,0,0];
  // Monotonic radial compression: different source radii never become one shell.
  const radius=1.15*Math.log1p(r/Math.max(scale||1,1e-6));
  return p.map(x=>x/r*radius);
}
// Visual priority only: the source coordinate has no calibrated metre scale.
export function cloudDepthStyle(mappedRadius){
  const outer=Math.max(0,Math.min(1,(mappedRadius-.12)/.6));
  return {opacity:.18+.82*outer,size:.55+.45*outer,spread:.45+.55*outer};
}
export function burstOffset(index,age,seed=0){
  const y=1-2*(index+.5)/18,r=Math.sqrt(1-y*y),a=index*2.39996+seed;
  const distance=.36*(1-Math.exp(-4*Math.max(0,age)));
  return [Math.cos(a)*r*distance,y*distance,Math.sin(a)*r*distance];
}
