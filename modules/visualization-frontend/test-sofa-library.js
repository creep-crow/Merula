import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {SofaLibraryClient, isLibraryEntryAccepted, libraryEntryRoleLabel, libraryEntryStatusLabel, normalizeImportEntry, normalizeLibraryEntryRole, summarizeScanResults} from './sofa-library.js';
import {SofaLibraryPanel, isLibraryRoleApplicableForMode} from './sofa-library-panel.js';
import {getLanguage, setLanguage, t} from './i18n.js';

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
await extendedClient.restorePreview('preview-1', {keepalive: true});
const compiled = await extendedClient.compilePersonalL1({sensitivity: 'nominal', leftFiles: ['left.wav'], rightFiles: ['right.wav']});
assert.equal(compiled.digest.length, 64);
assert.deepEqual(JSON.parse(calls[1].options.body), {sofaPath: 'head.sofa', mode: 'timbre'});
assert.deepEqual(JSON.parse(calls[2].options.body), {action: 'preview', previewId: 'preview-1', sofaPath: 'head.sofa'});
assert.equal(calls[2].options.keepalive, undefined);
assert.deepEqual(JSON.parse(calls[3].options.body), {action: 'restore', previewId: 'preview-1'});
assert.equal(calls[3].options.keepalive, true);
assert.deepEqual(JSON.parse(calls[4].options.body), {action: 'restore', previewId: 'preview-1'});
assert.equal(calls[4].options.keepalive, true);
assert.deepEqual(JSON.parse(calls[5].options.body), {sensitivity: 'nominal', leftFiles: ['left.wav'], rightFiles: ['right.wav']});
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
assert.deepEqual(scanArgs[0], [{path: 'D:/HRTFs', kind: 'directory'}]);
assert.equal(scanArgs[1].root, 'D:/HRTFs');
assert.equal(scanArgs[1].name, '');
assert.equal(scanArgs[1].enabled, true);
assert.equal(typeof scanArgs[1].signal?.aborted, 'boolean');
await panel.scan('D:/HRTFs/head.sofa', 'single');
assert.deepEqual(scanArgs[0], [{path: 'D:/HRTFs/head.sofa', kind: 'file'}]);
assert.equal(scanArgs[1].root, undefined);
assert.equal(scanArgs[1].name, 'single');
assert.equal(scanArgs[1].enabled, true);
assert.equal(typeof scanArgs[1].signal?.aborted, 'boolean');
await panel.scan('"D:\\merula\\work\\sofa-personal\\sonicom-chinese-east-asian-48k"', 'SONICOM');
assert.deepEqual(scanArgs[0], [{path: 'D:\\merula\\work\\sofa-personal\\sonicom-chinese-east-asian-48k', kind: 'directory'}]);
assert.equal(scanArgs[1].root, 'D:\\merula\\work\\sofa-personal\\sonicom-chinese-east-asian-48k');
assert.equal(scanArgs[1].name, 'SONICOM');
assert.equal(scanArgs[1].enabled, true);
assert.equal(typeof scanArgs[1].signal?.aborted, 'boolean');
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

// Client AbortSignal and timeout handling in request(), scan(), and rescan()
{
  const captured = [];
  const abortableClient = new SofaLibraryClient({
    scanTimeoutMs: 5000,
    fetchImpl: async (url, options) => {
      captured.push({url, options});
      return new Promise((_resolve, reject) => {
        if (options.signal?.aborted) {
          reject(Object.assign(new Error('aborted'), {name: 'AbortError'}));
          return;
        }
        options.signal?.addEventListener?.('abort', () => {
          reject(Object.assign(new Error('aborted'), {name: 'AbortError'}));
        }, {once: true});
      });
    },
  });
  const scanController = new AbortController();
  const pendingScan = abortableClient.scan([{path: 'D:/slow-folder', kind: 'directory'}], {root: 'D:/slow-folder', name: 'Slow', signal: scanController.signal});
  scanController.abort();
  await assert.rejects(pendingScan, error => error?.name === 'AbortError');
  assert.equal(captured.length, 1);
  assert.deepEqual(JSON.parse(captured[0].options.body), {mode: 'directory', inputs: ['D:/slow-folder'], root: 'D:/slow-folder', name: 'Slow'});
  assert.equal('timeoutMs' in captured[0].options, false);

  const rescanController = new AbortController();
  const pendingRescan = abortableClient.rescan('lib-1', {signal: rescanController.signal, timeoutMs: 250});
  rescanController.abort();
  await assert.rejects(pendingRescan, error => error?.name === 'AbortError');
  assert.deepEqual(JSON.parse(captured[1].options.body), {});

  const timeoutClient = new SofaLibraryClient({
    scanTimeoutMs: 30,
    fetchImpl: async () => new Promise(() => {}),
  });
  await assert.rejects(
    timeoutClient.scan(['D:/hang'], {root: 'D:/hang'}),
    error => error?.name === 'TimeoutError' && error?.code === 'RequestTimeout' && error?.timedOut === true,
  );
  await assert.rejects(
    timeoutClient.rescan('lib-1', {timeoutMs: 25}),
    error => error?.name === 'TimeoutError' && error?.code === 'RequestTimeout',
  );

  // auditionAudio() signal forwarding, pre-aborted rejection, mid-flight abort, timeout, and error code preservation
  const auditionCaptured = [];
  const auditionBytes = new Uint8Array([82, 73, 70, 70, 1, 2, 3, 4]).buffer;
  const auditionSuccessClient = new SofaLibraryClient({
    fetchImpl: async (url, options) => {
      auditionCaptured.push({url, options});
      return {ok: true, status: 200, arrayBuffer: async () => auditionBytes};
    },
  });
  const okController = new AbortController();
  const okBuf = await auditionSuccessClient.auditionAudio({sofaPath: 'head.sofa', mode: 'localization'}, {signal: okController.signal, timeoutMs: 5000});
  assert.deepEqual(new Uint8Array(okBuf), new Uint8Array(auditionBytes));
  assert.equal(auditionCaptured.length, 1);
  assert.equal(auditionCaptured[0].options.headers.Accept, 'audio/wav, application/json');
  assert.equal(typeof auditionCaptured[0].options.signal?.aborted, 'boolean');
  assert.equal(auditionCaptured[0].options.signal.aborted, false);
  assert.equal('timeoutMs' in auditionCaptured[0].options, false);

  const preAbortedController = new AbortController();
  preAbortedController.abort();
  let preAbortedFetchCalls = 0;
  const preAbortedClient = new SofaLibraryClient({
    fetchImpl: async () => { preAbortedFetchCalls += 1; return {ok: true, status: 200, arrayBuffer: async () => auditionBytes}; },
  });
  await assert.rejects(
    preAbortedClient.auditionAudio({sofaPath: 'head.sofa', mode: 'timbre'}, {signal: preAbortedController.signal}),
    error => error?.name === 'AbortError',
  );
  assert.equal(preAbortedFetchCalls, 0);

  let forwardedAuditionSignal = null;
  const abortableAuditionClient = new SofaLibraryClient({
    fetchImpl: async (_url, options) => {
      forwardedAuditionSignal = options.signal;
      return new Promise((_resolve, reject) => {
        options.signal?.addEventListener?.('abort', () => {
          reject(Object.assign(new Error('aborted'), {name: 'AbortError'}));
        }, {once: true});
      });
    },
  });
  const auditionController = new AbortController();
  const pendingAudition = abortableAuditionClient.auditionAudio({sofaPath: 'head.sofa', mode: 'localization'}, {signal: auditionController.signal});
  await Promise.resolve();
  auditionController.abort();
  await assert.rejects(pendingAudition, error => error?.name === 'AbortError');
  assert.equal(forwardedAuditionSignal?.aborted, true);

  const timeoutAuditionClient = new SofaLibraryClient({
    fetchImpl: async () => new Promise(() => {}),
  });
  await assert.rejects(
    timeoutAuditionClient.auditionAudio({sofaPath: 'head.sofa', mode: 'localization'}, {timeoutMs: 25}),
    error => error?.name === 'TimeoutError' && error?.code === 'RequestTimeout' && error?.timedOut === true,
  );

  const busyAuditionClient = new SofaLibraryClient({
    fetchImpl: async () => ({ok: false, status: 503, json: async () => ({error: 'AuditionBusy'})}),
  });
  await assert.rejects(
    busyAuditionClient.auditionAudio({sofaPath: 'head.sofa', mode: 'localization'}, {signal: new AbortController().signal}),
    error => error?.status === 503 && error?.code === 'AuditionBusy',
  );
  console.log('SOFA client AbortSignal and timeout tests passed');
}

// Lightweight DOM harness for SofaLibraryPanel interaction tests
function createFakeDom() {
  class FakeNode {
    constructor(tag) {
      this.tagName = String(tag).toUpperCase();
      this.children = [];
      this.attrs = {};
      this.dataset = {};
      this.listeners = new Map();
      this.className = '';
      this.textContent = '';
      this.disabled = false;
      this.value = '';
      this.checked = false;
      this.hidden = false;
      this.open = false;
    }
    setAttribute(key, value) { this.attrs[key] = String(value); }
    getAttribute(key) { return this.attrs[key] ?? null; }
    append(...nodes) {
      for (const node of nodes) if (node) this.children.push(node);
    }
    replaceChildren(...nodes) {
      this.children = [];
      this.append(...nodes);
    }
    addEventListener(type, fn) {
      if (!this.listeners.has(type)) this.listeners.set(type, []);
      this.listeners.get(type).push(fn);
    }
    dispatch(type, event = {}) {
      if (type === 'click' && this.disabled) return;
      const handlers = this.listeners.get(type) ?? [];
      for (const fn of handlers) fn({preventDefault() {}, target: this, ...event});
    }
    matches(selector) {
      const attrMatch = selector.match(/^\[([^=\]]+)(?:="([^"]*)")?\]$/);
      if (!attrMatch) return false;
      const [, attr, expected] = attrMatch;
      if (attr.startsWith('data-')) {
        const camel = attr.slice(5).replace(/-([a-z])/g, (_, ch) => ch.toUpperCase());
        const actual = this.dataset[camel];
        if (actual === undefined) return false;
        return expected === undefined ? true : String(actual) === expected;
      }
      const actual = this.attrs[attr];
      if (actual === undefined) return false;
      return expected === undefined ? true : String(actual) === expected;
    }
    querySelectorAll(selector) {
      const out = [];
      const walk = node => {
        for (const child of node.children) {
          if (child.matches(selector)) out.push(child);
          walk(child);
        }
      };
      walk(this);
      return out;
    }
    querySelector(selector) { return this.querySelectorAll(selector)[0] ?? null; }
  }
  const previousDocument = globalThis.document;
  globalThis.document = {createElement: tag => new FakeNode(tag)};
  const container = new FakeNode('div');
  return {
    container,
    restore() { globalThis.document = previousDocument; },
  };
}

// Multi-library manifest revision sync, inline delete guard, 409 conflict recovery, busy locks, and Cancel scan
{
  const dom = createFakeDom();
  try {
    let serverRevision = 4;
    let serverLibraries = [
      {id: 'hutubs', name: 'HUTUBS', revision: 1, enabled: true, results: [{path: 'h1.sofa', role: 'human_hrtf', duplicate: false}]},
      {id: 'sonicom', name: 'SONICOM', revision: 4, enabled: true, results: [{path: 's1.sofa', role: 'human_hrtf', duplicate: false}]},
    ];
    const patchCalls = [];
    const deleteCalls = [];
    let forceNextPatchConflict = false;
    let releaseDeferredToggle = null;
    let deferNextToggle = false;
    let activeScanAborted = false;
    let activeRescanAborted = false;

    const mockClient = {
      scanTimeoutMs: 120000,
      libraries: async () => ({
        revision: serverRevision,
        libraries: serverLibraries.map(item => ({...item})),
      }),
      update: async (id, patch) => {
        patchCalls.push({id, patch});
        if (deferNextToggle) {
          deferNextToggle = false;
          await new Promise(resolve => { releaseDeferredToggle = resolve; });
        }
        if (forceNextPatchConflict) {
          forceNextPatchConflict = false;
          serverRevision += 1;
          serverLibraries = serverLibraries.map(item => ({...item, revision: serverRevision}));
          throw Object.assign(new Error('RevisionConflict'), {status: 409, code: 'RevisionConflict'});
        }
        if (patch.revision !== serverRevision) {
          throw Object.assign(new Error('RevisionConflict'), {status: 409, code: 'RevisionConflict'});
        }
        serverRevision += 1;
        serverLibraries = serverLibraries.map(item => ({
          ...item,
          enabled: item.id === id ? patch.enabled : item.enabled,
          revision: serverRevision,
        }));
        return {revision: serverRevision, library: {id, revision: serverRevision}};
      },
      remove: async (id, {revision}) => {
        deleteCalls.push({id, revision});
        if (revision !== serverRevision) {
          throw Object.assign(new Error('RevisionConflict'), {status: 409, code: 'RevisionConflict'});
        }
        serverRevision += 1;
        serverLibraries = serverLibraries.filter(item => item.id !== id).map(item => ({...item, revision: serverRevision}));
        return {revision: serverRevision, removedId: id};
      },
      scan: async (_inputs, options = {}) => new Promise((_resolve, reject) => {
        options.signal?.addEventListener?.('abort', () => {
          activeScanAborted = true;
          reject(Object.assign(new Error('Request cancelled'), {name: 'AbortError', code: 'ScanCancelled'}));
        }, {once: true});
      }),
      rescan: async (_id, options = {}) => new Promise((_resolve, reject) => {
        options.signal?.addEventListener?.('abort', () => {
          activeRescanAborted = true;
          reject(Object.assign(new Error('Request cancelled'), {name: 'AbortError', code: 'ScanCancelled'}));
        }, {once: true});
      }),
    };

    const uiPanel = new SofaLibraryPanel({container: dom.container, client: mockClient});
    await uiPanel.refresh(true);

    // 1. Displays manifest revision and toggles older library off & on using manifest revision (not stale entry rev 1)
    assert.equal(uiPanel.manifestRevision, 4);
    assert.equal(dom.container.querySelector('[data-sofa-manifest-revision]')?.textContent, 'Manifest rev 4');

    const firstRow = () => dom.container.querySelector('[data-library-id="hutubs"]');
    firstRow().querySelector('[data-sofa-library-action="toggle"]').dispatch('click');
    await new Promise(resolve => setTimeout(resolve, 10));
    assert.equal(patchCalls.length, 1);
    assert.deepEqual(patchCalls[0], {id: 'hutubs', patch: {enabled: false, revision: 4}});
    assert.equal(uiPanel.manifestRevision, 5);
    assert.equal(dom.container.querySelector('[data-sofa-manifest-revision]')?.textContent, 'Manifest rev 5');

    // Re-enable library immediately — succeeds with updated manifest revision 5
    firstRow().querySelector('[data-sofa-library-action="toggle"]').dispatch('click');
    await new Promise(resolve => setTimeout(resolve, 10));
    assert.equal(patchCalls.length, 2);
    assert.deepEqual(patchCalls[1], {id: 'hutubs', patch: {enabled: true, revision: 5}});
    assert.equal(uiPanel.manifestRevision, 6);

    // 2. Busy-button lock prevents duplicate clicks while toggle is in flight
    deferNextToggle = true;
    firstRow().querySelector('[data-sofa-library-action="toggle"]').dispatch('click');
    assert.equal(uiPanel.busyAction?.kind, 'toggle');
    assert.equal(dom.container.querySelector('[data-sofa-library-action="scan"]').disabled, true);
    assert.equal(dom.container.querySelector('[data-sofa-library-action="refresh"]').disabled, true);
    assert.equal(firstRow().querySelector('[data-sofa-library-action="toggle"]').disabled, true);
    assert.equal(firstRow().querySelector('[data-sofa-library-action="remove"]').disabled, true);
    // Attempt duplicate click — must be ignored
    firstRow().querySelector('[data-sofa-library-action="toggle"]').dispatch('click');
    assert.equal(patchCalls.length, 3);
    releaseDeferredToggle();
    await new Promise(resolve => setTimeout(resolve, 10));
    assert.equal(uiPanel.busyAction, null);
    assert.equal(uiPanel.manifestRevision, 7);

    // 3. HTTP 409 RevisionConflict refreshes automatically and shows retry message
    forceNextPatchConflict = true;
    firstRow().querySelector('[data-sofa-library-action="toggle"]').dispatch('click');
    await new Promise(resolve => setTimeout(resolve, 10));
    assert.equal(uiPanel.manifestRevision, 8);
    assert.equal(dom.container.querySelector('[data-sofa-library-status]')?.dataset.tone, 'warn');
    assert.match(dom.container.querySelector('[data-sofa-library-status-text]')?.textContent ?? '', /Refreshed to the latest revision/);

    // 4. Inline delete confirmation: Remove does NOT delete until Confirm remove; Cancel restores row
    firstRow().querySelector('[data-sofa-library-action="remove"]').dispatch('click');
    assert.equal(deleteCalls.length, 0);
    assert.ok(firstRow().querySelector('[data-sofa-remove-confirm="hutubs"]'));
    firstRow().querySelector('[data-sofa-library-action="cancel-remove"]').dispatch('click');
    assert.equal(deleteCalls.length, 0);
    assert.equal(firstRow().querySelector('[data-sofa-remove-confirm="hutubs"]'), null);

    // Confirm remove issues DELETE with manifest revision 8 and removes HUTUBS
    firstRow().querySelector('[data-sofa-library-action="remove"]').dispatch('click');
    firstRow().querySelector('[data-sofa-library-action="confirm-remove"]').dispatch('click');
    await new Promise(resolve => setTimeout(resolve, 10));
    assert.equal(deleteCalls.length, 1);
    assert.deepEqual(deleteCalls[0], {id: 'hutubs', revision: 8});
    assert.equal(uiPanel.manifestRevision, 9);
    assert.equal(dom.container.querySelector('[data-library-id="hutubs"]'), null);
    assert.equal(dom.container.querySelector('[data-sofa-manifest-revision]')?.textContent, 'Manifest rev 9');

    // 5. Active scan disables controls, displays Cancel scan, and aborts cleanly without unhandled rejection
    const pathInput = dom.container.querySelector('[data-sofa-library-input="path"]');
    pathInput.value = 'D:/large-sofa-pack';
    const form = dom.container.querySelector('[data-sofa-library-form]');
    form.dispatch('submit');
    assert.equal(uiPanel.busyAction?.kind, 'scan');
    assert.equal(dom.container.querySelector('[data-sofa-library-input="path"]').disabled, true);
    assert.equal(dom.container.querySelector('[data-sofa-library-action="scan"]').disabled, true);
    const sonicomRow = () => dom.container.querySelector('[data-library-id="sonicom"]');
    assert.equal(sonicomRow().querySelector('[data-sofa-library-action="rescan"]').disabled, true);
    const cancelScanBtn = dom.container.querySelector('[data-sofa-library-action="cancel-scan"]');
    assert.ok(cancelScanBtn && !cancelScanBtn.disabled);
    assert.match(dom.container.querySelector('[data-sofa-library-status-text]')?.textContent ?? '', /Scanning folder/);
    cancelScanBtn.dispatch('click');
    await new Promise(resolve => setTimeout(resolve, 10));
    assert.equal(activeScanAborted, true);
    assert.equal(uiPanel.busyAction, null);
    assert.equal(uiPanel.error, null);
    assert.equal(dom.container.querySelector('[data-sofa-library-action="scan"]').disabled, false);
    assert.match(dom.container.querySelector('[data-sofa-library-status-text]')?.textContent ?? '', /Scan cancelled/);

    // 6. Active rescan also exposes Cancel scan and aborts cleanly
    sonicomRow().querySelector('[data-sofa-library-action="rescan"]').dispatch('click');
    assert.equal(uiPanel.busyAction?.kind, 'rescan');
    assert.match(dom.container.querySelector('[data-sofa-library-status-text]')?.textContent ?? '', /Rescanning SONICOM/);
    const cancelRescanBtn = dom.container.querySelector('[data-sofa-library-action="cancel-scan"]');
    assert.ok(cancelRescanBtn && !cancelRescanBtn.disabled);
    cancelRescanBtn.dispatch('click');
    await new Promise(resolve => setTimeout(resolve, 10));
    assert.equal(activeRescanAborted, true);
    assert.equal(uiPanel.busyAction, null);
    assert.equal(uiPanel.error, null);
    assert.match(dom.container.querySelector('[data-sofa-library-status-text]')?.textContent ?? '', /Scan cancelled/);

    console.log('SOFA panel revision sync, 409 recovery, inline delete guard, busy locks, and scan cancel tests passed');
  } finally {
    dom.restore();
  }
}

// Async scan/rescan polling via SofaLibraryClient.scanUntilDone + real backend cancel, failure, and timeout
{
  const dom = createFakeDom();
  try {
    let serverRevision = 10;
    let serverLibraries = [
      {id: 'existing', name: 'Existing', revision: 10, enabled: true, results: [{path: 'old.sofa', role: 'human_hrtf', duplicate: false}]},
    ];
    let libraryFetches = 0;
    const scanStates = new Map();
    const cancelCalls = [];
    const statusPolls = new Map();

    const asyncClient = new SofaLibraryClient({
      base: '/api/web/binaural',
      fetchImpl: async (url, options = {}) => {
        if (url.endsWith('/libraries') && (!options.method || options.method === 'GET')) {
          libraryFetches += 1;
          return {ok: true, status: 200, json: async () => ({revision: serverRevision, libraries: serverLibraries.map(item => ({...item}))})};
        }
        if (url.endsWith('/libraries/scan') && options.method === 'POST') {
          const body = JSON.parse(options.body);
          const scanId = body.name === 'FailPack' ? 105 : body.name === 'TimeoutPack' ? 106 : body.name === 'CancelPack' ? 103 : 101;
          scanStates.set(String(scanId), {status: 'running', polls: 0, kind: 'scan', name: body.name});
          return {ok: true, status: 200, json: async () => ({scanId, status: 'running', results: [], summary: {}})};
        }
        const rescanMatch = url.match(/\/libraries\/([^/]+)\/rescan$/);
        if (rescanMatch && options.method === 'POST') {
          const libId = decodeURIComponent(rescanMatch[1]);
          const scanId = libId === 'cancel-lib' ? 104 : 102;
          scanStates.set(String(scanId), {status: 'running', polls: 0, kind: 'rescan', libId});
          return {ok: true, status: 200, json: async () => ({scanId, status: 'running', results: [], summary: {}})};
        }
        const cancelMatch = url.match(/\/libraries\/scan\/([^/]+)\/cancel$/);
        if (cancelMatch && options.method === 'POST') {
          const id = decodeURIComponent(cancelMatch[1]);
          cancelCalls.push(id);
          const st = scanStates.get(id);
          if (st) st.status = 'cancelled';
          return {ok: true, status: 200, json: async () => ({scanId: Number(id), status: 'cancelled'})};
        }
        const statusMatch = url.match(/\/libraries\/scan\/([^/]+)$/);
        if (statusMatch) {
          const id = decodeURIComponent(statusMatch[1]);
          statusPolls.set(id, (statusPolls.get(id) ?? 0) + 1);
          const st = scanStates.get(id);
          if (!st) return {ok: false, status: 404, json: async () => ({error: 'NotFound'})};
          st.polls += 1;
          if (st.status === 'cancelled') {
            return {ok: true, status: 200, json: async () => ({scanId: Number(id), status: 'cancelled', results: [], summary: {}})};
          }
          if (id === '101' && st.polls >= 3) {
            serverRevision = 11;
            const added = {id: 'new-pack', name: 'NewPack', revision: 11, enabled: true, results: [{path: 'new.sofa', role: 'human_hrtf', duplicate: false}]};
            serverLibraries = [...serverLibraries.map(l => ({...l, revision: 11})), added];
            st.status = 'complete';
            return {ok: true, status: 200, json: async () => ({scanId: 101, status: 'complete', revision: 11, results: added.results, summary: {total: 1}, library: {id: 'new-pack', revision: 11}})};
          }
          if (id === '102' && st.polls >= 3) {
            serverRevision = 12;
            serverLibraries = serverLibraries.map(l => l.id === 'existing'
              ? {...l, revision: 12, results: [{path: 'refreshed.sofa', role: 'human_hrtf', duplicate: false}]}
              : {...l, revision: 12});
            st.status = 'complete';
            return {ok: true, status: 200, json: async () => ({scanId: 102, status: 'complete', revision: 12, changed: true, results: [{path: 'refreshed.sofa', role: 'human_hrtf', duplicate: false}], summary: {total: 1}, library: {id: 'existing', revision: 12}})};
          }
          if (id === '105' && st.polls >= 2) {
            st.status = 'failed';
            return {ok: true, status: 200, json: async () => ({scanId: 105, status: 'failed', results: [], summary: {}, error: 'BinauralInspectFailed'})};
          }
          return {ok: true, status: 200, json: async () => ({scanId: Number(id), status: 'running', results: [], summary: {}})};
        }
        return {ok: true, status: 200, json: async () => ({})};
      },
    });

    const asyncPanel = new SofaLibraryPanel({container: dom.container, client: asyncClient, scanPollIntervalMs: 5});
    await asyncPanel.refresh(true);
    assert.equal(libraryFetches, 1);
    assert.equal(asyncPanel.manifestRevision, 10);

    // 1. Async scan polls until complete, stays busy while running, and only refreshes after completion
    const scanPromise = asyncPanel.scan('D:/async-new', 'NewPack');
    await new Promise(resolve => setTimeout(resolve, 2));
    assert.equal(asyncPanel.busyAction?.kind, 'scan');
    assert.equal(libraryFetches, 1, 'must not refresh libraries while async scan is still running');
    const scanResult = await scanPromise;
    assert.equal(scanResult.status, 'complete');
    assert.ok((statusPolls.get('101') ?? 0) >= 3);
    assert.equal(libraryFetches, 2);
    assert.equal(asyncPanel.busyAction, null);
    assert.equal(asyncPanel.manifestRevision, 11);
    assert.equal(asyncPanel.draftPath, '');
    assert.ok(asyncPanel.libraries.some(item => item.id === 'new-pack'));
    assert.equal(asyncClient.activeScans.has(101), false);

    // 2. Async rescan polls until complete and refreshes to updated entries
    const rescanPromise = asyncPanel.rescanLibrary(asyncPanel.libraries.find(item => item.id === 'existing'));
    await new Promise(resolve => setTimeout(resolve, 2));
    assert.equal(asyncPanel.busyAction?.kind, 'rescan');
    assert.equal(libraryFetches, 2, 'must not refresh libraries while async rescan is still running');
    const rescanResult = await rescanPromise;
    assert.equal(rescanResult.status, 'complete');
    assert.ok((statusPolls.get('102') ?? 0) >= 3);
    assert.equal(libraryFetches, 3);
    assert.equal(asyncPanel.manifestRevision, 12);
    assert.equal(asyncPanel.libraries.find(item => item.id === 'existing')?.results?.[0]?.path, 'refreshed.sofa');

    // 3. Clicking Cancel scan while async scan is polling sends POST /libraries/scan/:id/cancel and does not refresh stale data
    const cancelScanPromise = asyncPanel.scan('D:/slow-cancel', 'CancelPack');
    await new Promise(resolve => setTimeout(resolve, 12));
    assert.equal(asyncPanel.busyAction?.kind, 'scan');
    assert.equal(asyncPanel.activeScanId, 103);
    const cancelBtn = dom.container.querySelector('[data-sofa-library-action="cancel-scan"]');
    assert.ok(cancelBtn);
    cancelBtn.dispatch('click');
    const cancelOutcome = await cancelScanPromise;
    assert.equal(cancelOutcome?.cancelled, true);
    assert.ok(cancelCalls.includes('103'), 'expected backend cancel endpoint to be called for scan 103');
    assert.equal(libraryFetches, 3, 'cancelled scan must not trigger stale library refresh');
    assert.equal(asyncPanel.busyAction, null);
    assert.equal(asyncPanel.draftPath, 'D:/slow-cancel');
    assert.match(dom.container.querySelector('[data-sofa-library-status-text]')?.textContent ?? '', /Scan cancelled/);

    // 4. Cancelling async rescan also calls POST /libraries/scan/:id/cancel
    const cancelRescanPromise = asyncPanel.rescanLibrary({id: 'cancel-lib', name: 'CancelLib'});
    await new Promise(resolve => setTimeout(resolve, 12));
    assert.equal(asyncPanel.busyAction?.kind, 'rescan');
    assert.equal(asyncPanel.activeScanId, 104);
    dom.container.querySelector('[data-sofa-library-action="cancel-scan"]').dispatch('click');
    const cancelRescanOutcome = await cancelRescanPromise;
    assert.equal(cancelRescanOutcome?.cancelled, true);
    assert.ok(cancelCalls.includes('104'), 'expected backend cancel endpoint to be called for rescan 104');
    assert.equal(libraryFetches, 3);
    assert.equal(asyncPanel.busyAction, null);

    // 5. Async scan terminal failed state rejects with backend error code and keeps draftPath
    await assert.rejects(
      () => asyncPanel.scan('D:/broken-pack', 'FailPack'),
      error => error?.code === 'BinauralInspectFailed',
    );
    assert.equal(asyncPanel.error?.code, 'BinauralInspectFailed');
    assert.equal(asyncPanel.draftPath, 'D:/broken-pack');
    assert.equal(asyncPanel.busyAction, null);

    // 6. Async scan client-side timeout during polling cancels backend scan and shows localized timeout status
    const timeoutPanel = new SofaLibraryPanel({container: dom.container, client: asyncClient, scanTimeoutMs: 35, scanPollIntervalMs: 10});
    await assert.rejects(
      () => timeoutPanel.scan('D:/hung-pack', 'TimeoutPack'),
      error => error?.code === 'RequestTimeout' && error?.name === 'TimeoutError',
    );
    assert.ok(cancelCalls.includes('106'), 'timed-out async scan should cancel backend job');
    assert.equal(timeoutPanel.statusTone, 'error');
    assert.match(dom.container.querySelector('[data-sofa-library-status-text]')?.textContent ?? '', /Scan timed out/);

    // 7. Minimal client with scanStatus/cancel (without scanUntilDone) still polls until complete
    let fallbackPolls = 0;
    let fallbackRefreshes = 0;
    const fallbackPanel = new SofaLibraryPanel({
      container: null,
      scanPollIntervalMs: 5,
      client: {
        scan: async () => ({scanId: 201, status: 'running', results: [], summary: {}}),
        scanStatus: async () => {
          fallbackPolls += 1;
          return fallbackPolls < 2
            ? {scanId: 201, status: 'running', results: [], summary: {}}
            : {scanId: 201, status: 'complete', revision: 15, results: [], summary: {}, library: {id: 'fb-lib', revision: 15}};
        },
        libraries: async () => { fallbackRefreshes += 1; return {revision: 15, libraries: [{id: 'fb-lib', revision: 15, results: []}]}; },
      },
    });
    const fbRes = await fallbackPanel.scan('D:/fallback');
    assert.equal(fbRes.status, 'complete');
    assert.equal(fallbackPolls, 2);
    assert.equal(fallbackRefreshes, 1);
    assert.equal(fallbackPanel.manifestRevision, 15);

    console.log('SOFA panel async scan/rescan polling, cancel, failure, and timeout tests passed');
  } finally {
    dom.restore();
  }
}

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

    // Hybrid mode: room blocked, head allowed, wizard button rendered (and omitted when onStartWizard is null).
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

    const noWizardHost = new MockNode('div');
    const noWizardPanel = new SofaLibraryPanel({
      container: noWizardHost,
      client: {libraries: async () => ({libraries: mockLibs})},
      getConfig: () => hybridConfig,
      onStartWizard: null,
    });
    await noWizardPanel.refresh(true);
    assert.equal(noWizardHost.findAll(n => n.dataset.sofaLibraryAction === 'wizard').length, 0, 'Wizard button omitted when onStartWizard is null');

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

// Regression: local SOFA library errors use neutral fallback (never CatalogDownloadFailed) and render role="alert"
{
  const prevLang = getLanguage();
  const prevDoc = globalThis.document;
  const makeNode = (tag) => ({
    tagName: tag.toUpperCase(),
    className: '',
    textContent: '',
    children: [],
    attrs: {},
    dataset: {},
    append(...items) { for (const item of items) if (item && typeof item === 'object') this.children.push(item); },
    replaceChildren(...items) { this.children = []; this.append(...items); },
    setAttribute(name, value) { this.attrs[name] = String(value); },
    getAttribute(name) { return this.attrs[name] ?? null; },
    addEventListener() {},
    querySelectorAll(cls) {
      const out = [];
      const walk = (n) => {
        for (const c of n.children) {
          if (c.className.split(/\s+/).includes(cls.slice(1))) out.push(c);
          walk(c);
        }
      };
      walk(this);
      return out;
    },
  });
  globalThis.document = {createElement: makeNode};
  try {
    for (const locale of ['en', 'zh']) {
      setLanguage(locale);
      for (const code of ['InvalidPath', 'NotFound', 'InvalidLibraryPatch', 'InvalidLibraryFile', 'BackendUnavailable']) {
        const container = makeNode('div');
        const panel = new SofaLibraryPanel({container, client: {catalog: async () => ({packs: []})}});
        panel.error = Object.assign(new Error(code), {code});
        panel.catalogError = Object.assign(new Error('UnknownCatalogToken'), {code: 'UnknownCatalogToken'});
        panel.render();
        const errs = container.querySelectorAll('.sofa-library-error');
        assert.equal(errs.length, 2, `${locale}: expected local and catalog error paragraphs`);
        assert.equal(errs[0].getAttribute('role'), 'alert', `${locale}: local error must have role="alert"`);
        assert.equal(errs[1].getAttribute('role'), 'alert', `${locale}: catalog error must have role="alert"`);
        assert.ok(errs[0].textContent.includes(t(`config.err.${code}`, {}, locale)), `${locale}: local error must localize ${code}`);
        assert.ok(!errs[0].textContent.includes(code), `${locale}: local error must not leak ${code}`);
        assert.ok(!errs[0].textContent.includes(t('config.err.CatalogDownloadFailed', {}, locale)), `${locale}: local error must not show CatalogDownloadFailed`);
        assert.ok(errs[1].textContent.includes(t('config.err.CatalogDownloadFailed', {}, locale)), `${locale}: catalog error must fall back to CatalogDownloadFailed`);
      }
      const unknownContainer = makeNode('div');
      const unknownPanel = new SofaLibraryPanel({container: unknownContainer, client: {}});
      unknownPanel.error = Object.assign(new Error('UnknownLocalFailure'), {code: 'UnknownLocalFailure'});
      unknownPanel.render();
      const [localErr] = unknownContainer.querySelectorAll('.sofa-library-error');
      assert.equal(localErr.getAttribute('role'), 'alert');
      assert.ok(localErr.textContent.includes(t('config.err.LibraryOperationFailed', {}, locale)));
      assert.ok(!localErr.textContent.includes('UnknownLocalFailure'));
      assert.ok(!localErr.textContent.includes(t('config.err.CatalogDownloadFailed', {}, locale)));
    }
  } finally {
    setLanguage(prevLang);
    globalThis.document = prevDoc;
  }
}
console.log('SOFA library local error localization and role="alert" regression tests passed');
