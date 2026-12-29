// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
// A small visual motion cue, not a measured listener 6DoF pose.
const clamp=(v,min,max)=>Math.max(min,Math.min(max,v));
const rad=Math.PI/180;

export class ListenerFollow {
  constructor(){this.reset();}
  reset(){this.yaw=0;this.pitch=0;this.roll=0;}
  step(travel,turnRate,dt,{enabled=true}={}){
    const gain=1-Math.exp(-clamp(dt,0,.1)/.23);
    const axis=i=>enabled&&Number.isFinite(travel?.[i])?clamp(travel[i],-1,1):0;
    const turn=enabled&&Number.isFinite(turnRate)?clamp(turnRate,-1.5,1.5):0;
    // Right travel leans right; forward/back and height affect the fore-aft
    // lean. All targets remain within a few degrees.
    const targetYaw=clamp(turn*2.2*rad,-3*rad,3*rad);
    const targetPitch=clamp((-axis(2)*2.5+axis(1)*1.3)*rad,-3.5*rad,3.5*rad);
    const targetRoll=clamp(-axis(0)*3.5*rad,-4*rad,4*rad);
    this.yaw+=(targetYaw-this.yaw)*gain;
    this.pitch+=(targetPitch-this.pitch)*gain;
    this.roll+=(targetRoll-this.roll)*gain;
    return this;
  }
}

// A measured pose is kept separate from the small synthetic motion cue above.
// The renderer's right/front/up basis is converted to WebGL's right/up/back
// basis without changing provenance.
export function directPoseTransform(pose) {
  const convert = value => {
    if (!Array.isArray(value) || value.length < 3 || !value.slice(0, 3).every(Number.isFinite)) return null;
    const [x, y, z] = value;
    return [x, z, -y];
  };
  if (!pose || typeof pose !== 'object') return null;
  if (Array.isArray(pose.quat) && Array.isArray(pose.position)) {
    if (pose.valid === false || pose.quat.length !== 4 || pose.position.length !== 3 ||
        !pose.quat.every(Number.isFinite) || !pose.position.every(Number.isFinite)) return null;
    const [x, y, z, w] = pose.quat;
    const norm = Math.hypot(x, y, z, w);
    if (!Number.isFinite(norm) || norm < 1e-8) return null;
    const qx = x / norm, qy = y / norm, qz = z / norm, qw = w / norm;
    const r = [
      [1 - 2 * (qy * qy + qz * qz), 2 * (qx * qy - qz * qw), 2 * (qx * qz + qy * qw)],
      [2 * (qx * qy + qz * qw), 1 - 2 * (qx * qx + qz * qz), 2 * (qy * qz - qx * qw)],
      [2 * (qx * qz - qy * qw), 2 * (qy * qz + qx * qw), 1 - 2 * (qx * qx + qy * qy)],
    ];
    // Input right/front/up maps to output right/up/back as (x, z, -y).
    const t = [[1, 0, 0], [0, 0, 1], [0, -1, 0]];
    const out = t.map((row, i) => t.map((column, j) => row.reduce((sum, value, k) => sum + value * r[k][j] * column[k], 0)));
    const trace = out[0][0] + out[1][1] + out[2][2];
    let oqx, oqy, oqz, oqw;
    if (trace > 0) {
      const s = 2 * Math.sqrt(trace + 1);
      oqw = 0.25 * s; oqx = (out[2][1] - out[1][2]) / s; oqy = (out[0][2] - out[2][0]) / s; oqz = (out[1][0] - out[0][1]) / s;
    } else if (out[0][0] > out[1][1] && out[0][0] > out[2][2]) {
      const s = 2 * Math.sqrt(1 + out[0][0] - out[1][1] - out[2][2]);
      oqw = (out[2][1] - out[1][2]) / s; oqx = 0.25 * s; oqy = (out[0][1] + out[1][0]) / s; oqz = (out[0][2] + out[2][0]) / s;
    } else if (out[1][1] > out[2][2]) {
      const s = 2 * Math.sqrt(1 + out[1][1] - out[0][0] - out[2][2]);
      oqw = (out[0][2] - out[2][0]) / s; oqx = (out[0][1] + out[1][0]) / s; oqy = 0.25 * s; oqz = (out[1][2] + out[2][1]) / s;
    } else {
      const s = 2 * Math.sqrt(1 + out[2][2] - out[0][0] - out[1][1]);
      oqw = (out[1][0] - out[0][1]) / s; oqx = (out[0][2] + out[2][0]) / s; oqy = (out[1][2] + out[2][1]) / s; oqz = 0.25 * s;
    }
    return {
      quat: [oqx, oqy, oqz, oqw],
      position: [pose.position[0], pose.position[2], -pose.position[1]],
      valid: pose.valid !== false,
      stale: pose.stale === true,
      provenance: pose.stale === true ? 'stale' : 'measured',
    };
  }
  const right = convert(pose.right), front = convert(pose.front), up = convert(pose.up);
  if (!right || !front || !up) return null;
  return { right, front, up, provenance: pose.provenance ?? 'measured' };
}

export class DirectPoseState {
  constructor({now = () => Date.now() * 1000, staleAfterUs = 100000} = {}) {
    this.now = now;
    this.staleAfterUs = staleAfterUs;
    this.reset();
  }
  reset() {
    this.pose = null;
    this.poseAgeUs = null;
    this.status = 'synthetic';
    this.sequence = 0;
    this._acceptedAt = null;
    this._timestampUs = null;
  }
  update(pose, {now = this.now()} = {}) {
    const transformed = directPoseTransform(pose);
    const timestampUs = Number.isFinite(pose?.timestampUs) ? pose.timestampUs :
      Number.isFinite(pose?.timestamp_ns) ? pose.timestamp_ns / 1000 : now;
    this.poseAgeUs = Math.max(0, now - timestampUs);
    this._acceptedAt = now;
    this._timestampUs = timestampUs;
    this.sequence = Number.isSafeInteger(pose?.sequence) ? pose.sequence : this.sequence;
    if (!transformed) {
      this.pose = null;
      this.status = 'synthetic';
      return this;
    }
    this.pose = transformed;
    this.status = pose?.stale === true || this.poseAgeUs > this.staleAfterUs ? 'stale' : 'measured';
    this.pose.provenance = this.status;
    return this;
  }
  snapshot({now = this.now()} = {}) {
    if (this.pose && this._timestampUs !== null) {
      this.poseAgeUs = Math.max(0, now - this._timestampUs);
      if (this.status === 'measured' && this.poseAgeUs > this.staleAfterUs) this.status = 'stale';
    }
    return {pose: this.pose, status: this.status, poseAgeUs: this.poseAgeUs, sequence: this.sequence};
  }
}

export function listenerBoundsCenter(lines){
  const low=[Infinity,Infinity,Infinity],high=[-Infinity,-Infinity,-Infinity];
  for(const edge of lines)for(const point of edge)for(let i=0;i<3;i++){
    low[i]=Math.min(low[i],point[i]);high[i]=Math.max(high[i],point[i]);
  }
  return low.map((v,i)=>(v+high[i])/2);
}

export function listenerTransform(center,follow,height=0){
  const cr=Math.cos(follow.roll),sr=Math.sin(follow.roll);
  const cp=Math.cos(follow.pitch),sp=Math.sin(follow.pitch);
  const cy=Math.cos(follow.yaw),sy=Math.sin(follow.yaw);
  return point=>{
    const x=point[0]-center[0],y=point[1]-center[1],z=point[2]-center[2];
    const xr=x*cr-y*sr,yr=x*sr+y*cr;
    const yp=yr*cp-z*sp,zp=yr*sp+z*cp;
    return [center[0]+xr*cy+zp*sy,center[1]+yp+height,center[2]-xr*sy+zp*cy];
  };
}
