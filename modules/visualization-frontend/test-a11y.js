import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import vm from 'node:vm';
import {visuallyHideLabel,syncToggleButton,syncToggleGroup,ensureStatusRegion,announceStatus,addDescribedBy,removeDescribedBy} from './a11y.js';

// Mock-DOM element without classList (mirrors test-configuration-page.js).
class MockElement {
  constructor(tag='div'){
    this.tag=tag;
    this.children=[];
    this.hidden=false;
    this.attrs={};
    this.textContent='';
  }
  append(...children){this.children.push(...children);}
  setAttribute(key,value){this.attrs[key]=value;}
  querySelector(selector){
    for(const child of this.children){
      if(child.tag===selector)return child;
      const nested=child.querySelector(selector);
      if(nested)return nested;
    }
    return null;
  }
}

// Browser-like element with classList.
class ClassListElement {
  constructor(){
    this.hidden=false;
    this.attrs={};
    this.textContent='';
    this._classes=new Set();
    this.classList={
      add:token=>this._classes.add(token),
      toggle:(token,force)=>{
        const next=force===undefined?!this._classes.has(token):Boolean(force);
        if(next)this._classes.add(token);
        else this._classes.delete(token);
        return next;
      },
      contains:token=>this._classes.has(token),
    };
  }
  setAttribute(key,value){this.attrs[key]=value;}
}

// 1. visuallyHideLabel works on mock DOM without classList and clears hidden.
const cell=new MockElement('td');
const span=new MockElement('span');
span.hidden=true;
cell.append(span);
assert.equal(visuallyHideLabel(cell),span);
assert.equal(span.hidden,false);
assert.equal(span.className,'sr-only');
visuallyHideLabel(cell);
assert.equal(span.className,'sr-only');

// 2. visuallyHideLabel works on classList elements.
const realSpan=new ClassListElement();
realSpan.hidden=true;
visuallyHideLabel(realSpan);
assert.equal(realSpan.hidden,false);
assert.equal(realSpan.classList.contains('sr-only'),true);

// 3. syncToggleButton and syncToggleGroup work on both mock DOM and classList DOM.
const mockA=new MockElement('button');
const mockB=new MockElement('button');
syncToggleGroup([mockA,mockB],button=>button===mockA,'active');
assert.equal(mockA.className,'active');
assert.equal(mockA.attrs['aria-pressed'],'true');
assert.equal(mockB.className,'');
assert.equal(mockB.attrs['aria-pressed'],'false');

syncToggleGroup([mockA,mockB],mockB,'active');
assert.equal(mockA.className,'');
assert.equal(mockA.attrs['aria-pressed'],'false');
assert.equal(mockB.className,'active');
assert.equal(mockB.attrs['aria-pressed'],'true');

const mockAuto=new MockElement('button');
const mock15=new MockElement('button');
const mock24=new MockElement('button');
mockAuto.dataset={eqScale:'auto'};
mock15.dataset={eqScale:'15'};
mock24.dataset={eqScale:'24'};
syncToggleGroup([mockAuto,mock15,mock24],button=>button.dataset.eqScale==='auto');
assert.equal(mockAuto.attrs['aria-pressed'],'true');
assert.equal(mock15.attrs['aria-pressed'],'false');
assert.equal(mock24.attrs['aria-pressed'],'false');
syncToggleGroup([mockAuto,mock15,mock24],button=>button.dataset.eqScale==='15');
assert.equal(mockAuto.attrs['aria-pressed'],'false');
assert.equal(mock15.attrs['aria-pressed'],'true');
assert.equal(mock24.attrs['aria-pressed'],'false');

const realBtn=new ClassListElement();
syncToggleButton(realBtn,true,'selected');
assert.equal(realBtn.classList.contains('selected'),true);
assert.equal(realBtn.attrs['aria-pressed'],'true');
syncToggleButton(realBtn,false,'selected');
assert.equal(realBtn.classList.contains('selected'),false);
assert.equal(realBtn.attrs['aria-pressed'],'false');

// 4. ensureStatusRegion and announceStatus apply role="status", aria-live="polite", and synchronous translation.
const statusEl=new MockElement('div');
ensureStatusRegion(statusEl);
assert.equal(statusEl.attrs.role,'status');
assert.equal(statusEl.attrs['aria-live'],'polite');

const announced=announceStatus(statusEl,'app.pausedBadge');
assert.equal(announced,'View paused · Data reception continues');
assert.equal(statusEl.textContent,'View paused · Data reception continues');

assert.equal(announceStatus(statusEl,''),'');
assert.equal(statusEl.textContent,'');

// 4b. addDescribedBy and removeDescribedBy preserve helper tokens on mock DOM and browser-like DOM.
const mockInput=new MockElement('input');
mockInput.setAttribute('aria-describedby','helperHint');
removeDescribedBy(mockInput,'err-gain');
assert.equal(mockInput.attrs['aria-describedby'],'helperHint','removing absent token preserves existing helper ID');
addDescribedBy(mockInput,'err-gain');
assert.equal(mockInput.attrs['aria-describedby'],'helperHint err-gain');
addDescribedBy(mockInput,'err-gain');
assert.equal(mockInput.attrs['aria-describedby'],'helperHint err-gain','duplicate token is not appended');
removeDescribedBy(mockInput,'err-gain');
assert.equal(mockInput.attrs['aria-describedby'],'helperHint','removing error token preserves helper ID');
removeDescribedBy(mockInput,'helperHint');
assert.equal(mockInput.attrs['aria-describedby'],undefined,'removing last token deletes aria-describedby');

const browserAttrs=new Map([['aria-describedby','noteA noteB']]);
const browserInput={
  getAttribute:k=>browserAttrs.has(k)?browserAttrs.get(k):null,
  setAttribute:(k,v)=>browserAttrs.set(k,String(v)),
  removeAttribute:k=>browserAttrs.delete(k),
};
addDescribedBy(browserInput,'err-path');
assert.equal(browserInput.getAttribute('aria-describedby'),'noteA noteB err-path');
removeDescribedBy(browserInput,'err-path');
assert.equal(browserInput.getAttribute('aria-describedby'),'noteA noteB');
removeDescribedBy(browserInput,'noteA');
removeDescribedBy(browserInput,'noteB');
assert.equal(browserInput.getAttribute('aria-describedby'),null,'browser element deletes aria-describedby when empty');

// 5. Static HTML & CSS contract checks.
const indexHtml=readFileSync(new URL('./index.html',import.meta.url),'utf8');
const configHtml=readFileSync(new URL('./configuration.html',import.meta.url),'utf8');
const styleCss=readFileSync(new URL('./style.css',import.meta.url),'utf8');
const configCss=readFileSync(new URL('./configuration.css',import.meta.url),'utf8');
const wizardCss=readFileSync(new URL('./sofa-wizard.css',import.meta.url),'utf8');

function extractMediaBlock(css,header){
  const start=css.indexOf(header);
  if(start===-1)return null;
  const open=css.indexOf('{',start);
  if(open===-1)return null;
  let depth=0;
  for(let i=open;i<css.length;i+=1){
    if(css[i]==='{')depth+=1;
    else if(css[i]==='}'){
      depth-=1;
      if(depth===0)return css.slice(open+1,i);
    }
  }
  return null;
}

assert.match(styleCss,/\.sr-only\s*\{[^}]*clip-path:\s*inset\(50%\)/,'labels remain in the accessibility tree');
assert.doesNotMatch(configCss,/outline\s*:\s*(?:none|0(?:\b|px))/i,'configuration commands must not suppress keyboard focus');
assert.match(wizardCss,/:focus-visible[^{}]*\{[^}]*outline:\s*2px solid var\(--accent\)/,'SOFA wizard commands expose keyboard focus');
assert.doesNotMatch(wizardCss,/transition\s*:\s*all/i,'SOFA wizard avoids broad transitions');
assert.match(styleCss,/:focus-visible[^{}]*\{[^}]*outline:\s*2px solid var\(--focus-color,\s*var\(--accent\)\)[^}]*outline-offset:\s*-3px/,'shared commands have a contrasting inset outline');
assert.match(styleCss,/:where\(canvas,\s*\.eq-graph-svg\):focus-visible\s*\{[^}]*outline:\s*1\.5px solid var\(--accent\)[^}]*outline-offset:\s*-4px/,'the analyzer and canvas have inset focus frames');
assert.match(styleCss,/input\[type="range"\]:focus-visible::-(?:webkit-slider-thumb|moz-range-thumb)\s*\{[^}]*outline:\s*2px solid var\(--accent\)/,'the replay thumb has its own focus ring');
const numericCss=readFileSync(new URL('./numeric.css',import.meta.url),'utf8');
assert.match(numericCss,/input\[data-scrub\][^{]*:focus-visible[^{]*\{[^}]*--numeric-tint:\s*color-mix\([^)]*\)\s*12%/,'direct numeric controls retain the focused material');
const configForcedColors=extractMediaBlock(configCss,'@media (forced-colors: active)');
assert.ok(configForcedColors,'configuration.css defines a forced-colors contract');
assert.match(configForcedColors,/\.configuration :focus-visible,\s*\.configuration \[aria-invalid="true"\]:focus-visible\s*\{[^}]*outline:\s*2px solid Highlight[^}]*outline-offset:\s*-2px/,'valid and invalid controls share the Highlight outline');
assert.ok(configForcedColors.indexOf('.configuration :focus-visible,')>configForcedColors.indexOf('.configuration [aria-invalid="true"] {'),'focus wins over the older error outline');
for(const html of [indexHtml,configHtml]){
  assert.match(html,/id="themeToggle"[^>]+aria-pressed="false"/,'both pages expose the theme state');
  assert.match(html,/id="shellMenu"[^>]+aria-expanded="false" aria-controls="shellActions"/,'collapsed tool menu has an accessible trigger');
  assert.match(html,/class="merula-topbar"/);
  assert.match(html,/href="style.css"/);
  assert.doesNotMatch(html,/[↺Ⅱ⛶▸↗▶]/,'operations use vector icons');
  const ids=[...html.matchAll(/\bid="([^"]+)"/g)].map(m=>m[1]);
  assert.equal(new Set(ids).size,ids.length,'all DOM ids are unique');
  for(const [,targets] of html.matchAll(/(?:aria-controls|aria-labelledby|aria-describedby|for)="([^"]+)"/g)){
    for(const id of targets.split(' '))assert.ok(ids.includes(id),'all label and control targets exist: '+id);
  }
}
assert.match(indexHtml,/id="connection"[^>]+hidden inert/,'the closed source drawer is inert');
assert.match(configHtml,/<dialog id="confirmAction"[^>]*aria-describedby="confirmText"/,'unsaved changes use an accessible confirmation dialog');
assert.ok(!indexHtml.includes('aria-label="Merula 首页"'),'.brand link omits mismatched aria-label');
assert.ok(indexHtml.includes('data-mode="navigation" aria-pressed="true"'),'navigation mode button has initial aria-pressed="true"');
assert.ok(indexHtml.includes('data-mode="spectrum" aria-pressed="false"'),'spectrum mode button has initial aria-pressed="false"');
assert.ok(indexHtml.includes('data-window="0" class="active" aria-pressed="true"'),'live window button has initial aria-pressed="true"');
assert.ok(indexHtml.includes('data-window="600" aria-pressed="false"'),'10m window button has initial aria-pressed="false"');
assert.ok(indexHtml.includes('data-window="3600" aria-pressed="false"'),'1h window button has initial aria-pressed="false"');
assert.ok(indexHtml.includes('<div id="pausedBadge" role="status" aria-live="polite"></div>'),'#pausedBadge is a persistent polite live region');
assert.ok(configHtml.includes('<span id="dirtyState" role="status" aria-live="polite"></span>'),'#dirtyState is a persistent polite live region');
const presetSelectTag=configHtml.match(/<select\b[^>]*\bid="presetSelect"[^>]*>/);
assert.ok(presetSelectTag,'configuration.html defines #presetSelect');
assert.doesNotMatch(presetSelectTag[0],/\baria-label=/,'#presetSelect omits overriding aria-label so <label for="presetSelect"> names it');
assert.ok(!configHtml.includes('config.preset.selectAria'),'configuration.html omits unused config.preset.selectAria');
const savePresetAsTag=configHtml.match(/<button\b[^>]*\bid="savePresetAs"[^>]*>/);
assert.ok(savePresetAsTag,'configuration.html defines #savePresetAs');
assert.ok(savePresetAsTag[0].includes('aria-expanded="false"'),'#savePresetAs declares initial aria-expanded="false"');
assert.ok(savePresetAsTag[0].includes('aria-controls="savePresetInline"'),'#savePresetAs declares aria-controls="savePresetInline"');
assert.match(configHtml,/<a\b[^>]*href="licenses\.html"[^>]*data-i18n="app\.footer\.licenses"/,'configuration.html links to licenses.html with localized key');
assert.match(configCss,/\.config-footer a\s*\{[^}]*display:\s*inline-flex[^}]*align-items:\s*center[^}]*min-height:\s*44px[^}]*padding-inline:\s*4px/,'configuration footer links meet 44px minimum touch target height');

// 6. Theme toggle label ownership in shell.js and HTML pages.
for(const html of [indexHtml,configHtml]){
  const themeTag=html.match(/<button\b[^>]*\bid="themeToggle"[^>]*>/);
  assert.ok(themeTag,'page defines #themeToggle');
  assert.doesNotMatch(themeTag[0],/\bdata-i18n-attr=/,'#themeToggle omits static data-i18n-attr so shell.js owns label state');
  assert.ok(!html.includes('data-i18n="common.theme"'),'menu-label omits static data-i18n="common.theme"');
}

const shellJs=readFileSync(new URL('./shell.js',import.meta.url),'utf8');
function runShellThemeScenario({lang,savedTheme}){
  const docListeners=new Map();
  const winListeners=new Map();
  const buttonListeners=new Map();
  const storage=new Map(savedTheme?[['merula.theme',savedTheme]]:[]);
  const root=new ClassListElement();
  root.lang=lang;
  root.dataset={};
  const menuLabel={textContent:''};
  const themeButton=new ClassListElement();
  themeButton.querySelector=selector=>selector==='.menu-label'?menuLabel:null;
  themeButton.addEventListener=(type,fn)=>buttonListeners.set(type,fn);
  const ctx={
    document:{
      documentElement:root,
      getElementById:id=>id==='themeToggle'?themeButton:null,
      addEventListener:(type,fn)=>docListeners.set(type,fn),
    },
    window:{addEventListener:(type,fn)=>winListeners.set(type,fn)},
    localStorage:{
      getItem:k=>storage.has(k)?storage.get(k):null,
      setItem:(k,v)=>storage.set(k,String(v)),
    },
    matchMedia:()=>({matches:false,addEventListener(){}}),
    setTimeout:()=>1,
    clearTimeout(){},
  };
  vm.runInNewContext(shellJs,ctx);
  docListeners.get('DOMContentLoaded')?.();
  return {
    root,
    themeButton,
    menuLabel,
    click:()=>buttonListeners.get('click')?.(),
    syncStorage:(nextTheme,eventKey='merula.theme')=>{
      if(nextTheme==null)storage.delete('merula.theme');
      else storage.set('merula.theme',nextTheme);
      winListeners.get('storage')?.({key:eventKey});
    },
  };
}

function spokenToggleTheme(ariaLabel,ariaPressed){
  const pressed=ariaPressed==='true';
  if(ariaLabel==='Light theme'||ariaLabel==='浅色主题')return pressed?'light':'dark';
  if(ariaLabel==='Dark theme'||ariaLabel==='深色主题')return pressed?'dark':'light';
  return 'unknown';
}

function assertSpokenTheme(scenario,{lang,activeTheme}){
  const expectedLabel=lang.startsWith('zh')?'浅色主题':'Light theme';
  const expectedPressed=activeTheme==='light';
  assert.equal(scenario.root.dataset.theme,activeTheme);
  assert.equal(scenario.themeButton.attrs['aria-label'],expectedLabel);
  assert.equal(scenario.themeButton.attrs.title,expectedLabel);
  assert.equal(scenario.menuLabel.textContent,expectedLabel);
  assert.equal(scenario.themeButton.attrs['aria-pressed'],String(expectedPressed));
  assert.equal(
    spokenToggleTheme(scenario.themeButton.attrs['aria-label'],scenario.themeButton.attrs['aria-pressed']),
    activeTheme,
    `spoken toggle meaning ("${scenario.themeButton.attrs['aria-label']}", aria-pressed=${scenario.themeButton.attrs['aria-pressed']}) must announce ${activeTheme} theme`,
  );
}

for(const lang of ['en','zh-CN']){
  const fromDark=runShellThemeScenario({lang,savedTheme:'dark'});
  assertSpokenTheme(fromDark,{lang,activeTheme:'dark'});
  fromDark.click();
  assertSpokenTheme(fromDark,{lang,activeTheme:'light'});
  fromDark.click();
  assertSpokenTheme(fromDark,{lang,activeTheme:'dark'});
  fromDark.syncStorage('light');
  assertSpokenTheme(fromDark,{lang,activeTheme:'light'});
  fromDark.syncStorage('dark',null);
  assertSpokenTheme(fromDark,{lang,activeTheme:'dark'});

  const fromLight=runShellThemeScenario({lang,savedTheme:'light'});
  assertSpokenTheme(fromLight,{lang,activeTheme:'light'});
  fromLight.click();
  assertSpokenTheme(fromLight,{lang,activeTheme:'dark'});
  fromLight.syncStorage('light');
  assertSpokenTheme(fromLight,{lang,activeTheme:'light'});
}

// 7. licenses.html same-origin referrer Back link and removal of static theme override.
const licensesHtml=readFileSync(new URL('./licenses.html',import.meta.url),'utf8');
const licensesScriptMatch=licensesHtml.match(/<script>([\s\S]*?)<\/script>/);
assert.ok(licensesScriptMatch,'licenses.html contains inline localization/referrer script');
assert.ok(!licensesScriptMatch[1].includes("getElementById('themeToggle')"),'licenses.html leaves #themeToggle labels to shell.js');

function runLicensesScript({referrer,origin='http://127.0.0.1:8867',pathname='/licenses.html',lang='en'}){
  const backLink={href:'./',setAttribute(k,v){if(k==='href')this.href=v;}};
  const ctx={
    URL,
    document:{
      documentElement:{lang},
      title:'',
      referrer,
      querySelector:sel=>sel==='.merula-topbar a.config-link'?backLink:null,
      querySelectorAll:()=>[],
    },
    window:{location:{origin,pathname}},
  };
  vm.runInNewContext(licensesScriptMatch[1],ctx);
  return backLink.href;
}

assert.equal(runLicensesScript({referrer:'http://127.0.0.1:8867/configuration.html#dsp'}),'/configuration.html#dsp');
assert.equal(runLicensesScript({referrer:'http://127.0.0.1:8867/?mode=spectrum'}),'/?mode=spectrum');
assert.equal(runLicensesScript({referrer:''}),'./');
assert.equal(runLicensesScript({referrer:'https://example.com/configuration.html'}),'./');
assert.equal(runLicensesScript({referrer:'not a valid url'}),'./');
assert.equal(runLicensesScript({referrer:'http://127.0.0.1:8867/licenses.html?ref=1'}),'./');
assert.equal(runLicensesScript({referrer:'file:///tmp/configuration.html',origin:'null',pathname:'/tmp/licenses.html'}),'./');

console.log('PASS shared a11y helpers, mock-DOM compatibility, toggle synchronization, live status translation, theme labels, licenses referrer, and HTML/CSS contracts');
