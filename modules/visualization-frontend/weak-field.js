// Activity phenotype only: source coordinates are uncalibrated and do not imply distance in metres.
const clamp=(x,a=0,b=1)=>Math.max(a,Math.min(b,x));

export function updateWeakField(previous,object,intervalMs,continuous,scale,transient=false){
  const p=object.spatial.position,db=object.meter.rmsDbfs;
  const radius=object.spatial.positionValid&&p?Math.hypot(p[0],p[1],p[2]):0;
  const outer=scale>0?clamp((radius/scale-.62)/.68):0;
  // A transient halo temporarily owns this source's visual presentation.
  if(transient)return {dwell:0,active:false,mix:0,outer};
  const prior=continuous?previous?.weakField:{dwell:0,mix:0,active:false};
  const crest=Number.isFinite(object.meter.peakDbfs)&&Number.isFinite(db)?object.meter.peakDbfs-db:null;
  const audible=Number.isFinite(db)&&db>=-60&&db<=-37;
  const retained=Number.isFinite(db)&&db>=-64&&db<=-33;
  const eligible=radius>0&&(crest===null||crest<=19)&&(prior?.active?retained:audible);
  const dwell=eligible?Math.min(2000,(prior?.dwell||0)+intervalMs):0;
  const active=eligible&&dwell>=650;
  const target=active?(.35+.65*outer):0;
  const mix=(prior?.mix||0)+(target-(prior?.mix||0))*(1-Math.exp(-intervalMs/(target>0?230:420)));
  return {dwell,active,mix,outer};
}

// Pick a few seeds; local edges are chosen separately from the seed geometry.
export function selectWeakAnchors(candidates,maxAnchors=20){
  const anchors=[];
  for(const c of [...candidates].sort((a,b)=>b.mix-a.mix)){
    if(anchors.length>=maxAnchors)break;
    const cx=c.p[0],cy=c.p[1],cz=c.p[2];
    let tooClose=false;
    for(let i=0;i<anchors.length;i++){
      const ap=anchors[i].p;
      if(Math.hypot(ap[0]-cx,ap[1]-cy,ap[2]-cz)<.18){tooClose=true;break;}
    }
    if(tooClose)continue;
    anchors.push(c);
  }
  return anchors;
}

// Nearby, similarly sustained seeds may form a local network. Distance orders
// the proposals, while degree limits prevent a dense constellation graph.
export function buildWeakNetwork(anchors,maxEdges=20){
  const proposals=[],degree=new Array(anchors.length).fill(0),edges=[];
  for(let i=0;i<anchors.length;i++)for(let j=i+1;j<anchors.length;j++){
    const a=anchors[i],b=anchors[j],distance=Math.hypot(a.p[0]-b.p[0],a.p[1]-b.p[1],a.p[2]-b.p[2]);
    if(distance<.16||distance>.86||Math.min(a.mix,b.mix)<.18)continue;
    const activity=clamp(1-Math.abs((a.dwell||0)-(b.dwell||0))/1800);
    if(activity<.45)continue;
    proposals.push({i,j,distance,score:distance/(.7+.3*activity)});
  }
  proposals.sort((a,b)=>a.score-b.score);
  for(const p of proposals){
    if(edges.length>=maxEdges)break;
    if(degree[p.i]>=3||degree[p.j]>=3)continue;
    edges.push([p.i,p.j]);degree[p.i]++;degree[p.j]++;
  }
  return edges;
}

// Group neighboring edges by graph distance so small patches illuminate in
// sequence instead of every segment blinking independently.
export function weakNetworkBlocks(anchors,edges){
  const adjacency=anchors.map(()=>[]),depth=new Array(anchors.length).fill(-1),component=new Array(anchors.length).fill(-1),visited=new Set();
  for(const [i,j] of edges){adjacency[i].push(j);adjacency[j].push(i);}
  for(let root=0;root<anchors.length;root++){
    if(visited.has(root)||!adjacency[root].length)continue;
    const group=[root];visited.add(root);
    for(let head=0;head<group.length;head++)for(const next of adjacency[group[head]])if(!visited.has(next)){visited.add(next);group.push(next);}
    const start=group.reduce((best,i)=>(anchors[i].slot||0)<(anchors[best].slot||0)?i:best,group[0]);
    const queue=[start];depth[start]=0;component[start]=anchors[start].slot||0;
    for(let head=0;head<queue.length;head++)for(const next of adjacency[queue[head]]){
      if(depth[next]>=0)continue;
      depth[next]=depth[queue[head]]+1;component[next]=component[start];queue.push(next);
    }
  }
  return edges.map(([i,j])=>({i,j,block:Math.floor(Math.min(depth[i],depth[j])/2),component:component[i]}));
}

export function weakBlockFlash(block,component,time){
  const wave=Math.sin(time*1.65-block*.78-(component%7)*.91);
  return Math.pow(Math.max(0,wave),8);
}

// The resting bridge is lit at its two source ends. A narrow travelling pulse
// may briefly illuminate the otherwise barely visible middle.
export function weakConnectionBrightness(t,flash=0,pulseAt=null){
  t=clamp(t);flash=clamp(flash);
  const ends=Math.pow(Math.abs(2*t-1),1.5);
  const resting=.065+.40*ends+.22*flash*ends;
  const distance=pulseAt===null?Infinity:Math.abs(t-clamp(pulseAt));
  const pulse=.56*Math.exp(-Math.pow(distance/.065,2));
  return clamp(resting+pulse);
}

// Every free filament segment fades by distance from its measured source,
// including laterals that start partway along a trunk.
export function weakFilamentBrightness(distance,{outward=false,branch=false}={}){
  const start=outward?.28:branch?.24:.42;
  return start*Math.exp(-Math.max(0,distance)*(outward?6:3.8));
}

// Six visual response channels: translation in display space and angular rate.
// Missing or untrusted axes are supplied as zero; this is not a measured 6DoF pose.
export class WeakInertia {
  constructor(){this.reset();}
  reset(){this.translation=[0,0,0];this.rotation=[0,0,0];}
  step(flow,angular,dt,{enabled=true}={}){
    dt=clamp(dt,0,.1);
    const gain=1-Math.exp(-dt/.19);
    for(let i=0;i<3;i++){
      const f=enabled&&Number.isFinite(flow?.[i])?clamp(flow[i],-2,2):0;
      const r=enabled&&Number.isFinite(angular?.[i])?clamp(angular[i],-1,1):0;
      this.translation[i]+=(f*.015-this.translation[i])*gain;
      this.rotation[i]+=(r*.026-this.rotation[i])*gain;
    }
    return this;
  }
}

const isFinite3=v=>Boolean(v&&v.length===3&&Number.isFinite(v[0])&&Number.isFinite(v[1])&&Number.isFinite(v[2]));
const hash=x=>{const v=Math.sin(x*127.1+78.233)*43758.5453;return v-Math.floor(v);};

// Three long filaments bend inward; mature peripheral seeds add one or two
// shorter outward feelers. Endpoints are visual gestures, not source positions.
export function growWeakFilaments(origin,seed,reach,phase=0){
  if(!isFinite3(origin)||reach<=0)return [];
  const ox=origin[0],oy=origin[1],oz=origin[2],originLen=Math.hypot(ox,oy,oz);
  if(originLen<1e-6)return [];
  reach=clamp(reach,0,1.18);
  const rx=ox/originLen,ry=oy/originLen,rz=oz/originLen;
  let ux,uy,uz;
  if(Math.abs(ry)<.88){
    const uLen=Math.hypot(-rz,0,rx)||1;
    ux=-rz/uLen;uy=0;uz=rx/uLen;
  }else{
    const uLen=Math.hypot(0,rz,-ry)||1;
    ux=0;uy=rz/uLen;uz=-ry/uLen;
  }
  const vx=ry*uz-rz*uy,vy=rz*ux-rx*uz,vz=rx*uy-ry*ux;
  const paths=[],room=clamp((originLen-.18)/.55,.08,1),trunks=3;
  for(let trunk=0;trunk<trunks;trunk++){
    const angle=seed*2.39996+trunk*(1.68+.67*hash(seed*13+trunk*7)),ca=Math.cos(angle),sa=Math.sin(angle);
    const tx=ux*ca+vx*sa,ty=uy*ca+vy*sa,tz=uz*ca+vz*sa;
    const pull=.38+.12*hash(seed*19+trunk);
    let hx=tx-rx*pull,hy=ty-ry*pull,hz=tz-rz*pull;
    const hLen=Math.hypot(hx,hy,hz)||1;hx/=hLen;hy/=hLen;hz/=hLen;
    let sx=ry*hz-rz*hy,sy=rz*hx-rx*hz,sz=rx*hy-ry*hx;
    const sLen=Math.hypot(sx,sy,sz)||1;sx/=sLen;sy/=sLen;sz/=sLen;
    const lengthScale=(.36+.24*hash(seed*11+trunk*17))*room;
    const count=Math.max(1,Math.ceil(16*reach)),points=new Array(count+1);
    const phaseS=seed*.7+phase*.35,phaseR=trunk+phase*.25;
    for(let step=0;step<=count;step++){
      const t=reach*step/count,hDist=lengthScale*t;
      const sOff=.055*Math.sin(Math.PI*t)+.025*Math.sin(t*9+phaseS)*t;
      const rOff=room*(.11*t*t+.014*Math.sin(t*7+phaseR)*t);
      points[step]=[ox+hx*hDist+sx*sOff-rx*rOff,oy+hy*hDist+sy*sOff-ry*rOff,oz+hz*hDist+sz*sOff-rz*rOff];
    }
    paths.push({points,branch:false,trunk});
    const branchLimit=hash(seed*31+trunk*13)>.35?1:0;
    for(let branch=0;branch<branchLimit;branch++){
      const sprout=.43+branch*.18;
      if(reach<=sprout)continue;
      const branchReach=clamp((reach-sprout)/(.57-branch*.1));
      const spDist=lengthScale*sprout;
      const spS=.055*Math.sin(Math.PI*sprout)+.025*Math.sin(sprout*9+phaseS)*sprout;
      const spR=room*(.11*sprout*sprout+.014*Math.sin(sprout*7+phaseR)*sprout);
      const startX=ox+hx*spDist+sx*spS-rx*spR;
      const startY=oy+hy*spDist+sy*spS-ry*spR;
      const startZ=oz+hz*spDist+sz*spS-rz*spR;
      const sideSign=branch?-.75:.75;
      let bdx=hx*.3+sx*sideSign-rx*.2,bdy=hy*.3+sy*sideSign-ry*.2,bdz=hz*.3+sz*sideSign-rz*.2;
      const bdLen=Math.hypot(bdx,bdy,bdz)||1;bdx/=bdLen;bdy/=bdLen;bdz/=bdLen;
      const branchCount=Math.max(1,Math.ceil(8*branchReach)),twigs=new Array(branchCount+1);
      const bScale=lengthScale*.4,bPhase=phase*.3+trunk;
      for(let step=0;step<=branchCount;step++){
        const t=branchReach*step/branchCount,bDist=bScale*t;
        const rOff=room*.025*t*t,sOff=.018*Math.sin(t*6+bPhase)*t;
        twigs[step]=[startX+bdx*bDist-rx*rOff+sx*sOff,startY+bdy*bDist-ry*rOff+sy*sOff,startZ+bdz*bDist-rz*rOff+sz*sOff];
      }
      paths.push({points:twigs,branch:true,trunk});
    }
  }
  if(room>.4&&reach>.3){
    const feelers=1+(hash(seed*47+9)>.55?1:0);
    for(let feeler=0;feeler<feelers;feeler++){
      const outReach=clamp((reach-.3-feeler*.14)/(.7-feeler*.14));
      if(outReach<=0)continue;
      const angle=seed*1.817+hash(seed*23)*1.4+feeler*2.35,ca=Math.cos(angle),sa=Math.sin(angle);
      const tx=ux*ca+vx*sa,ty=uy*ca+vy*sa,tz=uz*ca+vz*sa;
      let hx=rx*.77+tx*.63,hy=ry*.77+ty*.63,hz=rz*.77+tz*.63;
      const hLen=Math.hypot(hx,hy,hz)||1;hx/=hLen;hy/=hLen;hz/=hLen;
      let sx=ry*hz-rz*hy,sy=rz*hx-rx*hz,sz=rx*hy-ry*hx;
      const sLen=Math.hypot(sx,sy,sz)||1;sx/=sLen;sy/=sLen;sz/=sLen;
      const span=(.19+.08*hash(seed*29+feeler*11+3))*room;
      const count=Math.max(1,Math.ceil(11*outReach)),points=new Array(count+1),fPhase=seed+phase*.27;
      for(let step=0;step<=count;step++){
        const t=outReach*step/count,hDist=span*t;
        const sOff=.032*Math.sin(Math.PI*t)+.014*Math.sin(t*7+fPhase)*t,rOff=.018*t*t;
        points[step]=[ox+hx*hDist+sx*sOff-rx*rOff,oy+hy*hDist+sy*sOff-ry*rOff,oz+hz*hDist+sz*sOff-rz*rOff];
      }
      paths.push({points,branch:false,outward:true,trunk:trunks+feeler});
    }
  }
  return paths;
}

// A connection advances from both seeds along one stable, gently curved local
// route and only becomes a continuous bridge when the two fronts meet.
export function exploreWeakConnection(a,b,seed,reach,phase=0){
  if(!isFinite3(a)||!isFinite3(b)||reach<=0)return {left:[],right:[],connected:false,points:[]};
  const ax=a[0],ay=a[1],az=a[2],dx=b[0]-ax,dy=b[1]-ay,dz=b[2]-az,distance=Math.hypot(dx,dy,dz);
  if(distance<1e-6)return {left:[],right:[],connected:false,points:[]};
  const fx=dx/distance,fy=dy/distance,fz=dz/distance;
  const abx=ax+b[0],aby=ay+b[1],abz=az+b[2],abLen=Math.hypot(abx,aby,abz)||1;
  const rx=abx/abLen,ry=aby/abLen,rz=abz/abLen;
  let sx=fy*rz-fz*ry,sy=fz*rx-fx*rz,sz=fx*ry-fy*rx,sLen=Math.hypot(sx,sy,sz);
  if(sLen>.12){sx/=sLen;sy/=sLen;sz/=sLen;}
  else if(Math.abs(fy)<.85){sLen=Math.hypot(-fz,0,fx)||1;sx=-fz/sLen;sy=0;sz=fx/sLen;}
  else{sLen=Math.hypot(0,fz,-fy)||1;sx=0;sy=fz/sLen;sz=-fy/sLen;}
  let ux=fy*sz-fz*sy,uy=fz*sx-fx*sz,uz=fx*sy-fy*sx;
  const uLen=Math.hypot(ux,uy,uz)||1;ux/=uLen;uy/=uLen;uz/=uLen;
  const bow=Math.min(.19,distance*(.24+.08*hash(seed))),steps=18,points=new Array(steps+1);
  const sideBow=bow*.65+.012*Math.sin(phase*.28+seed),radBow=bow*.55,upBow=bow*.32;
  for(let i=0;i<=steps;i++){
    const t=i/steps,curve=Math.sin(Math.PI*t),sCoef=sideBow*curve,rCoef=radBow*curve,uCoef=upBow*Math.sin(2*Math.PI*t);
    points[i]=[ax+dx*t+sx*sCoef-rx*rCoef+ux*uCoef,ay+dy*t+sy*sCoef-ry*rCoef+uy*uCoef,az+dz*t+sz*sCoef-rz*rCoef+uz*uCoef];
  }
  const grown=Math.min(steps/2,Math.max(1,Math.ceil(steps*.5*clamp(reach))));
  return {left:points.slice(0,grown+1),right:points.slice(steps-grown),connected:grown*2>=steps,points};
}

// Deform only the visual network, never the measured object coordinates. The
// field is shared in world space so neighboring strands swim together; its
// influence falls to zero at every source endpoint.
export function swimWeakPointsInPlace(points,roots,time,outer,maturity=1,inertia=null){
  if(!points?.length||!roots?.length||!Number.isFinite(time))return points;
  const peripheral=clamp((outer-.45)/.4),ready=clamp(maturity);
  if(peripheral<=0||ready<=0)return points;
  const pr=peripheral*ready,baseAmp=.052*pr,phase=time*.52,phaseY=phase*.76+1.4,phaseZ=phase*.87+2.1;
  const rootCount=roots.length;
  const tx=inertia?inertia.translation[0]:0,ty=inertia?inertia.translation[1]:0,tz=inertia?inertia.translation[2]:0;
  const rx=inertia?inertia.rotation[0]:0,ry=inertia?inertia.rotation[1]:0,rz=inertia?inertia.rotation[2]:0;
  for(let i=0;i<points.length;i++){
    const point=points[i];
    if(!isFinite3(point))continue;
    const x=point[0],y=point[1],z=point[2];
    let nearestSq=Infinity,origin=null;
    for(let j=0;j<rootCount;j++){
      const root=roots[j],dx=x-root[0],dy=y-root[1],dz=z-root[2],dSq=dx*dx+dy*dy+dz*dz;
      if(dSq<nearestSq){nearestSq=dSq;origin=root;}
    }
    const falloff=clamp(Math.sqrt(nearestSq)/.22),amplitude=baseAmp*falloff;
    if(amplitude<=1e-8)continue;
    const fx=Math.sin(phase+y*1.8+z*1.1);
    const fy=Math.sin(phaseY+z*1.6-x*1.2);
    const fz=Math.sin(phaseZ+x*1.5+y*1.3);
    if(!inertia){
      point[0]=x+fx*amplitude;
      point[1]=y+fy*amplitude;
      point[2]=z+fz*amplitude;
    }else{
      const weight=pr*falloff,dx=x-origin[0],dy=y-origin[1],dz=z-origin[2];
      point[0]=x+fx*amplitude+weight*(tx+ry*dz-rz*dy);
      point[1]=y+fy*amplitude+weight*(ty+rz*dx-rx*dz);
      point[2]=z+fz*amplitude+weight*(tz+rx*dy-ry*dx);
    }
  }
  return points;
}

export function createWeakEcho({p,from,intervalMs,weakField,slot,startUs}){
  if(!weakField?.active||weakField.outer<.5||!isFinite3(p))return null;
  const px=p[0],py=p[1],pz=p[2];
  if(Math.hypot(px,py,pz)<1e-6)return null;
  let mx=0,my=0,mz=0;
  if(isFinite3(from)&&intervalMs>0){
    const inv=.5/(intervalMs/1000);
    mx=(px-from[0])*inv;my=(py-from[1])*inv;mz=(pz-from[2])*inv;
  }
  const cap=Math.min(1,.32/(Math.hypot(mx,my,mz)||1));
  return {p:[px,py,pz],motion:[mx*cap,my*cap,mz*cap],mix:weakField.mix,outer:weakField.outer,slot,startUs};
}

export function sampleWeakEcho(echo,nowUs){
  const age=(nowUs-echo.startUs)/1e6;
  if(age<0||age>=1)return null;
  const lead=clamp(age/.5),collapse=clamp((age-.5)/.5);
  return {p:[echo.p[0]+echo.motion[0]*lead,echo.p[1]+echo.motion[1]*lead,echo.p[2]+echo.motion[2]*lead],mix:echo.mix*(1-collapse)*(1-collapse),
    outer:echo.outer,dwell:2000,slot:echo.slot,reach:1+.16*lead-(1.16-.12)*collapse,echo:true};
}

function emitFaceIfValid(x0,y0,z0,a0,x1,y1,z1,a1,x2,y2,z2,a2,onTriangle){
  const ux=x1-x0,uy=y1-y0,uz=z1-z0,vx=x2-x0,vy=y2-y0,vz=z2-z0;
  const cx=uy*vz-uz*vy,cy=uz*vx-ux*vz,cz=ux*vy-uy*vx;
  if(cx*cx+cy*cy+cz*cz>1e-12){onTriangle(x0,y0,z0,a0,x1,y1,z1,a1,x2,y2,z2,a2);return true;}
  return false;
}

function walkWeakMembraneBetween(pathA,pathB,outer,{
  extent=.55,steps=6,minCos=.4,maxCos=.96,maxWidth=.32,maxDepth=.16,sag=.018,opacityScale=1
}={},onTriangle){
  if(outer<.5||!pathA||!pathB||pathA.length<8||pathB.length<8)return false;
  const anchor=pathA[0],bStart=pathB[0],ax=anchor[0],ay=anchor[1],az=anchor[2];
  if(Math.hypot(ax-bStart[0],ay-bStart[1],az-bStart[2])>.015)return false;
  const strength=clamp((outer-.5)/.45),scaleA=(pathA.length-1)*extent/steps,scaleB=(pathB.length-1)*extent/steps;
  const sample=Math.round(steps*.75);
  const sa=pathA[Math.round(sample*scaleA)],sb=pathB[Math.round(sample*scaleB)];
  const vax=sa[0]-ax,vay=sa[1]-ay,vaz=sa[2]-az,vbx=sb[0]-ax,vby=sb[1]-ay,vbz=sb[2]-az;
  const cosine=(vax*vbx+vay*vby+vaz*vbz)/Math.max(1e-9,Math.hypot(vax,vay,vaz)*Math.hypot(vbx,vby,vbz));
  const endA=pathA[Math.round(steps*scaleA)],endB=pathB[Math.round(steps*scaleB)];
  if(cosine<minCos||cosine>maxCos||Math.abs(Math.hypot(endA[0],endA[1],endA[2])-Math.hypot(endB[0],endB[1],endB[2]))>maxDepth)return false;
  let hasNormal=false,pnx=0,pny=0,pnz=0;
  for(let i=1;i<=steps;i++){
    const pa=pathA[Math.round(i*scaleA)],pb=pathB[Math.round(i*scaleB)];
    const pax=pa[0]-ax,pay=pa[1]-ay,paz=pa[2]-az,pbx=pb[0]-ax,pby=pb[1]-ay,pbz=pb[2]-az;
    if(Math.hypot(pax-pbx,pay-pby,paz-pbz)>maxWidth)return false;
    let nx=pay*pbz-paz*pby,ny=paz*pbx-pax*pbz,nz=pax*pby-pay*pbx;
    const nLen=Math.hypot(nx,ny,nz);
    if(nLen===0)return false;
    nx/=nLen;ny/=nLen;nz/=nLen;
    if(Math.hypot(nx,ny,nz)<.5||(hasNormal&&pnx*nx+pny*ny+pnz*nz<.35))return false;
    pnx=nx;pny=ny;pnz=nz;hasNormal=true;
  }
  const rLen=Math.hypot(ax,ay,az)||1,rx=ax/rLen,ry=ay/rLen,rz=az/rLen;
  const sagStrength=sag*strength,baseOpacity=opacityScale*(.025+.055*strength),widthDenom=maxWidth*.375;
  let emitted=false;
  for(let i=0;i<steps;i++){
    const t0=i/steps,t1=(i+1)/steps;
    const a0=pathA[Math.round(i*scaleA)],a1=pathA[Math.round((i+1)*scaleA)];
    const b0=pathB[Math.round(i*scaleB)],b1=pathB[Math.round((i+1)*scaleB)];
    const a0x=a0[0],a0y=a0[1],a0z=a0[2],a1x=a1[0],a1y=a1[1],a1z=a1[2];
    const b0x=b0[0],b0y=b0[1],b0z=b0[2],b1x=b1[0],b1y=b1[1],b1z=b1[2];
    const width0=Math.hypot(a0x-b0x,a0y-b0y,a0z-b0z),width1=Math.hypot(a1x-b1x,a1y-b1y,a1z-b1z);
    const s0=Math.sin(Math.PI*t0),s1=Math.sin(Math.PI*t1);
    const sag0=sagStrength*s0,sag1=sagStrength*s1;
    const m0x=(a0x+b0x)*.5-rx*sag0,m0y=(a0y+b0y)*.5-ry*sag0,m0z=(a0z+b0z)*.5-rz*sag0;
    const m1x=(a1x+b1x)*.5-rx*sag1,m1y=(a1y+b1y)*.5-ry*sag1,m1z=(a1z+b1z)*.5-rz*sag1;
    const fade0=baseOpacity*s0*clamp((maxWidth-width0)/widthDenom);
    const fade1=baseOpacity*s1*clamp((maxWidth-width1)/widthDenom);
    const edge0=fade0*.45,edge1=fade1*.45;
    if(emitFaceIfValid(a0x,a0y,a0z,edge0,m0x,m0y,m0z,fade0,a1x,a1y,a1z,edge1,onTriangle))emitted=true;
    if(emitFaceIfValid(a1x,a1y,a1z,edge1,m0x,m0y,m0z,fade0,m1x,m1y,m1z,fade1,onTriangle))emitted=true;
    if(emitFaceIfValid(m0x,m0y,m0z,fade0,b0x,b0y,b0z,edge0,m1x,m1y,m1z,fade1,onTriangle))emitted=true;
    if(emitFaceIfValid(m1x,m1y,m1z,fade1,b0x,b0y,b0z,edge0,b1x,b1y,b1z,edge1,onTriangle))emitted=true;
  }
  return emitted;
}

// A short, tapered patch follows two connected routes from the same measured
// node. Reject wide or folded wedges instead of filling arbitrary edge pairs.
export function emitWeakMembraneBetween(pathA,pathB,outer,onTriangle,options={}){
  return walkWeakMembraneBetween(pathA,pathB,outer,options,onTriangle);
}

// A mature source may grow a compact fan from its measured core between two
// of its own main filaments, regardless of surrounding network size.
export function emitWeakMembraneFromFilaments(paths,outer,growth,onTriangle){
  if(outer<.5||!paths?.length||growth<=0)return false;
  growth=clamp(growth);
  const extent=.12+.20*growth,opacityScale=.7*growth;
  for(let i=0;i<paths.length;i++){
    const pi=paths[i];
    if(pi.branch||pi.outward)continue;
    for(let j=i+1;j<paths.length;j++){
      const pj=paths[j];
      if(pj.branch||pj.outward)continue;
      const steps=Math.min(5,Math.max(2,Math.floor((Math.min(pi.points.length,pj.points.length)-1)*extent)));
      if(walkWeakMembraneBetween(pi.points,pj.points,outer,{
        extent,steps,minCos:-.55,maxCos:.7,maxWidth:.24,maxDepth:.1,sag:.008,opacityScale
      },onTriangle))return true;
    }
  }
  return false;
}

// Reusable flat Float32Array geometry pool for zero-allocation 30 Hz rendering.
export class WeakGeometryPool {
  constructor(initialPointCapacity=4096,initialPathCapacity=256){
    this.coords=new Float32Array(initialPointCapacity*3);
    this.pointCount=0;
    this.pathOffsets=new Int32Array(initialPathCapacity);
    this.pathLengths=new Int32Array(initialPathCapacity);
    this.pathFlags=new Uint8Array(initialPathCapacity);
    this.pathTrunks=new Int16Array(initialPathCapacity);
    this.pathCount=0;
  }
  reset(){
    this.pointCount=0;
    this.pathCount=0;
  }
  growPoints(neededPoints){
    const neededFloats=neededPoints*3;
    if(neededFloats<=this.coords.length)return;
    let cap=this.coords.length;
    while(cap<neededFloats)cap*=2;
    const next=new Float32Array(cap);
    next.set(this.coords);
    this.coords=next;
  }
  growPaths(neededPaths){
    if(neededPaths<=this.pathOffsets.length)return;
    let cap=this.pathOffsets.length;
    while(cap<neededPaths)cap*=2;
    const offsets=new Int32Array(cap);offsets.set(this.pathOffsets);this.pathOffsets=offsets;
    const lengths=new Int32Array(cap);lengths.set(this.pathLengths);this.pathLengths=lengths;
    const flags=new Uint8Array(cap);flags.set(this.pathFlags);this.pathFlags=flags;
    const trunks=new Int16Array(cap);trunks.set(this.pathTrunks);this.pathTrunks=trunks;
  }
  reservePoints(count){
    const offset=this.pointCount,next=offset+count;
    if(next*3>this.coords.length)this.growPoints(next);
    this.pointCount=next;
    return offset;
  }
  pushPath(offset,length,flags,trunk){
    const idx=this.pathCount,next=idx+1;
    if(next>this.pathOffsets.length)this.growPaths(next);
    this.pathOffsets[idx]=offset;
    this.pathLengths[idx]=length;
    this.pathFlags[idx]=flags;
    this.pathTrunks[idx]=trunk;
    this.pathCount=next;
    return idx;
  }
}

export function sampleWeakEchoInto(echo,nowUs,out){
  const age=(nowUs-echo.startUs)/1e6;
  if(age<0||age>=1)return false;
  const lead=clamp(age/.5),collapse=clamp((age-.5)/.5);
  out.p[0]=echo.p[0]+echo.motion[0]*lead;
  out.p[1]=echo.p[1]+echo.motion[1]*lead;
  out.p[2]=echo.p[2]+echo.motion[2]*lead;
  out.mix=echo.mix*(1-collapse)*(1-collapse);
  out.outer=echo.outer;
  out.dwell=2000;
  out.slot=echo.slot;
  out.reach=1+.16*lead-(1.16-.12)*collapse;
  out.echo=true;
  return true;
}

const byMixDesc=(a,b)=>b.mix-a.mix;
const byScoreAsc=(a,b)=>a.score-b.score;

const hypot3=(x,y,z)=>Math.sqrt(x*x+y*y+z*z);

// Snapshot-keyed topology cache with reusable scratch buffers for anchor
// selection, O(A^2) network edge construction, and BFS block grouping.
export class WeakTopologyCache {
  constructor(initialAnchors=20,initialEdges=20){
    this.sorted=[];
    this.anchors=[];
    this.proposalPool=Array.from({length:Math.max(190,initialAnchors*(initialAnchors-1)/2)},()=>({i:0,j:0,distance:0,score:0}));
    this.proposals=[];
    this.degree=new Int32Array(initialAnchors);
    this.edgeI=new Int32Array(initialEdges);
    this.edgeJ=new Int32Array(initialEdges);
    this.edgeBlock=new Int32Array(initialEdges);
    this.edgeComponent=new Int32Array(initialEdges);
    this.edgeCount=0;
    this.adj=Array.from({length:initialAnchors},()=>[]);
    this.depth=new Int32Array(initialAnchors);
    this.component=new Int32Array(initialAnchors);
    this.visited=new Uint8Array(initialAnchors);
    this.group=new Int32Array(initialAnchors);
    this.queue=new Int32Array(initialAnchors);
    this.haloKeys=[];
    this.invalidate();
  }
  invalidate(){
    this.valid=false;
    this.scope='';
    this.snapshot=null;
    this.telemetrySeq=-1;
    this.pausedFrame=null;
    this.reduced=false;
    this.scale=null;
    this.echoVersion=-1;
    this.visualUs=NaN;
    this.hasInterpolating=false;
    this.hasEchoes=false;
    this.candidateCount=0;
    this.haloKeys.length=0;
  }
  matchesHeader(scope,snapshot,pausedFrame,reduced,scale,echoVersion,haloKeys){
    if(!this.valid||this.scope!==scope||this.snapshot!==snapshot
        ||this.telemetrySeq!==(snapshot?.telemetrySeq??-1)
        ||this.pausedFrame!==pausedFrame||this.reduced!==reduced
        ||this.scale!==scale||this.echoVersion!==echoVersion)return false;
    const cached=this.haloKeys;
    if(cached.length!==haloKeys.size)return false;
    for(let i=0;i<cached.length;i++)if(!haloKeys.has(cached[i]))return false;
    return true;
  }
  commitHeader(scope,snapshot,pausedFrame,reduced,scale,echoVersion,visualUs,hasInterpolating,hasEchoes,haloKeys,candidateCount){
    this.valid=true;
    this.scope=scope;
    this.snapshot=snapshot;
    this.telemetrySeq=snapshot?.telemetrySeq??-1;
    this.pausedFrame=pausedFrame;
    this.reduced=reduced;
    this.scale=scale;
    this.echoVersion=echoVersion;
    this.visualUs=visualUs;
    this.hasInterpolating=hasInterpolating;
    this.hasEchoes=hasEchoes;
    this.candidateCount=candidateCount;
    this.haloKeys.length=0;
    for(const k of haloKeys)this.haloKeys.push(k);
  }
  ensureAnchorCapacity(n){
    if(n<=this.degree.length)return;
    let cap=this.degree.length;
    while(cap<n)cap*=2;
    this.degree=new Int32Array(cap);
    this.depth=new Int32Array(cap);
    this.component=new Int32Array(cap);
    this.visited=new Uint8Array(cap);
    this.group=new Int32Array(cap);
    this.queue=new Int32Array(cap);
    while(this.adj.length<cap)this.adj.push([]);
  }
  ensureEdgeCapacity(n){
    if(n<=this.edgeI.length)return;
    let cap=this.edgeI.length;
    while(cap<n)cap*=2;
    this.edgeI=new Int32Array(cap);
    this.edgeJ=new Int32Array(cap);
    this.edgeBlock=new Int32Array(cap);
    this.edgeComponent=new Int32Array(cap);
  }
  rebuild(candidates,candidateCount=candidates.length,maxAnchors=20,maxEdges=20){
    const sorted=this.sorted;
    sorted.length=candidateCount;
    for(let i=0;i<candidateCount;i++)sorted[i]=candidates[i];
    sorted.sort(byMixDesc);
    const anchors=this.anchors;
    anchors.length=0;
    for(let k=0;k<candidateCount;k++){
      if(anchors.length>=maxAnchors)break;
      const c=sorted[k],cx=c.p[0],cy=c.p[1],cz=c.p[2];
      let tooClose=false;
      for(let i=0;i<anchors.length;i++){
        const ap=anchors[i].p;
        if(hypot3(ap[0]-cx,ap[1]-cy,ap[2]-cz)<.18){tooClose=true;break;}
      }
      if(!tooClose)anchors.push(c);
    }
    const anchorCount=anchors.length;
    this.ensureAnchorCapacity(anchorCount);
    this.ensureEdgeCapacity(maxEdges);
    const proposals=this.proposals,pool=this.proposalPool;
    let propCount=0;
    for(let i=0;i<anchorCount;i++){
      const a=anchors[i],ax=a.p[0],ay=a.p[1],az=a.p[2],amix=a.mix,adwell=a.dwell||0;
      for(let j=i+1;j<anchorCount;j++){
        const b=anchors[j],distance=hypot3(ax-b.p[0],ay-b.p[1],az-b.p[2]);
        if(distance<.16||distance>.86||Math.min(amix,b.mix)<.18)continue;
        const activity=clamp(1-Math.abs(adwell-(b.dwell||0))/1800);
        if(activity<.45)continue;
        let entry=pool[propCount];
        if(!entry){entry={i:0,j:0,distance:0,score:0};pool[propCount]=entry;}
        entry.i=i;entry.j=j;entry.distance=distance;entry.score=distance/(.7+.3*activity);
        proposals[propCount++]=entry;
      }
    }
    proposals.length=propCount;
    proposals.sort(byScoreAsc);
    const degree=this.degree;
    degree.fill(0,0,anchorCount);
    const edgeI=this.edgeI,edgeJ=this.edgeJ;
    let edgeCount=0;
    for(let k=0;k<propCount;k++){
      if(edgeCount>=maxEdges)break;
      const p=proposals[k];
      if(degree[p.i]>=3||degree[p.j]>=3)continue;
      edgeI[edgeCount]=p.i;edgeJ[edgeCount]=p.j;edgeCount++;
      degree[p.i]++;degree[p.j]++;
    }
    this.edgeCount=edgeCount;
    const adj=this.adj,depth=this.depth,component=this.component,visited=this.visited,group=this.group,queue=this.queue;
    for(let i=0;i<anchorCount;i++)adj[i].length=0;
    depth.fill(-1,0,anchorCount);
    component.fill(-1,0,anchorCount);
    visited.fill(0,0,anchorCount);
    for(let e=0;e<edgeCount;e++){
      const i=edgeI[e],j=edgeJ[e];
      adj[i].push(j);adj[j].push(i);
    }
    for(let root=0;root<anchorCount;root++){
      if(visited[root]||adj[root].length===0)continue;
      let gTail=0;
      group[gTail++]=root;visited[root]=1;
      let start=root,startSlot=anchors[root].slot||0;
      for(let head=0;head<gTail;head++){
        const u=group[head],uSlot=anchors[u].slot||0;
        if(uSlot<startSlot){start=u;startSlot=uSlot;}
        const neighbors=adj[u];
        for(let k=0;k<neighbors.length;k++){
          const next=neighbors[k];
          if(!visited[next]){visited[next]=1;group[gTail++]=next;}
        }
      }
      let qTail=0;
      queue[qTail++]=start;depth[start]=0;component[start]=startSlot;
      for(let head=0;head<qTail;head++){
        const u=queue[head],nextDepth=depth[u]+1,neighbors=adj[u];
        for(let k=0;k<neighbors.length;k++){
          const next=neighbors[k];
          if(depth[next]>=0)continue;
          depth[next]=nextDepth;component[next]=startSlot;queue[qTail++]=next;
        }
      }
    }
    const edgeBlock=this.edgeBlock,edgeComponent=this.edgeComponent;
    for(let e=0;e<edgeCount;e++){
      const i=edgeI[e],j=edgeJ[e];
      edgeBlock[e]=Math.floor(Math.min(depth[i],depth[j])/2);
      edgeComponent[e]=component[i];
    }
  }
}

export function growWeakFilamentsInto(pool,ox,oy,oz,seed,reach,phase=0){
  if(!Number.isFinite(ox)||!Number.isFinite(oy)||!Number.isFinite(oz)||reach<=0)return 0;
  const originLen=hypot3(ox,oy,oz);
  if(originLen<1e-6)return 0;
  reach=clamp(reach,0,1.18);
  const rx=ox/originLen,ry=oy/originLen,rz=oz/originLen;
  let ux,uy,uz;
  if(Math.abs(ry)<.88){
    const uLen=hypot3(-rz,0,rx)||1;
    ux=-rz/uLen;uy=0;uz=rx/uLen;
  }else{
    const uLen=hypot3(0,rz,-ry)||1;
    ux=0;uy=rz/uLen;uz=-ry/uLen;
  }
  const vx=ry*uz-rz*uy,vy=rz*ux-rx*uz,vz=rx*uy-ry*ux;
  const startPathCount=pool.pathCount,room=clamp((originLen-.18)/.55,.08,1),trunks=3;
  for(let trunk=0;trunk<trunks;trunk++){
    const angle=seed*2.39996+trunk*(1.68+.67*hash(seed*13+trunk*7)),ca=Math.cos(angle),sa=Math.sin(angle);
    const tx=ux*ca+vx*sa,ty=uy*ca+vy*sa,tz=uz*ca+vz*sa;
    const pull=.38+.12*hash(seed*19+trunk);
    let hx=tx-rx*pull,hy=ty-ry*pull,hz=tz-rz*pull;
    const hLen=hypot3(hx,hy,hz)||1;hx/=hLen;hy/=hLen;hz/=hLen;
    let sx=ry*hz-rz*hy,sy=rz*hx-rx*hz,sz=rx*hy-ry*hx;
    const sLen=hypot3(sx,sy,sz)||1;sx/=sLen;sy/=sLen;sz/=sLen;
    const lengthScale=(.36+.24*hash(seed*11+trunk*17))*room;
    const count=Math.max(1,Math.ceil(16*reach)),len=count+1;
    const offset=pool.reservePoints(len),coords=pool.coords;
    const phaseS=seed*.7+phase*.35,phaseR=trunk+phase*.25;
    for(let step=0;step<=count;step++){
      const t=reach*step/count,hDist=lengthScale*t;
      const sOff=.055*Math.sin(Math.PI*t)+.025*Math.sin(t*9+phaseS)*t;
      const rOff=room*(.11*t*t+.014*Math.sin(t*7+phaseR)*t);
      const o=(offset+step)*3;
      coords[o]=ox+hx*hDist+sx*sOff-rx*rOff;
      coords[o+1]=oy+hy*hDist+sy*sOff-ry*rOff;
      coords[o+2]=oz+hz*hDist+sz*sOff-rz*rOff;
    }
    pool.pushPath(offset,len,0,trunk);
    const branchLimit=hash(seed*31+trunk*13)>.35?1:0;
    for(let branch=0;branch<branchLimit;branch++){
      const sprout=.43+branch*.18;
      if(reach<=sprout)continue;
      const branchReach=clamp((reach-sprout)/(.57-branch*.1));
      const spDist=lengthScale*sprout;
      const spS=.055*Math.sin(Math.PI*sprout)+.025*Math.sin(sprout*9+phaseS)*sprout;
      const spR=room*(.11*sprout*sprout+.014*Math.sin(sprout*7+phaseR)*sprout);
      const startX=ox+hx*spDist+sx*spS-rx*spR;
      const startY=oy+hy*spDist+sy*spS-ry*spR;
      const startZ=oz+hz*spDist+sz*spS-rz*spR;
      const sideSign=branch?-.75:.75;
      let bdx=hx*.3+sx*sideSign-rx*.2,bdy=hy*.3+sy*sideSign-ry*.2,bdz=hz*.3+sz*sideSign-rz*.2;
      const bdLen=hypot3(bdx,bdy,bdz)||1;bdx/=bdLen;bdy/=bdLen;bdz/=bdLen;
      const branchCount=Math.max(1,Math.ceil(8*branchReach)),bLen=branchCount+1;
      const bOffset=pool.reservePoints(bLen),bCoords=pool.coords;
      const bScale=lengthScale*.4,bPhase=phase*.3+trunk;
      for(let step=0;step<=branchCount;step++){
        const t=branchReach*step/branchCount,bDist=bScale*t;
        const rOff=room*.025*t*t,sOff=.018*Math.sin(t*6+bPhase)*t;
        const o=(bOffset+step)*3;
        bCoords[o]=startX+bdx*bDist-rx*rOff+sx*sOff;
        bCoords[o+1]=startY+bdy*bDist-ry*rOff+sy*sOff;
        bCoords[o+2]=startZ+bdz*bDist-rz*rOff+sz*sOff;
      }
      pool.pushPath(bOffset,bLen,1,trunk);
    }
  }
  if(room>.4&&reach>.3){
    const feelers=1+(hash(seed*47+9)>.55?1:0);
    for(let feeler=0;feeler<feelers;feeler++){
      const outReach=clamp((reach-.3-feeler*.14)/(.7-feeler*.14));
      if(outReach<=0)continue;
      const angle=seed*1.817+hash(seed*23)*1.4+feeler*2.35,ca=Math.cos(angle),sa=Math.sin(angle);
      const tx=ux*ca+vx*sa,ty=uy*ca+vy*sa,tz=uz*ca+vz*sa;
      let hx=rx*.77+tx*.63,hy=ry*.77+ty*.63,hz=rz*.77+tz*.63;
      const hLen=hypot3(hx,hy,hz)||1;hx/=hLen;hy/=hLen;hz/=hLen;
      let sx=ry*hz-rz*hy,sy=rz*hx-rx*hz,sz=rx*hy-ry*hx;
      const sLen=hypot3(sx,sy,sz)||1;sx/=sLen;sy/=sLen;sz/=sLen;
      const span=(.19+.08*hash(seed*29+feeler*11+3))*room;
      const count=Math.max(1,Math.ceil(11*outReach)),len=count+1;
      const offset=pool.reservePoints(len),coords=pool.coords,fPhase=seed+phase*.27;
      for(let step=0;step<=count;step++){
        const t=outReach*step/count,hDist=span*t;
        const sOff=.032*Math.sin(Math.PI*t)+.014*Math.sin(t*7+fPhase)*t,rOff=.018*t*t;
        const o=(offset+step)*3;
        coords[o]=ox+hx*hDist+sx*sOff-rx*rOff;
        coords[o+1]=oy+hy*hDist+sy*sOff-ry*rOff;
        coords[o+2]=oz+hz*hDist+sz*sOff-rz*rOff;
      }
      pool.pushPath(offset,len,2,trunks+feeler);
    }
  }
  return pool.pathCount-startPathCount;
}

export function exploreWeakConnectionInto(pool,ax,ay,az,bx,by,bz,seed,reach,phase=0,out={offset:0,length:0,grown:0,connected:false}){
  if(!Number.isFinite(ax)||!Number.isFinite(ay)||!Number.isFinite(az)
      ||!Number.isFinite(bx)||!Number.isFinite(by)||!Number.isFinite(bz)||reach<=0){
    out.offset=0;out.length=0;out.grown=0;out.connected=false;return out;
  }
  const dx=bx-ax,dy=by-ay,dz=bz-az,distance=hypot3(dx,dy,dz);
  if(distance<1e-6){out.offset=0;out.length=0;out.grown=0;out.connected=false;return out;}
  const fx=dx/distance,fy=dy/distance,fz=dz/distance;
  const abx=ax+bx,aby=ay+by,abz=az+bz,abLen=hypot3(abx,aby,abz)||1;
  const rx=abx/abLen,ry=aby/abLen,rz=abz/abLen;
  let sx=fy*rz-fz*ry,sy=fz*rx-fx*rz,sz=fx*ry-fy*rx,sLen=hypot3(sx,sy,sz);
  if(sLen>.12){sx/=sLen;sy/=sLen;sz/=sLen;}
  else if(Math.abs(fy)<.85){sLen=hypot3(-fz,0,fx)||1;sx=-fz/sLen;sy=0;sz=fx/sLen;}
  else{sLen=hypot3(0,fz,-fy)||1;sx=0;sy=fz/sLen;sz=-fy/sLen;}
  let ux=fy*sz-fz*sy,uy=fz*sx-fx*sz,uz=fx*sy-fy*sx;
  const uLen=hypot3(ux,uy,uz)||1;ux/=uLen;uy/=uLen;uz/=uLen;
  const bow=Math.min(.19,distance*(.24+.08*hash(seed))),steps=18,len=steps+1;
  const offset=pool.reservePoints(len),coords=pool.coords;
  const sideBow=bow*.65+.012*Math.sin(phase*.28+seed),radBow=bow*.55,upBow=bow*.32;
  for(let i=0;i<=steps;i++){
    const t=i/steps,curve=Math.sin(Math.PI*t),sCoef=sideBow*curve,rCoef=radBow*curve,uCoef=upBow*Math.sin(2*Math.PI*t);
    const o=(offset+i)*3;
    coords[o]=ax+dx*t+sx*sCoef-rx*rCoef+ux*uCoef;
    coords[o+1]=ay+dy*t+sy*sCoef-ry*rCoef+uy*uCoef;
    coords[o+2]=az+dz*t+sz*sCoef-rz*rCoef+uz*uCoef;
  }
  const grown=Math.min(steps/2,Math.max(1,Math.ceil(steps*.5*clamp(reach))));
  out.offset=offset;out.length=len;out.grown=grown;out.connected=grown*2>=steps;
  return out;
}

export function swimWeakPointsInPlaceFlat(coords,startPoint,pointCount,rootCoords,rootCount,time,outer,maturity=1,inertia=null){
  if(!coords||pointCount<=0||rootCount<=0||!Number.isFinite(time))return;
  const peripheral=clamp((outer-.45)/.4),ready=clamp(maturity);
  if(peripheral<=0||ready<=0)return;
  const pr=peripheral*ready,baseAmp=.052*pr,phase=time*.52,phaseY=phase*.76+1.4,phaseZ=phase*.87+2.1;
  const tx=inertia?inertia.translation[0]:0,ty=inertia?inertia.translation[1]:0,tz=inertia?inertia.translation[2]:0;
  const rx=inertia?inertia.rotation[0]:0,ry=inertia?inertia.rotation[1]:0,rz=inertia?inertia.rotation[2]:0;
  const endFloat=(startPoint+pointCount)*3;
  for(let o=startPoint*3;o<endFloat;o+=3){
    const x=coords[o],y=coords[o+1],z=coords[o+2];
    if(!Number.isFinite(x)||!Number.isFinite(y)||!Number.isFinite(z))continue;
    let nearestSq=Infinity,ox=0,oy=0,oz=0;
    for(let j=0;j<rootCount;j++){
      const ro=j*3,r0=rootCoords[ro],r1=rootCoords[ro+1],r2=rootCoords[ro+2];
      const dx=x-r0,dy=y-r1,dz=z-r2,dSq=dx*dx+dy*dy+dz*dz;
      if(dSq<nearestSq){nearestSq=dSq;ox=r0;oy=r1;oz=r2;}
    }
    const falloff=clamp(Math.sqrt(nearestSq)/.22),amplitude=baseAmp*falloff;
    if(amplitude<=1e-8)continue;
    const fx=Math.sin(phase+y*1.8+z*1.1);
    const fy=Math.sin(phaseY+z*1.6-x*1.2);
    const fz=Math.sin(phaseZ+x*1.5+y*1.3);
    if(!inertia){
      coords[o]=x+fx*amplitude;
      coords[o+1]=y+fy*amplitude;
      coords[o+2]=z+fz*amplitude;
    }else{
      const weight=pr*falloff,dx=x-ox,dy=y-oy,dz=z-oz;
      coords[o]=x+fx*amplitude+weight*(tx+ry*dz-rz*dy);
      coords[o+1]=y+fy*amplitude+weight*(ty+rz*dx-rx*dz);
      coords[o+2]=z+fz*amplitude+weight*(tz+rx*dy-ry*dx);
    }
  }
}

function walkWeakMembraneBetweenFlat(coords,offsetA,lenA,revA,offsetB,lenB,revB,outer,
  extent,steps,minCos,maxCos,maxWidth,maxDepth,sag,opacityScale,onTriangle){
  if(outer<.5||!coords||lenA<8||lenB<8)return false;
  const a0Idx=(offsetA+(revA?lenA-1:0))*3,b0Idx=(offsetB+(revB?lenB-1:0))*3;
  const ax=coords[a0Idx],ay=coords[a0Idx+1],az=coords[a0Idx+2];
  if(hypot3(ax-coords[b0Idx],ay-coords[b0Idx+1],az-coords[b0Idx+2])>.015)return false;
  const strength=clamp((outer-.5)/.45),scaleA=(lenA-1)*extent/steps,scaleB=(lenB-1)*extent/steps;
  const sample=Math.round(steps*.75);
  const iaSample=Math.round(sample*scaleA),ibSample=Math.round(sample*scaleB);
  const saIdx=(offsetA+(revA?lenA-1-iaSample:iaSample))*3;
  const sbIdx=(offsetB+(revB?lenB-1-ibSample:ibSample))*3;
  const vax=coords[saIdx]-ax,vay=coords[saIdx+1]-ay,vaz=coords[saIdx+2]-az;
  const vbx=coords[sbIdx]-ax,vby=coords[sbIdx+1]-ay,vbz=coords[sbIdx+2]-az;
  const cosine=(vax*vbx+vay*vby+vaz*vbz)/Math.max(1e-9,hypot3(vax,vay,vaz)*hypot3(vbx,vby,vbz));
  const iaEnd=Math.round(steps*scaleA),ibEnd=Math.round(steps*scaleB);
  const eaIdx=(offsetA+(revA?lenA-1-iaEnd:iaEnd))*3;
  const ebIdx=(offsetB+(revB?lenB-1-ibEnd:ibEnd))*3;
  if(cosine<minCos||cosine>maxCos||Math.abs(hypot3(coords[eaIdx],coords[eaIdx+1],coords[eaIdx+2])-hypot3(coords[ebIdx],coords[ebIdx+1],coords[ebIdx+2]))>maxDepth)return false;
  let hasNormal=false,pnx=0,pny=0,pnz=0;
  for(let i=1;i<=steps;i++){
    const ia=Math.round(i*scaleA),ib=Math.round(i*scaleB);
    const paIdx=(offsetA+(revA?lenA-1-ia:ia))*3,pbIdx=(offsetB+(revB?lenB-1-ib:ib))*3;
    const pax=coords[paIdx]-ax,pay=coords[paIdx+1]-ay,paz=coords[paIdx+2]-az;
    const pbx=coords[pbIdx]-ax,pby=coords[pbIdx+1]-ay,pbz=coords[pbIdx+2]-az;
    if(hypot3(pax-pbx,pay-pby,paz-pbz)>maxWidth)return false;
    let nx=pay*pbz-paz*pby,ny=paz*pbx-pax*pbz,nz=pax*pby-pay*pbx;
    const nLen=hypot3(nx,ny,nz);
    if(nLen===0)return false;
    nx/=nLen;ny/=nLen;nz/=nLen;
    if(hypot3(nx,ny,nz)<.5||(hasNormal&&pnx*nx+pny*ny+pnz*nz<.35))return false;
    pnx=nx;pny=ny;pnz=nz;hasNormal=true;
  }
  const rLen=hypot3(ax,ay,az)||1,rx=ax/rLen,ry=ay/rLen,rz=az/rLen;
  const sagStrength=sag*strength,baseOpacity=opacityScale*(.025+.055*strength),widthDenom=maxWidth*.375;
  let emitted=false;
  for(let i=0;i<steps;i++){
    const t0=i/steps,t1=(i+1)/steps;
    const ia0=Math.round(i*scaleA),ia1=Math.round((i+1)*scaleA);
    const ib0=Math.round(i*scaleB),ib1=Math.round((i+1)*scaleB);
    const pA0=(offsetA+(revA?lenA-1-ia0:ia0))*3,pA1=(offsetA+(revA?lenA-1-ia1:ia1))*3;
    const pB0=(offsetB+(revB?lenB-1-ib0:ib0))*3,pB1=(offsetB+(revB?lenB-1-ib1:ib1))*3;
    const a0x=coords[pA0],a0y=coords[pA0+1],a0z=coords[pA0+2];
    const a1x=coords[pA1],a1y=coords[pA1+1],a1z=coords[pA1+2];
    const b0x=coords[pB0],b0y=coords[pB0+1],b0z=coords[pB0+2];
    const b1x=coords[pB1],b1y=coords[pB1+1],b1z=coords[pB1+2];
    const width0=hypot3(a0x-b0x,a0y-b0y,a0z-b0z),width1=hypot3(a1x-b1x,a1y-b1y,a1z-b1z);
    const s0=Math.sin(Math.PI*t0),s1=Math.sin(Math.PI*t1);
    const sag0=sagStrength*s0,sag1=sagStrength*s1;
    const m0x=(a0x+b0x)*.5-rx*sag0,m0y=(a0y+b0y)*.5-ry*sag0,m0z=(a0z+b0z)*.5-rz*sag0;
    const m1x=(a1x+b1x)*.5-rx*sag1,m1y=(a1y+b1y)*.5-ry*sag1,m1z=(a1z+b1z)*.5-rz*sag1;
    const fade0=baseOpacity*s0*clamp((maxWidth-width0)/widthDenom);
    const fade1=baseOpacity*s1*clamp((maxWidth-width1)/widthDenom);
    const edge0=fade0*.45,edge1=fade1*.45;
    if(emitFaceIfValid(a0x,a0y,a0z,edge0,m0x,m0y,m0z,fade0,a1x,a1y,a1z,edge1,onTriangle))emitted=true;
    if(emitFaceIfValid(a1x,a1y,a1z,edge1,m0x,m0y,m0z,fade0,m1x,m1y,m1z,fade1,onTriangle))emitted=true;
    if(emitFaceIfValid(m0x,m0y,m0z,fade0,b0x,b0y,b0z,edge0,m1x,m1y,m1z,fade1,onTriangle))emitted=true;
    if(emitFaceIfValid(m1x,m1y,m1z,fade1,b0x,b0y,b0z,edge0,b1x,b1y,b1z,edge1,onTriangle))emitted=true;
  }
  return emitted;
}

export function emitWeakMembraneBetweenFlat(coords,offsetA,lenA,revA,offsetB,lenB,revB,outer,onTriangle,options){
  if(!options){
    return walkWeakMembraneBetweenFlat(coords,offsetA,lenA,revA,offsetB,lenB,revB,outer,.55,6,.4,.96,.32,.16,.018,1,onTriangle);
  }
  return walkWeakMembraneBetweenFlat(coords,offsetA,lenA,revA,offsetB,lenB,revB,outer,
    options.extent??.55,options.steps??6,options.minCos??.4,options.maxCos??.96,
    options.maxWidth??.32,options.maxDepth??.16,options.sag??.018,options.opacityScale??1,onTriangle);
}

export function emitWeakMembraneFromFilamentsFlat(pool,startPath,pathCount,outer,growth,onTriangle){
  if(outer<.5||!pool||pathCount<=0||growth<=0)return false;
  growth=clamp(growth);
  const extent=.12+.20*growth,opacityScale=.7*growth;
  const endPath=startPath+pathCount,coords=pool.coords,offsets=pool.pathOffsets,lengths=pool.pathLengths,flags=pool.pathFlags;
  for(let i=startPath;i<endPath;i++){
    if(flags[i]!==0)continue;
    const offI=offsets[i],lenI=lengths[i];
    for(let j=i+1;j<endPath;j++){
      if(flags[j]!==0)continue;
      const offJ=offsets[j],lenJ=lengths[j];
      const steps=Math.min(5,Math.max(2,Math.floor((Math.min(lenI,lenJ)-1)*extent)));
      if(walkWeakMembraneBetweenFlat(coords,offI,lenI,false,offJ,lenJ,false,outer,
        extent,steps,-.55,.7,.24,.1,.008,opacityScale,onTriangle))return true;
    }
  }
  return false;
}
