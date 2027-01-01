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
