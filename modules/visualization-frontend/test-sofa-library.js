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
const fiveLeft = ['left1.wav', 'left2.wav', 'left3.wav', 'left4.wav', 'left5.wav'];
const fiveRight = ['right1.wav', 'right2.wav', 'right3.wav', 'right4.wav', 'right5.wav'];
const compiled = await extendedClient.compilePersonalL1({sensitivity: 'nominal', leftFiles: fiveLeft, rightFiles: fiveRight});
assert.equal(compiled.digest.length, 64);
assert.deepEqual(JSON.parse(calls[1].options.body), {sofaPath: 'head.sofa', mode: 'timbre'});
assert.deepEqual(JSON.parse(calls[2].options.body), {action: 'preview', previewId: 'preview-1', sofaPath: 'head.sofa'});
assert.equal(calls[2].options.keepalive, undefined);
assert.deepEqual(JSON.parse(calls[3].options.body), {action: 'restore', previewId: 'preview-1'});
assert.equal(calls[3].options.keepalive, true);
assert.deepEqual(JSON.parse(calls[4].options.body), {action: 'restore', previewId: 'preview-1'});
assert.equal(calls[4].options.keepalive, true);
assert.deepEqual(JSON.parse(calls[5].options.body), {sensitivity: 'nominal', leftFiles: fiveLeft, rightFiles: fiveRight});
let l1Http400Error;
const l1ErrorClient = new SofaLibraryClient({
  fetchImpl: async () => ({
    ok: false,
    status: 400,
    json: async () => ({ok: false, error: 'InsufficientMeasurements', detail: 'exactly five reseatings are required per ear'}),
  }),
});
try { await l1ErrorClient.compilePersonalL1({sensitivity: 'nominal', leftFiles: fiveLeft.slice(0, 4), rightFiles: fiveRight}); } catch (error) { l1Http400Error = error; }
assert.equal(l1Http400Error?.status, 400);
assert.equal(l1Http400Error?.code, 'InsufficientMeasurements');
assert.equal(l1Http400Error?.body?.detail, 'exactly five reseatings are required per ear');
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
      this.parentNode = null;
      this.focused = false;
    }
    setAttribute(key, value) { this.attrs[key] = String(value); }
    getAttribute(key) { return this.attrs[key] ?? null; }
    removeAttribute(key) { delete this.attrs[key]; }
    focus() { this.focused = true; }
    remove() {
      if (!this.parentNode) return;
      this.parentNode.children = this.parentNode.children.filter(child => child !== this);
      this.parentNode = null;
    }
    append(...nodes) {
      for (const node of nodes) {
        if (node) {
          node.parentNode = this;
          this.children.push(node);
        }
      }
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

// Unified scan runner error semantics: scan() rethrows timeouts/failures while rescanLibrary() returns null
{
  const dom = createFakeDom();
  try {
    let nextScanError = null;
    let nextRescanError = null;
    const sonicomLib = {id: 'sonicom', name: 'SONICOM', revision: 4, enabled: true, results: []};
    const errorPanel = new SofaLibraryPanel({
      container: dom.container,
      scanTimeoutMs: 15000,
      client: {
        libraries: async () => ({revision: 4, libraries: [sonicomLib]}),
        scan: async () => { throw nextScanError; },
        rescan: async () => { throw nextRescanError; },
      },
    });
    await errorPanel.refresh(true);

    // 1. scan() rethrows RequestTimeout and exposes localized timeout status
    const scanTimeoutError = Object.assign(new Error('Request timed out'), {code: 'RequestTimeout', timeoutMs: 15000});
    nextScanError = scanTimeoutError;
    await assert.rejects(() => errorPanel.scan('D:/slow-sofa-pack', 'Slow Pack'), err => err === scanTimeoutError);
    assert.equal(errorPanel.busyAction, null);
    assert.equal(errorPanel.activeScanController, null);
    assert.equal(errorPanel.error, null);
    assert.equal(errorPanel.statusTone, 'error');
    assert.equal(dom.container.querySelector('[data-sofa-library-status]')?.dataset.tone, 'error');
    assert.match(dom.container.querySelector('[data-sofa-library-status-text]')?.textContent ?? '', /Scan timed out after 15s/);

    // 2. scan() rethrows non-abort failure errors and records panel error
    const scanFailureError = new Error('Disk read failed');
    nextScanError = scanFailureError;
    await assert.rejects(() => errorPanel.scan('D:/broken-sofa-pack', 'Broken Pack'), err => err === scanFailureError);
    assert.equal(errorPanel.busyAction, null);
    assert.equal(errorPanel.activeScanController, null);
    assert.equal(errorPanel.error, scanFailureError);
    assert.match(dom.container.children.find(node => node.className === 'sofa-library-error')?.textContent ?? '', /Disk read failed/);

    // 3. rescanLibrary() returns null on RequestTimeout and exposes localized timeout status
    const rescanTimeoutError = Object.assign(new Error('Request timed out'), {code: 'RequestTimeout', timeoutMs: 15000});
    nextRescanError = rescanTimeoutError;
    const timeoutResult = await errorPanel.rescanLibrary(sonicomLib);
    assert.equal(timeoutResult, null);
    assert.equal(errorPanel.busyAction, null);
    assert.equal(errorPanel.activeScanController, null);
    assert.equal(errorPanel.error, null);
    assert.equal(errorPanel.statusTone, 'error');
    assert.equal(dom.container.querySelector('[data-sofa-library-status]')?.dataset.tone, 'error');
    assert.match(dom.container.querySelector('[data-sofa-library-status-text]')?.textContent ?? '', /Scan timed out after 15s/);

    // 4. rescanLibrary() returns null on non-abort failure errors and records panel error
    const rescanFailureError = new Error('Permission denied');
    nextRescanError = rescanFailureError;
    const failureResult = await errorPanel.rescanLibrary(sonicomLib);
    assert.equal(failureResult, null);
    assert.equal(errorPanel.busyAction, null);
    assert.equal(errorPanel.activeScanController, null);
    assert.equal(errorPanel.error, rescanFailureError);
    assert.match(dom.container.children.find(node => node.className === 'sofa-library-error')?.textContent ?? '', /Permission denied/);

    console.log('SOFA panel scan vs rescanLibrary timeout and failure semantics tests passed');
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
hasRuleWithProps(sofaWizardCss, '\\.sofa-library-empty\\s*', [/min-width:\s*0/, /grid-template-columns:\s*minmax\(0,\s*1fr\)/, /var\(--bg-well\)/, /var\(--border-control\)/]);
hasRuleWithProps(sofaWizardCss, '\\.sofa-library-badge\\s*', [/var\(--bg-well\)/, /var\(--border-control\)/, /var\(--ink-secondary\)/]);
hasRuleWithProps(sofaWizardCss, "\\.sofa-library-row\\[data-enabled='false'\\] button\\[data-sofa-library-action='toggle'\\]", [/var\(--accent\)/]);
hasRuleWithProps(sofaWizardCss, "\\.sofa-library-import input\\[aria-invalid='true'\\]", [/var\(--danger\)/]);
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

// Full state cues, empty state, empty-path validation, post-scan summaries, and download concurrency lock (EN & ZH)
{
  const prevLocale = getLanguage();
  try {
    for (const locale of ['en', 'zh']) {
      setLanguage(locale);
      const dom = createFakeDom();
      try {
        // 1. Empty state card with and without catalog packs, plus quick-start actions
        const emptyClient = {
          libraries: async () => ({revision: 1, libraries: []}),
          catalog: async () => ({
            defaultRoot: 'D:/sofas',
            packs: [{id: 'sadie2-v2-2-human-48k', name: 'SADIE II', subjectCount: 18, sampleRateHz: 48000, approxSizeMb: 170, license: 'Apache-2.0', commercialSafe: true}],
          }),
          scan: async () => { throw new Error('scan should not be called'); },
        };
        const emptyPanel = new SofaLibraryPanel({container: dom.container, client: emptyClient});
        await emptyPanel.refresh(true);
        const emptyCard = dom.container.querySelector('[data-sofa-library-empty="true"]');
        assert.ok(emptyCard, `${locale}: empty state card must render when libraries is empty`);
        const focusPathBtn = emptyCard.querySelector('[data-sofa-library-action="focus-path"]');
        const openCatalogBtn = emptyCard.querySelector('[data-sofa-library-action="open-catalog"]');
        assert.ok(focusPathBtn && openCatalogBtn, `${locale}: both empty-state quick-start actions must render when catalog packs exist`);
        focusPathBtn.dispatch('click');
        assert.equal(dom.container.querySelector('[data-sofa-library-input="path"]').focused, true, `${locale}: focus-path action must focus path input`);
        openCatalogBtn.dispatch('click');
        assert.equal(emptyPanel.catalogOpen, true, `${locale}: open-catalog action must open catalog disclosure`);
        assert.equal(dom.container.querySelector('[data-sofa-catalog="true"]').open, true);
        assert.equal(dom.container.querySelector('[data-sofa-catalog-summary="true"]').focused, true);

        // Omit catalog button when no catalog packs are available, and omit empty card when error is set
        emptyPanel.catalogPacks = [];
        emptyPanel.render();
        assert.ok(dom.container.querySelector('[data-sofa-library-empty="true"]'));
        assert.equal(dom.container.querySelector('[data-sofa-library-action="open-catalog"]'), null);
        emptyPanel.error = new Error('Offline');
        emptyPanel.render();
        assert.equal(dom.container.querySelector('[data-sofa-library-empty="true"]'), null, `${locale}: empty state must not render when error is present`);
        emptyPanel.error = null;
        emptyPanel.render();

        // 2. Empty and whitespace path submits show inline validation, set aria-invalid, focus path input, and clear on input
        let emptyScanCalls = 0;
        emptyClient.scan = async () => { emptyScanCalls += 1; return {library: {id: 'never'}}; };
        const form = dom.container.querySelector('[data-sofa-library-form="true"]');
        const pathInput = dom.container.querySelector('[data-sofa-library-input="path"]');
        pathInput.value = '   ';
        form.dispatch('submit');
        assert.equal(emptyScanCalls, 0, `${locale}: whitespace submit must not call client.scan()`);
        assert.ok(emptyPanel.pathValidationError.length > 0, `${locale}: pathValidationError must be populated`);
        const invalidatedPath = dom.container.querySelector('[data-sofa-library-input="path"]');
        assert.equal(invalidatedPath.getAttribute('aria-invalid'), 'true');
        assert.equal(invalidatedPath.focused, true);
        const pathErrNode = dom.container.querySelector('[data-sofa-library-path-error="true"]');
        assert.ok(pathErrNode && pathErrNode.textContent === emptyPanel.pathValidationError);
        invalidatedPath.value = 'D:/sofas/kemar';
        invalidatedPath.dispatch('input');
        assert.equal(emptyPanel.pathValidationError, '');
        assert.equal(invalidatedPath.getAttribute('aria-invalid'), null);
        assert.equal(dom.container.querySelector('[data-sofa-library-path-error="true"]'), null);

        // 3. Disabled library row cues, blocked Use profile & wizard, setProfile guard, Rescan/Remove preserved, and re-enable recovery
        const kemarHead = {path: 'D:/heads/kemar_48k.sofa', role: 'human_hrtf', duplicate: false};
        const activeHead = {path: 'D:/heads/p0203.sofa', role: 'human_hrtf', duplicate: false};
        const rejectedHead = {path: 'D:/heads/bad.sofa', role: 'rejected', reason: 'UnsupportedSOFAConvention'};
        const activeRoom = {path: 'D:/rooms/hall.sofa', role: 'room_brir', duplicate: false};
        let libRevision = 10;
        let libs = [
          {id: 'lib-active', name: 'Active Pack', revision: 10, enabled: true, results: [activeHead, activeRoom, rejectedHead]},
          {id: 'lib-kemar', name: 'KEMAR Reference', revision: 10, enabled: false, results: [kemarHead]},
        ];
        let wizardCalls = 0;
        let configChanges = 0;
        const cfg = {binaural: {mode: 'hybrid', sofaFile: 'D:/heads/current.sofa', brirFile: 'D:/rooms/current.sofa'}};
        let scanCalls = 0;
        let rescanCalls = 0;
        let updateCalls = 0;
        let refreshCalls = 0;
        let releaseDownload = null;
        const fullClient = {
          libraries: async () => {
            refreshCalls += 1;
            return {revision: libRevision, libraries: libs.map(l => ({...l, results: l.results.slice()}))};
          },
          catalog: async () => ({
            defaultRoot: 'D:/sofas',
            packs: [{id: 'sadie2-v2-2-human-48k', name: 'SADIE II', subjectCount: 18, sampleRateHz: 48000, approxSizeMb: 170, license: 'Apache-2.0', commercialSafe: true}],
          }),
          update: async (id, patch) => {
            updateCalls += 1;
            libRevision += 1;
            libs = libs.map(item => (item.id === id ? {...item, enabled: patch.enabled, revision: libRevision} : {...item, revision: libRevision}));
            return {revision: libRevision, library: libs.find(item => item.id === id)};
          },
          scan: async () => {
            scanCalls += 1;
            libRevision += 1;
            const scanned = {
              id: 'lib-scanned',
              name: 'Scanned Pack',
              revision: libRevision,
              enabled: true,
              results: [
                {path: 'D:/new/h1.sofa', role: 'human_hrtf', duplicate: false},
                {path: 'D:/new/h2.sofa', role: 'rejected', reason: 'bad'},
                {path: 'D:/new/r1.sofa', role: 'room_brir', duplicate: false},
              ],
            };
            libs = [...libs, scanned];
            return {revision: libRevision, library: scanned};
          },
          rescan: async id => {
            rescanCalls += 1;
            libRevision += 1;
            libs = libs.map(item => (item.id === id ? {
              ...item,
              revision: libRevision,
              results: [
                kemarHead,
                {path: 'D:/heads/kemar_dup.sofa', role: 'human_hrtf', duplicate: true},
                {path: 'D:/rooms/kemar_room.sofa', role: 'room_brir', duplicate: false},
              ],
            } : item));
            return {revision: libRevision, library: libs.find(item => item.id === id)};
          },
          startCatalogDownload: async () => ({downloadId: 'dl-lock-1', status: 'downloading'}),
          waitCatalogDownload: async () => new Promise(resolve => {
            releaseDownload = () => resolve({downloadId: 'dl-lock-1', status: 'complete', completed: 1, total: 1});
          }),
          cancelCatalogDownload: async () => ({downloadId: 'dl-lock-1', status: 'cancelled'}),
        };

        const fullPanel = new SofaLibraryPanel({
          container: dom.container,
          client: fullClient,
          getConfig: () => cfg,
          onChange: () => { configChanges += 1; },
          onStartWizard: () => { wizardCalls += 1; },
        });
        await fullPanel.refresh(true);

        const activeRow = dom.container.querySelector('[data-library-id="lib-active"]');
        const kemarRow = dom.container.querySelector('[data-library-id="lib-kemar"]');
        assert.equal(activeRow.dataset.enabled, 'true');
        assert.equal(kemarRow.dataset.enabled, 'false');
        assert.equal(activeRow.querySelector('[data-sofa-library-badge="disabled"]'), null);
        const disabledBadge = kemarRow.querySelector('[data-sofa-library-badge="disabled"]');
        assert.ok(disabledBadge && disabledBadge.textContent === (locale === 'zh' ? '已禁用' : 'Disabled'));
        assert.ok(kemarRow.querySelector('[data-sofa-library-disabled-hint="true"]'));
        assert.equal(kemarRow.querySelector('[data-sofa-library-action="rescan"]').disabled, false, `${locale}: Rescan remains enabled on disabled library`);
        assert.equal(kemarRow.querySelector('[data-sofa-library-action="remove"]').disabled, false, `${locale}: Remove remains enabled on disabled library`);

        const kemarUse = kemarRow.querySelector('[data-sofa-library-action="use"]');
        const kemarWiz = kemarRow.querySelector('[data-sofa-library-action="wizard"]');
        assert.equal(kemarUse.disabled, true);
        assert.equal(kemarUse.getAttribute('aria-disabled'), 'true');
        assert.ok((kemarUse.getAttribute('title') ?? '').length > 0);
        assert.equal(kemarWiz.disabled, true);
        assert.equal(kemarWiz.getAttribute('aria-disabled'), 'true');
        assert.ok((kemarWiz.getAttribute('title') ?? '').length > 0);

        kemarUse.dispatch('click');
        kemarWiz.dispatch('click');
        assert.equal(wizardCalls, 0);
        assert.equal(configChanges, 0);
        assert.equal(fullPanel.setProfile(kemarHead), false, `${locale}: direct setProfile() on disabled library entry must return false`);
        assert.equal(cfg.binaural.sofaFile, 'D:/heads/current.sofa');
        assert.equal(configChanges, 0);

        // Re-enable KEMAR Reference and verify controls recover immediately
        kemarRow.querySelector('[data-sofa-library-action="toggle"]').dispatch('click');
        await new Promise(resolve => setTimeout(resolve, 10));
        const reenabledKemar = dom.container.querySelector('[data-library-id="lib-kemar"]');
        assert.equal(reenabledKemar.dataset.enabled, 'true');
        assert.equal(reenabledKemar.querySelector('[data-sofa-library-badge="disabled"]'), null);
        assert.equal(reenabledKemar.querySelector('[data-sofa-library-action="use"]').disabled, false);
        assert.equal(reenabledKemar.querySelector('[data-sofa-library-action="wizard"]').disabled, false);
        assert.equal(fullPanel.setProfile(kemarHead), true);
        assert.equal(cfg.binaural.sofaFile, 'D:/heads/kemar_48k.sofa');

        // 4. Completed scan() and rescanLibrary() leave persistent summary banners with accepted/rejected counts
        await fullPanel.scan('D:/new-pack', 'Scanned Pack');
        const scanStatus = dom.container.querySelector('[data-sofa-library-status-text="true"]')?.textContent ?? '';
        assert.equal(fullPanel.statusText, scanStatus);
        if (locale === 'zh') {
          assert.equal(scanStatus, '扫描完成：头部接受 1，拒绝 1。房间接受 1，拒绝 0。');
        } else {
          assert.equal(scanStatus, 'Scan complete: Head accepted 1, rejected 1. Room accepted 1, rejected 0.');
        }

        await fullPanel.rescanLibrary(libs.find(item => item.id === 'lib-kemar'));
        const rescanStatus = dom.container.querySelector('[data-sofa-library-status-text="true"]')?.textContent ?? '';
        assert.equal(fullPanel.statusText, rescanStatus);
        if (locale === 'zh') {
          assert.equal(rescanStatus, '扫描完成：头部接受 1，拒绝 1。房间接受 1，拒绝 0。');
        } else {
          assert.equal(rescanStatus, 'Scan complete: Head accepted 1, rejected 1. Room accepted 1, rejected 0.');
        }

        // 5. Active catalog download locks all local controls, shows busy status, and guards local mutations
        const scanBefore = scanCalls;
        const rescanBefore = rescanCalls;
        const updateBefore = updateCalls;
        const refreshBefore = refreshCalls;
        const pendingDownload = fullPanel.downloadSelectedCatalog({
          packIds: ['sadie2-v2-2-human-48k'],
          acknowledgeLicense: true,
          intervalMs: 1,
        });
        assert.equal(fullPanel.downloadActive, true);
        assert.equal(dom.container.querySelector('[data-sofa-library-input="path"]').disabled, true);
        assert.equal(dom.container.querySelector('[data-sofa-library-input="name"]').disabled, true);
        assert.equal(dom.container.querySelector('[data-sofa-library-action="scan"]').disabled, true);
        assert.equal(dom.container.querySelector('[data-sofa-library-action="refresh"]').disabled, true);
        const lockedRow = dom.container.querySelector('[data-library-id="lib-kemar"]');
        assert.equal(lockedRow.querySelector('[data-sofa-library-action="toggle"]').disabled, true);
        assert.equal(lockedRow.querySelector('[data-sofa-library-action="rescan"]').disabled, true);
        assert.equal(lockedRow.querySelector('[data-sofa-library-action="remove"]').disabled, true);
        const busyText = dom.container.querySelector('[data-sofa-library-status-text="true"]')?.textContent ?? '';
        assert.ok(busyText.length > 0 && busyText !== rescanStatus, `${locale}: status bar must show download busy message`);

        assert.equal(await fullPanel.scan('D:/blocked'), null);
        assert.equal(await fullPanel.rescanLibrary(libs[0]), null);
        await fullPanel.runRefresh();
        assert.equal(await fullPanel.runAction('toggle', libs[0], () => fullClient.update(libs[0].id, {enabled: false, revision: libRevision})), null);
        dom.container.querySelector('[data-sofa-library-input="path"]').value = 'D:/blocked';
        dom.container.querySelector('[data-sofa-library-form="true"]').dispatch('submit');
        assert.equal(scanCalls, scanBefore);
        assert.equal(rescanCalls, rescanBefore);
        assert.equal(updateCalls, updateBefore);
        assert.equal(refreshCalls, refreshBefore);

        releaseDownload();
        await pendingDownload;
        assert.equal(fullPanel.downloadActive, false);
        assert.equal(dom.container.querySelector('[data-sofa-library-input="path"]').disabled, false);
        assert.equal(dom.container.querySelector('[data-sofa-library-action="scan"]').disabled, false);
        assert.equal(dom.container.querySelector('[data-sofa-library-action="refresh"]').disabled, false);
      } finally {
        dom.restore();
      }
    }
  } finally {
    setLanguage(prevLocale);
  }
}
console.log('SOFA library disabled state, empty state, validation, scan summary, and download lock tests passed (en & zh)');

// Regression: async scan() and rescanLibrary() polling (scanUntilDone & scanStatus fallback), cancellation, failure, and timeout
{
  const prevLocale = getLanguage();
  setLanguage('en');
  const dom = createFakeDom();
  try {
    let manifestRev = 1;
    let manifestLibs = [
      {
        id: 'lib-existing',
        name: 'Existing Pack',
        revision: 1,
        enabled: true,
        results: [{path: 'D:/old/h1.sofa', role: 'human_hrtf', duplicate: false}],
      },
    ];
    let libraryFetchCount = 0;
    const cancelCalls = [];
    const pollCounts = new Map();
    let releaseScanPoll = null;
    let releaseRescanPoll = null;
    let cancelScanPollStarted = null;
    let cancelRescanPollStarted = null;

    const asyncClient = new SofaLibraryClient({
      base: '/api/web/binaural',
      fetchImpl: async (url, options = {}) => {
        if (url === '/api/web/binaural/libraries') {
          libraryFetchCount += 1;
          return {
            ok: true,
            status: 200,
            json: async () => ({
              revision: manifestRev,
              libraries: manifestLibs.map(lib => ({...lib, results: lib.results.slice()})),
            }),
          };
        }
        if (url === '/api/web/binaural/libraries/scan' && options.method === 'POST') {
          const body = JSON.parse(options.body);
          if (body.name === 'Async Complete') {
            return {ok: true, status: 202, json: async () => ({scanId: 'scan-async-1', status: 'running'})};
          }
          if (body.name === 'Async Cancel') {
            return {ok: true, status: 202, json: async () => ({scanId: 'scan-cancel-1', status: 'running'})};
          }
          if (body.name === 'Server Cancelled') {
            return {ok: true, status: 202, json: async () => ({scanId: 'scan-srv-cancel', status: 'running'})};
          }
          if (body.name === 'Server Failed') {
            return {ok: true, status: 202, json: async () => ({scanId: 'scan-srv-fail', status: 'running'})};
          }
          if (body.name === 'Async Timeout') {
            return {ok: true, status: 202, json: async () => ({scanId: 'scan-timeout-1', status: 'running'})};
          }
        }
        if (url === '/api/web/binaural/libraries/lib-existing/rescan' && options.method === 'POST') {
          const rescanAttempt = (pollCounts.get('rescan-starts') ?? 0) + 1;
          pollCounts.set('rescan-starts', rescanAttempt);
          if (rescanAttempt === 1) {
            return {ok: true, status: 202, json: async () => ({scanId: 'rescan-async-1', status: 'running'})};
          }
          if (rescanAttempt === 2) {
            return {ok: true, status: 202, json: async () => ({scanId: 'rescan-cancel-1', status: 'running'})};
          }
          return {ok: true, status: 202, json: async () => ({scanId: 'rescan-fail-1', status: 'running'})};
        }
        const cancelMatch = url.match(/\/libraries\/scan\/([^/]+)\/cancel$/);
        if (cancelMatch && options.method === 'POST') {
          cancelCalls.push(decodeURIComponent(cancelMatch[1]));
          return {ok: true, status: 200, json: async () => ({scanId: decodeURIComponent(cancelMatch[1]), status: 'cancelled'})};
        }
        const statusMatch = url.match(/\/libraries\/scan\/([^/]+)$/);
        if (statusMatch) {
          const id = decodeURIComponent(statusMatch[1]);
          const count = (pollCounts.get(id) ?? 0) + 1;
          pollCounts.set(id, count);
          if (id === 'scan-async-1') {
            if (count === 1) {
              await new Promise(resolve => { releaseScanPoll = resolve; });
              return {ok: true, status: 200, json: async () => ({scanId: id, status: 'running'})};
            }
            manifestRev = 2;
            const newLib = {
              id: 'lib-async-new',
              name: 'Async Complete',
              revision: 2,
              enabled: true,
              results: [
                {path: 'D:/async/h1.sofa', role: 'human_hrtf', duplicate: false},
                {path: 'D:/async/h2.sofa', role: 'human_hrtf', duplicate: false},
                {path: 'D:/async/h3.sofa', role: 'rejected', reason: 'bad'},
                {path: 'D:/async/r1.sofa', role: 'room_brir', duplicate: false},
              ],
            };
            manifestLibs = [...manifestLibs, newLib];
            return {ok: true, status: 200, json: async () => ({scanId: id, status: 'complete', results: newLib.results, summary: {}})};
          }
          if (id === 'rescan-async-1') {
            if (count === 1) {
              await new Promise(resolve => { releaseRescanPoll = resolve; });
              return {ok: true, status: 200, json: async () => ({scanId: id, status: 'running'})};
            }
            manifestRev = 3;
            const updatedResults = [
              {path: 'D:/old/h1.sofa', role: 'human_hrtf', duplicate: false},
              {path: 'D:/old/h2.sofa', role: 'human_hrtf', duplicate: false},
              {path: 'D:/old/r1.sofa', role: 'room_brir', duplicate: false},
              {path: 'D:/old/r2.sofa', role: 'room_brir', duplicate: true},
            ];
            manifestLibs = manifestLibs.map(lib => (lib.id === 'lib-existing' ? {...lib, revision: 3, results: updatedResults} : lib));
            return {ok: true, status: 200, json: async () => ({scanId: id, status: 'complete', results: updatedResults, summary: {}})};
          }
          if (id === 'scan-cancel-1') {
            cancelScanPollStarted?.();
            return {ok: true, status: 200, json: async () => ({scanId: id, status: 'running'})};
          }
          if (id === 'rescan-cancel-1') {
            cancelRescanPollStarted?.();
            return {ok: true, status: 200, json: async () => ({scanId: id, status: 'running'})};
          }
          if (id === 'scan-srv-cancel') {
            return {ok: true, status: 200, json: async () => ({scanId: id, status: 'cancelled'})};
          }
          if (id === 'scan-srv-fail' || id === 'rescan-fail-1') {
            return {ok: true, status: 200, json: async () => ({scanId: id, status: 'failed', error: 'BinauralInspectFailed'})};
          }
          if (id === 'scan-timeout-1') {
            return {ok: true, status: 200, json: async () => ({scanId: id, status: 'running'})};
          }
        }
        return {ok: true, status: 200, json: async () => ({})};
      },
    });

    const asyncPanel = new SofaLibraryPanel({
      container: dom.container,
      client: asyncClient,
      scanPollIntervalMs: 5,
    });
    await asyncPanel.refresh(true);
    assert.equal(libraryFetchCount, 1);

    // 1. Async scan(): waits for scanUntilDone polling before refreshing manifest and showing completion summary
    const scanPromise = asyncPanel.scan('D:/async', 'Async Complete');
    await new Promise(resolve => setTimeout(resolve, 10));
    assert.equal(asyncPanel.busyAction?.kind, 'scan');
    assert.equal(asyncPanel.activeScanId, 'scan-async-1');
    assert.equal(libraryFetchCount, 1, 'Manifest must NOT be refreshed while scan is still running');
    assert.ok(dom.container.querySelector('[data-sofa-library-action="cancel-scan"]'));
    releaseScanPoll();
    const scanOutcome = await scanPromise;
    assert.equal(scanOutcome.status, 'complete');
    assert.equal(pollCounts.get('scan-async-1'), 2);
    assert.equal(libraryFetchCount, 2, 'Manifest must be refreshed once scan reaches complete');
    assert.equal(asyncPanel.busyAction, null);
    assert.equal(asyncPanel.activeScanId, null);
    assert.equal(asyncPanel.libraries.some(lib => lib.id === 'lib-async-new'), true);
    assert.equal(asyncPanel.statusText, 'Scan complete: Head accepted 2, rejected 1. Room accepted 1, rejected 0.');
    assert.equal(asyncClient.activeScans.has('scan-async-1'), false);

    // 2. Async rescanLibrary(): waits for scanUntilDone polling before refreshing manifest and summarizing updated counts
    const existingLib = asyncPanel.libraries.find(lib => lib.id === 'lib-existing');
    const rescanPromise = asyncPanel.rescanLibrary(existingLib);
    await new Promise(resolve => setTimeout(resolve, 10));
    assert.equal(asyncPanel.busyAction?.kind, 'rescan');
    assert.equal(asyncPanel.activeScanId, 'rescan-async-1');
    assert.equal(libraryFetchCount, 2, 'Manifest must NOT be refreshed while rescan is still running');
    releaseRescanPoll();
    const rescanOutcome = await rescanPromise;
    assert.equal(rescanOutcome.status, 'complete');
    assert.equal(pollCounts.get('rescan-async-1'), 2);
    assert.equal(libraryFetchCount, 3, 'Manifest must be refreshed once rescan completes');
    assert.equal(asyncPanel.statusText, 'Scan complete: Head accepted 2, rejected 0. Room accepted 1, rejected 1.');
    assert.equal(asyncClient.activeScans.has('rescan-async-1'), false);

    // 3. Cancel during async scan() polling calls POST /cancel, skips manifest refresh, preserves draftPath, shows Scan cancelled
    const scanPollReady = new Promise(resolve => { cancelScanPollStarted = resolve; });
    const cancellingScan = asyncPanel.scan('D:/cancel-me', 'Async Cancel');
    await scanPollReady;
    const cancelBtn1 = dom.container.querySelector('[data-sofa-library-action="cancel-scan"]');
    assert.ok(cancelBtn1 && !cancelBtn1.disabled);
    cancelBtn1.dispatch('click');
    const cancelledScanResult = await cancellingScan;
    assert.equal(cancelledScanResult.cancelled, true);
    assert.deepEqual(cancelCalls, ['scan-cancel-1']);
    assert.equal(libraryFetchCount, 3, 'Cancelled scan must not refresh stale manifest as completed');
    assert.equal(asyncPanel.error, null);
    assert.equal(asyncPanel.busyAction, null);
    assert.equal(asyncPanel.draftPath, 'D:/cancel-me');
    assert.match(asyncPanel.statusText, /Scan cancelled/);

    // 4. Cancel during async rescanLibrary() polling calls POST /cancel and shows Scan cancelled
    const rescanPollReady = new Promise(resolve => { cancelRescanPollStarted = resolve; });
    const cancellingRescan = asyncPanel.rescanLibrary(existingLib);
    await rescanPollReady;
    const cancelBtn2 = dom.container.querySelector('[data-sofa-library-action="cancel-scan"]');
    assert.ok(cancelBtn2 && !cancelBtn2.disabled);
    cancelBtn2.dispatch('click');
    const cancelledRescanResult = await cancellingRescan;
    assert.equal(cancelledRescanResult.cancelled, true);
    assert.deepEqual(cancelCalls, ['scan-cancel-1', 'rescan-cancel-1']);
    assert.equal(libraryFetchCount, 3);
    assert.equal(asyncPanel.error, null);
    assert.equal(asyncPanel.busyAction, null);
    assert.match(asyncPanel.statusText, /Scan cancelled/);

    // 5. Server-side cancelled and failed terminal statuses are handled cleanly (never reported as Scan complete)
    const srvCancelResult = await asyncPanel.scan('D:/srv-cancel', 'Server Cancelled');
    assert.equal(srvCancelResult.cancelled, true);
    assert.equal(asyncPanel.error, null);
    assert.equal(asyncPanel.draftPath, 'D:/srv-cancel');
    assert.match(asyncPanel.statusText, /Scan cancelled/);
    assert.equal(libraryFetchCount, 3);

    await assert.rejects(
      () => asyncPanel.scan('D:/srv-fail', 'Server Failed'),
      error => error?.code === 'BinauralInspectFailed',
    );
    assert.equal(asyncPanel.error?.code, 'BinauralInspectFailed');
    assert.equal(asyncPanel.draftPath, 'D:/srv-fail');
    assert.doesNotMatch(asyncPanel.statusText, /Scan complete/);

    const failedRescan = await asyncPanel.rescanLibrary(existingLib);
    assert.equal(failedRescan, null);
    assert.equal(asyncPanel.error?.code, 'BinauralInspectFailed');
    assert.doesNotMatch(asyncPanel.statusText, /Scan complete/);

    // 6. Timeout during async polling cancels the scan and reports timeout
    const timeoutPanel = new SofaLibraryPanel({
      container: dom.container,
      client: asyncClient,
      scanTimeoutMs: 35,
      scanPollIntervalMs: 10,
    });
    await assert.rejects(
      () => timeoutPanel.scan('D:/timeout-pack', 'Async Timeout'),
      error => error?.name === 'TimeoutError' && error?.code === 'RequestTimeout',
    );
    assert.equal(cancelCalls.includes('scan-timeout-1'), true);
    assert.equal(timeoutPanel.statusTone, 'error');
    assert.match(timeoutPanel.statusText, /timed out/i);

    // 7. Fallback scanStatus + cancel loop when a custom client omits scanUntilDone
    let fallbackPolls = 0;
    const fallbackCancels = [];
    const fallbackClient = {
      libraries: async () => ({revision: 1, libraries: []}),
      scan: async (_inputs, opts) => ({scanId: opts.name === 'cancel' ? 'fb-cancel' : 'fb-ok', status: 'running'}),
      scanStatus: async id => {
        fallbackPolls += 1;
        if (id === 'fb-ok' && fallbackPolls >= 2) {
          return {scanId: id, status: 'complete', results: [{path: 'D:/fb/h.sofa', role: 'human_hrtf', duplicate: false}]};
        }
        return {scanId: id, status: 'running'};
      },
      cancel: async id => {
        fallbackCancels.push(id);
        return {scanId: id, status: 'cancelled'};
      },
    };
    const fallbackPanel = new SofaLibraryPanel({container: dom.container, client: fallbackClient, scanPollIntervalMs: 5});
    const fbDone = await fallbackPanel.scan('D:/fb', 'ok');
    assert.equal(fbDone.status, 'complete');
    assert.equal(fallbackPolls, 2);
    assert.equal(fallbackPanel.statusText, 'Scan complete: Head accepted 1, rejected 0. Room accepted 0, rejected 0.');

    const fbCancelPromise = fallbackPanel.scan('D:/fb-cancel', 'cancel');
    await new Promise(resolve => setTimeout(resolve, 10));
    assert.equal(fallbackPanel.cancelActiveScan(), true);
    const fbCancelled = await fbCancelPromise;
    assert.equal(fbCancelled.cancelled, true);
    assert.deepEqual(fallbackCancels, ['fb-cancel']);
    assert.match(fallbackPanel.statusText, /Scan cancelled/);

    console.log('SOFA panel async scan/rescan polling, cancellation, failure, and timeout regression tests passed');
  } finally {
    dom.restore();
    setLanguage(prevLocale);
  }
}

// Regression & DOM-allocation benchmark: persistent shell, O(1) single-field patching, batched async renders, and shell recovery
{
  const prevLocale = getLanguage();
  setLanguage('en');
  const dom = createFakeDom();
  let createElementCount = 0;
  const rawCreateElement = globalThis.document.createElement;
  globalThis.document.createElement = tag => {
    createElementCount += 1;
    return rawCreateElement(tag);
  };
  const resetCreates = () => { createElementCount = 0; };
  try {
    const makeEntries = (prefix, count) => Array.from({length: count}, (_, idx) => ({
      path: `D:/sofas/${prefix}/subj_${String(idx).padStart(3, '0')}.sofa`,
      role: idx === count - 1 ? 'room_brir' : 'human_hrtf',
      duplicate: false,
    }));
    let benchRevision = 1;
    let benchLibraries = Array.from({length: 6}, (_, libIdx) => ({
      id: `lib-${libIdx}`,
      name: `Collection ${libIdx}`,
      revision: benchRevision,
      enabled: true,
      results: makeEntries(`lib_${libIdx}`, 25),
    }));
    const benchCatalog = [
      {id: 'sonicom-chinese-east-asian-48k', name: 'Extended SONICOM (Chinese & East Asian 48 kHz)', region: 'Chinese / East Asian', subjectCount: 51, sampleRateHz: 48000, approxSizeMb: 137, license: 'Research / mixed', commercialSafe: false, recommendedForChinese: true},
      {id: 'sadie2-v2-2-human-48k', name: 'SADIE II v2-2 (18 Human 48 kHz)', region: 'UK', subjectCount: 18, sampleRateHz: 48000, approxSizeMb: 170, license: 'Apache-2.0', commercialSafe: true, recommendedForChinese: false},
      {id: 'riec-east-asian-human-48k', name: 'RIEC (103 Japanese Human 48 kHz)', region: 'East Asian', subjectCount: 103, sampleRateHz: 48000, approxSizeMb: 472, license: 'Non-profit academic', commercialSafe: false, recommendedForChinese: true},
      {id: 'hutubs-measured-44k', name: 'HUTUBS (96 Subjects Measured 44.1 kHz)', region: 'Germany', subjectCount: 96, sampleRateHz: 44100, approxSizeMb: 180, license: 'CC BY 4.0', commercialSafe: true, recommendedForChinese: false},
    ];
    const benchConfig = {binaural: {mode: 'hybrid', sofaFile: null, brirFile: null}};
    const benchClient = {
      libraries: async () => ({
        revision: benchRevision,
        libraries: benchLibraries.map(lib => ({...lib, results: lib.results.slice()})),
      }),
      catalog: async () => ({defaultRoot: 'D:/sofas', packs: benchCatalog.map(p => ({...p}))}),
      update: async (id, patch) => {
        benchRevision += 1;
        benchLibraries = benchLibraries.map(lib => (lib.id === id ? {...lib, enabled: patch.enabled, revision: benchRevision} : {...lib, revision: benchRevision}));
        return {revision: benchRevision, library: benchLibraries.find(lib => lib.id === id)};
      },
      remove: async id => {
        benchRevision += 1;
        benchLibraries = benchLibraries.filter(lib => lib.id !== id).map(lib => ({...lib, revision: benchRevision}));
        return {revision: benchRevision, removedId: id};
      },
      scan: async () => {
        benchRevision += 1;
        const added = {id: 'lib-6', name: 'Collection 6', revision: benchRevision, enabled: true, results: makeEntries('lib_6', 25)};
        benchLibraries = [...benchLibraries, added];
        return {revision: benchRevision, status: 'complete', library: added};
      },
      rescan: async id => {
        benchRevision += 1;
        benchLibraries = benchLibraries.map(lib => (lib.id === id
          ? {...lib, revision: benchRevision, results: [...lib.results, {path: 'D:/sofas/rescan_extra.sofa', role: 'human_hrtf', duplicate: false}]}
          : {...lib, revision: benchRevision}));
        return {revision: benchRevision, status: 'complete', library: benchLibraries.find(lib => lib.id === id)};
      },
      startCatalogDownload: async () => ({downloadId: 'dl-bench-1', status: 'downloading'}),
      waitCatalogDownload: async () => ({downloadId: 'dl-bench-1', status: 'complete', completed: 1, total: 1}),
    };

    resetCreates();
    const benchPanel = new SofaLibraryPanel({
      container: dom.container,
      client: benchClient,
      getConfig: () => benchConfig,
    });
    await benchPanel.refresh(true);
    const singleFullRenderCreates = createElementCount;
    assert.ok(singleFullRenderCreates >= 450, `Expected large multi-library render to allocate >= 450 nodes, got ${singleFullRenderCreates}`);

    const origForm = dom.container.querySelector('[data-sofa-library-form="true"]');
    const origPathInput = dom.container.querySelector('[data-sofa-library-input="path"]');
    const origCatalog = dom.container.querySelector('[data-sofa-catalog="true"]');
    const origCatalogRow = dom.container.querySelector('[data-catalog-pack-id="sonicom-chinese-east-asian-48k"]');
    const origRows = new Map(benchLibraries.map(lib => [lib.id, dom.container.querySelector(`[data-library-id="${lib.id}"]`)]));
    const assertRowsPreserved = label => {
      for (const [id, node] of origRows.entries()) {
        assert.equal(dom.container.querySelector(`[data-library-id="${id}"]`), node, `${label}: library row ${id} must be preserved in place`);
      }
      assert.equal(dom.container.querySelector('[data-sofa-library-form="true"]'), origForm, `${label}: form node must be preserved`);
      assert.equal(dom.container.querySelector('[data-sofa-library-input="path"]'), origPathInput, `${label}: path input must be preserved`);
      assert.equal(dom.container.querySelector('[data-catalog-pack-id="sonicom-chinese-east-asian-48k"]'), origCatalogRow, `${label}: catalog row must be preserved`);
    };

    // 1. Single-field interactions preserve existing row nodes and allocate O(1) elements
    resetCreates();
    assert.equal(benchPanel.setProfile(benchLibraries[0].results[24], benchLibraries[0]), false);
    assert.ok(dom.container.querySelector('[data-sofa-library-notice="true"]'));
    assert.equal(createElementCount, 0, 'setProfile mismatch notice must allocate 0 elements');
    assertRowsPreserved('setProfile mismatch');

    resetCreates();
    assert.equal(benchPanel.setProfile(benchLibraries[0].results[0], benchLibraries[0]), true);
    assert.equal(dom.container.querySelector('[data-sofa-library-notice="true"]'), null);
    assert.equal(createElementCount, 0, 'setProfile accept must allocate 0 elements');
    assertRowsPreserved('setProfile accept');

    resetCreates();
    origPathInput.value = '   ';
    origForm.dispatch('submit');
    assert.equal(origPathInput.getAttribute('aria-invalid'), 'true');
    assert.equal(origPathInput.focused, true);
    assert.ok(dom.container.querySelector('[data-sofa-library-path-error="true"]'));
    assert.equal(createElementCount, 0, 'empty-path validation must allocate 0 elements');
    assertRowsPreserved('empty-path validation');

    resetCreates();
    origPathInput.value = 'D:/sofas/new';
    origPathInput.dispatch('input');
    assert.equal(origPathInput.getAttribute('aria-invalid'), null);
    assert.equal(dom.container.querySelector('[data-sofa-library-path-error="true"]'), null);
    assert.equal(createElementCount, 0, 'clearing path validation must allocate 0 elements');
    assertRowsPreserved('clear path validation');

    resetCreates();
    origRows.get('lib-0').querySelector('[data-sofa-library-action="remove"]').dispatch('click');
    assert.ok(origRows.get('lib-0').querySelector('[data-sofa-remove-confirm="lib-0"]'));
    const confirmOpenCreates = createElementCount;
    assert.ok(confirmOpenCreates <= 6, `inline remove confirm must allocate O(1) elements, got ${confirmOpenCreates}`);
    assertRowsPreserved('open inline remove confirm');

    resetCreates();
    origRows.get('lib-0').querySelector('[data-sofa-library-action="cancel-remove"]').dispatch('click');
    assert.equal(origRows.get('lib-0').querySelector('[data-sofa-remove-confirm="lib-0"]'), null);
    assert.equal(createElementCount, 0, 'cancel inline remove confirm must allocate 0 elements');
    assertRowsPreserved('cancel inline remove confirm');

    resetCreates();
    await benchPanel.downloadSelectedCatalog({packIds: [], acknowledgeLicense: true});
    assert.equal(createElementCount, 0, 'catalog empty selection guard must allocate 0 elements');
    await benchPanel.downloadSelectedCatalog({packIds: ['sadie2-v2-2-human-48k'], acknowledgeLicense: false});
    assert.equal(createElementCount, 0, 'catalog unacked license guard must allocate 0 elements');
    assertRowsPreserved('catalog validation guards');

    // Empty-state open-catalog button patches disclosure.open in place without rebuilding
    const emptyHost = rawCreateElement('div');
    const emptyOpenPanel = new SofaLibraryPanel({
      container: emptyHost,
      client: {
        libraries: async () => ({revision: 1, libraries: []}),
        catalog: async () => ({defaultRoot: 'D:/sofas', packs: benchCatalog}),
      },
    });
    await emptyOpenPanel.refresh(true);
    const emptyOpenCatalogBtn = emptyHost.querySelector('[data-sofa-library-action="open-catalog"]');
    const emptyCatalogDisclosure = emptyHost.querySelector('[data-sofa-catalog="true"]');
    resetCreates();
    emptyOpenCatalogBtn.dispatch('click');
    assert.equal(emptyCatalogDisclosure.open, true);
    assert.equal(emptyHost.querySelector('[data-sofa-catalog-summary="true"]').focused, true);
    assert.equal(createElementCount, 0, 'open-catalog button must allocate 0 elements');

    // 2. Async actions run at most one list reconciliation (instead of 3 full O(P + L * E) rebuilds)
    resetCreates();
    await benchPanel.runRefresh();
    const runRefreshCreates = createElementCount;
    assert.equal(runRefreshCreates, 0, `unchanged runRefresh() should allocate 0 elements, got ${runRefreshCreates}`);
    assertRowsPreserved('unchanged runRefresh');

    resetCreates();
    await benchPanel.runAction('toggle', benchLibraries[0], () => benchClient.update('lib-0', {enabled: false, revision: benchRevision}));
    const toggleCreates = createElementCount;
    assert.ok(toggleCreates < singleFullRenderCreates, `toggle should run <= 1 list reconciliation (< ${singleFullRenderCreates}), got ${toggleCreates}`);
    assert.equal(dom.container.querySelector('[data-sofa-library-form="true"]'), origForm);
    assert.equal(dom.container.querySelector('[data-sofa-catalog="true"]'), origCatalog);
    assert.equal(dom.container.querySelector('[data-catalog-pack-id="sonicom-chinese-east-asian-48k"]'), origCatalogRow);

    resetCreates();
    await benchPanel.rescanLibrary(benchLibraries[0]);
    const rescanCreates = createElementCount;
    assert.ok(rescanCreates <= singleFullRenderCreates + 10, `rescan should run <= 1 list reconciliation, got ${rescanCreates}`);
    assert.equal(dom.container.querySelector('[data-sofa-library-form="true"]'), origForm);

    resetCreates();
    await benchPanel.scan('D:/sofas/lib_6', 'Collection 6');
    const scanCreates = createElementCount;
    assert.ok(scanCreates < singleFullRenderCreates * 1.35, `scan should run <= 1 list reconciliation (vs 3x=${singleFullRenderCreates * 3}), got ${scanCreates}`);
    assert.equal(dom.container.querySelector('[data-sofa-library-form="true"]'), origForm);

    resetCreates();
    await benchPanel.downloadSelectedCatalog({packIds: ['sadie2-v2-2-human-48k'], acknowledgeLicense: true, intervalMs: 1});
    const downloadCreates = createElementCount;
    assert.equal(downloadCreates, 0, `downloadSelectedCatalog with unchanged catalog/list should allocate 0 elements, got ${downloadCreates}`);
    assert.equal(dom.container.querySelector('[data-sofa-library-form="true"]'), origForm);

    resetCreates();
    await benchPanel.runAction('remove', benchLibraries.find(l => l.id === 'lib-6'), () => benchClient.remove('lib-6'));
    const removeCreates = createElementCount;
    assert.ok(removeCreates < singleFullRenderCreates, `remove should run <= 1 list reconciliation, got ${removeCreates}`);
    assert.equal(dom.container.querySelector('[data-sofa-library-form="true"]'), origForm);

    // 3. Edge cases: external container clear, container swap, and locale switching
    dom.container.replaceChildren();
    benchPanel.render();
    assert.equal(dom.container.querySelectorAll('[data-library-id]').length, 6, 'external container clear must re-initialize shell');
    const swappedContainer = rawCreateElement('div');
    benchPanel.container = swappedContainer;
    benchPanel.render();
    assert.equal(swappedContainer.querySelectorAll('[data-library-id]').length, 6, 'container swap must mount shell into new container');
    const swappedForm = swappedContainer.querySelector('[data-sofa-library-form="true"]');
    setLanguage('zh');
    benchPanel.render();
    assert.equal(swappedContainer.querySelector('[data-sofa-library-form="true"]'), swappedForm, 'locale switch must keep shell mounted');
    assert.equal(swappedContainer.querySelector('[data-sofa-library-action="scan"]').textContent, t('config.sofaLibrary.scan', {}, 'zh'));
    const zhSonicomRow = swappedContainer.querySelector('[data-catalog-pack-id="sonicom-chinese-east-asian-48k"]');
    const collectText = node => [node?.textContent ?? '', ...(node?.children ?? []).map(collectText)].join(' ');
    assert.ok(collectText(zhSonicomRow).includes('扩展 SONICOM'), 'locale switch must localize catalog pack name to zh');
    setLanguage('en');
    benchPanel.render();
    assert.equal(swappedContainer.querySelector('[data-sofa-library-action="scan"]').textContent, t('config.sofaLibrary.scan', {}, 'en'));

    console.log(
      `SOFA panel in-place DOM patching & batching benchmark passed (singleFull=${singleFullRenderCreates}, legacyAsync3x~=${singleFullRenderCreates * 3}, confirmOpen=${confirmOpenCreates}, runRefresh=${runRefreshCreates}, toggle=${toggleCreates}, rescan=${rescanCreates}, scan=${scanCreates}, download=${downloadCreates}, remove=${removeCreates})`,
    );
  } finally {
    globalThis.document.createElement = rawCreateElement;
    dom.restore();
    setLanguage(prevLocale);
  }
}
