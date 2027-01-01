import assert from 'node:assert/strict';
import {EAR_DIRECTION_OPTIONS,EarSelection,mulberry32} from './ear-selection.js';
import {EarSelectionWizard} from './ear-selection-wizard.js';
import {getLanguage, setLanguage, t} from './i18n.js';
assert.deepEqual(EAR_DIRECTION_OPTIONS.map(option => option.value), [
  'front-left', 'front', 'front-right', 'left', 'right',
  'back-left', 'back', 'back-right', 'elevated-front', 'elevated-back', 'below',
]);
assert.equal(new Set(EAR_DIRECTION_OPTIONS.map(option => option.key)).size, EAR_DIRECTION_OPTIONS.length);
const a = mulberry32(42), b = mulberry32(42);
assert.deepEqual(Array.from({length:5}, () => a()), Array.from({length:5}, () => b()));
const candidates = [{id:'a',label:'A',path:'C:/secret/a.sofa'},{id:'b',label:'B',subjectId:'private'}];
const wizard = new EarSelection({candidates,current:candidates[0],seed:7,rounds:6});
let round = wizard.start(100);
assert.equal(round.phase, 'localization');
while (round) {
  const result = wizard.answer(0, {score: .8, at: 101 + wizard.answers.length});
  if (result.done) break;
  round = result.round;
}
assert.equal(wizard.phase, 'complete');
const summary = wizard.toTelemetrySummary();
assert.equal(summary.rounds, 6);
assert.equal(Object.hasOwn(summary, 'path'), false);
assert.equal(Object.hasOwn(summary, 'subjectId'), false);
console.log('PASS deterministic ear-selection wizard and privacy-safe summary');

for (const roundCount of [6, 7, 8]) {
  const selection = new EarSelection({
    candidates: [{clusterId: 'cluster-0', sofaPath: 'C:/secret/head-a.sofa'}, {clusterId: 'cluster-1', sofaPath: 'C:/secret/head-b.sofa'}],
    current: {clusterId: 'control', sofaPath: 'C:/secret/current.sofa'},
    rounds: roundCount,
    seed: 11,
  });
  let currentRound = selection.start(200);
  const seen = [];
  while (currentRound) {
    seen.push(currentRound);
    if (currentRound.phase === 'localization') {
      assert.equal(currentRound.target, null, 'localization truth stays hidden');
      assert.equal(Object.hasOwn(currentRound, '_target'), false, 'internal target is not returned');
    }
    const index = currentRound.options.findIndex(option => option.clusterId === 'cluster-0');
    const result = selection.answer(index < 0 ? 0 : index, {score: currentRound.phase === 'timbre' ? 0.75 : 1, at: 200 + seen.length});
    if (result.done) break;
    currentRound = result.round;
  }
  assert.equal(seen.length, roundCount);
  const localizationCount = roundCount === 6 ? 3 : roundCount === 7 ? 4 : 5;
  assert.deepEqual(seen.slice(0, localizationCount).map(round => round.phase), Array(localizationCount).fill('localization'));
  assert.equal(seen[localizationCount].phase, 'timbre');
  assert.equal(seen.at(-1).phase, 'holdout');
  const firstHoldout = seen.at(-2).options.map(option => option.clusterId);
  const secondHoldout = seen.at(-1).options.map(option => option.clusterId);
  assert.deepEqual(secondHoldout, firstHoldout.slice().reverse(), 'holdout A/B order is swapped');
  const reveal = selection.reveal();
  assert.equal(typeof reveal.localizationScores['cluster-0'], 'number');
  assert.equal(typeof reveal.timbreScores['cluster-0'], 'number');
}
console.log('PASS 6/7/8-round schedules, withheld truth, separated scores, and swapped holdouts');

const tie = new EarSelection({
  candidates: [{clusterId: 'cluster-0', path: 'C:/private/a.sofa'}, {clusterId: 'cluster-1', path: 'C:/private/b.sofa'}],
  current: {clusterId: 'control', sofaPath: 'C:/private/current.sofa'},
  rounds: 6,
  seed: 3,
});
let tieRound = tie.start();
while (tieRound) {
  const result = tie.answer(0, {score: 0});
  if (result.done) break;
  tieRound = result.round;
}
assert.equal(tie.decision, 'keep-current');
assert.equal(tie.telemetrySummary('wav').winnerClusterId, 'control');

const baseline = {clusterId: 'control', sofaPath: 'C:/private/current.sofa', digest: 'a'.repeat(64)};
const cancelled = new EarSelection({candidates, current: baseline, baseline, rounds: 7});
cancelled.start();
assert.deepEqual(cancelled.cancel(), baseline);
const cancelledTelemetry = cancelled.telemetrySummary('live-preview');
assert.equal(cancelledTelemetry.decision, 'cancelled');
assert.equal(cancelledTelemetry.winnerClusterId, null);
const telemetryText = JSON.stringify(cancelledTelemetry);
for (const privateValue of ['C:/private', 'sofaPath', 'digest', 'subjectId', 'name']) assert.equal(telemetryText.includes(privateValue), false);
console.log('PASS conservative ties, cancel rollback, and zero-PII telemetry');

const privateIds = new EarSelection({
  candidates: [{clusterId: 'D:/private/head-one.sofa', sofaPath: 'D:/private/head-one.sofa'}, {id: 'head-two.sofa', path: 'D:/private/head-two.sofa'}],
  rounds: 6,
  seed: 19,
});
let privateRound = privateIds.start();
while (privateRound) {
  const result = privateIds.answer(0, {perceivedDirection: privateRound.phase === 'localization' ? 'front-left' : null});
  if (result.done) break;
  privateRound = result.round;
}
const privateTelemetry = JSON.stringify(privateIds.telemetrySummary());
assert.match(privateTelemetry, /cluster-0|cluster-1/);
for (const privateValue of ['D:/private', 'head-one.sofa', 'head-two.sofa']) assert.equal(privateTelemetry.includes(privateValue), false);
assert.equal(privateIds.reveal().rounds[0].answer.perceivedDirection.region, 'front-left');
console.log('PASS path-like candidate IDs become opaque clusters and perceived direction is retained');

let auditionPayload;
const wizardClient = {
  candidates: async () => ({candidates: [{clusterId: 'cluster-server', sofaPath: 'D:/private/server.sofa'}], control: {clusterId: 'control', sofaPath: 'D:/private/current.sofa'}}),
  auditionAudio: async payload => { auditionPayload = payload; return null; },
  selectionSummary: async () => {},
};
const earWizard = new EarSelectionWizard({container: null, client: wizardClient, candidates: [{clusterId: 'cluster-local', sofaPath: 'D:/private/local.sofa'}], config: {binaural: {decoder: 'bimagls', nearFieldDvf: true, headRadiusMm: 88}}});
await earWizard.start(6, 'wav');
await earWizard.play(0);
assert.match(auditionPayload.sofaPath, /\.sofa$/);
assert.equal(auditionPayload.decoder, 'bimagls');
assert.equal(auditionPayload.nearFieldDvf, true);
assert.equal(auditionPayload.headRadiusMm, 88);
let wizardRound = earWizard.round;
while (wizardRound) {
  const result = earWizard.answer(0, 1, wizardRound.phase === 'localization' ? 'front-left' : null);
  if (result.done) break;
  wizardRound = result.round;
}
assert.equal(earWizard.selection.reveal().rounds[0].answer.perceivedDirection.region, 'front-left');
let added = 0;
let removed = 0;
globalThis.window = {addEventListener: () => {added += 1;}, removeEventListener: () => {removed += 1;}};
earWizard.mount();
earWizard.unmount();
assert.equal(added, 1);
assert.equal(removed, 1);
delete globalThis.window;

// Verify renderReveal localizes target and perceived direction slugs in EN and ZH
const savedLang = getLanguage();
const savedDoc = globalThis.document;
try {
  const createElement = tag => ({
    tagName: tag.toUpperCase(),
    textContent: '',
    children: [],
    attrs: {},
    dataset: {},
    append(...items) { for (const item of items) if (item && typeof item === 'object') this.children.push(item); },
    replaceChildren(...items) { this.children = []; this.append(...items); },
    setAttribute(k, v) { this.attrs[k] = String(v); },
    addEventListener() {},
  });
  globalThis.document = {createElement};
  const collect = node => [node.textContent, ...node.children.map(collect)].filter(Boolean).join(' ');
  const revealFixture = {
    decision: 'keep-current',
    localizationScores: {'cluster-0': 1},
    timbreScores: {'cluster-0': 1},
    holdoutConsistent: true,
    rounds: [
      {index: 0, phase: 'localization', options: [{clusterId: 'cluster-0', slot: 'A'}], target: {region: 'front-left'}, answer: {selectedClusterId: 'cluster-0', perceivedDirection: {region: 'elevated-back'}}},
    ],
  };
  setLanguage('en');
  const enContainer = createElement('div');
  new EarSelectionWizard({container: enContainer}).renderReveal(revealFixture);
  const enText = collect(enContainer);
  assert.ok(enText.includes('Front left') && enText.includes('Elevated back'));
  assert.ok(!enText.includes('front-left') && !enText.includes('elevated-back'));

  setLanguage('zh');
  const zhContainer = createElement('div');
  const zhWizard = new EarSelectionWizard({container: zhContainer});
  zhWizard.view = 'setup';
  zhWizard.render();
  assert.ok(collect(zhContainer).includes('耳廓/HRTF 盲测'));
  assert.ok(!collect(zhContainer).includes('耳机选择'));
  zhContainer.replaceChildren();
  zhWizard.renderReveal(revealFixture);
  const zhText = collect(zhContainer);
  assert.ok(zhText.includes('前左') && zhText.includes('后上'));
  assert.ok(!zhText.includes('front-left') && !zhText.includes('elevated-back'));
} finally {
  setLanguage(savedLang);
  globalThis.document = savedDoc;
}
console.log('PASS wizard candidate playback, direction capture, and key-handler cleanup');

// Regression: empty pools, non-preview start errors, WAV race guards, and AudioContext cleanup
{
  const makeNode = (tag = 'div') => {
    const node = {
      tag: String(tag).toLowerCase(),
      children: [],
      dataset: {},
      attrs: {},
      listeners: {},
      textContent: '',
      value: '',
      checked: false,
      hidden: false,
      disabled: false,
      append(...items) {
        for (const item of items) {
          if (!item) continue;
          item.parentElement = this;
          this.children.push(item);
        }
      },
      replaceChildren(...items) {
        this.children = [];
        this.append(...items);
      },
      setAttribute(key, value) { this.attrs[key] = String(value); },
      addEventListener(type, fn) { this.listeners[type] = fn; },
      querySelectorAll(selector) {
        const out = [];
        const walk = current => {
          for (const child of current.children) {
            const matches =
              selector === 'button' ? child.tag === 'button'
              : selector === 'form' ? child.tag === 'form'
              : selector === '.ear-wizard-notice' ? child.className === 'ear-wizard-notice'
              : selector.startsWith('[data-ear-wizard-') ? (() => {
                const match = selector.match(/^\[data-ear-wizard-([^=\]]+)(?:="([^"]*)")?\]$/);
                if (!match) return false;
                const prop = 'earWizard' + match[1].replace(/(^|-)([a-z])/g, (_, __, c) => c.toUpperCase());
                return match[2] === undefined ? child.dataset[prop] !== undefined : String(child.dataset[prop]) === match[2];
              })()
              : false;
            if (matches) out.push(child);
            walk(child);
          }
        };
        walk(this);
        return out;
      },
      querySelector(selector) { return this.querySelectorAll(selector)[0] ?? null; },
    };
    return node;
  };
  const priorDocument = globalThis.document;
  const priorAudioContext = globalThis.AudioContext;
  globalThis.document = {createElement: tag => makeNode(tag)};
  const unhandled = [];
  const onUnhandled = reason => { unhandled.push(reason); };
  process.on('unhandledRejection', onUnhandled);
  try {
    // 1. Empty candidate pool enters empty view with Back and Close buttons and localized notice
    const emptyHost = makeNode('div');
    const emptyWizard = new EarSelectionWizard({
      container: emptyHost,
      client: {candidates: async () => ({candidates: []})},
      candidates: [],
    }).mount();
    const emptyRound = await emptyWizard.start(7, 'wav');
    assert.equal(emptyRound, null);
    assert.equal(emptyWizard.view, 'empty');
    assert.ok(emptyHost.querySelector('[data-ear-wizard-action="back"]'), 'Back button rendered on empty pool');
    assert.ok(emptyHost.querySelector('[data-ear-wizard-action="cancel"]'), 'Close button stays rendered on empty pool');
    const emptyNotice = emptyHost.querySelector('[data-ear-wizard-empty]');
    assert.ok(emptyNotice && emptyNotice.textContent.length > 0, 'Empty pool displays localized notice');

    // 2. candidates() failure with empty fallback pool preserves the fetch error notice
    const fetchErrHost = makeNode('div');
    const fetchErrWizard = new EarSelectionWizard({
      container: fetchErrHost,
      client: {candidates: async () => { throw new Error('CatalogServiceOffline'); }},
      candidates: [],
    }).mount();
    assert.equal(await fetchErrWizard.start(7, 'wav'), null);
    assert.equal(fetchErrWizard.view, 'empty');
    assert.equal(fetchErrHost.querySelector('.ear-wizard-notice')?.textContent, t('config.earWizard.playFailed'));

    // 3. Setup form submit catches non-BinauralPreviewUnavailable errors without unhandled rejections
    const submitHost = makeNode('div');
    const submitWizard = new EarSelectionWizard({
      container: submitHost,
      candidates: [{clusterId: 'c0', sofaPath: 'D:/a.sofa'}, {clusterId: 'c1', sofaPath: 'D:/b.sofa'}],
      candidatesFromServer: true,
      client: {
        previewProfile: async () => {
          const err = new Error('PreviewTransportBroken');
          err.code = 'PreviewTransportBroken';
          throw err;
        },
      },
    }).mount();
    const modeSelect = submitHost.querySelector('[data-ear-wizard-mode]');
    modeSelect.value = 'live-preview';
    await submitHost.querySelector('form').listeners.submit({preventDefault() {}});
    await new Promise(resolve => setImmediate(resolve));
    assert.equal(unhandled.length, 0, 'Form submit must not leak unhandled rejections');
    assert.equal(submitWizard.view, 'setup');
    assert.equal(submitHost.querySelector('.ear-wizard-notice')?.textContent, t('config.earWizard.playFailed'));
    assert.ok(submitHost.querySelector('[data-ear-wizard-action="start"]'));
    assert.ok(submitHost.querySelector('[data-ear-wizard-action="cancel"]'));

    // 4. BinauralPreviewUnavailable still falls back to wav and enters round view
    const fallbackHost = makeNode('div');
    const fallbackWizard = new EarSelectionWizard({
      container: fallbackHost,
      candidates: [{clusterId: 'c0', sofaPath: 'D:/a.sofa'}, {clusterId: 'c1', sofaPath: 'D:/b.sofa'}],
      candidatesFromServer: true,
      client: {
        previewProfile: async () => {
          const err = new Error('Unavailable');
          err.code = 'BinauralPreviewUnavailable';
          throw err;
        },
      },
    }).mount();
    const fallbackRound = await fallbackWizard.start(6, 'live-preview');
    assert.ok(fallbackRound);
    assert.equal(fallbackWizard.auditionMode, 'wav');
    assert.equal(fallbackWizard.view, 'round');

    // 5. Rapid WAV slot switch cancels stale auditionAudio() and decodeAudioData() completions
    const deferred = () => {
      let resolve;
      const promise = new Promise(r => { resolve = r; });
      return {promise, resolve};
    };
    const startedBuffers = [];
    let closeCalls = 0;
    let rejectClose = false;
    let decodeGates = [];
    globalThis.AudioContext = class FakeAudioContext {
      constructor() { this.destination = {}; }
      decodeAudioData(buf) {
        const gate = decodeGates.shift();
        if (gate) return gate.promise.then(() => buf);
        return Promise.resolve(buf);
      }
      createBufferSource() {
        return {
          buffer: null,
          connect() {},
          start() { startedBuffers.push(this.buffer); },
          stop() {},
        };
      }
      close() {
        closeCalls += 1;
        return rejectClose ? Promise.reject(new Error('AlreadyClosed')) : Promise.resolve();
      }
    };
    // 5a. Rapid WAV slot switch cancels stale playback right after auditionAudio() (before decodeAudioData)
    const fetchBeforeDecodeA = deferred();
    const fetchBeforeDecodeB = deferred();
    let decodeCallCount = 0;
    const origDecode = globalThis.AudioContext.prototype.decodeAudioData;
    globalThis.AudioContext.prototype.decodeAudioData = function (buf) {
      decodeCallCount += 1;
      return origDecode.call(this, buf);
    };
    let fetchSeq = 0;
    const fetchRaceWizard = new EarSelectionWizard({
      container: makeNode('div'),
      candidates: [{clusterId: 'c0', sofaPath: 'D:/a.sofa'}, {clusterId: 'c1', sofaPath: 'D:/b.sofa'}],
      candidatesFromServer: true,
      client: {
        auditionAudio: payload => {
          fetchSeq += 1;
          const gate = fetchSeq === 1 ? fetchBeforeDecodeA : fetchBeforeDecodeB;
          return gate.promise.then(() => ({slot: fetchSeq, sofaPath: payload.sofaPath}));
        },
      },
    }).mount();
    await fetchRaceWizard.start(6, 'wav');
    const firstFetchPlay = fetchRaceWizard.play(0);
    const secondFetchPlay = fetchRaceWizard.play(1);
    fetchBeforeDecodeA.resolve();
    fetchBeforeDecodeB.resolve();
    assert.deepEqual(await Promise.all([firstFetchPlay, secondFetchPlay]), [false, true]);
    assert.equal(decodeCallCount, 1, 'Stale slot 0 returns false after auditionAudio() without decoding');
    assert.equal(startedBuffers.length, 1);
    assert.equal(startedBuffers[0].slot, 2);
    fetchRaceWizard.unmount();
    assert.equal(fetchRaceWizard.audioContext, null);

    // 5b. Rapid WAV slot switch cancels stale playback after decodeAudioData()
    const fetchA = deferred();
    const fetchB = deferred();
    const decodeA = deferred();
    const decodeB = deferred();
    decodeGates = [decodeA, decodeB];
    startedBuffers.length = 0;
    closeCalls = 0;
    let fetchCall = 0;
    const raceWizard = new EarSelectionWizard({
      container: makeNode('div'),
      candidates: [{clusterId: 'c0', sofaPath: 'D:/a.sofa'}, {clusterId: 'c1', sofaPath: 'D:/b.sofa'}],
      candidatesFromServer: true,
      client: {
        auditionAudio: payload => {
          fetchCall += 1;
          const gate = fetchCall === 1 ? fetchA : fetchB;
          return gate.promise.then(() => ({slot: fetchCall, sofaPath: payload.sofaPath}));
        },
      },
    }).mount();
    await raceWizard.start(6, 'wav');
    const p1 = raceWizard.play(0);
    fetchA.resolve();
    await Promise.resolve();
    const p2 = raceWizard.play(1);
    fetchB.resolve();
    decodeA.resolve();
    decodeB.resolve();
    const [r1, r2] = await Promise.all([p1, p2]);
    assert.equal(r1, false, 'Stale slot 0 playback is cancelled after decodeAudioData');
    assert.equal(r2, true, 'Latest slot 1 playback succeeds');
    assert.equal(startedBuffers.length, 1);
    assert.equal(startedBuffers[0].slot, 2);

    // 6. Post-unmount WAV cancellation + AudioContext.close() (including rejected close)
    const fetchUnmount = deferred();
    const decodeUnmount = deferred();
    decodeGates = [decodeUnmount];
    startedBuffers.length = 0;
    rejectClose = true;
    const unmountWizard = new EarSelectionWizard({
      container: makeNode('div'),
      candidates: [{clusterId: 'c0', sofaPath: 'D:/a.sofa'}, {clusterId: 'c1', sofaPath: 'D:/b.sofa'}],
      candidatesFromServer: true,
      client: {auditionAudio: () => fetchUnmount.promise.then(() => ({slot: 'unmounted'}))},
    }).mount();
    await unmountWizard.start(6, 'wav');
    // Trigger one play so audioContext is created before unmount
    const pUnmount = unmountWizard.play(0);
    fetchUnmount.resolve();
    await new Promise(resolve => setImmediate(resolve));
    unmountWizard.unmount();
    decodeUnmount.resolve();
    assert.equal(await pUnmount, false, 'Pending WAV decode does not start after unmount');
    assert.equal(startedBuffers.length, 0);
    assert.equal(closeCalls, 1, 'unmount() closes AudioContext');
    assert.equal(unmountWizard.audioContext, null);
    await new Promise(resolve => setImmediate(resolve));
    assert.equal(unhandled.length, 0, 'Rejected AudioContext.close() is ignored without unhandled rejection');

    // Missing close() on stub AudioContext does not throw
    unmountWizard.audioContext = {};
    unmountWizard.unmount();
    assert.equal(unmountWizard.audioContext, null);

    // 7. handlePlay() generation guards preserve active slot busy state and suppress stale errors
    const uiFetchB = deferred();
    let uiFetchRejectA;
    const uiFetchAPromise = new Promise((_, reject) => { uiFetchRejectA = reject; });
    startedBuffers.length = 0;
    decodeGates = [];
    let uiCall = 0;
    const uiHost = makeNode('div');
    const uiWizard = new EarSelectionWizard({
      container: uiHost,
      candidates: [{clusterId: 'c0', sofaPath: 'D:/a.sofa'}, {clusterId: 'c1', sofaPath: 'D:/b.sofa'}],
      candidatesFromServer: true,
      client: {
        auditionAudio: payload => {
          uiCall += 1;
          if (uiCall === 1) return uiFetchAPromise;
          return uiFetchB.promise.then(() => ({slot: uiCall, sofaPath: payload.sofaPath}));
        },
      },
    }).mount();
    await uiWizard.start(6, 'wav');
    const btnA = uiHost.querySelector('[data-ear-wizard-slot="0"]');
    const btnB = uiHost.querySelector('[data-ear-wizard-slot="1"]');
    const statusEl = uiHost.querySelector('[data-ear-wizard-status]');
    const handleA = uiWizard.handlePlay(0);
    const handleB = uiWizard.handlePlay(1);
    // Slot A fails while Slot B is still in flight
    uiFetchRejectA(new Error('StaleSlotFailure'));
    await handleA;
    assert.equal(uiWizard.playBusy?.slot, 1, 'Stale slot A settling must not clear slot B busy state');
    assert.equal(uiWizard.playError, '', 'Stale slot A error must not overwrite status for active slot B');
    assert.equal(btnA.disabled, false, 'Stale slot A button is re-enabled');
    assert.equal(btnA.attrs['aria-busy'], 'false');
    assert.equal(btnB.disabled, true, 'Active slot B button stays disabled');
    assert.equal(btnB.attrs['aria-busy'], 'true');
    assert.ok(statusEl.textContent.length > 0 && statusEl.dataset.tone === 'live', 'Status stays live for active slot B');
    // Now slot B finishes
    uiFetchB.resolve();
    await handleB;
    assert.equal(uiWizard.playBusy, null, 'Active slot B clears busy state when settled');
    assert.equal(btnB.disabled, false);
    assert.equal(btnB.attrs['aria-busy'], 'false');
    assert.equal(statusEl.textContent, '', 'Status clears after active slot B settles');
    assert.equal(startedBuffers.length, 1);
    assert.equal(startedBuffers[0].slot, 2);
    uiWizard.unmount();

    // Unmounting mid-flight clears playBusy and suppresses stale error from rejected request
    let unmountReject;
    const unmountErrHost = makeNode('div');
    const unmountErrWizard = new EarSelectionWizard({
      container: unmountErrHost,
      candidates: [{clusterId: 'c0', sofaPath: 'D:/a.sofa'}, {clusterId: 'c1', sofaPath: 'D:/b.sofa'}],
      candidatesFromServer: true,
      client: {auditionAudio: () => new Promise((_, reject) => { unmountReject = reject; })},
    }).mount();
    await unmountErrWizard.start(6, 'wav');
    const pendingHandle = unmountErrWizard.handlePlay(0);
    unmountErrWizard.unmount();
    assert.equal(unmountErrWizard.playBusy, null);
    unmountReject(new Error('AbortedAfterUnmount'));
    await pendingHandle;
    assert.equal(unmountErrWizard.playError, '', 'Post-unmount rejection does not set playError');

    // 8. Live-preview pending-start + cancel({keepalive: true}) race (popup close during start)
    const previewStartGate = deferred();
    const previewEvents = [];
    let cancelCallbackCount = 0;
    const pendingHost = makeNode('div');
    const pendingWizard = new EarSelectionWizard({
      container: pendingHost,
      candidates: [{clusterId: 'c0', sofaPath: 'D:/a.sofa'}, {clusterId: 'c1', sofaPath: 'D:/b.sofa'}],
      candidatesFromServer: true,
      onCancel: () => { cancelCallbackCount += 1; },
      client: {
        previewProfile: payload => {
          previewEvents.push({type: 'preview', payload});
          return previewStartGate.promise.then(() => ({ok: true, previewId: payload.previewId}));
        },
        restorePreview: (previewId, options) => {
          previewEvents.push({type: 'restore', previewId, options});
          return Promise.resolve({ok: true});
        },
      },
    }).mount();
    const pendingStartPromise = pendingWizard.start(6, 'live-preview');
    assert.equal(pendingWizard.previewPending, true, 'previewPending is true while previewProfile is in flight');
    assert.equal(pendingWizard.livePreview, false);
    const pendingPreviewId = pendingWizard.previewId;
    assert.ok(pendingPreviewId, 'previewId is assigned before awaiting previewProfile');
    // Simulate popup beforeunload/pagehide calling cancel({keepalive: true}) before previewProfile resolves
    const pendingCancelPromise = pendingWizard.cancel({keepalive: true});
    assert.equal(pendingWizard.mounted, false, 'keepalive cancel unmounts synchronously');
    assert.equal(pendingWizard.livePreview, false);
    assert.equal(pendingWizard.previewPending, false);
    assert.equal(pendingWizard.previewId, null);
    assert.equal(cancelCallbackCount, 1);
    const immediateRestores = previewEvents.filter(e => e.type === 'restore');
    assert.equal(immediateRestores.length, 1, 'keepalive cancel dispatches restorePreview synchronously for pending preview');
    assert.equal(immediateRestores[0].previewId, pendingPreviewId);
    assert.deepEqual(immediateRestores[0].options, {keepalive: true});
    await pendingCancelPromise;
    // Now the in-flight previewProfile resolves late
    previewStartGate.resolve();
    const lateStartResult = await pendingStartPromise;
    assert.equal(lateStartResult, null, 'Cancelled start() returns null after late previewProfile resolution');
    assert.equal(pendingWizard.livePreview, false, 'Late previewProfile resolution never flips livePreview back to true');
    assert.equal(pendingWizard.view, 'setup', 'Late previewProfile resolution does not enter round view');
    assert.equal(pendingWizard.mounted, false);
    const allRestores = previewEvents.filter(e => e.type === 'restore');
    assert.equal(allRestores.length, 1, 'Pending-start cancel does not duplicate restorePreview after late resolution');

    // 9. Live-preview pending-start + bare unmount() also guards livePreview and rolls back
    const unmountPreviewGate = deferred();
    const unmountRestores = [];
    const unmountPendingWizard = new EarSelectionWizard({
      container: makeNode('div'),
      candidates: [{clusterId: 'c0', sofaPath: 'D:/a.sofa'}, {clusterId: 'c1', sofaPath: 'D:/b.sofa'}],
      candidatesFromServer: true,
      client: {
        previewProfile: payload => unmountPreviewGate.promise.then(() => ({ok: true, previewId: payload.previewId})),
        restorePreview: (previewId, options) => { unmountRestores.push({previewId, options}); return Promise.resolve({ok: true}); },
      },
    }).mount();
    const unmountStartPromise = unmountPendingWizard.start(6, 'live-preview');
    const unmountPreviewId = unmountPendingWizard.previewId;
    unmountPendingWizard.unmount();
    unmountPreviewGate.resolve();
    assert.equal(await unmountStartPromise, null);
    assert.equal(unmountPendingWizard.livePreview, false);
    assert.equal(unmountRestores.length, 1);
    assert.equal(unmountRestores[0].previewId, unmountPreviewId);
    assert.deepEqual(unmountRestores[0].options, {keepalive: true});

    // 10. Pending-start rejection after cancel does not throw or re-render
    let rejectPendingStart;
    const rejectPendingWizard = new EarSelectionWizard({
      container: makeNode('div'),
      candidates: [{clusterId: 'c0', sofaPath: 'D:/a.sofa'}, {clusterId: 'c1', sofaPath: 'D:/b.sofa'}],
      candidatesFromServer: true,
      client: {
        previewProfile: () => new Promise((_, reject) => { rejectPendingStart = reject; }),
        restorePreview: async () => ({ok: true}),
      },
    }).mount();
    const rejectStartPromise = rejectPendingWizard.start(6, 'live-preview');
    await rejectPendingWizard.cancel({keepalive: true});
    rejectPendingStart(new Error('AbortedByClose'));
    assert.equal(await rejectStartPromise, null, 'Rejected previewProfile after cancel resolves cleanly to null');
    assert.equal(rejectPendingWizard.livePreview, false);
    assert.equal(rejectPendingWizard.mounted, false);

    // 11. Pending candidates() + cancel never starts previewProfile
    const candidatesGate = deferred();
    let previewCalledAfterCandidatesCancel = false;
    const candCancelWizard = new EarSelectionWizard({
      container: makeNode('div'),
      candidates: [],
      client: {
        candidates: () => candidatesGate.promise.then(() => ({candidates: [{clusterId: 'c0', sofaPath: 'D:/a.sofa'}, {clusterId: 'c1', sofaPath: 'D:/b.sofa'}]})),
        previewProfile: async () => { previewCalledAfterCandidatesCancel = true; return {ok: true}; },
      },
    }).mount();
    const candStartPromise = candCancelWizard.start(6, 'live-preview');
    await candCancelWizard.cancel();
    candidatesGate.resolve();
    assert.equal(await candStartPromise, null);
    assert.equal(previewCalledAfterCandidatesCancel, false, 'Cancelled candidates() fetch never calls previewProfile');

    // 12. Normal cancel() (without keepalive) awaits restorePreview before onCancel/unmount
    const restoreGate = deferred();
    const closeOrder = [];
    const awaitableWizard = new EarSelectionWizard({
      container: makeNode('div'),
      candidates: [{clusterId: 'c0', sofaPath: 'D:/a.sofa'}, {clusterId: 'c1', sofaPath: 'D:/b.sofa'}],
      candidatesFromServer: true,
      onCancel: () => { closeOrder.push('onCancel'); },
      client: {
        previewProfile: async payload => ({ok: true, previewId: payload.previewId}),
        restorePreview: (previewId, options) => {
          closeOrder.push({type: 'restore-start', previewId, options});
          return restoreGate.promise.then(() => { closeOrder.push('restore-done'); return {ok: true}; });
        },
      },
    }).mount();
    await awaitableWizard.start(6, 'live-preview');
    assert.equal(awaitableWizard.livePreview, true);
    const normalCancelPromise = awaitableWizard.cancel();
    assert.equal(awaitableWizard.mounted, true, 'Normal cancel waits for restorePreview before unmounting/closing');
    assert.equal(closeOrder.length, 1);
    assert.equal(closeOrder[0].type, 'restore-start');
    assert.deepEqual(closeOrder[0].options, {keepalive: true});
    restoreGate.resolve();
    await normalCancelPromise;
    assert.equal(awaitableWizard.mounted, false);
    assert.deepEqual(closeOrder.slice(1), ['restore-done', 'onCancel']);
  } finally {
    process.off('unhandledRejection', onUnhandled);
    if (priorDocument === undefined) delete globalThis.document; else globalThis.document = priorDocument;
    if (priorAudioContext === undefined) delete globalThis.AudioContext; else globalThis.AudioContext = priorAudioContext;
  }
}
console.log('PASS empty pool, submit error recovery, WAV generation/unmount races, and AudioContext.close()');

// 6-candidate noiseless convergence across 100 seeds (default 7 rounds and 8 rounds)
const sixCandidates = Array.from({length: 6}, (_, i) => ({clusterId: `cluster-${i}`, sofaPath: `C:/private/head-${i}.sofa`}));
const trueStrength = {'cluster-0': 0, 'cluster-1': 1, 'cluster-2': 2, 'cluster-3': 3, 'cluster-4': 4, 'cluster-5': 5, 'control': -1};
const oppositeDirection = {
  'front-left': 'back-right',
  'front': 'back',
  'front-right': 'back-left',
  'left': 'right',
  'right': 'left',
  'back-left': 'front-right',
  'back': 'front',
  'back-right': 'front-left',
  'elevated-front': 'below',
  'elevated-back': 'below',
  'below': 'elevated-front',
};

for (const roundBudget of [7, 8]) {
  let trueBestCount = 0;
  let falseKeepCount = 0;
  let nonLeaderHoldouts = 0;
  for (let seed = 1; seed <= 100; seed += 1) {
    const selection = new EarSelection({
      candidates: sixCandidates,
      current: {clusterId: 'control', sofaPath: 'C:/private/current.sofa'},
      rounds: roundBudget,
      seed,
    });
    let currentRound = selection.start(1000 + seed);
    let preHoldoutLeader = null;
    while (currentRound) {
      if (currentRound.phase === 'holdout' && preHoldoutLeader === null) {
        const ranked = sixCandidates
          .map(candidate => ({
            id: candidate.clusterId,
            score: (selection.localizationScores.get(candidate.clusterId) ?? 0)
              + 1.25 * (selection.timbreScores.get(candidate.clusterId) ?? 0),
          }))
          .sort((left, right) => right.score - left.score || left.id.localeCompare(right.id));
        preHoldoutLeader = ranked[0].id;
        const holdoutIds = currentRound.options.map(option => option.clusterId);
        if (!holdoutIds.includes(preHoldoutLeader) || !holdoutIds.includes('control')) {
          nonLeaderHoldouts += 1;
        }
      }
      const [optA, optB] = currentRound.options;
      const pick = trueStrength[optA.clusterId] >= trueStrength[optB.clusterId] ? 0 : 1;
      const target = selection.rounds.at(-1)._target;
      const result = selection.answer(pick, {
        score: 1,
        at: 1000 + seed + selection.answers.length,
        perceivedDirection: currentRound.phase === 'localization' ? target.region : null,
      });
      if (result.done) break;
      currentRound = result.round;
    }
    if (selection.decision === 'keep-current') falseKeepCount += 1;
    else if (selection.winner?.clusterId === 'cluster-5') trueBestCount += 1;
  }
  assert.equal(nonLeaderHoldouts, 0, `holdout must always test pre-holdout leader (${roundBudget} rounds)`);
  assert.equal(falseKeepCount, 0, `noiseless trials must not falsely keep-current (${roundBudget} rounds)`);
  assert.ok(trueBestCount >= 95, `expected >= 95/100 true best selections for ${roundBudget} rounds, got ${trueBestCount}`);
}
console.log('PASS 6-candidate 100-seed noiseless convergence and leader holdout');

// Direction sensitivity: inverting perceivedDirection alters localization posteriors and decision
function runDirectionTrial(invert) {
  const selection = new EarSelection({
    candidates: sixCandidates.slice(0, 2),
    current: {clusterId: 'control', sofaPath: 'C:/private/current.sofa'},
    rounds: 7,
    seed: 42,
  });
  let currentRound = selection.start(2000);
  while (currentRound) {
    const pick = currentRound.options.findIndex(option => option.clusterId === 'cluster-0');
    const target = selection.rounds.at(-1)._target;
    const perceivedDirection = currentRound.phase === 'localization'
      ? (invert ? oppositeDirection[target.region] : target.region)
      : null;
    const result = selection.answer(pick < 0 ? 0 : pick, {score: 1, perceivedDirection});
    if (result.done) break;
    currentRound = result.round;
  }
  return selection;
}
const accurateTrial = runDirectionTrial(false);
const invertedTrial = runDirectionTrial(true);
assert.equal(accurateTrial.decision, 'select-candidate');
assert.equal(accurateTrial.winner.clusterId, 'cluster-0');
assert.ok(accurateTrial.localizationScores.get('cluster-0') > 0);
assert.ok(invertedTrial.localizationScores.get('cluster-0') < 0);
assert.notEqual(invertedTrial.decision, accurateTrial.decision);
assert.equal(invertedTrial.decision, 'keep-current');

// Noisy / inconsistent holdout responses conservatively return keep-current
const inconsistent = new EarSelection({
  candidates: sixCandidates,
  current: {clusterId: 'control', sofaPath: 'C:/private/current.sofa'},
  rounds: 7,
  seed: 29,
});
let noisyRound = inconsistent.start(3000);
let holdoutSeen = 0;
while (noisyRound) {
  const target = inconsistent.rounds.at(-1)._target;
  let pick = 0;
  if (noisyRound.phase === 'holdout') {
    holdoutSeen += 1;
    // Contradictory holdout answers: pick leader first, then control on swapped round
    const leaderSlot = noisyRound.options.findIndex(option => option.clusterId !== 'control');
    const controlSlot = noisyRound.options.findIndex(option => option.clusterId === 'control');
    pick = holdoutSeen === 1 ? leaderSlot : controlSlot;
  } else {
    const [optA, optB] = noisyRound.options;
    pick = trueStrength[optA.clusterId] >= trueStrength[optB.clusterId] ? 0 : 1;
  }
  const result = inconsistent.answer(pick, {
    score: 1,
    perceivedDirection: noisyRound.phase === 'localization' ? target.region : null,
  });
  if (result.done) break;
  noisyRound = result.round;
}
assert.equal(inconsistent.decision, 'keep-current');
assert.equal(inconsistent.telemetrySummary().holdoutConsistent, false);
console.log('PASS direction sensitivity and conservative noisy/inconsistent holdout');

// Wizard seeding: consecutive starts produce distinct seeds unless explicit seed is supplied
const seedWizard = new EarSelectionWizard({
  container: null,
  client: {auditionAudio: async () => null, selectionSummary: async () => {}},
  candidates: sixCandidates,
  current: {clusterId: 'control', sofaPath: 'C:/private/current.sofa'},
  candidatesFromServer: true,
});
const observedSeeds = new Set();
for (let i = 0; i < 6; i += 1) {
  await seedWizard.start(7, 'wav');
  observedSeeds.add(seedWizard.selection.seed);
}
assert.ok(observedSeeds.size >= 5, `expected distinct random seeds across starts, got ${observedSeeds.size}`);

await seedWizard.start(7, 'wav', false, 0x12345678);
const explicitFirstSeed = seedWizard.selection.seed;
const explicitFirstOrder = seedWizard.round.slotOrder.slice();
await seedWizard.start(7, 'wav', false, 0x12345678);
assert.equal(seedWizard.selection.seed, explicitFirstSeed);
assert.deepEqual(seedWizard.round.slotOrder, explicitFirstOrder);
console.log('PASS wizard per-session random seeding and explicit deterministic seed override');

// Telemetry and reveal UI regression: cumulative observed scores remain non-zero under Bradley-Terry updates
const accurateTelemetry = accurateTrial.telemetrySummary('wav');
const invertedTelemetry = invertedTrial.telemetrySummary('wav');
assert.equal(accurateTelemetry.localizationScore, 4, 'accurate 7-round trial accumulates 4 localization points');
assert.equal(accurateTelemetry.timbreScore, 1, 'accurate 7-round trial accumulates 1 timbre point');
assert.ok(invertedTelemetry.localizationScore < accurateTelemetry.localizationScore, 'inverted direction lowers observed localization score');
assert.equal(tie.telemetrySummary('wav').localizationScore, 0);
assert.equal(tie.telemetrySummary('wav').timbreScore, 0);

function makeFakeElement(tag) {
  const el = {
    tagName: tag.toUpperCase(),
    className: '',
    textContent: '',
    dataset: {},
    attributes: {},
    children: [],
    hidden: false,
    append(...nodes) {
      for (const node of nodes) {
        if (node) this.children.push(node);
      }
    },
    replaceChildren(...nodes) {
      this.children = [];
      this.append(...nodes);
    },
    setAttribute(key, value) { this.attributes[key] = String(value); },
    addEventListener() {},
    querySelector() { return null; },
  };
  return el;
}

const previousDocument = globalThis.document;
try {
  globalThis.document = {createElement: tag => makeFakeElement(tag)};
  const container = makeFakeElement('div');
  let submittedTelemetry = null;
  const uiWizard = new EarSelectionWizard({
    container,
    client: {
      auditionAudio: async () => null,
      selectionSummary: async payload => { submittedTelemetry = payload; },
    },
    candidates: sixCandidates,
    current: {clusterId: 'control', sofaPath: 'C:/private/current.sofa'},
    candidatesFromServer: true,
  });
  await uiWizard.start(7, 'wav', false, 17);
  let uiRound = uiWizard.round;
  while (uiRound) {
    const [optA, optB] = uiRound.options;
    const pick = trueStrength[optA.clusterId] >= trueStrength[optB.clusterId] ? 0 : 1;
    const target = uiWizard.selection.rounds.at(-1)._target;
    const result = uiWizard.answer(pick, 1, uiRound.phase === 'localization' ? target.region : null);
    if (result.done) break;
    uiRound = result.round;
  }
  await Promise.resolve();
  assert.ok(submittedTelemetry, 'wizard submits telemetry summary on reveal');
  assert.ok(submittedTelemetry.localizationScore > 0, `expected non-zero telemetry localizationScore, got ${submittedTelemetry.localizationScore}`);
  assert.ok(submittedTelemetry.timbreScore > 0, `expected non-zero telemetry timbreScore, got ${submittedTelemetry.timbreScore}`);
  assert.equal(submittedTelemetry.localizationScore, 4);
  assert.equal(submittedTelemetry.timbreScore, 1);

  const scoreList = container.children.find(node => node.className === 'ear-wizard-score-summary');
  assert.ok(scoreList, 'reveal UI renders score summary definition list');
  const ddValues = scoreList.children
    .flatMap(node => (node.tagName === 'DD' ? [node] : (node.children ?? []).filter(child => child.tagName === 'DD')))
    .map(node => node.textContent);
  assert.equal(ddValues.length, 3);
  assert.notEqual(ddValues[0], '0.00', 'reveal UI localization score must not collapse to 0.00');
  assert.notEqual(ddValues[1], '0.00', 'reveal UI timbre score must not collapse to 0.00');
  assert.equal(ddValues[0], '4.00');
  assert.equal(ddValues[1], '1.00');
} finally {
  if (previousDocument === undefined) delete globalThis.document;
  else globalThis.document = previousDocument;
}
console.log('PASS non-zero telemetry and reveal UI cumulative observed score regression');

// --- Hardened wizard state machine, shortcuts, and reveal layout tests ---
function createMockDom() {
  class MockElement {
    constructor(tag, ownerDocument) {
      this.tagName = String(tag).toUpperCase();
      this.ownerDocument = ownerDocument;
      this.children = [];
      this.parentElement = null;
      this.attributes = new Map();
      this.dataset = {};
      this.listeners = new Map();
      this.textContent = '';
      this.className = '';
      this.value = '';
      this.checked = false;
      this.disabled = false;
      this.hidden = false;
      this.id = '';
      this.tabIndex = 0;
      this.isContentEditable = false;
    }
    append(...nodes) {
      for (const node of nodes) {
        if (!node) continue;
        node.parentElement = this;
        this.children.push(node);
      }
    }
    replaceChildren(...nodes) {
      for (const child of this.children) child.parentElement = null;
      this.children = [];
      this.append(...nodes);
    }
    setAttribute(name, value) {
      this.attributes.set(name, String(value));
      if (name === 'id') this.id = String(value);
      if (name === 'contenteditable') this.isContentEditable = value === '' || value === 'true' || value === 'plaintext-only';
    }
    getAttribute(name) {
      return this.attributes.has(name) ? this.attributes.get(name) : null;
    }
    addEventListener(type, fn) {
      const list = this.listeners.get(type) ?? [];
      list.push(fn);
      this.listeners.set(type, list);
    }
    removeEventListener(type, fn) {
      const list = this.listeners.get(type) ?? [];
      this.listeners.set(type, list.filter(item => item !== fn));
    }
    dispatch(type, event = {}) {
      for (const fn of this.listeners.get(type) ?? []) fn(event);
    }
    click() {
      if (this.disabled) return;
      this.dispatch('click', {target: this, preventDefault() {}});
    }
    focus() {
      this.ownerDocument.activeElement = this;
    }
    contains(node) {
      let cursor = node;
      while (cursor) {
        if (cursor === this) return true;
        cursor = cursor.parentElement;
      }
      return false;
    }
    matches(selector) {
      if (selector.startsWith('.')) return this.className.split(/\s+/).includes(selector.slice(1));
      const dataEq = selector.match(/^\[data-([a-z0-9-]+)="([^"]+)"\]$/i);
      if (dataEq) {
        const key = dataEq[1].replace(/-([a-z])/g, (_, ch) => ch.toUpperCase());
        return String(this.dataset[key] ?? '') === dataEq[2];
      }
      const dataHas = selector.match(/^\[data-([a-z0-9-]+)\]$/i);
      if (dataHas) {
        const key = dataHas[1].replace(/-([a-z])/g, (_, ch) => ch.toUpperCase());
        return Object.hasOwn(this.dataset, key);
      }
      return this.tagName === selector.toUpperCase();
    }
    closest(selector) {
      const parts = selector.split(',').map(part => part.trim());
      let cursor = this;
      while (cursor) {
        for (const part of parts) {
          if (part.startsWith('[contenteditable=')) {
            if (cursor.isContentEditable) return cursor;
          } else if (cursor.matches(part)) {
            return cursor;
          }
        }
        cursor = cursor.parentElement;
      }
      return null;
    }
    querySelectorAll(selector) {
      const results = [];
      const walk = node => {
        for (const child of node.children) {
          if (child.matches(selector)) results.push(child);
          walk(child);
        }
      };
      walk(this);
      return results;
    }
    querySelector(selector) {
      return this.querySelectorAll(selector)[0] ?? null;
    }
  }
  const winListeners = new Map();
  const win = {
    addEventListener(type, fn) {
      const list = winListeners.get(type) ?? [];
      list.push(fn);
      winListeners.set(type, list);
    },
    removeEventListener(type, fn) {
      const list = winListeners.get(type) ?? [];
      winListeners.set(type, list.filter(item => item !== fn));
    },
    dispatchKeydown(event) {
      let prevented = false;
      const ev = {preventDefault() { prevented = true; }, ...event};
      for (const fn of (winListeners.get('keydown') ?? []).slice()) fn(ev);
      return prevented;
    },
  };
  const doc = {
    defaultView: win,
    activeElement: null,
    createElement(tag) { return new MockElement(tag, doc); },
  };
  doc.body = doc.createElement('body');
  return {doc, win};
}

function deferred() {
  let resolve;
  let reject;
  const promise = new Promise((res, rej) => { resolve = res; reject = rej; });
  return {promise, resolve, reject};
}

// 1. Scoped keyboard shortcuts (inline vs editable targets vs modifiers vs popup)
{
  const {doc, win} = createMockDom();
  globalThis.document = doc;
  globalThis.window = win;
  const outsideInput = doc.createElement('input');
  const outsideButton = doc.createElement('button');
  const container = doc.createElement('div');
  doc.body.append(outsideInput, outsideButton, container);
  const playedSlots = [];
  const client = {
    auditionAudio: async payload => { playedSlots.push(payload.sofaPath); return null; },
    selectionSummary: async () => {},
  };
  const wiz = new EarSelectionWizard({
    container,
    client,
    candidates: [{clusterId: 'c0', sofaPath: '/a.sofa'}, {clusterId: 'c1', sofaPath: '/b.sofa'}],
    candidatesFromServer: true,
  }).mount();
  await wiz.start(6, 'wav');

  // Typing "abc 123" and Escape in an external input must not be intercepted or close the inline wizard.
  for (const key of ['a', 'b', 'c', ' ', '1', '2', '3', 'Escape']) {
    const prevented = win.dispatchKeydown({key, target: outsideInput});
    assert.equal(prevented, false, `external input key ${key} must not be hijacked`);
  }
  assert.equal(wiz.mounted, true);
  assert.equal(playedSlots.length, 0);

  // Non-editable element outside inline container must also be ignored.
  assert.equal(win.dispatchKeydown({key: 'a', target: outsideButton}), false);
  assert.equal(win.dispatchKeydown({key: 'Escape', target: outsideButton}), false);
  assert.equal(wiz.mounted, true);

  // Editable targets inside container (select, textarea, contentEditable) must be ignored.
  const innerSelect = container.querySelector('[data-ear-wizard-answer]');
  const innerTextarea = doc.createElement('textarea');
  const innerEditable = doc.createElement('div');
  innerEditable.setAttribute('contenteditable', 'true');
  container.append(innerTextarea, innerEditable);
  assert.equal(win.dispatchKeydown({key: 'a', target: innerSelect}), false);
  assert.equal(win.dispatchKeydown({key: '1', target: innerTextarea}), false);
  assert.equal(win.dispatchKeydown({key: ' ', target: innerEditable}), false);
  assert.equal(playedSlots.length, 0);

  // Modifier chords inside container must be ignored.
  const playA = container.querySelector('[data-ear-wizard-slot="0"]');
  assert.equal(win.dispatchKeydown({key: 'a', ctrlKey: true, target: playA}), false);
  assert.equal(win.dispatchKeydown({key: 'b', metaKey: true, target: playA}), false);
  assert.equal(win.dispatchKeydown({key: 'Escape', altKey: true, target: playA}), false);
  assert.equal(playedSlots.length, 0);

  // Unmodified shortcuts inside container work.
  assert.equal(win.dispatchKeydown({key: 'a', target: playA}), true);
  await Promise.resolve();
  assert.equal(playedSlots.length, 1);
  assert.equal(win.dispatchKeydown({key: 'Escape', target: playA}), true);
  await Promise.resolve();
  assert.equal(wiz.mounted, false);

  // Popup host allows window-level shortcuts on popup body, still ignores inputs.
  const popupDom = createMockDom();
  const popupHost = popupDom.doc.createElement('main');
  popupHost.setAttribute('id', 'earSelectionPopup');
  popupDom.doc.body.append(popupHost);
  const popupWizard = new EarSelectionWizard({
    container: popupHost,
    client,
    candidates: [{clusterId: 'c0', sofaPath: '/a.sofa'}, {clusterId: 'c1', sofaPath: '/b.sofa'}],
    candidatesFromServer: true,
  }).mount();
  await popupWizard.start(6, 'wav');
  assert.equal(popupDom.win.dispatchKeydown({key: 'Escape', target: popupDom.doc.body}), true);
  await Promise.resolve();
  assert.equal(popupWizard.mounted, false);

  delete globalThis.document;
  delete globalThis.window;
}
console.log('PASS scoped keyboard shortcuts for inline, editable targets, modifiers, and popup');

// 2 & 3. Generation-checked WAV playback and generation-aware busy state
{
  const {doc, win} = createMockDom();
  globalThis.document = doc;
  globalThis.window = win;
  const container = doc.createElement('div');
  doc.body.append(container);

  const fetchA = deferred();
  const fetchB = deferred();
  const decodeA = deferred();
  const decodeB = deferred();
  const startedBuffers = [];
  let fetchCount = 0;

  globalThis.AudioContext = class FakeAudioContext {
    constructor() { this.destination = {}; }
    decodeAudioData(buf) {
      return buf.tag === 'A' ? decodeA.promise : decodeB.promise;
    }
    createBufferSource() {
      const source = {
        buffer: null,
        connect() {},
        start() { startedBuffers.push(this.buffer); },
        stop() {},
      };
      return source;
    }
  };

  const client = {
    auditionAudio: async () => {
      fetchCount += 1;
      return fetchCount === 1 ? fetchA.promise : fetchB.promise;
    },
    selectionSummary: async () => {},
  };

  const wiz = new EarSelectionWizard({
    container,
    client,
    candidates: [{clusterId: 'c0', sofaPath: '/a.sofa'}, {clusterId: 'c1', sofaPath: '/b.sofa'}],
    candidatesFromServer: true,
  }).mount();
  await wiz.start(6, 'wav');

  const btnA = container.querySelector('[data-ear-wizard-slot="0"]');
  const btnB = container.querySelector('[data-ear-wizard-slot="1"]');
  const status = container.querySelector('[data-ear-wizard-status]');

  const playAPromise = wiz.handlePlay(0);
  assert.equal(btnA.disabled, true);
  assert.equal(btnA.getAttribute('aria-busy'), 'true');
  assert.equal(btnB.disabled, false);

  // Rapidly click Play B before Play A's fetch resolves.
  const playBPromise = wiz.handlePlay(1);
  assert.equal(btnA.disabled, false, 'superseded slot A button clears busy state');
  assert.equal(btnB.disabled, true);
  assert.equal(btnB.getAttribute('aria-busy'), 'true');

  // Resolve stale A fetch; it must not decode/play or clear B's busy state.
  fetchA.resolve({tag: 'A'});
  await playAPromise;
  assert.equal(startedBuffers.length, 0);
  assert.equal(btnB.disabled, true, 'stale A completion must not clear B busy state');
  assert.equal(btnB.getAttribute('aria-busy'), 'true');
  assert.notEqual(status.textContent, '');

  // Resolve B fetch and decode; only B plays and busy state clears cleanly.
  fetchB.resolve({tag: 'B'});
  await Promise.resolve();
  decodeB.resolve('decoded-B');
  await playBPromise;
  assert.deepEqual(startedBuffers, ['decoded-B']);
  assert.equal(btnB.disabled, false);
  assert.equal(btnB.getAttribute('aria-busy'), 'false');
  assert.equal(status.textContent, '');

  // Verify decodeAudioData generation + unmount guard.
  fetchCount = 0;
  const fetchA2 = deferred();
  const decodeA2 = deferred();
  client.auditionAudio = async () => fetchA2.promise;
  wiz.audioContext.decodeAudioData = () => decodeA2.promise;
  const playUnmountPromise = wiz.handlePlay(0);
  fetchA2.resolve({tag: 'A2'});
  await Promise.resolve();
  wiz.unmount();
  decodeA2.resolve('decoded-after-unmount');
  await playUnmountPromise;
  assert.deepEqual(startedBuffers, ['decoded-B'], 'unmounted wizard must never start decoded audio');

  delete globalThis.AudioContext;
  delete globalThis.document;
  delete globalThis.window;
}
console.log('PASS generation-checked WAV decode and generation-aware busy state');

// 4. Startup errors and persistent previewNotice across setup and round views
{
  const {doc, win} = createMockDom();
  globalThis.document = doc;
  globalThis.window = win;
  const container = doc.createElement('div');
  doc.body.append(container);

  const unavailableClient = {
    previewProfile: async () => {
      const error = new Error('preview unavailable');
      error.code = 'BinauralPreviewUnavailable';
      throw error;
    },
    selectionSummary: async () => {},
  };
  const fallbackWiz = new EarSelectionWizard({
    container,
    client: unavailableClient,
    candidates: [{clusterId: 'c0', sofaPath: '/a.sofa'}, {clusterId: 'c1', sofaPath: '/b.sofa'}],
    candidatesFromServer: true,
  }).mount();
  const round = await fallbackWiz.start(6, 'live-preview');
  assert.ok(round, 'fallback to WAV starts round');
  assert.equal(fallbackWiz.view, 'round');
  assert.equal(fallbackWiz.auditionMode, 'wav');
  const roundNotice = container.querySelector('[data-ear-wizard-notice]');
  assert.ok(roundNotice && roundNotice.textContent.length > 0, 'fallback notice is rendered in round view');

  // Unexpected preview error must not reject unhandled and must stay recoverable in setup view.
  const errorClient = {
    previewProfile: async () => { throw new Error('Audio engine disconnected'); },
    selectionSummary: async () => {},
  };
  const errorWiz = new EarSelectionWizard({
    container,
    client: errorClient,
    candidates: [{clusterId: 'c0', sofaPath: '/a.sofa'}, {clusterId: 'c1', sofaPath: '/b.sofa'}],
    candidatesFromServer: true,
  }).mount();
  const failedRound = await errorWiz.start(6, 'live-preview');
  assert.equal(failedRound, null);
  assert.equal(errorWiz.view, 'setup');
  const errNotice = container.querySelector('[data-ear-wizard-notice]');
  assert.ok(errNotice, 'unexpected error notice is rendered');
  assert.equal(errNotice.dataset.tone, 'error');
  assert.match(errNotice.textContent, /Audio engine disconnected/);

  // Backend CamelCase error codes in setup and play flows resolve to localized messages.
  for (const code of ['AuditionBusy', 'BinauralInspectTimeout']) {
    const codeClient = {
      previewProfile: async () => { throw Object.assign(new Error(code), {code}); },
      selectionSummary: async () => {},
    };
    const codeWiz = new EarSelectionWizard({
      container,
      client: codeClient,
      candidates: [{clusterId: 'c0', sofaPath: '/a.sofa'}, {clusterId: 'c1', sofaPath: '/b.sofa'}],
      candidatesFromServer: true,
    }).mount();
    const res = await codeWiz.start(6, 'live-preview');
    assert.equal(res, null);
    const notice = container.querySelector('[data-ear-wizard-notice]');
    assert.ok(notice && notice.textContent === t(`config.err.${code}`) && !notice.textContent.includes(code), `setup error must localize ${code}`);
  }

  delete globalThis.document;
  delete globalThis.window;
}
console.log('PASS live-preview fallback notice in round view and recoverable startup error banner');

// 5. Empty candidate list renders empty-state notice with Back and Close buttons
{
  const {doc, win} = createMockDom();
  globalThis.document = doc;
  globalThis.window = win;
  const container = doc.createElement('div');
  doc.body.append(container);
  let cancelled = false;
  const emptyWiz = new EarSelectionWizard({
    container,
    client: {candidates: async () => ({candidates: []}), selectionSummary: async () => {}},
    candidates: [],
    onCancel: () => { cancelled = true; },
  }).mount();
  const started = await emptyWiz.start(6, 'wav');
  assert.equal(started, null);
  assert.equal(emptyWiz.view, 'empty');
  assert.ok(container.querySelector('[data-ear-wizard-empty]'), 'empty-state message is shown');
  const backBtn = container.querySelector('[data-ear-wizard-action="back"]');
  const closeBtn = container.querySelector('[data-ear-wizard-action="cancel"]');
  assert.ok(backBtn && closeBtn, 'Back and Close controls exist in empty state');
  backBtn.click();
  assert.equal(emptyWiz.view, 'setup');
  await emptyWiz.start(6, 'wav');
  container.querySelector('[data-ear-wizard-action="cancel"]').click();
  await Promise.resolve();
  assert.equal(cancelled, true);
  assert.equal(emptyWiz.mounted, false);

  delete globalThis.document;
  delete globalThis.window;
}
console.log('PASS empty candidate list renders recoverable empty state with Back and Close');

// 6. Popup teardown: synchronous keepalive restore on beforeunload/pagehide + await-before-close on interactive cancel
{
  const restored = [];
  const previewClient = {
    previewProfile: async () => ({ok: true}),
    restorePreview: async (id, opts) => { restored.push({id, keepalive: Boolean(opts?.keepalive)}); },
    selectionSummary: async () => {},
  };
  const liveWiz = new EarSelectionWizard({
    container: null,
    client: previewClient,
    candidates: [{clusterId: 'c0', sofaPath: '/a.sofa'}, {clusterId: 'c1', sofaPath: '/b.sofa'}],
    candidatesFromServer: true,
  }).mount();
  await liveWiz.start(6, 'live-preview');
  assert.equal(liveWiz.livePreview, true);
  const expectedPreviewId = liveWiz.previewId;
  await Promise.all([liveWiz.cancel(), liveWiz.cancel()]);
  assert.deepEqual(restored, [{id: expectedPreviewId, keepalive: true}], 'restorePreview runs once with keepalive on re-entrant cancel');

  // 6b. Real beforeunload/pagehide lifecycle: fetch(..., {keepalive: true}) must fire synchronously without awaiting Promises.
  const {SofaLibraryClient} = await import('./sofa-library.js');
  const fetchCalls = [];
  let releaseRestore = null;
  const keepaliveClient = new SofaLibraryClient({
    token: 'tok-popup-teardown',
    fetchImpl: (url, options) => {
      fetchCalls.push({url, options});
      const body = JSON.parse(options.body || '{}');
      if (body.action === 'restore') {
        return new Promise(resolve => {
          releaseRestore = () => resolve({ok: true, status: 200, json: async () => ({ok: true})});
        });
      }
      return Promise.resolve({ok: true, status: 200, json: async () => ({ok: true})});
    },
  });
  const popupDom = createMockDom();
  const popupHost = popupDom.doc.createElement('main');
  popupHost.setAttribute('id', 'earSelectionPopup');
  popupDom.doc.body.append(popupHost);
  let popupClosed = false;
  const fakePopup = {
    closed: false,
    onbeforeunload: null,
    onpagehide: null,
    close() { this.closed = true; popupClosed = true; },
  };
  let activePopupWindow = fakePopup;
  const clearUnload = win => { if (win) { win.onbeforeunload = null; win.onpagehide = null; } };
  const closePopup = () => {
    if (activePopupWindow && !activePopupWindow.closed) {
      clearUnload(activePopupWindow);
      activePopupWindow.close();
    }
    activePopupWindow = null;
  };
  const unloadWiz = new EarSelectionWizard({
    container: popupHost,
    client: keepaliveClient,
    candidates: [{clusterId: 'c0', sofaPath: '/a.sofa'}, {clusterId: 'c1', sofaPath: '/b.sofa'}],
    candidatesFromServer: true,
    onCancel: () => closePopup(),
  }).mount();
  await unloadWiz.start(6, 'live-preview');
  const unloadPreviewId = unloadWiz.previewId;
  assert.equal(unloadWiz.livePreview, true);
  const handlePopupUnload = () => {
    clearUnload(fakePopup);
    if (activePopupWindow === fakePopup) activePopupWindow = null;
    if (unloadWiz.mounted) void unloadWiz.cancel({keepalive: true});
  };
  fakePopup.onbeforeunload = handlePopupUnload;
  fakePopup.onpagehide = handlePopupUnload;

  // Simulate browser beforeunload WITHOUT awaiting any returned Promise.
  fakePopup.onbeforeunload();
  // Immediately (same synchronous tick, before any microtask), fetch must already have been dispatched with keepalive: true.
  const restoreCalls = fetchCalls.filter(call => JSON.parse(call.options.body || '{}').action === 'restore');
  assert.equal(restoreCalls.length, 1, 'beforeunload synchronously dispatches restorePreview fetch');
  assert.equal(restoreCalls[0].url, '/api/web/binaural/selection/preview');
  assert.equal(restoreCalls[0].options.method, 'POST');
  assert.equal(restoreCalls[0].options.keepalive, true, 'restorePreview fetch uses keepalive: true to survive popup exit');
  assert.equal(restoreCalls[0].options.headers['X-NSP-Token'], 'tok-popup-teardown');
  assert.deepEqual(JSON.parse(restoreCalls[0].options.body), {action: 'restore', previewId: unloadPreviewId});
  assert.equal(unloadWiz.mounted, false, 'beforeunload synchronously unmounts wizard');
  assert.equal(unloadWiz.livePreview, false, 'beforeunload synchronously clears livePreview');
  // Firing pagehide afterward (or invoking handler again) must not send a duplicate restore.
  handlePopupUnload();
  assert.equal(fetchCalls.filter(call => JSON.parse(call.options.body || '{}').action === 'restore').length, 1, 'subsequent pagehide does not duplicate restorePreview');
  releaseRestore?.();
  await Promise.resolve();

  // 6c. Controlled close (interactive cancel) awaits restorePreview BEFORE closing popup and clears unload handlers.
  fetchCalls.length = 0;
  releaseRestore = null;
  popupClosed = false;
  fakePopup.closed = false;
  activePopupWindow = fakePopup;
  const controlledWiz = new EarSelectionWizard({
    container: popupHost,
    client: keepaliveClient,
    candidates: [{clusterId: 'c0', sofaPath: '/a.sofa'}, {clusterId: 'c1', sofaPath: '/b.sofa'}],
    candidatesFromServer: true,
    onCancel: () => closePopup(),
  }).mount();
  await controlledWiz.start(6, 'live-preview');
  fakePopup.onbeforeunload = () => {
    clearUnload(fakePopup);
    if (activePopupWindow === fakePopup) activePopupWindow = null;
    if (controlledWiz.mounted) void controlledWiz.cancel({keepalive: true});
  };
  fakePopup.onpagehide = fakePopup.onbeforeunload;
  const cancelPromise = controlledWiz.cancel();
  await Promise.resolve();
  assert.equal(popupClosed, false, 'controlled cancel waits for restorePreview before closing popup');
  assert.equal(fetchCalls.filter(call => JSON.parse(call.options.body || '{}').action === 'restore').length, 1);
  releaseRestore?.();
  await cancelPromise;
  assert.equal(popupClosed, true, 'controlled cancel closes popup after restorePreview settles');
  assert.equal(fakePopup.onbeforeunload, null, 'closeWizardWindow clears onbeforeunload before close');
  assert.equal(fakePopup.onpagehide, null, 'closeWizardWindow clears onpagehide before close');

  // 6d. Pending-start + popup-close race: closing popup while previewProfile() is still awaiting must
  // synchronously restore the pending previewId and prevent the resolved start() from re-enabling livePreview.
  fetchCalls.length = 0;
  let releasePendingPreview = null;
  const pendingPreviewClient = new SofaLibraryClient({
    token: 'tok-popup-pending',
    fetchImpl: (url, options) => {
      fetchCalls.push({url, options});
      const body = JSON.parse(options.body || '{}');
      if (body.action === 'preview') {
        return new Promise(resolve => {
          releasePendingPreview = () => resolve({ok: true, status: 200, json: async () => ({ok: true, previewId: body.previewId})});
        });
      }
      return Promise.resolve({ok: true, status: 200, json: async () => ({ok: true})});
    },
  });
  popupClosed = false;
  fakePopup.closed = false;
  activePopupWindow = fakePopup;
  const pendingWiz = new EarSelectionWizard({
    container: popupHost,
    client: pendingPreviewClient,
    candidates: [{clusterId: 'c0', sofaPath: '/a.sofa'}, {clusterId: 'c1', sofaPath: '/b.sofa'}],
    candidatesFromServer: true,
    onCancel: () => closePopup(),
  }).mount();
  const handlePendingUnload = () => {
    clearUnload(fakePopup);
    if (activePopupWindow === fakePopup) activePopupWindow = null;
    if (pendingWiz.mounted) void pendingWiz.cancel({keepalive: true});
  };
  fakePopup.onbeforeunload = handlePendingUnload;
  fakePopup.onpagehide = handlePendingUnload;
  const pendingStartPromise = pendingWiz.start(6, 'live-preview');
  const pendingPreviewId = pendingWiz.previewId;
  assert.ok(pendingPreviewId, 'pending start assigns previewId before previewProfile resolves');
  assert.equal(pendingWiz.livePreview, false, 'livePreview stays false until previewProfile resolves');
  assert.equal(fetchCalls.filter(call => JSON.parse(call.options.body || '{}').action === 'preview').length, 1);

  // Close popup while previewProfile is still pending.
  fakePopup.onbeforeunload();
  const pendingRestores = fetchCalls.filter(call => JSON.parse(call.options.body || '{}').action === 'restore');
  assert.equal(pendingRestores.length, 1, 'beforeunload during pending start synchronously dispatches restorePreview');
  assert.equal(pendingRestores[0].options.keepalive, true, 'pending-start restorePreview uses keepalive: true');
  assert.equal(pendingRestores[0].options.headers['X-NSP-Token'], 'tok-popup-pending');
  assert.deepEqual(JSON.parse(pendingRestores[0].options.body), {action: 'restore', previewId: pendingPreviewId});
  assert.equal(pendingWiz.mounted, false);
  assert.equal(pendingWiz.livePreview, false);
  assert.equal(pendingWiz.previewId, null);

  // Now resolve the stale previewProfile; the unmounted wizard must NOT set livePreview=true or switch to round.
  releasePendingPreview?.();
  const pendingStartResult = await pendingStartPromise;
  assert.equal(pendingStartResult, null, 'stale start() resolves to null after popup unload');
  assert.equal(pendingWiz.livePreview, false, 'stale start() must not set livePreview=true after unmount');
  assert.equal(pendingWiz.previewId, null, 'stale start() must leave previewId cleared');
  assert.equal(pendingWiz.mounted, false, 'stale start() must leave wizard unmounted');
  assert.equal(pendingWiz.view, 'setup', 'stale start() must not transition view to round');
  assert.equal(fetchCalls.filter(call => JSON.parse(call.options.body || '{}').action === 'restore').length, 1);
}
console.log('PASS popup beforeunload/pagehide keepalive teardown, pending-start race, and controlled await-before-close');

// 7. Reveal layout groups dt/dd pairs and disables Apply when decision is keep-current
{
  const {doc, win} = createMockDom();
  globalThis.document = doc;
  globalThis.window = win;
  const container = doc.createElement('div');
  doc.body.append(container);
  let applied = false;
  let kept = false;
  const revealWiz = new EarSelectionWizard({
    container,
    client: {selectionSummary: async () => {}},
    candidates: [{clusterId: 'c0', sofaPath: '/a.sofa'}, {clusterId: 'c1', sofaPath: '/b.sofa'}],
    current: {clusterId: 'control', sofaPath: '/current.sofa'},
    candidatesFromServer: true,
    onApply: () => { applied = true; },
    onCancel: () => { kept = true; },
  }).mount();
  await revealWiz.start(6, 'wav');
  while (revealWiz.view === 'round') {
    revealWiz.answer(0, 0);
  }
  assert.equal(revealWiz.view, 'reveal');
  assert.equal(revealWiz.selection.decision, 'keep-current');

  const scoreItems = container.querySelectorAll('.ear-wizard-score-item');
  assert.equal(scoreItems.length, 3, 'reveal score summary groups three dt/dd metric items');
  for (const item of scoreItems) {
    assert.equal(item.querySelectorAll('dt').length, 1);
    assert.equal(item.querySelectorAll('dd').length, 1);
  }

  const applyBtn = container.querySelector('[data-ear-wizard-action="apply"]');
  const keepBtn = container.querySelector('[data-ear-wizard-action="keep"]');
  assert.ok(applyBtn && keepBtn);
  assert.equal(applyBtn.disabled, true, 'Apply is disabled on keep-current');
  assert.equal(applyBtn.getAttribute('aria-disabled'), 'true');
  assert.equal(keepBtn.disabled, false);
  applyBtn.click();
  assert.equal(applied, false);
  assert.equal(revealWiz.mounted, true);
  keepBtn.click();
  await Promise.resolve();
  assert.equal(kept, true);
  assert.equal(revealWiz.mounted, false);

  delete globalThis.document;
  delete globalThis.window;
}
console.log('PASS grouped reveal score columns and disabled Apply on keep-current');

// 8. apply() live-preview teardown, pending-preview race, WAV no-restore, failure resilience, and duplicate-click guard
{
  const {doc, win} = createMockDom();
  globalThis.document = doc;
  globalThis.window = win;
  const finishWithWinner = (wiz, targetClusterId = 'c0') => {
    while (wiz.view === 'round' && wiz.round) {
      const idx = wiz.round.options.findIndex(option => option.clusterId === targetClusterId);
      const target = wiz.selection.rounds.at(-1)._target;
      wiz.answer(idx >= 0 ? idx : 0, 1, wiz.round.phase === 'localization' ? target.region : null);
    }
    assert.equal(wiz.view, 'reveal');
    assert.equal(wiz.selection.decision, 'select-candidate');
    assert.equal(wiz.selection.winner?.clusterId, targetClusterId);
  };

  try {
    // 8a. Active live-preview mode: apply() restores preview with keepalive before onApply/unmount and guards duplicate clicks
    const container = doc.createElement('div');
    doc.body.append(container);
    const restoreGate = deferred();
    const events = [];
    const appliedWinners = [];
    const liveClient = {
      previewProfile: async payload => ({ok: true, previewId: payload.previewId}),
      restorePreview: (previewId, options) => {
        events.push({type: 'restore-start', previewId, options});
        return restoreGate.promise.then(() => {
          events.push({type: 'restore-done', previewId});
          return {ok: true};
        });
      },
      selectionSummary: async () => {},
    };
    const liveWiz = new EarSelectionWizard({
      container,
      client: liveClient,
      candidates: [{clusterId: 'c0', sofaPath: '/a.sofa'}, {clusterId: 'c1', sofaPath: '/b.sofa'}],
      current: {clusterId: 'control', sofaPath: '/current.sofa'},
      candidatesFromServer: true,
      seed: 17,
      onApply: winner => {
        events.push({type: 'onApply', sofaPath: winner?.sofaPath});
        appliedWinners.push(winner);
      },
    }).mount();
    await liveWiz.start(6, 'live-preview');
    assert.equal(liveWiz.livePreview, true);
    const activePreviewId = liveWiz.previewId;
    finishWithWinner(liveWiz, 'c0');

    let audioStopped = 0;
    liveWiz.audioSource = {stop() { audioStopped += 1; }};
    liveWiz.playBusy = {slot: 0, generation: liveWiz.previewGeneration};
    const genBeforeApply = liveWiz.previewGeneration;

    const applyBtn = container.querySelector('[data-ear-wizard-action="apply"]');
    assert.ok(applyBtn && !applyBtn.disabled);
    applyBtn.click();
    // Rapid duplicate click (both via .click() and raw listener dispatch) must be ignored
    applyBtn.click();
    applyBtn.dispatch('click', {target: applyBtn, preventDefault() {}});

    assert.equal(applyBtn.disabled, true, 'Apply button is disabled immediately while restore is pending');
    assert.equal(applyBtn.getAttribute('aria-busy'), 'true', 'Apply button sets aria-busy while pending');
    assert.ok(liveWiz.previewGeneration > genBeforeApply, 'apply() increments previewGeneration');
    assert.equal(liveWiz.playBusy, null, 'apply() clears playBusy');
    assert.equal(audioStopped, 1, 'apply() stops active audioSource');
    assert.equal(liveWiz.livePreview, false, 'apply() clears livePreview synchronously');
    assert.equal(liveWiz.previewPending, false, 'apply() clears previewPending synchronously');
    assert.equal(liveWiz.previewId, null, 'apply() clears previewId synchronously');
    assert.equal(liveWiz.mounted, true, 'apply() waits for restorePreview before unmounting');
    assert.equal(appliedWinners.length, 0, 'apply() waits for restorePreview before invoking onApply');
    assert.equal(events.length, 1);
    assert.deepEqual(events[0], {type: 'restore-start', previewId: activePreviewId, options: {keepalive: true}});

    restoreGate.resolve();
    for (let i = 0; i < 4; i += 1) await Promise.resolve();
    assert.equal(liveWiz.mounted, false, 'apply() unmounts after restorePreview resolves');
    assert.equal(appliedWinners.length, 1, 'onApply runs exactly once despite duplicate clicks');
    assert.equal(appliedWinners[0].sofaPath, '/a.sofa');
    assert.deepEqual(events, [
      {type: 'restore-start', previewId: activePreviewId, options: {keepalive: true}},
      {type: 'restore-done', previewId: activePreviewId},
      {type: 'onApply', sofaPath: '/a.sofa'},
    ]);

    // 8b. Pending live-preview (previewPending === true): apply() restores in-flight previewId and invalidates stale play/start promises
    const pendingStartGate = deferred();
    const pendingRestores = [];
    const pendingApplied = [];
    const pendingClient = {
      previewProfile: payload => {
        if (payload.action === 'restore') {
          pendingRestores.push(payload);
          return Promise.resolve({ok: true});
        }
        return pendingStartGate.promise.then(() => ({ok: true, previewId: payload.previewId}));
      },
      selectionSummary: async () => {},
    };
    const pendingWiz = new EarSelectionWizard({
      container: doc.createElement('div'),
      client: pendingClient,
      candidates: [{clusterId: 'c0', sofaPath: '/a.sofa'}, {clusterId: 'c1', sofaPath: '/b.sofa'}],
      current: {clusterId: 'control', sofaPath: '/current.sofa'},
      candidatesFromServer: true,
      seed: 17,
      onApply: winner => { pendingApplied.push(winner); },
    }).mount();
    const pendingStartPromise = pendingWiz.start(6, 'live-preview');
    assert.equal(pendingWiz.previewPending, true);
    assert.equal(pendingWiz.livePreview, false);
    const pendingPreviewId = pendingWiz.previewId;
    assert.ok(pendingPreviewId);
    // Simulate selection already reaching select-candidate state while previewPending is true
    pendingWiz.selection.decision = 'select-candidate';
    pendingWiz.selection.winner = {clusterId: 'c0', sofaPath: '/a.sofa'};
    const genBeforePendingApply = pendingWiz.previewGeneration;

    const pendingWinner = await pendingWiz.apply();
    assert.equal(pendingWinner?.sofaPath, '/a.sofa');
    assert.ok(pendingWiz.previewGeneration > genBeforePendingApply, 'apply() increments previewGeneration to invalidate stale promises');
    assert.deepEqual(pendingRestores, [{action: 'restore', previewId: pendingPreviewId}], 'apply() restores in-flight previewId via previewProfile fallback');
    assert.equal(pendingApplied.length, 1);
    assert.equal(pendingWiz.mounted, false);

    // Late resolution of start() must not re-enable livePreview
    pendingStartGate.resolve();
    assert.equal(await pendingStartPromise, null);
    assert.equal(pendingWiz.livePreview, false);
    assert.equal(pendingWiz.previewPending, false);
    assert.equal(pendingWiz.previewId, null);

    // 8c. WAV mode: apply() invokes onApply(winner) with no restore call
    const wavRestores = [];
    const wavApplied = [];
    const wavWiz = new EarSelectionWizard({
      container: doc.createElement('div'),
      client: {
        auditionAudio: async () => null,
        restorePreview: async (...args) => { wavRestores.push(args); },
        previewProfile: async (...args) => { wavRestores.push(args); },
        selectionSummary: async () => {},
      },
      candidates: [{clusterId: 'c0', sofaPath: '/a.sofa'}, {clusterId: 'c1', sofaPath: '/b.sofa'}],
      current: {clusterId: 'control', sofaPath: '/current.sofa'},
      candidatesFromServer: true,
      seed: 17,
      onApply: winner => { wavApplied.push(winner); },
    }).mount();
    await wavWiz.start(6, 'wav');
    finishWithWinner(wavWiz, 'c0');
    const wavWinner = await wavWiz.apply();
    assert.equal(wavWinner?.sofaPath, '/a.sofa');
    assert.equal(wavRestores.length, 0, 'WAV mode apply() must not call restorePreview or previewProfile');
    assert.equal(wavApplied.length, 1);
    assert.equal(wavApplied[0].sofaPath, '/a.sofa');
    assert.equal(wavWiz.mounted, false);

    // 8d. Best-effort restore failure: failed restore must not block onApply(winner) or unmount
    const failApplied = [];
    const failWiz = new EarSelectionWizard({
      container: doc.createElement('div'),
      client: {
        previewProfile: async payload => ({ok: true, previewId: payload.previewId}),
        restorePreview: async () => { throw new Error('NetworkDisconnected'); },
        selectionSummary: async () => {},
      },
      candidates: [{clusterId: 'c0', sofaPath: '/a.sofa'}, {clusterId: 'c1', sofaPath: '/b.sofa'}],
      current: {clusterId: 'control', sofaPath: '/current.sofa'},
      candidatesFromServer: true,
      seed: 17,
      onApply: winner => { failApplied.push(winner); },
    }).mount();
    await failWiz.start(6, 'live-preview');
    finishWithWinner(failWiz, 'c0');
    const failWinner = await failWiz.apply();
    assert.equal(failWinner?.sofaPath, '/a.sofa');
    assert.equal(failApplied.length, 1, 'Failed restore does not block onApply');
    assert.equal(failWiz.mounted, false, 'Failed restore does not leave wizard mounted');

    // 8e. Apply -> Keep race while restorePreview is pending must not invoke onApply after cancel
    const keepRaceGate = deferred();
    const keepRaceRestores = [];
    const keepRaceApplied = [];
    const keepRaceCancelled = [];
    const keepRaceContainer = doc.createElement('div');
    doc.body.append(keepRaceContainer);
    const keepRaceWiz = new EarSelectionWizard({
      container: keepRaceContainer,
      client: {
        previewProfile: async payload => ({ok: true, previewId: payload.previewId}),
        restorePreview: (previewId, options) => {
          keepRaceRestores.push({previewId, options});
          return keepRaceGate.promise.then(() => ({ok: true}));
        },
        selectionSummary: async () => {},
      },
      candidates: [{clusterId: 'c0', sofaPath: '/a.sofa'}, {clusterId: 'c1', sofaPath: '/b.sofa'}],
      current: {clusterId: 'control', sofaPath: '/current.sofa'},
      candidatesFromServer: true,
      seed: 17,
      onApply: winner => { keepRaceApplied.push(winner); },
      onCancel: baseline => { keepRaceCancelled.push(baseline); },
    }).mount();
    await keepRaceWiz.start(6, 'live-preview');
    const keepRacePreviewId = keepRaceWiz.previewId;
    finishWithWinner(keepRaceWiz, 'c0');
    const keepRaceApplyBtn = keepRaceContainer.querySelector('[data-ear-wizard-action="apply"]');
    const keepRaceKeepBtn = keepRaceContainer.querySelector('[data-ear-wizard-action="keep"]');
    assert.ok(keepRaceApplyBtn && keepRaceKeepBtn);
    keepRaceApplyBtn.click();
    const keepRaceApplyPromise = keepRaceWiz.applyPromise;
    assert.ok(keepRaceApplyPromise, 'Apply click starts in-flight applyPromise');
    assert.equal(keepRaceRestores.length, 1);
    assert.deepEqual(keepRaceRestores[0], {previewId: keepRacePreviewId, options: {keepalive: true}});
    // Click Keep while restorePreview is still pending
    keepRaceKeepBtn.click();
    for (let i = 0; i < 4; i += 1) await Promise.resolve();
    assert.equal(keepRaceCancelled.length, 1, 'Keep click invokes onCancel while restore is pending');
    assert.equal(keepRaceWiz.mounted, false, 'Keep click unmounts wizard while restore is pending');
    assert.equal(keepRaceWiz.applyPromise, null, 'Keep click clears applyPromise');
    assert.equal(keepRaceRestores.length, 1, 'Keep click does not duplicate restorePreview');
    // Now resolve pending restorePreview; stale apply() must NOT invoke onApply
    keepRaceGate.resolve();
    const keepRaceResult = await keepRaceApplyPromise;
    assert.equal(keepRaceResult, null, 'Cancelled apply() resolves to null after restore completes');
    assert.equal(keepRaceApplied.length, 0, 'Cancelled apply() must never invoke onApply');
    assert.equal(keepRaceCancelled.length, 1);
    assert.equal(keepRaceWiz.mounted, false);

    // 8f. Apply -> Escape race while restorePreview is pending must not invoke onApply after cancel
    const escRaceGate = deferred();
    const escRaceRestores = [];
    const escRaceApplied = [];
    const escRaceCancelled = [];
    const escRaceContainer = doc.createElement('div');
    doc.body.append(escRaceContainer);
    const escRaceWiz = new EarSelectionWizard({
      container: escRaceContainer,
      client: {
        previewProfile: async payload => ({ok: true, previewId: payload.previewId}),
        restorePreview: (previewId, options) => {
          escRaceRestores.push({previewId, options});
          return escRaceGate.promise.then(() => ({ok: true}));
        },
        selectionSummary: async () => {},
      },
      candidates: [{clusterId: 'c0', sofaPath: '/a.sofa'}, {clusterId: 'c1', sofaPath: '/b.sofa'}],
      current: {clusterId: 'control', sofaPath: '/current.sofa'},
      candidatesFromServer: true,
      seed: 17,
      onApply: winner => { escRaceApplied.push(winner); },
      onCancel: baseline => { escRaceCancelled.push(baseline); },
    }).mount();
    await escRaceWiz.start(6, 'live-preview');
    const escRacePreviewId = escRaceWiz.previewId;
    finishWithWinner(escRaceWiz, 'c0');
    const escRaceApplyBtn = escRaceContainer.querySelector('[data-ear-wizard-action="apply"]');
    assert.ok(escRaceApplyBtn);
    escRaceApplyBtn.click();
    const escRaceApplyPromise = escRaceWiz.applyPromise;
    assert.ok(escRaceApplyPromise, 'Apply click starts in-flight applyPromise');
    assert.equal(escRaceRestores.length, 1);
    assert.deepEqual(escRaceRestores[0], {previewId: escRacePreviewId, options: {keepalive: true}});
    // Press Escape while restorePreview is still pending
    assert.equal(win.dispatchKeydown({key: 'Escape', target: escRaceApplyBtn}), true);
    for (let i = 0; i < 4; i += 1) await Promise.resolve();
    assert.equal(escRaceCancelled.length, 1, 'Escape invokes onCancel while restore is pending');
    assert.equal(escRaceWiz.mounted, false, 'Escape unmounts wizard while restore is pending');
    assert.equal(escRaceWiz.applyPromise, null, 'Escape clears applyPromise');
    assert.equal(escRaceRestores.length, 1, 'Escape does not duplicate restorePreview');
    // Now resolve pending restorePreview; stale apply() must NOT invoke onApply
    escRaceGate.resolve();
    const escRaceResult = await escRaceApplyPromise;
    assert.equal(escRaceResult, null, 'Escape-cancelled apply() resolves to null after restore completes');
    assert.equal(escRaceApplied.length, 0, 'Escape-cancelled apply() must never invoke onApply');
    assert.equal(escRaceCancelled.length, 1);
    assert.equal(escRaceWiz.mounted, false);
  } finally {
    delete globalThis.document;
    delete globalThis.window;
  }
}
console.log('PASS apply() live-preview restore, pending-preview race, WAV no-restore, failure resilience, and duplicate-click guard');

// 9. Audition WAV caching, holdout reuse, in-flight deduplication, slot-switch abort, LRU eviction, and lifecycle clearing
{
  const {doc, win} = createMockDom();
  globalThis.document = doc;
  globalThis.window = win;
  const container = doc.createElement('div');
  doc.body.append(container);

  let auditionCalls = 0;
  let decodeCalls = 0;
  const startedSources = [];
  const createdSources = [];
  const observedSignals = [];

  globalThis.AudioContext = class CountingAudioContext {
    constructor() { this.destination = {}; }
    async decodeAudioData(buf) {
      decodeCalls += 1;
      return {decodedFrom: buf.id, seq: decodeCalls};
    }
    createBufferSource() {
      const source = {
        buffer: null,
        stopped: false,
        connect() {},
        start() { startedSources.push(this.buffer); },
        stop() { this.stopped = true; },
      };
      createdSources.push(source);
      return source;
    }
  };

  // 8a. Replay cache hit + Space replay creates fresh AudioBufferSourceNode without re-fetching or re-decoding
  {
    const client = {
      auditionAudio: async (payload, options = {}) => {
        auditionCalls += 1;
        observedSignals.push(options.signal ?? null);
        return {id: `${payload.sofaPath}:${payload.mode}:${payload.azimuthDeg}:${payload.elevationDeg}`};
      },
      selectionSummary: async () => {},
    };
    const wiz = new EarSelectionWizard({
      container,
      client,
      candidates: [{clusterId: 'c0', sofaPath: '/a.sofa'}, {clusterId: 'c1', sofaPath: '/b.sofa'}],
      current: {clusterId: 'control', sofaPath: '/control.sofa'},
      candidatesFromServer: true,
      seed: 123,
    }).mount();
    await wiz.start(6, 'wav');

    await wiz.handlePlay(0);
    assert.equal(auditionCalls, 1);
    assert.equal(decodeCalls, 1);
    assert.equal(startedSources.length, 1);
    assert.equal(wiz.auditionCache.size, 1);
    assert.equal(observedSignals.length, 1);
    assert.equal(observedSignals[0]?.aborted, false);

    // Replay slot 0 via handlePlay and via Space shortcut: zero extra fetches/decodes, fresh source nodes each time.
    await wiz.handlePlay(0);
    const playA = container.querySelector('[data-ear-wizard-slot="0"]');
    assert.equal(win.dispatchKeydown({key: ' ', target: playA}), true);
    await Promise.resolve();
    await Promise.resolve();
    assert.equal(auditionCalls, 1, 'replays must hit decoded AudioBuffer cache');
    assert.equal(decodeCalls, 1, 'replays must not re-decode WAV');
    assert.equal(startedSources.length, 3, 'each replay starts a fresh AudioBufferSourceNode');
    assert.equal(createdSources.length, 3);
    assert.equal(startedSources[0], startedSources[1]);
    assert.equal(startedSources[1], startedSources[2]);

    // 8b. Holdout rounds reuse cached clips across swapped A/B slots
    while (wiz.round && wiz.round.phase !== 'holdout') {
      wiz.answer(0, 1);
    }
    assert.equal(wiz.round?.phase, 'holdout');
    const callsBeforeHoldout = auditionCalls;
    const decodesBeforeHoldout = decodeCalls;
    const startsBeforeHoldout = startedSources.length;

    await wiz.handlePlay(0);
    await wiz.handlePlay(1);
    assert.equal(auditionCalls, callsBeforeHoldout + 2, 'first holdout round fetches both candidates once');
    assert.equal(decodeCalls, decodesBeforeHoldout + 2);
    assert.equal(startedSources.length, startsBeforeHoldout + 2);

    // Advance to swapped second holdout round; cache must remain populated across answer()
    wiz.answer(0, 1);
    assert.equal(wiz.round?.phase, 'holdout');
    await wiz.handlePlay(0);
    await wiz.handlePlay(1);
    assert.equal(auditionCalls, callsBeforeHoldout + 2, 'swapped second holdout round reuses cached WAV clips');
    assert.equal(decodeCalls, decodesBeforeHoldout + 2, 'swapped second holdout round skips decodeAudioData');
    assert.equal(startedSources.length, startsBeforeHoldout + 4);

    // 9c. apply() clears auditionCache
    wiz.answer(0, 1);
    assert.equal(wiz.view, 'reveal');
    assert.ok(wiz.auditionCache.size > 0);
    await wiz.apply();
    assert.equal(wiz.auditionCache.size, 0, 'apply() clears auditionCache');
    assert.equal(wiz.auditionInFlight.size, 0);
    assert.equal(wiz.activeAuditionController, null);
  }

  // 8d. In-flight deduplication for identical payload key
  {
    let dedupFetchCount = 0;
    let dedupDecodeCount = 0;
    let dedupSignal = null;
    const pendingFetch = deferred();
    const pendingDecode = deferred();
    const dedupStarts = [];
    globalThis.AudioContext = class DedupAudioContext {
      constructor() { this.destination = {}; }
      decodeAudioData() {
        dedupDecodeCount += 1;
        return pendingDecode.promise;
      }
      createBufferSource() {
        return {buffer: null, connect() {}, start() { dedupStarts.push(this.buffer); }, stop() {}};
      }
    };
    const dedupClient = {
      auditionAudio: async (_payload, options = {}) => {
        dedupFetchCount += 1;
        dedupSignal = options.signal;
        return pendingFetch.promise;
      },
      selectionSummary: async () => {},
    };
    const wiz = new EarSelectionWizard({
      container,
      client: dedupClient,
      candidates: [{clusterId: 'c0', sofaPath: '/a.sofa'}, {clusterId: 'c1', sofaPath: '/b.sofa'}],
      candidatesFromServer: true,
      seed: 42,
    }).mount();
    await wiz.start(6, 'wav');

    const firstPlay = wiz.handlePlay(0);
    const secondPlay = wiz.handlePlay(0);
    assert.equal(dedupFetchCount, 1, 'identical in-flight payload deduplicates POST request');
    assert.equal(dedupSignal?.aborted, false, 'deduplicating same key must not abort active request');

    pendingFetch.resolve({id: 'dedup-a'});
    await Promise.resolve();
    pendingDecode.resolve('decoded-dedup-a');
    await Promise.all([firstPlay, secondPlay]);
    assert.equal(dedupFetchCount, 1);
    assert.equal(dedupDecodeCount, 1);
    assert.deepEqual(dedupStarts, ['decoded-dedup-a'], 'only the latest generation starts audio');
    assert.equal(wiz.auditionCache.size, 1);
    assert.equal(wiz.auditionInFlight.size, 0);
    wiz.unmount();
  }

  // 8e. Slot-switch aborts superseded request, suppresses AbortError in status, and does not cache aborted slot
  {
    const slotSignals = [];
    const slotBDeferred = deferred();
    const abortStarts = [];
    globalThis.AudioContext = class AbortAudioContext {
      constructor() { this.destination = {}; }
      async decodeAudioData(buf) { return `decoded-${buf.tag}`; }
      createBufferSource() {
        return {buffer: null, connect() {}, start() { abortStarts.push(this.buffer); }, stop() {}};
      }
    };
    const abortClient = {
      auditionAudio: async (payload, options = {}) => {
        slotSignals.push({sofaPath: payload.sofaPath, signal: options.signal});
        if (slotSignals.length === 1) {
          return new Promise((_resolve, reject) => {
            options.signal?.addEventListener?.('abort', () => {
              reject(Object.assign(new Error('Request cancelled'), {name: 'AbortError', code: 'AuditionCancelled'}));
            }, {once: true});
          });
        }
        return slotBDeferred.promise;
      },
      selectionSummary: async () => {},
    };
    const wiz = new EarSelectionWizard({
      container,
      client: abortClient,
      candidates: [{clusterId: 'c0', sofaPath: '/a.sofa'}, {clusterId: 'c1', sofaPath: '/b.sofa'}],
      candidatesFromServer: true,
      seed: 99,
    }).mount();
    await wiz.start(6, 'wav');

    const status = container.querySelector('[data-ear-wizard-status]');
    const playA = wiz.handlePlay(0);
    assert.equal(slotSignals.length, 1);
    assert.equal(slotSignals[0].signal.aborted, false);

    // Switch to slot B before slot A completes
    const playB = wiz.handlePlay(1);
    assert.equal(slotSignals[0].signal.aborted, true, 'switching slots aborts superseded request');
    assert.equal(slotSignals.length, 2);
    assert.equal(slotSignals[1].signal.aborted, false);
    await playA;
    assert.equal(wiz.playError, '', 'AbortError must not populate playError');
    assert.notEqual(status.dataset.tone, 'error', 'AbortError must not render error tone in status');

    slotBDeferred.resolve({tag: 'B'});
    await playB;
    assert.deepEqual(abortStarts, ['decoded-B']);
    assert.equal(wiz.auditionCache.size, 1, 'only completed slot B is cached, not aborted slot A');
    assert.equal(wiz.playError, '');
    assert.equal(status.textContent, '');

    // 8f. Lifecycle transitions: answer() aborts in-flight but keeps cache; start(), cancel(), unmount() abort and clear cache
    const answerAbortSignal = [];
    abortClient.auditionAudio = async (_payload, options = {}) => {
      answerAbortSignal.push(options.signal);
      return new Promise((_resolve, reject) => {
        options.signal?.addEventListener?.('abort', () => {
          reject(Object.assign(new Error('Request cancelled'), {name: 'AbortError'}));
        }, {once: true});
      });
    };
    const pendingBeforeAnswer = wiz.handlePlay(0);
    assert.equal(answerAbortSignal[0].aborted, false);
    wiz.answer(1, 1);
    await pendingBeforeAnswer;
    assert.equal(answerAbortSignal[0].aborted, true, 'answer() aborts in-flight audition');
    assert.equal(wiz.auditionInFlight.size, 0);
    assert.equal(wiz.auditionCache.size, 1, 'answer() preserves auditionCache across rounds');

    // start() clears cache and aborts in-flight
    const pendingBeforeStart = wiz.handlePlay(0);
    await wiz.start(6, 'wav');
    await pendingBeforeStart;
    assert.equal(answerAbortSignal[1].aborted, true, 'start() aborts in-flight audition');
    assert.equal(wiz.auditionCache.size, 0, 'start() clears auditionCache');

    // cancel() aborts in-flight and clears cache
    wiz.auditionCache.set('synthetic-key', 'synthetic-buf');
    const pendingBeforeCancel = wiz.handlePlay(0);
    await wiz.cancel();
    await pendingBeforeCancel;
    assert.equal(answerAbortSignal[2].aborted, true, 'cancel() aborts in-flight audition');
    assert.equal(wiz.auditionCache.size, 0, 'cancel() clears auditionCache');
    assert.equal(wiz.auditionInFlight.size, 0);
  }

  // 8g. Bounded LRU eviction (max 16 entries) and non-caching of null / failed responses
  {
    let mode = 'ok';
    let nullAndFailCalls = 0;
    globalThis.AudioContext = class LruAudioContext {
      constructor() { this.destination = {}; }
      async decodeAudioData(buf) { return buf ? `decoded-${buf.key}` : null; }
      createBufferSource() { return {buffer: null, connect() {}, start() {}, stop() {}}; }
    };
    const lruClient = {
      auditionAudio: async payload => {
        nullAndFailCalls += 1;
        if (mode === 'null') return null;
        if (mode === 'fail') throw new Error('Backend render failed');
        return {key: `${payload.sofaPath}:${payload.azimuthDeg}`};
      },
      selectionSummary: async () => {},
    };
    const wiz = new EarSelectionWizard({
      container,
      client: lruClient,
      candidates: Array.from({length: 18}, (_, i) => ({clusterId: `c${i}`, sofaPath: `/head-${i}.sofa`})),
      candidatesFromServer: true,
      seed: 7,
    }).mount();
    await wiz.start(6, 'wav');

    // Null buffer must not be cached
    mode = 'null';
    await wiz.handlePlay(0);
    assert.equal(wiz.auditionCache.size, 0, 'null buffer is not cached');

    // Failed response must not be cached
    mode = 'fail';
    await wiz.handlePlay(0);
    assert.equal(wiz.auditionCache.size, 0, 'failed response is not cached');
    assert.match(wiz.playError, /Backend render failed/);
    assert.equal(nullAndFailCalls, 2);

    // Populate 16 entries, touch entry 0 to refresh LRU recency, then add 17th entry
    mode = 'ok';
    for (let i = 0; i < 16; i += 1) {
      wiz.auditionCache.set(`k-${i}`, `buf-${i}`);
    }
    assert.equal(wiz.auditionCache.size, 16);
    // Touch k-0 via a real payload match? Better: verify via real play() adding 17th entry evicts k-0
    await wiz.handlePlay(0);
    assert.equal(wiz.auditionCache.size, 16, 'cache stays bounded at 16 entries');
    assert.equal(wiz.auditionCache.has('k-0'), false, 'oldest LRU entry is evicted');
    assert.equal(wiz.auditionCache.has('k-1'), true);

    wiz.unmount();
    assert.equal(wiz.auditionCache.size, 0, 'unmount() clears auditionCache');
  }

  // 8h. Restarting via start() stops and clears any active WAV audioSource (and tolerates stop() errors)
  {
    const createdRestartSources = [];
    globalThis.AudioContext = class RestartAudioContext {
      constructor() { this.destination = {}; }
      async decodeAudioData(buf) { return `decoded-${buf.tag}`; }
      createBufferSource() {
        const source = {
          buffer: null,
          stopCalls: 0,
          connect() {},
          start() {},
          stop() { this.stopCalls += 1; },
        };
        createdRestartSources.push(source);
        return source;
      }
    };
    const restartClient = {
      auditionAudio: async payload => ({tag: payload.sofaPath}),
      selectionSummary: async () => {},
    };
    const wiz = new EarSelectionWizard({
      container,
      client: restartClient,
      candidates: [{clusterId: 'c0', sofaPath: '/a.sofa'}, {clusterId: 'c1', sofaPath: '/b.sofa'}],
      candidatesFromServer: true,
      seed: 55,
    }).mount();
    await wiz.start(6, 'wav');
    await wiz.handlePlay(0);
    assert.equal(createdRestartSources.length, 1);
    const activeSource = wiz.audioSource;
    assert.equal(activeSource, createdRestartSources[0]);
    assert.equal(activeSource.stopCalls, 0);

    // Restart wizard while previous WAV audioSource is still playing
    await wiz.start(6, 'wav');
    assert.equal(activeSource.stopCalls, 1, 'start() stops previously playing audioSource');
    assert.equal(wiz.audioSource, null, 'start() clears audioSource for new session');
    assert.equal(wiz.auditionCache.size, 0);

    // Even if audioSource.stop() throws (e.g. InvalidStateError), start() still clears audioSource and succeeds
    wiz.audioSource = {stop() { throw new Error('InvalidStateError'); }};
    const restartedRound = await wiz.start(6, 'wav');
    assert.ok(restartedRound, 'start() succeeds even when previous audioSource.stop() throws');
    assert.equal(wiz.audioSource, null, 'start() clears audioSource even when stop() throws');
    wiz.unmount();
  }

  delete globalThis.AudioContext;
  delete globalThis.document;
  delete globalThis.window;
}
console.log('PASS audition WAV cache, holdout reuse, in-flight deduplication, slot-switch abort, LRU bound, and lifecycle clearing');
