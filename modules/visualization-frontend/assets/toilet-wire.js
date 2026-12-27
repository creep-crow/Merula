// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
// Acoustic reference in listener space. The head, forward vane and ear axis
// share one pivot. Thin side walls retain the silhouette at grazing angles.
function buildListenerGlyph(){
  const lines=[],faces=[],coneFaces=[];
  const segments=64,outerR=.138,innerR=.133,yBottom=-.377,yTop=-.363,yMid=(yBottom+yTop)/2;
  const ringPt=(r,y,i)=>{
    const a=i*Math.PI*2/segments;
    return [+(r*Math.sin(a)).toFixed(4),+y.toFixed(4),+(r*Math.cos(a)).toFixed(4)];
  };
  for(let i=0;i<segments;i++){
    const next=(i+1)%segments;
    const ob0=ringPt(outerR,yBottom,i),ob1=ringPt(outerR,yBottom,next);
    const ot0=ringPt(outerR,yTop,i),ot1=ringPt(outerR,yTop,next);
    const ib0=ringPt(innerR,yBottom,i),ib1=ringPt(innerR,yBottom,next);
    const it0=ringPt(innerR,yTop,i),it1=ringPt(innerR,yTop,next);
    lines.push([ot0,ot1],[ob0,ob1]);
    faces.push(
      [ob0,ob1,ot1],[ob0,ot1,ot0],
      [ib0,it1,ib1],[ib0,it0,it1],
      [ot0,ot1,it1],[ot0,it1,it0],
      [ob0,ib1,ob1],[ob0,ib0,ib1],
    );
  }
  // A slight lift keeps the direction legible even in front and side views.
  const tip=[0,yTop+.055,-.27],left=[-.086,yTop,-.072],right=[.086,yTop,-.072];
  const middle=[0,yTop,-.1],core=[0,yMid,0];
  lines.push([tip,left],[tip,right],[left,middle],[middle,right],[[-.19,yMid,0],[.19,yMid,0]]);
  coneFaces.push([tip,left,middle],[tip,middle,right]);
  faces.push(...coneFaces);
  return {lines,faces,coneFaces,core};
}

const glyph=buildListenerGlyph();
export const listenerLines=glyph.lines;
export const listenerFaces=glyph.faces;
export const listenerConeFaces=glyph.coneFaces;
export const listenerCore=glyph.core;
