import assert from 'node:assert/strict';
import {SofaLibraryClient, isLibraryEntryAccepted, libraryEntryStatusLabel, normalizeImportEntry, normalizeLibraryEntryRole, summarizeScanResults} from './sofa-library.js';
import {SofaLibraryPanel} from './sofa-library-panel.js';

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

// Regression: setProfile writes sofaFile for head entries and brirFile for room entries with consistent mode switching
{
  const changes = [];
  const config = {binaural: {mode: 'hybrid', sofaFile: null, brirFile: null}};
  const modePanel = new SofaLibraryPanel({
    container: null,
    getConfig: () => config,
    onChange: (next, entry) => changes.push({mode: next.binaural.mode, sofaFile: next.binaural.sofaFile, brirFile: next.binaural.brirFile, path: entry.path}),
  });
  modePanel.setProfile({path: 'D:/rooms/hall.sofa', role: 'room_brir'});
  assert.equal(config.binaural.brirFile, 'D:/rooms/hall.sofa');
  assert.equal(config.binaural.sofaFile, null);
  assert.equal(config.binaural.mode, 'brir');
  modePanel.setProfile({path: 'D:/heads/p0200.sofa', role: 'human_hrtf'});
  assert.equal(config.binaural.sofaFile, 'D:/heads/p0200.sofa');
  assert.equal(config.binaural.brirFile, 'D:/rooms/hall.sofa');
  assert.equal(config.binaural.mode, 'hybrid');
  assert.equal(changes.length, 2);

  // onStartWizard: null omits the wizard trigger button even when accepted head entries exist
  const makeNode = (tag = 'div') => ({
    tag: String(tag).toLowerCase(),
    children: [],
    dataset: {},
    attrs: {},
    textContent: '',
    append(...items) { for (const item of items) if (item) this.children.push(item); },
    replaceChildren(...items) { this.children = []; this.append(...items); },
    setAttribute(k, v) { this.attrs[k] = String(v); },
    addEventListener() {},
    querySelectorAll(action) {
      const out = [];
      const walk = current => {
        for (const child of current.children) {
          if (child.dataset.sofaLibraryAction === action) out.push(child);
          walk(child);
        }
      };
      walk(this);
      return out;
    },
  });
  const priorDocument = globalThis.document;
  globalThis.document = {createElement: tag => makeNode(tag)};
  try {
    const brirContainer = makeNode('div');
    const brirPanel = new SofaLibraryPanel({container: brirContainer, onStartWizard: null});
    brirPanel.libraries = [{id: 'lib-1', name: 'Local', revision: '1', results: [{path: 'D:/heads/p0200.sofa', role: 'human_hrtf', duplicate: false}]}];
    brirPanel.render();
    assert.equal(brirContainer.querySelectorAll('wizard').length, 0, 'Wizard button omitted when onStartWizard is null');
    assert.equal(brirContainer.querySelectorAll('use').length, 1);

    const hybridContainer = makeNode('div');
    const hybridPanel = new SofaLibraryPanel({container: hybridContainer, onStartWizard: () => {}});
    hybridPanel.libraries = brirPanel.libraries;
    hybridPanel.render();
    assert.equal(hybridContainer.querySelectorAll('wizard').length, 1, 'Wizard button rendered when onStartWizard is provided');
  } finally {
    if (priorDocument === undefined) delete globalThis.document; else globalThis.document = priorDocument;
  }
}
console.log('SOFA panel head/room mode alignment and wizard trigger gating tests passed');
