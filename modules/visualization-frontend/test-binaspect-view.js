import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {binaspectPoseStatus, binaspectSummary, normalizeHistogram, renderBinaspectView, TAP_LABELS} from './binaspect-view.js';
import {directPoseTransform, DirectPoseState} from './listener-follow.js';
import {getLanguage, setLanguage} from './i18n.js';
import {flushMicrotasks, runAppHarness} from './test-app-harness.js';

const capabilitiesJson = JSON.parse(readFileSync(new URL('../../contracts/visualization/v0/fixtures/capabilities.json', import.meta.url), 'utf8'));
const layout714Json = JSON.parse(readFileSync(new URL('../../contracts/visualization/v0/fixtures/layout.json', import.meta.url), 'utf8'));

// Baseline normalizeHistogram, directPoseTransform, DirectPoseState, and binaspectSummary checks.
assert.equal(normalizeHistogram([0, 65535, 99999], 3)[1], 1);
assert.deepEqual(directPoseTransform({right:[1,0,0],front:[0,1,0],up:[0,0,1]}).front, [0,0,-1]);
const close = (actual, expected, epsilon = 1e-9) => assert.ok(Math.abs(actual - expected) <= epsilon);
const identity = directPoseTransform({quat:[0,0,0,1], position:[1,2,3], valid:true});
assert.deepEqual(identity.quat, [0,0,0,1]);
assert.deepEqual(identity.position, [1,3,-2]);
const yaw = directPoseTransform({quat:[0,0,Math.SQRT1_2,Math.SQRT1_2], position:[0,0,0], valid:true});
close(yaw.quat[0], 0); close(yaw.quat[1], Math.SQRT1_2); close(yaw.quat[2], 0); close(yaw.quat[3], Math.SQRT1_2);
assert.equal(directPoseTransform({quat:[0,0,0,0], position:[0,0,0], valid:true}), null);
assert.equal(directPoseTransform({quat:[NaN,0,0,1], position:[0,0,0], valid:true}), null);
assert.equal(directPoseTransform({quat:[0,0,0,1], position:[0,0,0], valid:false}), null);
const state = new DirectPoseState({now: () => 1000000});
state.update({right:[1,0,0],front:[0,1,0],up:[0,0,1],timestampUs:950000});
assert.equal(state.snapshot().status, 'measured');
const staleSnapshot = state.snapshot({now: 1100000});
assert.equal(staleSnapshot.status, 'stale');
assert.equal(staleSnapshot.pose.stale, true);
assert.equal(staleSnapshot.pose.provenance, 'stale');
assert.equal(binaspectSummary({tapPoint:0}).tap, TAP_LABELS[0]);
assert.equal(binaspectSummary({tapPoint:1, tapName:'custom-tap'}).tap, 'custom-tap');
assert.equal(
  binaspectSummary({headphoneCalibration:{source:'model-5128', compensationPolicy:'auto', active:true}}).calibration,
  'model-5128 / auto',
);
assert.equal(
  binaspectSummary({
    calibrationSource: 'model-5128',
    headphoneCalibration: {source: 'model-5128', compensationPolicy: 'bypass-on-brir', active: false},
  }).calibration,
  'model-5128 / bypass-on-brir / inactive',
);
assert.equal(binaspectSummary({calibrationSource:'personal'}).calibration, 'personal');
const ageState = new DirectPoseState({now: () => 1000000});
ageState.update({right:[1,0,0], front:[0,1,0], up:[0,0,1], ageUs:60000});
assert.equal(ageState.snapshot().poseAgeUs, 60000);
assert.equal(ageState.snapshot().status, 'measured');
assert.equal(ageState.snapshot({now: 1050000}).status, 'stale');
const immediatelyStale = new DirectPoseState({now: () => 1000000});
immediatelyStale.update({right:[1,0,0], front:[0,1,0], up:[0,0,1], ageUs:120000});
assert.equal(immediatelyStale.snapshot().status, 'stale');
const summary = binaspectSummary({flags:2, bandIcLowQ15:16384, spectralEntropyQ16:32768, validRatioQ16:65535});
assert.equal(summary.directPose.status, 'stale');
assert.equal(summary.itdHist.length, 400);
assert.equal(summary.ilrHist.length, 400);
assert.deepEqual(summary.itdSpectDiff, []);
assert.equal(binaspectPoseStatus({flags: 0}), 'synthetic');
assert.equal(binaspectPoseStatus({flags: 1}), 'measured');
assert.equal(binaspectPoseStatus({flags: 2}), 'stale');

function makeDom() {
  const createElement = tag => {
    const node = {
      tagName: tag.toUpperCase(),
      className: '',
      textContent: '',
      children: [],
      attrs: {},
      dataset: {},
      style: {setProperty(k, v) { this[k] = v; }},
      ownerDocument: null,
      append(...items) { for (const item of items) { if (item && typeof item === 'object') { item.parentElement = this; item.parentNode = this; this.children.push(item); } } },
      replaceChildren(...items) { for (const c of this.children) { c.parentElement = null; c.parentNode = null; } this.children = []; this.append(...items); },
      classList: {
        add(...names) { node.className = [...new Set([...node.className.split(/\s+/).filter(Boolean), ...names])].join(' '); },
        contains(name) { return node.className.split(/\s+/).includes(name); },
      },
      setAttribute(name, value) { this.attrs[name] = String(value); },
      getAttribute(name) { return this.attrs[name] ?? null; },
      matches(sel) { return sel.startsWith('.') ? this.className.split(/\s+/).includes(sel.slice(1)) : this.tagName.toLowerCase() === sel.toLowerCase(); },
      querySelectorAll(selector) {
        const parts = selector.trim().split(/\s+/);
        const matchChain = (el, chain) => {
          if (!el.matches(chain[chain.length - 1])) return false;
          let cur = el.parentElement;
          let idx = chain.length - 2;
          while (cur && idx >= 0) { if (cur.matches(chain[idx])) idx -= 1; cur = cur.parentElement; }
          return idx < 0;
        };
        const out = [];
        const walk = el => { for (const c of el.children) { if (matchChain(c, parts)) out.push(c); walk(c); } };
        walk(this);
        return out;
      },
      querySelector(sel) { return this.querySelectorAll(sel)[0] ?? null; },
    };
    node.ownerDocument = doc;
    return node;
  };
  const doc = {createElement};
  return doc;
}

const prevLang = getLanguage();
try {
  const sample = {
    tapPoint: 0,
    headphoneCalibration: {source: 'model-5128', compensationPolicy: 'bypass-on-brir', active: false},
    flags: 2,
    validRatioQ16: 65535,
  };
  const sharedDoc = makeDom();
  const sharedContainer = sharedDoc.createElement('div');
  for (const [locale, expectedTap, expectedCal, expectedPose, expectedIamf, expectedHist] of [
    ['en', 'Binaural output (pre-HpTF)', '5128 model / Bypass on BRIR / Inactive', 'Stale', 'Not available yet', 'Interaural time difference (ITD)'],
    ['zh', '双耳输出（HpTF 校准前）', '5128 模型 / BRIR 时旁路 / 未启用', '已过期', '暂未实现', '双耳时间差分布 (ITD)'],
  ]) {
    setLanguage(locale);
    renderBinaspectView(sharedContainer, sample, {document: sharedDoc});
    const values = sharedContainer.querySelectorAll('.binaspect-row b');
    assert.equal(values[0].textContent, expectedTap);
    assert.equal(values[1].textContent, expectedCal);
    assert.equal(values[3].textContent, expectedPose);
    assert.equal(values[3].dataset.state, 'stale');
    assert.equal(values[9].textContent, expectedIamf);
    const figures = sharedContainer.querySelectorAll('.binaspect-histogram');
    assert.equal(figures[0].dataset.metric, 'ITD_hist');
    assert.equal(figures[0].getAttribute('aria-label'), expectedHist);
    assert.equal(figures[0].querySelector('figcaption').textContent, expectedHist);
  }
} finally {
  setLanguage(prevLang);
}

function createTrackedDocument() {
  const counters = {qsa: 0, qs: 0, styleWrites: 0, textWrites: 0, stateWrites: 0};
  const makeEl = tag => {
    const classes = new Set();
    let text = '';
    let stateVal;
    const styleProps = new Map();
    const el = {
      tagName: tag.toUpperCase(),
      className: '',
      classList: {
        add(...names) { for (const name of names) classes.add(name); },
        contains(name) { return classes.has(name); },
      },
      dataset: {
        get state() { return stateVal; },
        set state(next) { counters.stateWrites++; stateVal = next; },
      },
      attrs: {},
      children: [],
      parentNode: null,
      ownerDocument: null,
      get textContent() { return text; },
      set textContent(next) { counters.textWrites++; text = String(next); },
      style: {
        setProperty(name, value) {
          counters.styleWrites++;
          styleProps.set(name, String(value));
        },
        getPropertyValue(name) { return styleProps.get(name) ?? ''; },
      },
      append(...nodes) {
        for (const node of nodes) {
          node.parentNode = el;
          el.children.push(node);
        }
      },
      replaceChildren(...nodes) {
        for (const child of el.children) child.parentNode = null;
        el.children = [];
        el.append(...nodes);
      },
      setAttribute(name, value) { el.attrs[name] = String(value); },
      getAttribute(name) { return el.attrs[name] ?? null; },
      contains(target) {
        const walk = node => node === target || (node.children || []).some(walk);
        return walk(el);
      },
      querySelector() { counters.qs++; return null; },
      querySelectorAll() { counters.qsa++; return []; },
    };
    return el;
  };
  const doc = {
    counters,
    createElement(tag) {
      const el = makeEl(tag);
      el.ownerDocument = doc;
      return el;
    },
  };
  return doc;
}

function makeSample(overrides = {}) {
  const flags = overrides.flags ?? 1;
  const stale = (flags & 0x02) !== 0;
  const valid = (flags & 0x01) !== 0;
  return {
    schemaVersion: '0.3.0',
    messageType: 'binaspect',
    dataOrigin: 'measured',
    routeId: 'native-route',
    sequence: 10,
    framesAnalyzed: 100,
    droppedBlocks: 0,
    mode: 1,
    tapPoint: 2,
    flags,
    validRatioQ16: 65535,
    bandIcLowQ15: 24576,
    bandIcHighQ15: 16384,
    spectralEntropyQ16: 32768,
    peakWidthUs: 120.5,
    directPose: {
      quat: [0, 0, 0, 1],
      position: [0, 0, 0],
      stale,
      valid,
    },
    itdHist: Array.from({length: 400}, (_, i) => (i * 163) % 65536),
    ilrHist: Array.from({length: 400}, (_, i) => (i * 257) % 65536),
    itdSpectDiffQ8: Array.from({length: 400}, (_, i) => (i % 128) - 64),
    ...overrides,
  };
}

// 1. Cached DOM dirty checking, quantized bar values, and stale WeakMap recovery.
{
  const doc = createTrackedDocument();
  const container = doc.createElement('div');
  const firstSample = makeSample();
  const renderedSummary = renderBinaspectView(container, firstSample, {document: doc});
  assert.deepEqual(
    renderedSummary,
    binaspectSummary(firstSample),
    'renderBinaspectView returns the full binaspectSummary contract including histogram fields',
  );
  assert.equal(renderedSummary.itdHist.length, 400);
  assert.equal(renderedSummary.ilrHist.length, 400);
  assert.equal(renderedSummary.itdSpectDiff.length, 400);
  assert.equal(container.getAttribute('aria-live'), 'polite');
  assert.equal(doc.counters.qsa, 0, 'initial build uses direct references without querySelectorAll');
  assert.equal(doc.counters.styleWrites, 120, 'initial build writes all 120 bars');

  // Re-rendering identical sample performs zero DOM writes and zero queries.
  doc.counters.qsa = doc.counters.qs = doc.counters.styleWrites = doc.counters.textWrites = doc.counters.stateWrites = 0;
  renderBinaspectView(container, makeSample(), {document: doc});
  assert.equal(doc.counters.qsa, 0);
  assert.equal(doc.counters.qs, 0);
  assert.equal(doc.counters.styleWrites, 0);
  assert.equal(doc.counters.textWrites, 0);
  assert.equal(doc.counters.stateWrites, 0);

  // Sub-quantization histogram jitter (< 0.0005) triggers zero style writes.
  const jittered = makeSample();
  jittered.itdHist = [...firstSample.itdHist];
  jittered.itdHist[5] = Math.min(65535, jittered.itdHist[5] + 1);
  renderBinaspectView(container, jittered, {document: doc});
  assert.equal(doc.counters.styleWrites, 0);

  // Changing 1 field and 1 histogram column mutates only those elements.
  const changed = makeSample({flags: 2, peakWidthUs: 240.0});
  changed.itdHist = [...firstSample.itdHist];
  changed.itdHist[0] = 65535;
  renderBinaspectView(container, changed, {document: doc});
  assert.equal(doc.counters.qsa, 0);
  assert.equal(doc.counters.stateWrites, 1, 'pose dataset.state updated once');
  assert.equal(doc.counters.textWrites, 2, 'only directPose and peakWidth text updated');
  assert.equal(doc.counters.styleWrites, 1, 'only 1 changed histogram bar updated');

  // External clearing invalidates WeakMap cache and rebuilds cleanly.
  container.replaceChildren();
  doc.counters.styleWrites = doc.counters.textWrites = doc.counters.stateWrites = 0;
  renderBinaspectView(container, changed, {document: doc});
  assert.equal(container.children.length, 5, 'rebuilt heading + rows + 3 histogram figures');
  assert.equal(doc.counters.styleWrites, 120, 'rebuilt container populates all 120 bars');
  assert.equal(doc.counters.stateWrites, 1);
}

// 2. Integration tests via app.js: collapsed deferral, toggle rendering, sequence dedup,
//    #binaspectPreview change-only writes, and non-integer sequence fallback.
{
  const sockets = [];
  const intervals = [];
  let signalPathPayload = {
    adapter: 'Binaural',
    binaspect: makeSample({sequence: 100, flags: 1}),
    hoaInput: {state: 'inactive'},
    iamfIngress: {state: 'not-implemented'},
  };

  class MockWS {
    static CONNECTING = 0;
    static OPEN = 1;
    static CLOSING = 2;
    static CLOSED = 3;
    constructor(url) {
      this.url = String(url);
      this.readyState = MockWS.CONNECTING;
      this.sent = [];
      sockets.push(this);
    }
    send(data) { this.sent.push(data); }
    close() { this.readyState = MockWS.CLOSED; }
  }

  let styleWrites = 0;
  let previewWrites = 0;
  let qsaCalls = 0;

  const session = await runAppHarness({
    locale: 'en',
    WebSocket: MockWS,
    fetchHandler: async url => {
      if (url.endsWith('/v1/capabilities')) return {ok: true, status: 200, json: async () => structuredClone(capabilitiesJson)};
      if (url.includes('/v1/routes/') && url.endsWith('/layout')) return {ok: true, status: 200, json: async () => structuredClone(layout714Json)};
      if (url.endsWith('/v1/routes/native-route/signal-path')) return {ok: true, status: 200, json: async () => structuredClone(signalPathPayload)};
      return {ok: false, status: 404, json: async () => ({})};
    },
    beforeImport({getEl}) {
      const origSetInterval = globalThis.setInterval;
      globalThis.setInterval = (fn, ms) => {
        intervals.push({fn, ms});
        return origSetInterval(fn, ms);
      };
      const origCreate = globalThis.document.createElement.bind(globalThis.document);
      globalThis.document.createElement = tag => {
        const el = origCreate(tag);
        const props = new Map();
        el.style = {
          setProperty(name, value) {
            styleWrites++;
            props.set(name, String(value));
          },
          getPropertyValue(name) { return props.get(name) ?? ''; },
        };
        const origQsa = el.querySelectorAll.bind(el);
        el.querySelectorAll = sel => { qsaCalls++; return origQsa(sel); };
        return el;
      };
      const panel = getEl('binaspectPanel');
      panel.hidden = true;
      panel.open = false;
      const preview = getEl('binaspectPreview');
      let previewText = '';
      Object.defineProperty(preview, 'textContent', {
        configurable: true,
        get() { return previewText; },
        set(next) { previewWrites++; previewText = String(next); },
      });
    },
  });

  try {
    const panel = session.getEl('binaspectPanel');
    const view = session.getEl('binaspectView');
    const preview = session.getEl('binaspectPreview');
    const ws = sockets.at(-1);
    assert.ok(ws, 'live WebSocket created');
    ws.readyState = MockWS.OPEN;
    ws.onopen?.();
    await flushMicrotasks(10);

    const pollEntry = intervals.find(item => item.ms === 1000);
    assert.ok(pollEntry, 'signal-path 1000ms poll registered');

    // Panel starts collapsed: 10 Hz WS + 1 Hz HTTP ticks produce zero DOM bar work.
    assert.equal(panel.hidden, false, 'binaspectPanel unhidden on first signal-path sample');
    assert.equal(panel.open, false);
    assert.equal(view.children.length, 0, 'collapsed panel defers renderBinaspectView');
    assert.equal(styleWrites, 0, 'zero style writes while collapsed');
    assert.equal(preview.textContent, 'Measured');
    const initialPreviewWrites = previewWrites;

    // 11 Hz collapsed benchmark: 100 WS ticks + 10 HTTP poll ticks (110 ticks total).
    for (let tick = 0; tick < 10; tick++) {
      for (let wsTick = 0; wsTick < 10; wsTick++) {
        const seq = 101 + tick * 10 + wsTick;
        ws.onmessage?.({data: JSON.stringify(makeSample({sequence: seq, flags: 1}))});
      }
      signalPathPayload = {
        adapter: 'Binaural',
        binaspect: makeSample({sequence: 101 + tick * 10 + 9, flags: 1}),
        hoaInput: {state: 'inactive'},
        iamfIngress: {state: 'not-implemented'},
      };
      await pollEntry.fn();
    }
    assert.equal(view.children.length, 0, '110 collapsed ticks still render nothing');
    assert.equal(styleWrites, 0, 'zero style mutations across 110 collapsed ticks');
    assert.equal(qsaCalls, 0, 'zero querySelectorAll calls across 110 collapsed ticks');
    assert.equal(previewWrites, initialPreviewWrites, '#binaspectPreview not rewritten when pose status unchanged');

    // Changing pose status updates #binaspectPreview exactly once while still collapsed.
    ws.onmessage?.({data: JSON.stringify(makeSample({sequence: 250, flags: 2}))});
    assert.equal(preview.textContent, 'Stale');
    assert.equal(previewWrites, initialPreviewWrites + 1);
    assert.equal(styleWrites, 0);

    // Opening the panel via toggle immediately renders the latest cached sample.
    panel.open = true;
    panel.dispatch('toggle');
    assert.equal(view.children.length, 5, 'toggle open immediately renders cached sample');
    assert.equal(styleWrites, 120, 'initial open render writes 120 bars');
    const rowsContainer = view.children[1];
    assert.equal(rowsContainer.children[3].children[1].textContent, 'Stale');
    assert.equal(rowsContainer.children[3].children[1].dataset.state, 'stale');
    assert.equal(rowsContainer.children[8].children[1].textContent, 'Inactive');

    // Duplicate sequence + identical metadata skips renderBinaspectView completely.
    styleWrites = 0;
    qsaCalls = 0;
    ws.onmessage?.({data: JSON.stringify(makeSample({sequence: 250, flags: 2}))});
    signalPathPayload = {
      adapter: 'Binaural',
      binaspect: makeSample({sequence: 250, flags: 2}),
      hoaInput: {state: 'inactive'},
      iamfIngress: {state: 'not-implemented'},
    };
    await pollEntry.fn();
    assert.equal(styleWrites, 0, 'duplicate sequence+metadata triggers zero style writes');
    assert.equal(qsaCalls, 0);

    // Same sequence with changed hoaInput metadata updates the open panel.
    signalPathPayload = {
      adapter: 'Binaural',
      binaspect: makeSample({sequence: 250, flags: 2}),
      hoaInput: {state: 'active'},
      iamfIngress: {state: 'not-implemented'},
    };
    await pollEntry.fn();
    assert.equal(rowsContainer.children[8].children[1].textContent, 'Active');

    // Same sequence with changed pose status updates both #binaspectPreview and open #binaspectView
    // without rewriting histogram bars.
    const poseTransitions = [
      {flags: 1, label: 'Measured', state: 'measured'},
      {flags: 2, label: 'Stale', state: 'stale'},
      {flags: 0, label: 'Synthetic', state: 'synthetic'},
      {flags: 1, label: 'Measured', state: 'measured'},
    ];
    for (const transition of poseTransitions) {
      styleWrites = 0;
      qsaCalls = 0;
      ws.onmessage?.({data: JSON.stringify(makeSample({sequence: 250, flags: transition.flags}))});
      assert.equal(preview.textContent, transition.label);
      assert.equal(rowsContainer.children[3].children[1].textContent, transition.label);
      assert.equal(rowsContainer.children[3].children[1].dataset.state, transition.state);
      assert.equal(styleWrites, 0, `same-sequence pose transition to ${transition.state} triggers zero bar style writes`);
      assert.equal(qsaCalls, 0);
    }

    // HTTP fallback sample without a valid integer sequence still updates open panel on change.
    const fallbackSample = makeSample({sequence: undefined, flags: 1, peakWidthUs: 333.3});
    fallbackSample.itdHist = [...fallbackSample.itdHist];
    fallbackSample.itdHist[0] = 65535;
    signalPathPayload = {
      adapter: 'Binaural',
      binaspect: fallbackSample,
      hoaInput: {state: 'active'},
      iamfIngress: {state: 'not-implemented'},
    };
    styleWrites = 0;
    await pollEntry.fn();
    assert.equal(rowsContainer.children[3].children[1].textContent, 'Measured');
    assert.equal(rowsContainer.children[3].children[1].dataset.state, 'measured');
    assert.equal(rowsContainer.children[4].children[1].textContent, '333.3 µs');
    assert.equal(styleWrites, 1, 'non-integer sequence fallback updates only the changed bar');
  } finally {
    session.cleanup();
  }
}

// 3. 11 Hz mock DOM benchmark check (open steady-state & active single-bar updates).
{
  const doc = createTrackedDocument();
  const container = doc.createElement('div');
  const baseSample = makeSample({sequence: 1});
  renderBinaspectView(container, baseSample, {document: doc});
  doc.counters.qsa = doc.counters.styleWrites = doc.counters.textWrites = 0;
  for (let i = 0; i < 110; i++) {
    renderBinaspectView(container, {...baseSample, sequence: i + 2}, {document: doc});
  }
  assert.equal(doc.counters.qsa, 0, 'open benchmark uses zero querySelectorAll calls');
  assert.equal(doc.counters.styleWrites, 0, 'steady-state open benchmark performs zero redundant style writes');
  assert.equal(doc.counters.textWrites, 0, 'steady-state open benchmark performs zero redundant text writes');

  const activeSample = makeSample({sequence: 200});
  activeSample.itdHist = [...activeSample.itdHist];
  renderBinaspectView(container, activeSample, {document: doc});
  doc.counters.qsa = doc.counters.styleWrites = doc.counters.textWrites = 0;
  for (let i = 0; i < 110; i++) {
    const nextHist = [...activeSample.itdHist];
    nextHist[0] = (i % 2 === 0) ? 65535 : 0;
    renderBinaspectView(container, {...activeSample, sequence: 201 + i, itdHist: nextHist}, {document: doc});
  }
  assert.equal(doc.counters.qsa, 0, 'active open benchmark uses zero querySelectorAll calls');
  assert.equal(doc.counters.textWrites, 0, 'active bar-only open benchmark performs zero text writes');
  assert.equal(doc.counters.styleWrites, 110, 'active single-bar open benchmark writes only the 1 changed bar per tick');
}

console.log('binaspect view tests passed');
