import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {SofaLibraryClient, isLibraryEntryAccepted, libraryEntryRoleLabel, libraryEntryStatusLabel, normalizeImportEntry, normalizeLibraryEntryRole, summarizeScanResults} from './sofa-library.js';
import {SofaLibraryPanel, isLibraryRoleApplicableForMode} from './sofa-library-panel.js';
import {getLanguage, setLanguage} from './i18n.js';

assert.deepEqual(normalizeImportEntry('C:/耳机/test.sofa'), {path: 'C:/耳机/test.sofa', kind: 'file'});
assert.deepEqual(normalizeImportEntry({path: 'C:/rooms', directory: true}), {path: 'C:/rooms', kind: 'directory', size: undefined});
assert.deepEqual(summarizeScanResults({results: [{path: 'a.sofa', status: 'ok'}, {path: 'b.sofa', status: 'corrupt'}]}), [
  {path: 'a.sofa', status: 'ok', duplicate: false, corrupt: false, escaped: false, room: false, reference: null, error: null},
  {path: 'b.sofa', status: 'corrupt', duplicate: false, corrupt: true, escaped: false, room: false, reference: null, error: null},
]);

const requests = [];
const client = new SofaLibraryClient({
  token: 'test-token',
  fetchImpl: async (url, options) => {
    requests.push({url, options});
    return {ok: true, status: 200, json: async () => ({scanId: 'scan-1', status: 'complete', results: [], summary: {}, library: {}})};
  },
});
const result = await client.scan(['C:/rooms'], {mode: 'directory', root: 'C:/'});
assert.equal(result.scanId, 'scan-1');
assert.deepEqual(JSON.parse(requests[0].options.body), {mode: 'directory', inputs: ['C:/rooms'], root: 'C:/'});
assert.equal(requests[0].options.headers['X-NSP-Token'], 'test-token');
assert.equal(client.activeScans.has('scan-1'), true);
console.log('SOFA library client contract tests passed');

const calls = [];
const audioBytes = new Uint8Array([82, 73, 70, 70]).buffer;
const extendedClient = new SofaLibraryClient({
  base: '/api/web/binaural',
  fetchImpl: async (url, options) => {
    calls.push({url, options});
    if (url.endsWith('/selection/audition-audio')) return {ok: true, status: 200, arrayBuffer: async () => audioBytes};
    return {ok: true, status: 200, json: async () => ({ok: true, library: {id: 'lib-1'}, active: true, previewId: 'preview-1', firFile: 'personal.wav', digest: 'a'.repeat(64)})};
  },
});
assert.equal((await extendedClient.get('lib/1')).library.id, 'lib-1');
assert.deepEqual(new Uint8Array(await extendedClient.auditionAudio({sofaPath: 'head.sofa', mode: 'timbre'})), new Uint8Array(audioBytes));
await extendedClient.previewProfile({action: 'preview', previewId: 'preview-1', sofaPath: 'head.sofa'});
await extendedClient.restorePreview('preview-1');
const compiled = await extendedClient.compilePersonalL1({sensitivity: 'nominal', leftFiles: ['left.wav'], rightFiles: ['right.wav']});
assert.equal(compiled.digest.length, 64);
assert.deepEqual(JSON.parse(calls[1].options.body), {sofaPath: 'head.sofa', mode: 'timbre'});
assert.deepEqual(JSON.parse(calls[2].options.body), {action: 'preview', previewId: 'preview-1', sofaPath: 'head.sofa'});
assert.equal(calls[2].options.keepalive, undefined);
assert.deepEqual(JSON.parse(calls[3].options.body), {action: 'restore', previewId: 'preview-1'});
assert.equal(calls[3].options.keepalive, true);
assert.deepEqual(JSON.parse(calls[4].options.body), {sensitivity: 'nominal', leftFiles: ['left.wav'], rightFiles: ['right.wav']});
let typedError;
const failingClient = new SofaLibraryClient({fetchImpl: async () => ({ok: false, status: 409, json: async () => ({error: 'StalePreviewSession'})})});
try { await failingClient.auditionAudio({sofaPath: null, mode: 'localization'}); } catch (error) { typedError = error; }
assert.equal(typedError?.code, 'StalePreviewSession');
console.log('SOFA extended client methods and typed errors passed');

let rotatingToken = 'expired-token';
let authRefreshes = 0;
const authRequests = [];
const authorizedClient = new SofaLibraryClient({
  getToken: () => rotatingToken,
  onUnauthorized: async () => { authRefreshes += 1; rotatingToken = 'fresh-token'; },
  fetchImpl: async (_url, options) => {
    authRequests.push(options);
    if (authRequests.length === 1) return {ok: false, status: 403, json: async () => ({error: 'WriteAuthorizationRequired'})};
    return {ok: true, status: 200, json: async () => ({ok: true})};
  },
});
await authorizedClient.update('library-1', {enabled: true});
assert.equal(authRefreshes, 1);
assert.equal(authRequests[0].headers['X-NSP-Token'], 'expired-token');
assert.equal(authRequests[1].headers['X-NSP-Token'], 'fresh-token');
console.log('SOFA client getToken authorization retry passed');

let scanArgs;
const panel = new SofaLibraryPanel({
  container: null,
  client: {
    scan: async (...args) => { scanArgs = args; return {library: {id: 'directory-library'}}; },
    libraries: async () => ({libraries: []}),
  },
});
await panel.scan('D:/HRTFs');
assert.deepEqual(scanArgs, [[{path: 'D:/HRTFs', kind: 'directory'}], {root: 'D:/HRTFs', name: '', enabled: true}]);
await panel.scan('D:/HRTFs/head.sofa', 'single');
assert.deepEqual(scanArgs, [[{path: 'D:/HRTFs/head.sofa', kind: 'file'}], {root: undefined, name: 'single', enabled: true}]);
await panel.scan('"D:\\merula\\work\\sofa-personal\\sonicom-chinese-east-asian-48k"', 'SONICOM');
assert.deepEqual(scanArgs, [[{path: 'D:\\merula\\work\\sofa-personal\\sonicom-chinese-east-asian-48k', kind: 'directory'}], {root: 'D:\\merula\\work\\sofa-personal\\sonicom-chinese-east-asian-48k', name: 'SONICOM', enabled: true}]);
console.log('SOFA panel directory and file scan modes passed');

// Regression: real browsers reject Window.prototype.fetch called with a non-Window `this`
const originalGlobalFetch = globalThis.fetch;
try {
  const strictAudio = new Uint8Array([82, 73, 70, 70]).buffer;
  globalThis.fetch = async function strictWindowFetch(url) {
    if (this !== globalThis) throw new TypeError("Failed to execute 'fetch' on 'Window': Illegal invocation");
    if (String(url).endsWith('/selection/audition-audio')) return {ok: true, status: 200, arrayBuffer: async () => strictAudio};
    return {ok: true, status: 200, json: async () => ({libraries: []})};
  };
  for (const strictClient of [new SofaLibraryClient(), new SofaLibraryClient({fetchImpl: globalThis.fetch})]) {
    const listed = await strictClient.libraries();
    assert.deepEqual(listed, {libraries: []});
    const audio = await strictClient.auditionAudio({sofaPath: 'head.sofa', mode: 'timbre'});
    assert.deepEqual(new Uint8Array(audio), new Uint8Array(strictAudio));
  }
} finally {
  globalThis.fetch = originalGlobalFetch;
}
console.log('SOFA client Window-bound fetch regression passed');

// Regression: merula-binaural-inspect emits role=human_hrtf|room_brir|rejected without a status field
assert.equal(normalizeLibraryEntryRole({role: 'human_hrtf'}), 'head');
assert.equal(normalizeLibraryEntryRole({role: 'artificial_head_5128'}), 'head');
assert.equal(normalizeLibraryEntryRole({role: 'room_brir'}), 'room');
assert.equal(isLibraryEntryAccepted({role: 'human_hrtf', duplicate: false, reason: null}), true);
assert.equal(isLibraryEntryAccepted({role: 'room_brir', duplicate: false, reason: null}), true);
assert.equal(isLibraryEntryAccepted({role: 'human_hrtf', duplicate: true, reason: null}), false);
assert.equal(isLibraryEntryAccepted({role: 'rejected', reason: 'invalid SOFA'}), false);
const prevLang = getLanguage();
try {
  setLanguage('en');
  assert.equal(libraryEntryRoleLabel({role: 'human_hrtf'}), 'Head profile');
  assert.equal(libraryEntryRoleLabel({role: 'room_brir'}), 'Room BRIR');
  assert.equal(libraryEntryStatusLabel({role: 'human_hrtf', duplicate: false}), 'Accepted');
  assert.equal(libraryEntryStatusLabel({role: 'human_hrtf', duplicate: true}), 'Duplicate');
  assert.equal(libraryEntryStatusLabel({role: 'rejected', reason: 'invalid SOFA'}), 'Rejected (invalid SOFA)');
  setLanguage('zh');
  assert.equal(libraryEntryRoleLabel({role: 'human_hrtf'}), '头模档案');
  assert.equal(libraryEntryRoleLabel({role: 'room_brir'}), '房间 BRIR');
  assert.equal(libraryEntryStatusLabel({role: 'human_hrtf', duplicate: false}), '已接受');
  assert.equal(libraryEntryStatusLabel({role: 'human_hrtf', duplicate: true}), '重复');
  assert.equal(libraryEntryStatusLabel({role: 'rejected', reason: 'invalid SOFA'}), '已拒绝（invalid SOFA）');
} finally {
  setLanguage(prevLang);
}
console.log('SOFA inspect-sofa entry normalization tests passed');

const catalogRequests = [];
let pollCount = 0;
const catalogClient = new SofaLibraryClient({
  token: 'catalog-tok',
  fetchImpl: async (url, options) => {
    catalogRequests.push({url, options});
    if (url.endsWith('/catalog')) {
      return {
        ok: true,
        status: 200,
        json: async () => ({
          defaultRoot: 'C:/Users/demo/AppData/Local/Merula/sofa-libraries',
          packs: [
            {id: 'sonicom-chinese-east-asian-48k', name: 'Extended SONICOM (Chinese & East Asian 48 kHz)', subjectCount: 51, sampleRateHz: 48000, approxSizeMb: 137, license: 'Research / mixed', commercialSafe: false, recommendedForChinese: true, installed: false, installedFiles: 0},
            {id: 'sadie2-v2-2-human-48k', name: 'SADIE II v2-2 (18 Human 48 kHz)', subjectCount: 18, sampleRateHz: 48000, approxSizeMb: 170, license: 'Apache-2.0', commercialSafe: true, recommendedForChinese: false, installed: false, installedFiles: 0},
          ],
        }),
      };
    }
    if (url.endsWith('/catalog/download')) {
      return {ok: true, status: 200, json: async () => ({downloadId: '9001', packId: JSON.parse(options.body).packId, status: 'downloading'})};
    }
    if (url.endsWith('/catalog/download/9001')) {
      pollCount += 1;
      if (pollCount === 1) return {ok: true, status: 200, json: async () => ({downloadId: '9001', status: 'downloading', completed: 25, total: 51, currentFile: 'P0200_FreeFieldComp_48kHz.sofa'})};
      return {ok: true, status: 200, json: async () => ({downloadId: '9001', status: 'complete', completed: 51, total: 51, currentFile: '', libraryId: 'sonicom-chinese-east-asian-48k'})};
    }
    if (url.endsWith('/catalog/download/9001/cancel')) {
      return {ok: true, status: 200, json: async () => ({downloadId: '9001', status: 'cancelling'})};
    }
    return {ok: true, status: 200, json: async () => ({libraries: []})};
  },
});
const catalogPanel = new SofaLibraryPanel({container: null, client: catalogClient});
await catalogPanel.refresh(true);
assert.equal(catalogPanel.catalogPacks.length, 2);
const unacked = await catalogPanel.downloadSelectedCatalog({packIds: ['sonicom-chinese-east-asian-48k'], acknowledgeLicense: false});
assert.deepEqual(unacked, []);
const downloaded = await catalogPanel.downloadSelectedCatalog({
  packIds: ['sonicom-chinese-east-asian-48k'],
  destination: '"D:\\custom\\sofas"',
  autoScan: true,
  acknowledgeLicense: true,
  intervalMs: 1,
});
assert.equal(downloaded.length, 1);
assert.equal(downloaded[0].status, 'complete');
const startReq = catalogRequests.find(r => r.url.endsWith('/catalog/download'));
assert.deepEqual(JSON.parse(startReq.options.body), {
  packId: 'sonicom-chinese-east-asian-48k',
  destination: 'D:\\custom\\sofas/sonicom-chinese-east-asian-48k',
  name: 'Extended SONICOM (Chinese & East Asian 48 kHz)',
  autoScan: true,
  acknowledgeLicense: true,
});
const cancelRes = await catalogClient.cancelCatalogDownload('9001');
assert.equal(cancelRes.status, 'cancelling');

// Verify all 7 backend catalog download error codes produce localized guidance in EN and ZH
const prevErrLang = getLanguage();
try {
  for (const locale of ['en', 'zh']) {
    setLanguage(locale);
    for (const code of ['PowerShellUnavailable', 'DownloadSpawnFailed', 'CatalogDownloadFailed', 'ScanRequestBuildFailed', 'BinauralInspectTimeout', 'LibrarySaveFailed', 'BinauralInspectFailed']) {
      const errPanel = new SofaLibraryPanel({
        container: null,
        client: {
          startCatalogDownload: async () => ({downloadId: 'err-1', status: 'downloading'}),
          waitCatalogDownload: async () => ({downloadId: 'err-1', status: 'failed', error: code}),
          libraries: async () => ({libraries: []}),
        },
      });
      await assert.rejects(() => errPanel.downloadSelectedCatalog({packIds: ['sonicom-chinese-east-asian-48k'], acknowledgeLicense: true, intervalMs: 1}));
      assert.equal(errPanel.downloadStatusTone, 'error');
      assert.ok(errPanel.downloadStatusText.length > 0 && !errPanel.downloadStatusText.includes(code), `${locale} download error must localize ${code}`);
    }
  }
} finally {
  setLanguage(prevErrLang);
}
console.log('SOFA catalog download and progress contract tests passed');

// Cross-mode applicability, setProfile guards, disabled button feedback, and hybrid-only wizard button.
assert.equal(isLibraryRoleApplicableForMode('head', 'hybrid'), true);
assert.equal(isLibraryRoleApplicableForMode('room', 'hybrid'), false);
assert.equal(isLibraryRoleApplicableForMode('room', 'brir'), true);
assert.equal(isLibraryRoleApplicableForMode('head', 'brir'), false);
assert.equal(isLibraryRoleApplicableForMode('head', 'crossfeed'), false);
assert.equal(isLibraryRoleApplicableForMode('room', 'crossfeed'), false);
assert.equal(isLibraryRoleApplicableForMode({role: 'human_hrtf'}, 'hybrid'), true);
assert.equal(isLibraryRoleApplicableForMode({role: 'room_brir'}, 'brir'), true);

{
  class MockNode {
    constructor(tag = 'div') {
      this.tag = tag;
      this.tagName = tag.toUpperCase();
      this.children = [];
      this.dataset = {};
      this.attrs = {};
      this.listeners = {};
      this.textContent = '';
      this.disabled = false;
    }
    append(...nodes) {
      for (const n of nodes) {
        if (!n) continue;
        this.children.push(n);
      }
    }
    replaceChildren(...nodes) {
      this.children = [];
      this.append(...nodes);
    }
    setAttribute(k, v) { this.attrs[k] = String(v); }
    addEventListener(type, fn) { this.listeners[type] = fn; }
    findAll(pred) {
      const out = [];
      for (const c of this.children) {
        if (pred(c)) out.push(c);
        out.push(...c.findAll(pred));
      }
      return out;
    }
  }
  const prevDoc = globalThis.document;
  globalThis.document = {createElement: tag => new MockNode(tag)};
  try {
    const headEntry = {path: 'D:/sofas/head.sofa', role: 'human_hrtf', duplicate: false};
    const roomEntry = {path: 'D:/sofas/room.sofa', role: 'room_brir', duplicate: false};
    const mockLibs = [{id: 'lib-1', name: 'Mixed', revision: 'r1', enabled: true, results: [headEntry, roomEntry]}];

    // Hybrid mode: room blocked, head allowed, wizard button rendered.
    const hybridConfig = {binaural: {mode: 'hybrid', sofaFile: null, brirFile: 'D:/sofas/keep-room.sofa'}};
    let hybridChanges = 0;
    const hybridHost = new MockNode('div');
    const hybridPanel = new SofaLibraryPanel({
      container: hybridHost,
      client: {libraries: async () => ({libraries: mockLibs})},
      getConfig: () => hybridConfig,
      onChange: () => { hybridChanges += 1; },
      onStartWizard: () => {},
    });
    await hybridPanel.refresh(true);
    const hybridUseButtons = hybridHost.findAll(n => n.dataset.sofaLibraryAction === 'use');
    const hybridHeadBtn = hybridUseButtons.find(n => n.dataset.sofaEntryRole === 'head');
    const hybridRoomBtn = hybridUseButtons.find(n => n.dataset.sofaEntryRole === 'room');
    assert.equal(hybridHeadBtn.disabled, false);
    assert.equal(hybridRoomBtn.disabled, true);
    assert.equal(hybridRoomBtn.dataset.modeMismatch, 'true');
    assert.ok(hybridRoomBtn.attrs.title.includes('BRIR'));
    assert.equal(hybridHost.findAll(n => n.dataset.sofaLibraryAction === 'wizard').length, 1);

    assert.equal(hybridPanel.setProfile(roomEntry), false);
    assert.equal(hybridConfig.binaural.brirFile, 'D:/sofas/keep-room.sofa');
    assert.equal(hybridChanges, 0);
    assert.equal(hybridHost.findAll(n => n.dataset.sofaLibraryNotice === 'true').length, 1);

    assert.equal(hybridPanel.setProfile(headEntry), true);
    assert.equal(hybridConfig.binaural.sofaFile, 'D:/sofas/head.sofa');
    assert.equal(hybridChanges, 1);
    assert.equal(hybridHost.findAll(n => n.dataset.sofaLibraryNotice === 'true').length, 0);

    // BRIR mode: head blocked, room allowed, wizard button omitted.
    const brirConfig = {binaural: {mode: 'brir', sofaFile: 'D:/sofas/keep-head.sofa', brirFile: null}};
    let brirChanges = 0;
    const brirHost = new MockNode('div');
    const brirPanel = new SofaLibraryPanel({
      container: brirHost,
      client: {libraries: async () => ({libraries: mockLibs})},
      getConfig: () => brirConfig,
      onChange: () => { brirChanges += 1; },
      onStartWizard: () => {},
    });
    await brirPanel.refresh(true);
    const brirUseButtons = brirHost.findAll(n => n.dataset.sofaLibraryAction === 'use');
    const brirHeadBtn = brirUseButtons.find(n => n.dataset.sofaEntryRole === 'head');
    const brirRoomBtn = brirUseButtons.find(n => n.dataset.sofaEntryRole === 'room');
    assert.equal(brirRoomBtn.disabled, false);
    assert.equal(brirHeadBtn.disabled, true);
    assert.equal(brirHeadBtn.dataset.modeMismatch, 'true');
    assert.ok(brirHeadBtn.attrs.title.includes('Hybrid'));
    assert.equal(brirHost.findAll(n => n.dataset.sofaLibraryAction === 'wizard').length, 0);

    assert.equal(brirPanel.setProfile(headEntry), false);
    assert.equal(brirConfig.binaural.sofaFile, 'D:/sofas/keep-head.sofa');
    assert.equal(brirChanges, 0);
    assert.equal(brirHost.findAll(n => n.dataset.sofaLibraryNotice === 'true').length, 1);

    assert.equal(brirPanel.setProfile(roomEntry), true);
    assert.equal(brirConfig.binaural.brirFile, 'D:/sofas/room.sofa');
    assert.equal(brirChanges, 1);
  } finally {
    if (prevDoc === undefined) delete globalThis.document;
    else globalThis.document = prevDoc;
  }
}
console.log('SOFA panel cross-mode write guard and wizard scoping tests passed');

// Regression: SofaLibraryPanel.render() must wrap entry path text in <span class="sofa-library-entry-path">
class MockDomNode {
  constructor(tag) {
    this.tagName = tag.toUpperCase();
    this.className = '';
    this.textContent = '';
    this.dataset = {};
    this.attrs = {};
    this.children = [];
  }
  append(...nodes) {
    for (const node of nodes) {
      if (node) this.children.push(node);
    }
  }
  replaceChildren(...nodes) {
    this.children = [];
    this.append(...nodes);
  }
  setAttribute(key, value) {
    this.attrs[key] = value;
  }
  addEventListener() {}
  findAll(predicate) {
    const matches = [];
    for (const child of this.children) {
      if (predicate(child)) matches.push(child);
      matches.push(...child.findAll(predicate));
    }
    return matches;
  }
}

const originalDocument = globalThis.document;
try {
  globalThis.document = {createElement: tag => new MockDomNode(tag)};
  const container = new MockDomNode('div');
  const longWindowsPath = 'C:\\Users\\AudioEngineer\\Documents\\SpatialAudio\\HRTF_Libraries\\Extended_SONICOM_48kHz\\Subject_P0200_FreeFieldComp_48kHz.sofa';
  const longUncPath = '\\\\fileserver-audio-lab\\shared-datasets\\hrtf-collections\\sonicom-48k\\P0201_FreeFieldComp_48kHz.sofa';
  const domPanel = new SofaLibraryPanel({
    container,
    client: {libraries: async () => ({libraries: []}), catalog: async () => ({defaultRoot: '', packs: []})},
  });
  domPanel.libraries = [
    {
      id: 'lib-mobile',
      name: 'Extended_SONICOM_Long_Collection_Name',
      revision: 'rev-1',
      enabled: true,
      results: [
        {path: longWindowsPath, role: 'human_hrtf', duplicate: false, reason: null},
        {path: longUncPath, role: 'rejected', duplicate: false, reason: 'invalid SOFA'},
      ],
    },
  ];
  domPanel.render();

  const listItems = container.findAll(node => node.tagName === 'LI');
  assert.equal(listItems.length, 2);
  for (const li of listItems) {
    assert.equal(li.textContent, '', 'Entry <li> should not embed raw path text directly');
    const pathSpan = li.children[0];
    assert.equal(pathSpan?.tagName, 'SPAN');
    assert.equal(pathSpan?.className, 'sofa-library-entry-path');
  }
  assert.ok(listItems[0].children[0].textContent.includes(longWindowsPath));
  assert.equal(listItems[0].children[1]?.tagName, 'BUTTON');
  assert.equal(listItems[0].children[1]?.dataset.sofaLibraryAction, 'use');
  assert.ok(listItems[1].children[0].textContent.includes(longUncPath));
  assert.equal(listItems[1].children.length, 1);

  const actionSet = new Set(
    container
      .findAll(node => node.tagName === 'BUTTON' && node.dataset.sofaLibraryAction)
      .map(node => node.dataset.sofaLibraryAction),
  );
  for (const expectedAction of ['scan', 'refresh', 'toggle', 'rescan', 'remove', 'use', 'wizard']) {
    assert.ok(actionSet.has(expectedAction), `Expected SOFA library action "${expectedAction}" in rendered DOM`);
  }
} finally {
  globalThis.document = originalDocument;
}

// Regression: sofa-wizard.css must constrain nested grid tracks, wrap long paths, and keep 44px touch targets
const sofaWizardCss = readFileSync(new URL('./sofa-wizard.css', import.meta.url), 'utf8');
const hasRuleWithProps = (css, selectorPattern, requiredProps) => {
  const blockPattern = new RegExp(`${selectorPattern}[^{]*\\{([^}]*)\\}`, 's');
  const match = css.match(blockPattern);
  assert.ok(match, `Expected CSS rule matching ${selectorPattern}`);
  for (const prop of requiredProps) {
    assert.match(match[1], prop, `Expected ${prop} inside rule matching ${selectorPattern}`);
  }
};

hasRuleWithProps(sofaWizardCss, '\\.sofa-library-panel,\\s*\\.ear-selection-wizard', [/min-width:\s*0/, /grid-template-columns:\s*minmax\(0,\s*1fr\)/]);
hasRuleWithProps(sofaWizardCss, '\\.sofa-library-import,[\\s\\S]*?\\.sofa-library-controls', [/min-width:\s*0/]);
hasRuleWithProps(sofaWizardCss, '\\.sofa-library-list,\\s*\\.sofa-library-entries', [/min-width:\s*0/, /grid-template-columns:\s*minmax\(0,\s*1fr\)/]);
hasRuleWithProps(sofaWizardCss, '\\.sofa-library-row\\s*', [/min-width:\s*0/, /grid-template-columns:\s*minmax\(0,\s*1fr\)/]);
hasRuleWithProps(sofaWizardCss, '\\.sofa-library-row h4,\\s*\\.sofa-library-row p', [/overflow-wrap:\s*anywhere/, /word-break:\s*break-word/]);
hasRuleWithProps(sofaWizardCss, '\\.sofa-library-entries li\\s*', [/min-width:\s*0/, /overflow-wrap:\s*anywhere/, /word-break:\s*break-word/]);
hasRuleWithProps(sofaWizardCss, '\\.sofa-library-entry-path\\s*', [/min-width:\s*0/, /overflow-wrap:\s*anywhere/, /word-break:\s*break-word/]);
hasRuleWithProps(sofaWizardCss, '\\.sofa-library-panel button,\\s*\\.ear-selection-wizard button', [/min-height:\s*44px/]);
hasRuleWithProps(sofaWizardCss, '\\.sofa-catalog-disclosure\\s*', [/min-width:\s*0/, /grid-template-columns:\s*minmax\(0,\s*1fr\)/]);
hasRuleWithProps(sofaWizardCss, '\\.sofa-catalog-list,\\s*\\.sofa-catalog-options', [/min-width:\s*0/, /grid-template-columns:\s*minmax\(0,\s*1fr\)/]);
hasRuleWithProps(sofaWizardCss, '\\.sofa-catalog-row\\s*', [/min-width:\s*0/, /grid-template-columns:\s*minmax\(0,\s*1fr\)/]);
hasRuleWithProps(sofaWizardCss, '\\.sofa-catalog-choice,\\s*\\.sofa-catalog-check', [/min-width:\s*0/]);
hasRuleWithProps(sofaWizardCss, '\\.sofa-catalog-hint,[\\s\\S]*?\\.sofa-catalog-status', [/overflow-wrap:\s*anywhere/, /word-break:\s*break-word/]);

assert.match(
  sofaWizardCss,
  /@media\s*\(max-width:\s*767px\)\s*\{[^}]*\.sofa-library-entries li\s*\{\s*grid-template-columns:\s*minmax\(0,\s*1fr\);\s*\}/s,
  'Expected mobile .sofa-library-entries li rule to use minmax(0, 1fr)',
);
assert.doesNotMatch(
  sofaWizardCss,
  /\.sofa-library-entries li\s*\{\s*grid-template-columns:\s*1fr;\s*\}/,
  'Mobile .sofa-library-entries li must not use bare 1fr track',
);
assert.match(
  sofaWizardCss,
  /@media\s*\(max-width:\s*640px\)\s*\{[\s\S]*\.sofa-library-import\s*\{[^}]*grid-template-columns:\s*minmax\(0,\s*1fr\)[\s\S]*\.sofa-library-controls\s*\{[^}]*flex-wrap:\s*wrap/s,
  'Expected @media (max-width: 640px) rule constraining .sofa-library-import and wrapping .sofa-library-controls',
);
console.log('SOFA library mobile overflow DOM and CSS regression tests passed');
