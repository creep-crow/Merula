// Bounded in-page edge://media-internals cache and pre-extracted token selectors.
export const DEFAULT_MAX_IDLE_COMPONENTS = 256;
export const DIAGNOSTIC_BINDING_NAME = '__nspIdentityPush';

export function buildDiagnosticHookScript(
  maxIdle = DEFAULT_MAX_IDLE_COMPONENTS,
  bindingName = DIAGNOSTIC_BINDING_NAME,
) {
  const cap = Number.isInteger(maxIdle) && maxIdle > 0 ? maxIdle : DEFAULT_MAX_IDLE_COMPONENTS;
  const binding = typeof bindingName === 'string' && bindingName ? bindingName : DIAGNOSTIC_BINDING_NAME;
  return `(()=>{const BINDING=${JSON.stringify(binding)};if(!window.__nspIdentityCache){const MAX_IDLE=${cap};const CTRL_RE=/controller_id=([A-F0-9]{32})/;const WAOS_RE=/WAOS\\[id=([A-F0-9]{32})\\]/g;const started=new Map();const idle=new Map();let lastPushedVersion=-1;const cache={version:0,maxIdle:MAX_IDLE,started,idle,read(sinceVersion){if(sinceVersion===cache.version)return {unchanged:true,version:cache.version};const components=[];for(const e of started.values()){if(e.component_type===1){components.push({component_type:1,render_process_id:e.render_process_id,controllerId:e.controllerId});}else{components.push({component_type:2,waos:e.waos.slice()});}}return {unchanged:false,version:cache.version,components};},push(force=false){if(!force&&lastPushedVersion===cache.version)return false;const fn=window[BINDING];if(typeof fn!=='function')return false;lastPushedVersion=cache.version;try{fn(JSON.stringify(cache.read(-1)));return true;}catch{return false;}}};window.__nspIdentityCache=cache;const old=media.updateAudioComponent;media.updateAudioComponent=function(c){if(c&&(c.component_type===1||c.component_type===2)){const key=c.component_type+':'+c.owner_id+':'+c.component_id;if(c.status==='closed'){const hadStarted=started.delete(key);idle.delete(key);if(hadStarted){cache.version++;cache.push();}}else{const wasStarted=started.has(key);let entry=wasStarted?started.get(key):idle.get(key);let projectionChanged=false;if(!entry){entry=c.component_type===1?{component_type:1,render_process_id:c.render_process_id,status:c.status,controllerId:null}:{component_type:2,status:c.status,waos:[]};}else{if(c.component_type===1&&c.render_process_id!==undefined&&c.render_process_id!==entry.render_process_id){entry.render_process_id=c.render_process_id;if(wasStarted)projectionChanged=true;}if(c.status!==undefined)entry.status=c.status;}const log=c.audio_log;if(log&&typeof log==='object'){const vals=Object.values(log);if(entry.component_type===1){if(!entry.controllerId){for(let i=0;i<vals.length;i++){const v=vals[i];if(typeof v!=='string')continue;const m=CTRL_RE.exec(v);if(m){entry.controllerId=m[1];if(wasStarted)projectionChanged=true;break;}}}}else{for(let i=0;i<vals.length;i++){const v=vals[i];if(typeof v!=='string')continue;WAOS_RE.lastIndex=0;let m;while((m=WAOS_RE.exec(v))!==null){if(!entry.waos.includes(m[1])){entry.waos.push(m[1]);if(wasStarted)projectionChanged=true;}}}}}if(entry.status==='started'){if(!wasStarted){idle.delete(key);started.set(key,entry);projectionChanged=true;}}else{if(wasStarted){started.delete(key);projectionChanged=true;}idle.delete(key);idle.set(key,entry);while(idle.size>MAX_IDLE){idle.delete(idle.keys().next().value);}}if(projectionChanged){cache.version++;cache.push();}}}return old.call(this,c);};chrome.send('getEverything');cache.push();return true;}chrome.send('getEverything');window.__nspIdentityCache.push(true);return true;})()`;
}

export function buildDiagnosticPollScript(lastVersion) {
  const version = Number.isInteger(lastVersion) ? lastVersion : -1;
  return `window.__nspIdentityCache ? window.__nspIdentityCache.read(${version}) : null`;
}

export function selectLogicalOwners(components, byProcess, retiredControllers) {
  const map = new Map();
  if (!components) return map;
  for (const c of components) {
    if (c.component_type !== 1 || !c.controllerId) continue;
    const candidates = byProcess.get(c.render_process_id);
    if (candidates?.size !== 1) continue;
    const owner = [...candidates.values()][0];
    if (!retiredControllers.has(c.controllerId) || retiredControllers.get(c.controllerId) === owner.documentId) {
      map.set(c.controllerId, owner);
    }
  }
  return map;
}

export function selectPhysicalStreams(components) {
  const ids = new Set();
  for (const c of components || []) {
    if (c.component_type !== 2 || !Array.isArray(c.waos)) continue;
    for (const id of c.waos) ids.add(id);
  }
  return [...ids].sort();
}

export function selectAudioRenderers(components) {
  const renderers = [];
  for (const c of components || []) {
    if (c.component_type === 1) renderers.push(c.render_process_id);
  }
  return renderers;
}
