// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
const clamp=(x,a=0,b=1)=>Math.max(a,Math.min(b,x));

// Semantic categories must come from a separately validated source, never from RMS alone.
export function isVoiceCategory(category){
  return category==='voice'||category==='speech'||category==='human-voice';
}

export function isVoiceVisualCategory(category){
  return isVoiceCategory(category)||category==='speech-candidate';
}

export function visualLayer(object){
  return object.kind==='dynamic'&&isVoiceVisualCategory(object.sourceCategory)?'voice':'ordinary';
}

export function voiceArcVisible(object,energy){
  return visualLayer(object)==='voice'&&Number.isFinite(energy)&&energy>.035;
}

export function voiceArcRadius(rmsDbfs){
  return .18+.26*Math.sqrt(clamp(((rmsDbfs??-60)+60)/54));
}

export function writeVoiceArcSegments(center,radius,roll=0,normal=[0,0,1],out){
  if(!center||center.length<3||!normal||normal.length<3||!out||out.length<224)return 0;
  const cx=center[0],cy=center[1],cz=center[2];
  const nx=normal[0],ny=normal[1],nz=normal[2];
  if(!Number.isFinite(cx)||!Number.isFinite(cy)||!Number.isFinite(cz)
    ||!Number.isFinite(nx)||!Number.isFinite(ny)||!Number.isFinite(nz)
    ||!Number.isFinite(radius)||radius<=0||!Number.isFinite(roll))return 0;
  const length=Math.hypot(cx,cy,cz);
  const normalLength=Math.hypot(nx,ny,nz);
  if(length<1e-6||normalLength<1e-6)return 0;
  const fx=nx/normalLength,fy=ny/normalLength,fz=nz/normalLength;
  const ay=Math.abs(fy)<.999?1:0,az=ay?0:1;
  const rx=fy*az-fz*ay,ry=-fx*az,rz=fx*ay;
  const norm=Math.hypot(rx,ry,rz);
  if(norm<1e-6)return 0;
  const ux=rx/norm,uy=ry/norm,uz=rz/norm;
  const vx=fy*uz-fz*uy,vy=fz*ux-fx*uz,vz=fx*uy-fy*ux;
  let o=0;
  for(let side=0;side<2;side++){
    const start=roll+side*Math.PI-Math.PI/4;
    const ca0=radius*Math.cos(start),sa0=radius*Math.sin(start);
    let ax=cx+ux*ca0+vx*sa0,ay0=cy+uy*ca0+vy*sa0,az0=cz+uz*ca0+vz*sa0;
    for(let i=0;i<16;i++){
      const angle=start+(i+1)*Math.PI/32;
      const ca=radius*Math.cos(angle),sa=radius*Math.sin(angle);
      const bx=cx+ux*ca+vx*sa,by=cy+uy*ca+vy*sa,bz=cz+uz*ca+vz*sa;
      out[o]=ax;out[o+1]=ay0;out[o+2]=az0;
      out[o+3]=bx;out[o+4]=by;out[o+5]=bz;
      out[o+6]=.35+.65*Math.sin((i+.5)*Math.PI/16);
      o+=7;
      ax=bx;ay0=by;az0=bz;
    }
  }
  return 32;
}

// A paired, camera-facing cue distinguishes a voice source without obscuring
// adjacent points or suggesting that its volume spans a spherical region.
export function voiceArcSegments(center,radius,roll=0,normal=[0,0,1]){
  const length=Math.hypot(...center);
  const normalLength=Math.hypot(...normal);
  if(length<1e-6||!Number.isFinite(radius)||radius<=0||normalLength<1e-6)return [];
  const forward=normal.map(x=>x/normalLength),axis=Math.abs(forward[1])<.999?[0,1,0]:[0,0,1];
  const raw=[forward[1]*axis[2]-forward[2]*axis[1],forward[2]*axis[0]-forward[0]*axis[2],forward[0]*axis[1]-forward[1]*axis[0]];
  const norm=Math.hypot(...raw),u=raw.map(x=>x/norm);
  const v=[forward[1]*u[2]-forward[2]*u[1],forward[2]*u[0]-forward[0]*u[2],forward[0]*u[1]-forward[1]*u[0]];
  const point=angle=>{
    const a=radius*Math.cos(angle),b=radius*Math.sin(angle);
    return center.map((x,i)=>x+u[i]*a+v[i]*b);
  };
  const segments=[];
  for(let side=0;side<2;side++){
    const start=roll+side*Math.PI-Math.PI/4;
    let a=point(start);
    for(let i=0;i<16;i++){
      const b=point(start+(i+1)*Math.PI/32);
      segments.push({a,b,opacity:.35+.65*Math.sin((i+.5)*Math.PI/16)});
      a=b;
    }
  }
  return segments;
}
