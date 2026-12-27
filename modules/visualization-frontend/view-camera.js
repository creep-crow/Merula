// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
const clamp=(x,a,b)=>Math.max(a,Math.min(b,x));

// The optional clip-space shift centers the listener between asymmetric HUD
// insets. It never enters saved camera angles, zoom or the measured pose.
export function createViewProjector({yaw,tilt,zoom},aspect,offsetY=0){
  const cy=Math.cos(yaw),sy=Math.sin(yaw),cx=Math.cos(tilt),sx=Math.sin(tilt);
  const scale=zoom*.69,invAspect=1/Math.max(.1,aspect),scaleX=scale*invAspect;
  // Camera sits at (-sin(yaw)*cos(tilt), sin(tilt), cos(yaw)*cos(tilt)).
  // Screen up and depth must describe that SAME camera: depth increases away.
  function project(p){
    const x=p[0],y=p[1],z=p[2];
    const xx=x*cy+z*sy,zz=-x*sy+z*cy,yy=y*cx-zz*sx,depth=-y*sx-zz*cx;
    const perspective=3.9/Math.max(.5,3.9+depth);
    return [xx*scaleX*perspective,yy*scale*perspective+offsetY,depth];
  }
  project.into=(p,out)=>{
    const x=p[0],y=p[1],z=p[2];
    const xx=x*cy+z*sy,zz=-x*sy+z*cy,yy=y*cx-zz*sx,depth=-y*sx-zz*cx;
    const perspective=3.9/Math.max(.5,3.9+depth);
    out[0]=xx*scaleX*perspective;
    out[1]=yy*scale*perspective+offsetY;
    out[2]=depth;
    return out;
  };
  project.xyz=(x,y,z,out)=>{
    const xx=x*cy+z*sy,zz=-x*sy+z*cy,yy=y*cx-zz*sx,depth=-y*sx-zz*cx;
    const perspective=3.9/Math.max(.5,3.9+depth);
    out[0]=xx*scaleX*perspective;
    out[1]=yy*scale*perspective+offsetY;
    out[2]=depth;
    return out;
  };
  project.cy=cy;
  project.sy=sy;
  project.cx=cx;
  project.sx=sx;
  project.scale=scale;
  project.invAspect=invAspect;
  project.scaleX=scaleX;
  project.offsetY=offsetY;
  return project;
}

export function projectViewPoint(p,{yaw,tilt,zoom},aspect){
  const [x,y,z]=p,cy=Math.cos(yaw),sy=Math.sin(yaw),cx=Math.cos(tilt),sx=Math.sin(tilt);
  // Camera sits at (-sin(yaw)*cos(tilt), sin(tilt), cos(yaw)*cos(tilt)).
  // Screen up and depth must describe that SAME camera: depth increases away.
  const xx=x*cy+z*sy,zz=-x*sy+z*cy,yy=y*cx-zz*sx,depth=-y*sx-zz*cx;
  const perspective=3.9/Math.max(.5,3.9+depth),scale=zoom*.69;
  return [xx*scale*perspective/Math.max(.1,aspect),yy*scale*perspective,depth];
}

export function fitViewZoom(points,yaw,tilt,aspect){
  if(!points.length)return 1;
  const project=createViewProjector({yaw,tilt,zoom:1},aspect),out=[0,0,0];
  let maxX=0,maxY=0;
  for(const p of points){
    if(!p?.every(Number.isFinite))continue;
    project.into(p,out);
    maxX=Math.max(maxX,Math.abs(out[0]));maxY=Math.max(maxY,Math.abs(out[1]));
  }
  return clamp(Math.min(.86/Math.max(maxX,.01),.76/Math.max(maxY,.01)),.05,1.8);
}

export function namedView(name,oblique,points,aspect){
  if(name==='oblique')return {...oblique};
  // Front: camera behind the model (+Z), looking forward (-Z).
  // Top: camera above (+Y), looking down. Left: camera at -X, looking right.
  const angles={front:[0,0],top:[0,Math.PI/2],left:[Math.PI/2,0]};
  if(!angles[name])throw Error('unknown view');
  const [yaw,tilt]=angles[name];
  const result={yaw,tilt,zoom:fitViewZoom(points,yaw,tilt,aspect)};
  if(oblique.listenerHeight!==undefined)result.listenerHeight=oblique.listenerHeight;
  if(oblique.toiletHeight!==undefined)result.toiletHeight=oblique.toiletHeight;
  return result;
}

export function dragView(view,dx,dy){
  return {yaw:view.yaw-dx*.006,tilt:clamp(view.tilt-dy*.006,-Math.PI/2,Math.PI/2)};
}

export function keyboardOrbitView(view,key,shiftKey=false){
  const step=shiftKey?45:15;
  if(key==='ArrowLeft')return dragView(view,-step,0);
  if(key==='ArrowRight')return dragView(view,step,0);
  if(key==='ArrowUp')return dragView(view,0,-step);
  if(key==='ArrowDown')return dragView(view,0,step);
  return null;
}

export function keyboardZoomView(view,key){
  if(key==='+'||key==='=')return {zoom:clamp(view.zoom*Math.exp(.12),.05,1.8)};
  if(key==='-'||key==='_')return {zoom:clamp(view.zoom*Math.exp(-.12),.05,1.8)};
  return null;
}
