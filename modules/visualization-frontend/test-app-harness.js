import {readFileSync} from 'node:fs';
import {getLanguage,setLanguage} from './i18n.js';

const schemaJson=JSON.parse(readFileSync(new URL('../../contracts/visualization/v0/schema.json',import.meta.url),'utf8'));
const silenceJson=JSON.parse(readFileSync(new URL('../../contracts/visualization/v0/fixtures/silence.json',import.meta.url),'utf8'));
const layout714Json=JSON.parse(readFileSync(new URL('../../contracts/visualization/v0/fixtures/layout.json',import.meta.url),'utf8'));

export class MockClassList {
  constructor(){this.set=new Set();}
  add(...names){for(const n of names)this.set.add(n);}
  remove(...names){for(const n of names)this.set.delete(n);}
  toggle(name,force){
    if(force===undefined){
      if(this.set.has(name)){this.set.delete(name);return false;}
      this.set.add(name);return true;
    }
    if(force)this.set.add(name);else this.set.delete(name);
    return Boolean(force);
  }
  contains(name){return this.set.has(name);}
}

export class MockElement {
  constructor(tag='div',id=''){
    this.tagName=tag.toUpperCase();
    this.id=id;
    this.className='';
    this.classList=new MockClassList();
    this.dataset={};
    this.style={};
    this.attrs={};
    this.children=[];
    this.listeners={};
    this.textContent='';
    this.title='';
    this.value='';
    this.hidden=false;
    this.checked=false;
    this.open=false;
    this.focused=false;
    this.selected=false;
    this.clientWidth=800;
    this.clientHeight=600;
    this.width=800;
    this.height=600;
    this._gl=null;
  }
  append(...nodes){for(const n of nodes)this.children.push(n);}
  replaceChildren(...nodes){this.children=[...nodes];}
  setAttribute(k,v){this.attrs[k]=String(v);}
  getAttribute(k){return this.attrs[k]??null;}
  addEventListener(type,fn){(this.listeners[type]??=[]).push(fn);}
  dispatch(type,event={}){
    const ev={target:this,preventDefault(){},...event};
    const handler=this[`on${type}`];
    if(typeof handler==='function')handler(ev);
    for(const fn of this.listeners[type]??[])fn(ev);
  }
  click(){this.dispatch('click');}
  focus(){this.focused=true;}
  select(){this.selected=true;}
  getBoundingClientRect(){return {left:0,top:0,width:this.clientWidth,height:this.clientHeight};}
  setPointerCapture(){}
  getContext(type){return type==='webgl2'?this._gl:null;}
  querySelector(selector){
    if(selector.startsWith('.')){
      const cls=selector.slice(1);
      const find=node=>{
        for(const child of node.children??[]){
          if(typeof child==='object'&&child){
            const classes=(child.className||'').split(/\s+/).filter(Boolean);
            if(classes.includes(cls)||child.classList?.contains(cls))return child;
            const nested=find(child);
            if(nested)return nested;
          }
        }
        return null;
      };
      const found=find(this);
      if(found)return found;
    }
    if(selector==='.meter-fill')return this._meterFill??(this._meterFill=new MockElement('div'));
    if(selector==='.value')return this._valueNode??(this._valueNode=new MockElement('div'));
    return null;
  }
  querySelectorAll(){return [];}
}

export async function flushMicrotasks(turns=10){
  for(let i=0;i<turns;i++)await new Promise(resolve=>setImmediate(resolve));
}

class DefaultMockWebSocket {
  static CONNECTING=0;
  static OPEN=1;
  static CLOSING=2;
  static CLOSED=3;
  constructor(){this.readyState=DefaultMockWebSocket.CONNECTING;}
  close(){this.readyState=DefaultMockWebSocket.CLOSED;}
}

let sessionCounter=0;

export async function runAppHarness({
  search='',
  hash='',
  locale='zh',
  fetchHandler=async()=>({ok:false,status:404,json:async()=>({})}),
  WebSocket:WebSocketImpl=DefaultMockWebSocket,
  requestAnimationFrame:rafImpl=()=>0,
  devicePixelRatio=1,
  flushTurns=10,
  beforeImport=null,
  afterCleanup=null,
}={}){
  const previousLanguage=getLanguage();
  setLanguage(locale);

  const elements=new Map();
  const getEl=id=>{
    if(!elements.has(id))elements.set(id,new MockElement('div',id));
    return elements.get(id);
  };

  // Seed initial HTML defaults matching index.html.
  getEl('endpoint').value='ws://127.0.0.1:8866/v1/telemetry';
  getEl('connection').hidden=true;
  getEl('navigationControls').hidden=true;
  getEl('loadReplay').hidden=true;
  getEl('replayBar').hidden=true;
  getEl('spatialConflictBanner').hidden=true;
  getEl('spatialConflictFeedback').hidden=true;
  getEl('signalPath').hidden=true;
  getEl('signalPathDiagnostics').open=false;
  getEl('connect').textContent='连接';

  const sourceTag=new MockElement('div');
  const liveDot=new MockElement('span');
  const scenePanel=new MockElement('div');
  const modeButtons=['navigation','spectrum'].map(mode=>{const b=new MockElement('button');b.dataset.mode=mode;return b;});
  const viewButtons=['oblique','front','top','left'].map(v=>{const b=new MockElement('button');b.dataset.view=v;return b;});
  const windowButtons=[0,600,3600].map(w=>{const b=new MockElement('button');b.dataset.window=String(w);return b;});

  const storage=new Map();
  const prior={
    document:globalThis.document,
    window:globalThis.window,
    location:globalThis.location,
    localStorage:globalThis.localStorage,
    matchMedia:globalThis.matchMedia,
    requestAnimationFrame:globalThis.requestAnimationFrame,
    devicePixelRatio:globalThis.devicePixelRatio,
    WebSocket:globalThis.WebSocket,
    fetch:globalThis.fetch,
    setTimeout:globalThis.setTimeout,
    clearTimeout:globalThis.clearTimeout,
    setInterval:globalThis.setInterval,
    clearInterval:globalThis.clearInterval,
    Element:globalThis.Element,
  };

  let nextTimerId=1;
  globalThis.Element=MockElement;
  globalThis.devicePixelRatio=devicePixelRatio;
  globalThis.location={search,hash};
  globalThis.localStorage={
    getItem:k=>storage.has(k)?storage.get(k):null,
    setItem:(k,v)=>{storage.set(k,String(v));},
  };
  globalThis.matchMedia=()=>({matches:false});
  globalThis.requestAnimationFrame=rafImpl;
  globalThis.window={addEventListener(){}};
  globalThis.document={
    hidden:false,
    fullscreenElement:null,
    documentElement:{lang:locale==='zh'?'zh-CN':'en',dataset:{}},
    getElementById:getEl,
    createElement:tag=>new MockElement(tag),
    createTextNode:text=>({nodeValue:String(text)}),
    addEventListener(){},
    querySelector(selector){
      if(selector==='.source-tag')return sourceTag;
      if(selector==='.live-dot')return liveDot;
      if(selector==='.scene-panel')return scenePanel;
      const m=selector.match(/^\[data-channel="([^"]+)"\]$/);
      if(m)return getEl('channels').children.find(ch=>ch?.dataset?.channel===m[1])??getEl(`channel:${m[1]}`);
      return null;
    },
    querySelectorAll(selector){
      if(selector==='[data-mode]')return modeButtons;
      if(selector==='[data-view]')return viewButtons;
      if(selector==='[data-window]')return windowButtons;
      return [];
    },
  };
  globalThis.WebSocket=WebSocketImpl;
  globalThis.setTimeout=()=>nextTimerId++;
  globalThis.clearTimeout=()=>{};
  globalThis.setInterval=()=>nextTimerId++;
  globalThis.clearInterval=()=>{};
  globalThis.fetch=async(input,init={})=>{
    const url=String(input);
    const method=(init.method||'GET').toUpperCase();
    if(url==='/contracts/visualization/v0/schema.json')return {ok:true,status:200,json:async()=>structuredClone(schemaJson)};
    if(url==='/contracts/visualization/v0/fixtures/silence.json')return {ok:true,status:200,json:async()=>structuredClone(silenceJson)};
    if(url==='/contracts/visualization/v0/fixtures/layout.json')return {ok:true,status:200,json:async()=>structuredClone(layout714Json)};
    return fetchHandler(url,method,init);
  };

  let cleanedUp=false;
  const cleanup=()=>{
    if(cleanedUp)return;
    cleanedUp=true;
    try{
      setLanguage(previousLanguage);
      for(const [k,v] of Object.entries(prior))globalThis[k]=v;
    }finally{
      afterCleanup?.();
    }
  };

  const context={
    getEl,
    elements,
    sourceTag,
    liveDot,
    scenePanel,
    modeButtons,
    viewButtons,
    windowButtons,
    storage,
    cleanup,
  };

  try{
    if(beforeImport)await beforeImport(context);
    await import(new URL('./app.js',import.meta.url).href+`?test=${++sessionCounter}-${Date.now()}`);
    await flushMicrotasks(flushTurns);
  }catch(err){
    cleanup();
    throw err;
  }

  return context;
}
