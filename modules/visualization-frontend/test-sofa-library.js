import assert from 'node:assert/strict';
import {SofaLibraryClient, normalizeImportEntry, summarizeScanResults} from './sofa-library.js';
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
console.log('SOFA panel directory and file scan modes passed');
