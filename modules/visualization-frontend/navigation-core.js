// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
// Robust weighted rigid registration. All arrays are row-major; no audio thread work.
const UNIT_WEIGHTS=new Float64Array([1,1,1]);
const EIGEN_A=new Float64Array(16);
const EIGEN_V=new Float64Array(16);
const CAND_R=new Float64Array(9);
const CAND_T=new Float64Array(3);
const BEST_R=new Float64Array(9);
const BEST_T=new Float64Array(3);
const FIT_R=new Float64Array(9);
const FIT_T=new Float64Array(3);
const NEXT_R=new Float64Array(9);
const NEXT_T=new Float64Array(3);
const RANSAC_SUBSET=[null,null,null];
const GROUP_BINS=[[],[],[],[]];
const GROUP_YAWS=new Float64Array(4);
const GROUP_PITCHES=new Float64Array(4);
const GROUP_SORT=new Float64Array(4);
let regCapacity=0;
let regErrors=new Float64Array(0);
let regAbsDev=new Float64Array(0);
let regWeights=new Float64Array(0);
let regSort=new Float64Array(0);
let dirCapacity=0;
let dirDeltas=new Float64Array(0);
let dirAbs=new Float64Array(0);
let dirDev=new Float64Array(0);
let dirSort=new Float64Array(0);
const clamp=(x,a,b)=>Math.max(a,Math.min(b,x));
function ensureRegCapacity(n){
  if(n<=regCapacity)return;
  regCapacity=Math.max(n,regCapacity?regCapacity*2:64);
  regErrors=new Float64Array(regCapacity);
  regAbsDev=new Float64Array(regCapacity);
  regWeights=new Float64Array(regCapacity);
  regSort=new Float64Array(regCapacity);
}
function ensureDirCapacity(n){
  if(n<=dirCapacity)return;
  dirCapacity=Math.max(n,dirCapacity?dirCapacity*2:64);
  dirDeltas=new Float64Array(dirCapacity);
  dirAbs=new Float64Array(dirCapacity);
  dirDev=new Float64Array(dirCapacity);
  dirSort=new Float64Array(dirCapacity);
}
function medianFloat64(src,n,sortBuf){
  if(n<=0)return 0;
  for(let i=0;i<n;i++)sortBuf[i]=src[i];
  sortBuf.subarray(0,n).sort();
  return sortBuf[n>>>1]||0;
}
function largestEigen4Into(outR){
  EIGEN_V.fill(0);
  EIGEN_V[0]=EIGEN_V[5]=EIGEN_V[10]=EIGEN_V[15]=1;
  for(let step=0;step<40;step++){
    let p=0,q=1,maxOff=Math.abs(EIGEN_A[1]);
    for(let i=0;i<4;i++){
      const row=i*4;
      for(let j=i+1;j<4;j++){
        const v=Math.abs(EIGEN_A[row+j]);
        if(v>maxOff){maxOff=v;p=i;q=j;}
      }
    }
    if(maxOff<1e-12)break;
    const p4=p*4,q4=q*4;
    const angle=.5*Math.atan2(2*EIGEN_A[p4+q],EIGEN_A[q4+q]-EIGEN_A[p4+p]),c=Math.cos(angle),s=Math.sin(angle);
    for(let k=0;k<4;k++){
      if(k===p||k===q)continue;
      const k4=k*4,x=EIGEN_A[k4+p],y=EIGEN_A[k4+q];
      const nx=c*x-s*y,ny=s*x+c*y;
      EIGEN_A[k4+p]=EIGEN_A[p4+k]=nx;
      EIGEN_A[k4+q]=EIGEN_A[q4+k]=ny;
    }
    const pp=EIGEN_A[p4+p],qq=EIGEN_A[q4+q],pq=EIGEN_A[p4+q];
    EIGEN_A[p4+p]=c*c*pp+s*s*qq-2*c*s*pq;
    EIGEN_A[q4+q]=s*s*pp+c*c*qq+2*c*s*pq;
    EIGEN_A[p4+q]=EIGEN_A[q4+p]=0;
    for(let k=0;k<4;k++){
      const k4=k*4,x=EIGEN_V[k4+p],y=EIGEN_V[k4+q];
      EIGEN_V[k4+p]=c*x-s*y;
      EIGEN_V[k4+q]=s*x+c*y;
    }
  }
  let index=0;
  for(let i=1;i<4;i++)if(EIGEN_A[i*4+i]>EIGEN_A[index*4+index])index=i;
  const vw=EIGEN_V[index],vx=EIGEN_V[4+index],vy=EIGEN_V[8+index],vz=EIGEN_V[12+index];
  const length=Math.hypot(vw,vx,vy,vz);
  const w=vw/length,x=vx/length,y=vy/length,z=vz/length;
  outR[0]=1-2*(y*y+z*z);outR[1]=2*(x*y-z*w);outR[2]=2*(x*z+y*w);
  outR[3]=2*(x*y+z*w);outR[4]=1-2*(x*x+z*z);outR[5]=2*(y*z-x*w);
  outR[6]=2*(x*z-y*w);outR[7]=2*(y*z+x*w);outR[8]=1-2*(x*x+y*y);
}
function weightedProcrustesInto(pairs,weights,count,metric,outR,outT){
  let weight=0,cax=0,cay=0,caz=0,cbx=0,cby=0,cbz=0;
  for(let i=0;i<count;i++){
    const w=weights[i];if(w<=0)continue;
    const a=pairs[i].a,b=pairs[i].b;
    weight+=w;cax+=a[0]*w;cay+=a[1]*w;caz+=a[2]*w;cbx+=b[0]*w;cby+=b[1]*w;cbz+=b[2]*w;
  }
  if(weight<=0)return false;
  if(metric){const inv=1/weight;cax*=inv;cay*=inv;caz*=inv;cbx*=inv;cby*=inv;cbz*=inv;}
  else{cax=cay=caz=cbx=cby=cbz=0;}
  let xx=0,xy=0,xz=0,yx=0,yy=0,yz=0,zx=0,zy=0,zz=0,variance=0;
  for(let i=0;i<count;i++){
    const w=weights[i];if(w<=0)continue;
    const a=pairs[i].a,b=pairs[i].b;
    const ax=a[0]-cax,ay=a[1]-cay,az=a[2]-caz;
    const bx=b[0]-cbx,by=b[1]-cby,bz=b[2]-cbz;
    variance+=w*(ax*ax+ay*ay+az*az);
    const wax=w*ax,way=w*ay,waz=w*az;
    xx+=wax*bx;xy+=wax*by;xz+=wax*bz;
    yx+=way*bx;yy+=way*by;yz+=way*bz;
    zx+=waz*bx;zy+=waz*by;zz+=waz*bz;
  }
  if(variance/weight<1e-9)return false;
  EIGEN_A[0]=xx+yy+zz;EIGEN_A[1]=yz-zy;EIGEN_A[2]=zx-xz;EIGEN_A[3]=xy-yx;
  EIGEN_A[4]=yz-zy;EIGEN_A[5]=xx-yy-zz;EIGEN_A[6]=xy+yx;EIGEN_A[7]=zx+xz;
  EIGEN_A[8]=zx-xz;EIGEN_A[9]=xy+yx;EIGEN_A[10]=-xx+yy-zz;EIGEN_A[11]=yz+zy;
  EIGEN_A[12]=xy-yx;EIGEN_A[13]=zx+xz;EIGEN_A[14]=yz+zy;EIGEN_A[15]=-xx-yy+zz;
  largestEigen4Into(outR);
  if(metric){
    outT[0]=cbx-(outR[0]*cax+outR[1]*cay+outR[2]*caz);
    outT[1]=cby-(outR[3]*cax+outR[4]*cay+outR[5]*caz);
    outT[2]=cbz-(outR[6]*cax+outR[7]*cay+outR[8]*caz);
  }else{outT[0]=outT[1]=outT[2]=0;}
  return true;
}
export function weightedProcrustes(pairs,weights,metric=false){
  const r=new Array(9),t=[0,0,0];
  return weightedProcrustesInto(pairs,weights,pairs.length,metric,r,t)?{r,t}:null;
}
function geometry(pairs,weights,count,metric){
  let total=0,cx=0,cy=0,cz=0;
  for(let i=0;i<count;i++){
    const w=weights[i];if(w<=0)continue;
    const a=pairs[i].a;
    total+=w;cx+=a[0]*w;cy+=a[1]*w;cz+=a[2]*w;
  }
  if(total<=0)return 0;
  const invTotal=1/total;
  if(metric){cx*=invTotal;cy*=invTotal;cz*=invTotal;}else{cx=cy=cz=0;}
  let m00=0,m01=0,m02=0,m10=0,m11=0,m12=0,m20=0,m21=0,m22=0;
  for(let i=0;i<count;i++){
    const w=weights[i];if(w<=0)continue;
    const a=pairs[i].a,ax=a[0]-cx,ay=a[1]-cy,az=a[2]-cz;
    const f=w*invTotal,fx=f*ax,fy=f*ay,fz=f*az;
    m00+=fx*ax;m01+=fx*ay;m02+=fx*az;
    m10+=fy*ax;m11+=fy*ay;m12+=fy*az;
    m20+=fz*ax;m21+=fz*ay;m22+=fz*az;
  }
  const trace=m00+m11+m22;if(trace<1e-6)return 0;
  // Directional constraint requires two well-separated axes; SE(3) also needs spatial spread.
  let v0=1,v1=.37,v2=.11,vl=Math.hypot(v0,v1,v2)||1;v0/=vl;v1/=vl;v2/=vl;
  for(let i=0;i<12;i++){
    const n0=m00*v0+m01*v1+m02*v2,n1=m10*v0+m11*v1+m12*v2,n2=m20*v0+m21*v1+m22*v2;
    const l=Math.hypot(n0,n1,n2)||1;v0=n0/l;v1=n1/l;v2=n2/l;
  }
  const dominant=v0*(m00*v0+m01*v1+m02*v2)+v1*(m10*v0+m11*v1+m12*v2)+v2*(m20*v0+m21*v1+m22*v2);
  return clamp((trace-dominant)/(trace*.3),0,1);
}
function residualRT(pair,r,t){
  const a=pair.a,b=pair.b,ax=a[0],ay=a[1],az=a[2];
  return Math.hypot(
    b[0]-(r[0]*ax+r[1]*ay+r[2]*az+t[0]),
    b[1]-(r[3]*ax+r[4]*ay+r[5]*az+t[1]),
    b[2]-(r[6]*ax+r[7]*ay+r[8]*az+t[2]),
  );
}
export function robustRegister(pairs,{metric=false,iterations=64,threshold,ignorePrior=false}={}){
  const count=pairs.length;
  if(count<6)return null;
  ensureRegCapacity(count);
  let gate=threshold;
  if(gate===undefined){
    for(let i=0;i<count;i++){const a=pairs[i].a;regErrors[i]=Math.hypot(a[0],a[1],a[2]);}
    const scaleValue=medianFloat64(regErrors,count,regSort)||1;
    gate=metric?Math.max(.012,scaleValue*.008):.025;
  }
  let seed=0x9e3779b9,hasBest=false,bestScore=-Infinity,bestSupport=0;
  for(let n=0;n<iterations;n++){
    seed=(Math.imul(seed,1664525)+1013904223)>>>0;let i0=seed%count;
    seed=(Math.imul(seed,1664525)+1013904223)>>>0;let i1=seed%count;
    while(i1===i0){seed=(Math.imul(seed,1664525)+1013904223)>>>0;i1=seed%count;}
    seed=(Math.imul(seed,1664525)+1013904223)>>>0;let i2=seed%count;
    while(i2===i0||i2===i1){seed=(Math.imul(seed,1664525)+1013904223)>>>0;i2=seed%count;}
    if(i0>i1){const t=i0;i0=i1;i1=t;}
    if(i1>i2){const t=i1;i1=i2;i2=t;}
    if(i0>i1){const t=i0;i0=i1;i1=t;}
    RANSAC_SUBSET[0]=pairs[i0];RANSAC_SUBSET[1]=pairs[i1];RANSAC_SUBSET[2]=pairs[i2];
    if(!weightedProcrustesInto(RANSAC_SUBSET,UNIT_WEIGHTS,3,metric,CAND_R,CAND_T)||geometry(RANSAC_SUBSET,UNIT_WEIGHTS,3,metric)<.08)continue;
    let support=0,score=0;
    for(let i=0;i<count;i++){
      const p=pairs[i],e=residualRT(p,CAND_R,CAND_T);
      if(e<gate){support++;score+=(ignorePrior?1:(p.prior??1))*(1-e/gate);}
    }
    if(!hasBest||score>bestScore){
      hasBest=true;bestScore=score;bestSupport=support;
      BEST_R.set(CAND_R);BEST_T.set(CAND_T);
    }
    if(support/count>.92&&score>count*.82)break;
  }
  RANSAC_SUBSET[0]=RANSAC_SUBSET[1]=RANSAC_SUBSET[2]=null;
  if(!hasBest||bestSupport<6)return null;
  FIT_R.set(BEST_R);FIT_T.set(BEST_T);
  const gate2=gate*2;
  for(let step=0;step<6;step++){
    for(let i=0;i<count;i++)regErrors[i]=residualRT(pairs[i],FIT_R,FIT_T);
    const med=medianFloat64(regErrors,count,regSort);
    for(let i=0;i<count;i++)regAbsDev[i]=Math.abs(regErrors[i]-med);
    const mad=medianFloat64(regAbsDev,count,regSort);
    const robustScale=Math.max(gate*.25,1.4826*mad),huber=Math.min(gate,2.5*robustScale);
    for(let i=0;i<count;i++){
      const e=regErrors[i];
      regWeights[i]=e>gate2?0:(ignorePrior?1:(pairs[i].prior??1))*Math.min(1,huber/Math.max(e,1e-9));
    }
    if(!weightedProcrustesInto(pairs,regWeights,count,metric,NEXT_R,NEXT_T))break;
    FIT_R.set(NEXT_R);FIT_T.set(NEXT_T);
  }
  const outErrors=new Array(count),outWeights=new Array(count);
  let inliers=0;
  for(let i=0;i<count;i++){
    const e=residualRT(pairs[i],FIT_R,FIT_T);
    outErrors[i]=e;regErrors[i]=e;
    if(e<=gate)inliers++;
    outWeights[i]=regWeights[i];
  }
  const ratio=inliers/count;
  const spread=geometry(pairs,regWeights,count,metric),error=medianFloat64(regErrors,count,regSort),confidence=clamp(ratio*spread*(1-error/gate2),0,1);
  return {
    r:[FIT_R[0],FIT_R[1],FIT_R[2],FIT_R[3],FIT_R[4],FIT_R[5],FIT_R[6],FIT_R[7],FIT_R[8]],
    t:[FIT_T[0],FIT_T[1],FIT_T[2]],
    errors:outErrors,inlierRatio:ratio,geometry:spread,degenerate:spread<.35,error,threshold:gate,confidence,weights:outWeights,
  };
}

// Translation-direction evidence from many identities after compensating a plausible shared rotation.
// Coordinates may be source units; this never labels a measured observer displacement.
export function directionalConsensus(pairs,rotation,scale,dt){
  const count=pairs.length;
  if(count<12||!rotation||dt<=0)return [null,null];
  ensureDirCapacity(count);
  const gate=clamp(scale*.035,.25,1.3),radius=scale,minCenter=Math.max(.08,scale*.005),minGain=Math.max(.05,scale*.002);
  const out=[null,null];
  for(let k=0;k<2;k++){
    const axis=k===0?0:2,row=axis*3,r0=rotation[row],r1=rotation[row+1],r2=rotation[row+2];
    for(let i=0;i<count;i++){
      const p=pairs[i],a=p.a;
      dirDeltas[i]=p.b[axis]-(r0*a[0]+r1*a[1]+r2*a[2]);
    }
    const center=medianFloat64(dirDeltas,count,dirSort),sign=Math.sign(center);
    if(!sign||Math.abs(center)<minCenter)continue;
    const voteMin=Math.max(.05,Math.abs(center)*.2);
    let agreeing=0,votes=0,sectorMask=0;
    for(let i=0;i<count;i++){
      const d=dirDeltas[i],dev=Math.abs(d-center);
      dirAbs[i]=Math.abs(d);
      dirDev[i]=dev;
      if(dev<=gate){
        agreeing++;
        const a=pairs[i].a;
        const bit=(a[0]>=0?1:0)|(a[2]>=0?2:0)|(Math.hypot(a[0],a[1],a[2])>=radius?4:0);
        sectorMask|=1<<bit;
      }
      if(d*sign>voteMin)votes++;
    }
    let sectors=0;
    for(let m=sectorMask;m;m&=m-1)sectors++;
    const support=agreeing/count,agreement=votes/count;
    const gain=medianFloat64(dirAbs,count,dirSort)-medianFloat64(dirDev,count,dirSort);
    if(agreeing<12||support<.45||agreement<.58||sectors<5||gain<minGain)continue;
    out[k]={axis,value:center/dt,confidence:clamp((support+agreement)*.5*(sectors/8)*clamp(gain/gate,0,1),0,1),support,agreement,sectors};
  }
  return out;
}

// Cross-check a global transform against four spatial cohorts, each with its own rigid fit.
// Three agreeing cohorts necessarily cover both horizontal sides and both range bands.
export function groupRigidConsensus(pairs,scale,gate,globalRotation,{ignorePrior=false}={}){
  if(pairs.length<24||!globalRotation)return {valid:false,groups:0,confidence:0};
  const globalYaw=Math.atan2(globalRotation[2],globalRotation[8]);
  for(let index=0;index<4;index++)GROUP_BINS[index].length=0;
  try{
    for(let i=0;i<pairs.length;i++){
      const p=pairs[i],a=p.a;
      GROUP_BINS[(a[0]>=0?1:0)+2*(Math.hypot(a[0],a[1],a[2])>=scale?1:0)].push(p);
    }
    let count=0,ratioSum=0;
    const yawLimit=Math.max(.06,Math.abs(globalYaw)*.18);
    for(let index=0;index<4;index++){
      const bin=GROUP_BINS[index];
      if(bin.length<12)continue;
      const fit=robustRegister(bin,{metric:true,threshold:gate,iterations:24,ignorePrior});
      if(!fit||fit.inlierRatio<.5||fit.geometry<.12||fit.error>gate*1.5)continue;
      const yaw=Math.atan2(fit.r[2],fit.r[8]),pitch=Math.asin(clamp(-fit.r[5],-1,1));
      if(Math.abs(Math.atan2(Math.sin(yaw-globalYaw),Math.cos(yaw-globalYaw)))>yawLimit)continue;
      GROUP_YAWS[count]=yaw;GROUP_PITCHES[count]=pitch;ratioSum+=fit.inlierRatio;count++;
    }
    if(count<3)return {valid:false,groups:count,confidence:0};
    const yaw=medianFloat64(GROUP_YAWS,count,GROUP_SORT),pitch=medianFloat64(GROUP_PITCHES,count,GROUP_SORT);
    let spread=0;
    for(let i=0;i<count;i++){const d=Math.abs(GROUP_YAWS[i]-yaw);if(d>spread)spread=d;}
    if(spread>Math.max(.055,Math.abs(yaw)*.16))return {valid:false,groups:count,confidence:0};
    const meanRatio=ratioSum/count;
    return {valid:true,groups:count,confidence:clamp(meanRatio*.75+.2-spread,0,1),yaw,pitch,spread};
  }finally{
    for(let index=0;index<4;index++)GROUP_BINS[index].length=0;
  }
}
