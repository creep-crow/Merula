import assert from 'node:assert/strict';
import {SofaLibraryClient, isLibraryEntryAccepted, libraryEntryStatusLabel, normalizeImportEntry, normalizeLibraryEntryRole, summarizeScanResults} from './sofa-library.js';
import {SofaLibraryPanel, isLibraryRoleApplicableForMode} from './sofa-library-panel.js';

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
assert.deepEqual(JSON.parse(calls[3].options.body), {action: 'restore', previewId: 'preview-1'});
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
assert.equal(libraryEntryStatusLabel({role: 'human_hrtf', duplicate: false}), 'accepted');
assert.equal(libraryEntryStatusLabel({role: 'rejected', reason: 'invalid SOFA'}), 'rejected (invalid SOFA)');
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
