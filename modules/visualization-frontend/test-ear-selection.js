import assert from 'node:assert/strict';
import {EAR_DIRECTION_OPTIONS,EarSelection,mulberry32} from './ear-selection.js';
import {EarSelectionWizard} from './ear-selection-wizard.js';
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
    // 1. Empty candidate pool stays in setup view with Start and Close buttons and localized notice
    const emptyHost = makeNode('div');
    const emptyWizard = new EarSelectionWizard({
      container: emptyHost,
      client: {candidates: async () => ({candidates: []})},
      candidates: [],
    }).mount();
    const emptyRound = await emptyWizard.start(7, 'wav');
    assert.equal(emptyRound, null);
    assert.equal(emptyWizard.view, 'setup');
    assert.ok(emptyHost.querySelector('[data-ear-wizard-action="start"]'), 'Start button stays rendered on empty pool');
    assert.ok(emptyHost.querySelector('[data-ear-wizard-action="cancel"]'), 'Close button stays rendered on empty pool');
    const emptyNotice = emptyHost.querySelector('.ear-wizard-notice');
    assert.ok(emptyNotice && emptyNotice.textContent.length > 0, 'Empty pool displays localized notice');

    // 2. candidates() failure with empty fallback pool preserves the fetch error notice
    const fetchErrHost = makeNode('div');
    const fetchErrWizard = new EarSelectionWizard({
      container: fetchErrHost,
      client: {candidates: async () => { throw new Error('CatalogServiceOffline'); }},
      candidates: [],
    }).mount();
    assert.equal(await fetchErrWizard.start(7, 'wav'), null);
    assert.equal(fetchErrWizard.view, 'setup');
    assert.equal(fetchErrHost.querySelector('.ear-wizard-notice')?.textContent, 'CatalogServiceOffline');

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
    assert.equal(submitHost.querySelector('.ear-wizard-notice')?.textContent, 'PreviewTransportBroken');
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
    assert.equal(uiWizard.playBusySlot, 1, 'Stale slot A settling must not clear slot B busy state');
    assert.equal(uiWizard.playError, '', 'Stale slot A error must not overwrite status for active slot B');
    assert.equal(btnA.disabled, false, 'Stale slot A button is re-enabled');
    assert.equal(btnA.attrs['aria-busy'], 'false');
    assert.equal(btnB.disabled, true, 'Active slot B button stays disabled');
    assert.equal(btnB.attrs['aria-busy'], 'true');
    assert.ok(statusEl.textContent.length > 0 && statusEl.dataset.tone === 'live', 'Status stays live for active slot B');
    // Now slot B finishes
    uiFetchB.resolve();
    await handleB;
    assert.equal(uiWizard.playBusySlot, null, 'Active slot B clears busy state when settled');
    assert.equal(btnB.disabled, false);
    assert.equal(btnB.attrs['aria-busy'], 'false');
    assert.equal(statusEl.textContent, '', 'Status clears after active slot B settles');
    assert.equal(startedBuffers.length, 1);
    assert.equal(startedBuffers[0].slot, 2);
    uiWizard.unmount();

    // Unmounting mid-flight clears playBusySlot and suppresses stale error from rejected request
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
    assert.equal(unmountErrWizard.playBusySlot, null);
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
    assert.equal(allRestores.length, 2, 'Late previewProfile resolution triggers safety rollback restorePreview');
    assert.equal(allRestores[1].previewId, pendingPreviewId);
    assert.deepEqual(allRestores[1].options, {keepalive: true});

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
    assert.equal(closeOrder[0].options, undefined);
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
