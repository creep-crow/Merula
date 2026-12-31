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

// 6. Popup teardown cancel() invokes restorePreview() once even on re-entrant close
{
  const restored = [];
  const previewClient = {
    previewProfile: async () => ({ok: true}),
    restorePreview: async id => { restored.push(id); },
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
  assert.deepEqual(restored, [expectedPreviewId], 'restorePreview runs once on teardown');
}
console.log('PASS live-preview cancel restores backend profile exactly once');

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

