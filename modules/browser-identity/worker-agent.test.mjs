import {test} from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import vm from 'node:vm';
import crypto from 'node:crypto';
import {fileURLToPath} from 'node:url';
import {collectOwners, createPeerConsumer} from './agent.mjs';
import {selectLogicalOwners} from './media-internals-cache.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const workerSource = fs.readFileSync(path.join(here, 'extension/worker.js'), 'utf8');

function encodeMaskedFrame(payload, {opcode = 1, fin = true, masked = true} = {}) {
  const data = Buffer.isBuffer(payload) ? payload : Buffer.from(payload, 'utf8');
  const first = (fin ? 0x80 : 0) | (opcode & 0x0f);
  const maskBit = masked ? 0x80 : 0;
  let header;
  if (data.length < 126) {
    header = Buffer.from([first, maskBit | data.length]);
  } else if (data.length < 65536) {
    header = Buffer.alloc(4);
    header[0] = first;
    header[1] = maskBit | 126;
    header.writeUInt16BE(data.length, 2);
  } else {
    header = Buffer.alloc(10);
    header[0] = first;
    header[1] = maskBit | 127;
    header.writeBigUInt64BE(BigInt(data.length), 2);
  }
  if (!masked) {
    return Buffer.concat([header, data]);
  }
  const mask = Buffer.from([0x12, 0x34, 0x56, 0x78]);
  const maskedData = Buffer.alloc(data.length);
  for (let i = 0; i < data.length; i++) {
    maskedData[i] = data[i] ^ mask[i % 4];
  }
  return Buffer.concat([header, mask, maskedData]);
}

function createFakeClock() {
  let now = 10000;
  let nextId = 1;
  const timers = new Map();

  function setTimeoutFake(fn, ms = 0) {
    const id = nextId++;
    timers.set(id, {id, fn, at: now + Math.max(0, ms), interval: null});
    return id;
  }

  function clearTimeoutFake(id) {
    timers.delete(id);
  }

  function setIntervalFake(fn, ms = 0) {
    const id = nextId++;
    const step = Math.max(1, ms);
    timers.set(id, {id, fn, at: now + step, interval: step});
    return id;
  }

  function clearIntervalFake(id) {
    timers.delete(id);
  }

  async function flushMicrotasks() {
    for (let i = 0; i < 8; i++) {
      await Promise.resolve();
    }
  }

  function nextDueTimer(target) {
    let next = null;
    for (const timer of timers.values()) {
      if (timer.at <= target && (!next || timer.at < next.at || (timer.at === next.at && timer.id < next.id))) {
        next = timer;
      }
    }
    return next;
  }

  async function advance(ms) {
    const target = now + ms;
    let next = nextDueTimer(target);
    while (next !== null) {
      now = next.at;
      if (next.interval !== null) {
        next.at += next.interval;
      } else {
        timers.delete(next.id);
      }
      next.fn();
      await flushMicrotasks();
      next = nextDueTimer(target);
    }
    now = target;
    await flushMicrotasks();
  }

  return {
    now: () => now,
    setTimeout: setTimeoutFake,
    clearTimeout: clearTimeoutFake,
    setInterval: setIntervalFake,
    clearInterval: clearIntervalFake,
    flushMicrotasks,
    advance,
  };
}

function createWorkerHarness(tabCount, {sharedRendererTabs = false} = {}) {
  const clock = createFakeClock();
  const listeners = {
    onBeforeNavigate: [],
    onCommitted: [],
    onErrorOccurred: [],
    onCompleted: [],
    onTabReplaced: [],
    onRemoved: [],
    onUpdated: [],
    onAttached: [],
    onDetached: [],
    onBoundsChanged: [],
  };

  const tabs = new Map();
  const targets = new Map();
  const frames = new Map();
  const windows = new Map([
    [1, {id: 1, left: 0, top: 0, width: 1280, height: 720, state: 'normal'}],
  ]);

  for (let i = 1; i <= tabCount; i++) {
    const processId = sharedRendererTabs && i <= 2 ? 5000 : 1000 + i;
    tabs.set(i, {
      id: i,
      windowId: 1,
      url: `https://example.test/tab-${i}`,
      audible: i === 1,
      active: i === 1,
    });
    targets.set(i, {id: `target-${i}`, tabId: i});
    frames.set(i, [
      {
        frameId: 0,
        parentFrameId: -1,
        documentId: `doc-${i}-v1`,
        processId,
        documentLifecycle: 'active',
      },
    ]);
  }

  const counts = {
    tabsQuery: 0,
    tabsGet: 0,
    debuggerGetTargets: 0,
    windowsGetAll: 0,
    getAllFrames: 0,
    getAllFramesTabIds: [],
  };

  function resetCounts() {
    counts.tabsQuery = 0;
    counts.tabsGet = 0;
    counts.debuggerGetTargets = 0;
    counts.windowsGetAll = 0;
    counts.getAllFrames = 0;
    counts.getAllFramesTabIds.length = 0;
  }

  const storageSession = new Map();
  const storageLocal = new Map();
  const sentMessages = [];
  const sockets = [];
  const messageCallbacks = [];

  class FakeWebSocket {
    static CONNECTING = 0;
    static OPEN = 1;
    static CLOSING = 2;
    static CLOSED = 3;

    constructor(url) {
      this.url = url;
      this.readyState = FakeWebSocket.CONNECTING;
      this.onopen = null;
      this.onclose = null;
      this.onerror = null;
      sockets.push(this);
    }

    open() {
      this.readyState = FakeWebSocket.OPEN;
      if (this.onopen) this.onopen();
    }

    send(raw) {
      const parsed = JSON.parse(raw);
      sentMessages.push(parsed);
      for (const cb of messageCallbacks) cb(raw, parsed);
    }

    close() {
      if (this.readyState === FakeWebSocket.CLOSED) return;
      this.readyState = FakeWebSocket.CLOSED;
      if (this.onclose) this.onclose();
    }
  }

  const chrome = {
    storage: {
      session: {
        async get(key) {
          return storageSession.has(key) ? {[key]: storageSession.get(key)} : {};
        },
        async set(obj) {
          for (const [k, v] of Object.entries(obj)) storageSession.set(k, v);
        },
      },
      local: {
        async get(key) {
          return storageLocal.has(key) ? {[key]: storageLocal.get(key)} : {};
        },
      },
    },
    tabs: {
      async query() {
        counts.tabsQuery++;
        return [...tabs.values()].map(t => ({...t}));
      },
      async get(tabId) {
        counts.tabsGet++;
        const t = tabs.get(tabId);
        if (!t) throw new Error('No tab');
        return {...t};
      },
      onRemoved: {addListener: fn => listeners.onRemoved.push(fn)},
      onUpdated: {addListener: fn => listeners.onUpdated.push(fn)},
      onAttached: {addListener: fn => listeners.onAttached.push(fn)},
      onDetached: {addListener: fn => listeners.onDetached.push(fn)},
    },
    debugger: {
      async getTargets() {
        counts.debuggerGetTargets++;
        return [...targets.values()].map(t => ({...t}));
      },
    },
    windows: {
      async getAll() {
        counts.windowsGetAll++;
        return [...windows.values()].map(w => ({...w}));
      },
      onBoundsChanged: {addListener: fn => listeners.onBoundsChanged.push(fn)},
    },
    webNavigation: {
      async getAllFrames({tabId}) {
        counts.getAllFrames++;
        counts.getAllFramesTabIds.push(tabId);
        return (frames.get(tabId) || []).map(f => ({...f}));
      },
      onBeforeNavigate: {addListener: fn => listeners.onBeforeNavigate.push(fn)},
      onCommitted: {addListener: fn => listeners.onCommitted.push(fn)},
      onErrorOccurred: {addListener: fn => listeners.onErrorOccurred.push(fn)},
      onCompleted: {addListener: fn => listeners.onCompleted.push(fn)},
      onTabReplaced: {addListener: fn => listeners.onTabReplaced.push(fn)},
    },
  };

  const ctx = vm.createContext({
    chrome,
    WebSocket: FakeWebSocket,
    setTimeout: clock.setTimeout,
    clearTimeout: clock.clearTimeout,
    setInterval: clock.setInterval,
    clearInterval: clock.clearInterval,
    crypto: {randomUUID: () => crypto.randomUUID()},
    console: {debug() {}, error() {}, log() {}},
    URL,
    URLSearchParams,
  });

  vm.runInContext(workerSource, ctx, {filename: 'worker.js'});

  async function connectAndInitialSync() {
    await clock.flushMicrotasks();
    assert.ok(sockets.length > 0, 'worker must create WebSocket');
    const ws = sockets[sockets.length - 1];
    ws.open();
    await clock.flushMicrotasks();
    return ws;
  }

  return {
    clock,
    listeners,
    tabs,
    targets,
    frames,
    windows,
    counts,
    resetCounts,
    sentMessages,
    sockets,
    onSend(cb) {
      messageCallbacks.push(cb);
    },
    connectAndInitialSync,
  };
}

function createAgentPeerHarness(nowFn = () => Date.now()) {
  const peer = {socket: null, latest: null, seen: 0, seq: 0, instance: null, routeKey: undefined};
  const state = {
    ended: false,
    destroyed: false,
    writes: [],
    invalidatedTabs: [],
    routeChanges: 0,
    publishes: 0,
  };
  const socket = {
    write(buf) {
      state.writes.push(Buffer.from(buf));
    },
    end() {
      state.ended = true;
    },
    destroy() {
      state.destroyed = true;
    },
  };
  peer.socket = socket;

  const consume = createPeerConsumer({
    peer,
    socket,
    onInvalidateTab(tabId) {
      state.invalidatedTabs.push(tabId);
      if (peer.latest) {
        peer.latest.blockedTabs = [...new Set([...(peer.latest.blockedTabs || []), tabId])];
      }
    },
    onRouteChange() {
      state.routeChanges++;
    },
    onPublish() {
      state.publishes++;
    },
    now: nowFn,
  });

  return {
    peer,
    state,
    consume,
    sendJson(obj) {
      consume(encodeMaskedFrame(JSON.stringify(obj)));
    },
    sendRaw(raw) {
      consume(encodeMaskedFrame(raw));
    },
  };
}

test('10-second idle benchmark across 10, 50, 100, and 200 tabs records 0 Chrome IPC calls and keeps peer.seen fresh', async () => {
  for (const tabCount of [10, 50, 100, 200]) {
    const worker = createWorkerHarness(tabCount);
    const agent = createAgentPeerHarness(worker.clock.now);
    worker.onSend(raw => agent.sendRaw(raw));

    await worker.connectAndInitialSync();
    assert.equal(agent.peer.latest?.tabs?.length, tabCount);
    assert.equal(agent.state.publishes, 1, `initial connected snapshot should publish once (${tabCount} tabs)`);

    worker.resetCounts();
    const initialSentCount = worker.sentMessages.length;
    const initialPublishes = agent.state.publishes;
    const initialSeen = agent.peer.seen;

    // Advance 10 full seconds at idle
    for (let sec = 1; sec <= 10; sec++) {
      await worker.clock.advance(1000);
      assert.ok(
        worker.clock.now() - agent.peer.seen <= 1000,
        `peer.seen must stay within 3000ms liveness window at t=${sec}s (${tabCount} tabs)`,
      );
    }

    assert.equal(worker.counts.tabsQuery, 0, `idle chrome.tabs.query must be 0 (${tabCount} tabs)`);
    assert.equal(worker.counts.tabsGet, 0, `idle chrome.tabs.get must be 0 (${tabCount} tabs)`);
    assert.equal(worker.counts.debuggerGetTargets, 0, `idle chrome.debugger.getTargets must be 0 (${tabCount} tabs)`);
    assert.equal(worker.counts.windowsGetAll, 0, `idle chrome.windows.getAll must be 0 (${tabCount} tabs)`);
    assert.equal(worker.counts.getAllFrames, 0, `idle chrome.webNavigation.getAllFrames must be 0 (${tabCount} tabs)`);

    const idleMessages = worker.sentMessages.slice(initialSentCount);
    assert.equal(idleMessages.length, 10, `expected 10 keepalive frames over 10s (${tabCount} tabs)`);
    for (const msg of idleMessages) {
      assert.equal(msg.version, 1);
      assert.equal(typeof msg.instance, 'string');
      assert.equal(typeof msg.seq, 'number');
      assert.equal(msg.heartbeat, true);
      assert.equal('tabs' in msg, false, 'keepalive must not include tabs payload');
    }

    assert.ok(agent.peer.seen > initialSeen, 'peer.seen must advance on keepalive');
    assert.equal(agent.state.publishes, initialPublishes, 'keepalive must not trigger publish()');
  }
});

test('1-second burst of noisy tabs.onUpdated title changes and windows.onBoundsChanged records 0 getAllFrames calls across 10 to 200 tabs', async () => {
  for (const tabCount of [10, 50, 100, 200]) {
    const worker = createWorkerHarness(tabCount);
    const agent = createAgentPeerHarness(worker.clock.now);
    worker.onSend(raw => agent.sendRaw(raw));

    await worker.connectAndInitialSync();
    worker.resetCounts();
    const publishesBeforeBurst = agent.state.publishes;

    // 1 second of rapid title/favicon updates + window bounds changes every 50 ms
    for (let step = 0; step < 20; step++) {
      const tabId = (step % tabCount) + 1;
      for (const fn of worker.listeners.onUpdated) {
        fn(tabId, {title: `Playing Track ${step}`}, worker.tabs.get(tabId));
        fn(tabId, {favIconUrl: `https://example.test/icon-${step}.png`}, worker.tabs.get(tabId));
        fn(tabId, {status: 'loading'}, worker.tabs.get(tabId));
        fn(99999, {status: 'complete'}, {id: 99999, windowId: 1, url: 'edge://settings'});
      }
      const nextWin = {id: 1, left: 10 + step, top: 20 + step, width: 1280 + step, height: 720, state: 'normal'};
      worker.windows.set(1, nextWin);
      for (const fn of worker.listeners.onBoundsChanged) {
        fn(nextWin);
      }
      await worker.clock.advance(50);
    }

    // Bounds-only updates use a 250 ms debounce: 50 ms already elapsed after the last event,
    // so it must not fire after +199 ms (249 ms total) and must fire after +1 ms (250 ms total).
    await worker.clock.advance(199);
    const boundsBefore250 = agent.peer.latest.tabs[0].bounds.width;
    assert.notEqual(boundsBefore250, 1280 + 19, 'bounds-only update must wait for 250 ms debounce');

    await worker.clock.advance(1);
    assert.equal(agent.peer.latest.tabs[0].bounds.width, 1280 + 19, 'bounds telemetry must update after 250 ms debounce');

    assert.equal(worker.counts.tabsQuery, 0, `burst chrome.tabs.query must be 0 (${tabCount} tabs)`);
    assert.equal(worker.counts.debuggerGetTargets, 0, `burst chrome.debugger.getTargets must be 0 (${tabCount} tabs)`);
    assert.equal(worker.counts.windowsGetAll, 0, `burst chrome.windows.getAll must be 0 (${tabCount} tabs)`);
    assert.equal(worker.counts.getAllFrames, 0, `burst chrome.webNavigation.getAllFrames must be 0 (${tabCount} tabs)`);
    assert.equal(agent.state.publishes, publishesBeforeBurst, 'bounds-only snapshot must not trigger publish()');
  }
});

test('single-tab onCommitted or onCompleted calls getAllFrames exactly once for the affected tab regardless of open tab count', async () => {
  for (const tabCount of [10, 50, 100, 200]) {
    const worker = createWorkerHarness(tabCount);
    const agent = createAgentPeerHarness(worker.clock.now);
    worker.onSend(raw => agent.sendRaw(raw));

    await worker.connectAndInitialSync();

    // Test onCommitted for a single tab
    const targetTab = Math.min(7, tabCount);
    worker.resetCounts();
    worker.frames.set(targetTab, [
      {
        frameId: 0,
        parentFrameId: -1,
        documentId: `doc-${targetTab}-committed`,
        processId: 1000 + targetTab,
        documentLifecycle: 'active',
      },
    ]);
    for (const fn of worker.listeners.onCommitted) {
      fn({tabId: targetTab, frameId: 0});
    }
    await worker.clock.advance(80);

    assert.equal(worker.counts.getAllFrames, 1, `onCommitted must query getAllFrames exactly once (${tabCount} tabs)`);
    assert.deepEqual(worker.counts.getAllFramesTabIds, [targetTab]);
    assert.equal(worker.counts.tabsQuery, 0);
    assert.equal(worker.counts.debuggerGetTargets, 0);
    assert.equal(worker.counts.windowsGetAll, 0);
    assert.equal(agent.peer.latest.tabs.find(t => t.tabId === targetTab).frames[0].documentId, `doc-${targetTab}-committed`);

    // Test onCompleted for a single tab
    const otherTab = tabCount;
    worker.resetCounts();
    worker.frames.set(otherTab, [
      {
        frameId: 0,
        parentFrameId: -1,
        documentId: `doc-${otherTab}-completed`,
        processId: 1000 + otherTab,
        documentLifecycle: 'active',
      },
    ]);
    for (const fn of worker.listeners.onCompleted) {
      fn({tabId: otherTab, frameId: 0});
    }
    await worker.clock.advance(80);

    assert.equal(worker.counts.getAllFrames, 1, `onCompleted must query getAllFrames exactly once (${tabCount} tabs)`);
    assert.deepEqual(worker.counts.getAllFramesTabIds, [otherTab]);
    assert.equal(worker.counts.tabsQuery, 0);
    assert.equal(worker.counts.debuggerGetTargets, 0);
    assert.equal(worker.counts.windowsGetAll, 0);
    assert.equal(agent.peer.latest.tabs.find(t => t.tabId === otherTab).frames[0].documentId, `doc-${otherTab}-completed`);
  }
});

test('filtered tabs.onUpdated handles url changes, status complete on web tabs, and navigation away from web URLs', async () => {
  const worker = createWorkerHarness(10);
  await worker.connectAndInitialSync();
  worker.resetCounts();

  // 1. changeInfo.url on a web tab marks only that tab dirty
  worker.tabs.set(3, {...worker.tabs.get(3), url: 'https://example.test/new-route'});
  worker.frames.set(3, [
    {frameId: 0, parentFrameId: -1, documentId: 'doc-3-v2', processId: 1003, documentLifecycle: 'active'},
  ]);
  for (const fn of worker.listeners.onUpdated) {
    fn(3, {url: 'https://example.test/new-route'}, worker.tabs.get(3));
  }
  await worker.clock.advance(80);
  assert.equal(worker.counts.getAllFrames, 1);
  assert.deepEqual(worker.counts.getAllFramesTabIds, [3]);

  // 2. changeInfo.status === 'complete' on a file: tab marks only that tab dirty
  worker.resetCounts();
  worker.tabs.set(4, {...worker.tabs.get(4), url: 'file:///tmp/audio.html'});
  worker.frames.set(4, [
    {frameId: 0, parentFrameId: -1, documentId: 'doc-4-v2', processId: 1004, documentLifecycle: 'active'},
  ]);
  for (const fn of worker.listeners.onUpdated) {
    fn(4, {status: 'complete'}, worker.tabs.get(4));
  }
  await worker.clock.advance(80);
  assert.equal(worker.counts.getAllFrames, 1);
  assert.deepEqual(worker.counts.getAllFramesTabIds, [4]);

  // 3. changeInfo.url transitioning to chrome:// removes tab from cache without querying frames
  worker.resetCounts();
  for (const fn of worker.listeners.onUpdated) {
    fn(5, {url: 'chrome://newtab'}, {id: 5, windowId: 1, url: 'chrome://newtab'});
  }
  await worker.clock.advance(80);
  assert.equal(worker.counts.getAllFrames, 0);
  const lastSnap = [...worker.sentMessages].reverse().find(m => Array.isArray(m.tabs));
  assert.equal(lastSnap.tabs.some(t => t.tabId === 5), false);
});

test('onBeforeNavigate and onRemoved invalidate immediately and onRemoved does not re-query remaining tabs', async () => {
  const worker = createWorkerHarness(20);
  const agent = createAgentPeerHarness(worker.clock.now);
  worker.onSend(raw => agent.sendRaw(raw));

  await worker.connectAndInitialSync();
  worker.resetCounts();

  // onBeforeNavigate (frameId === 0) sends invalidateTab immediately before debounce
  const beforeNavSent = worker.sentMessages.length;
  for (const fn of worker.listeners.onBeforeNavigate) {
    fn({tabId: 2, frameId: 0, url: 'https://example.test/next'});
  }
  assert.equal(worker.sentMessages.length, beforeNavSent + 1, 'onBeforeNavigate must send invalidateTab immediately');
  assert.equal(worker.sentMessages[beforeNavSent].invalidateTab, 2);
  assert.deepEqual(agent.state.invalidatedTabs, [2]);

  // onRemoved sends invalidateTab immediately and removes tab from caches with 0 Chrome IPC calls
  worker.resetCounts();
  const beforeRemoveSent = worker.sentMessages.length;
  for (const fn of worker.listeners.onRemoved) {
    fn(3);
  }
  assert.equal(worker.sentMessages.length, beforeRemoveSent + 1, 'onRemoved must send invalidateTab immediately');
  assert.equal(worker.sentMessages[beforeRemoveSent].invalidateTab, 3);
  assert.deepEqual(agent.state.invalidatedTabs, [2, 3]);

  await worker.clock.advance(80);
  assert.equal(worker.counts.tabsQuery, 0);
  assert.equal(worker.counts.debuggerGetTargets, 0);
  assert.equal(worker.counts.windowsGetAll, 0);
  // Only tab 2 (from onBeforeNavigate) should have been queried; tab 3 was removed and remaining 18 tabs untouched
  assert.deepEqual(worker.counts.getAllFramesTabIds, [2]);
  assert.equal(agent.peer.latest.tabs.some(t => t.tabId === 3), false);
  assert.equal(agent.peer.latest.tabs.length, 19);
});

test('worker skips duplicate snapshots and runs full refresh on WebSocket onopen and onTabReplaced', async () => {
  const worker = createWorkerHarness(5);
  await worker.connectAndInitialSync();
  assert.equal(worker.counts.tabsQuery, 1);
  assert.equal(worker.counts.getAllFrames, 5);

  // Trigger onCompleted with unchanged frames -> queries 1 tab, skips sending duplicate snapshot
  worker.resetCounts();
  const sentBeforeDuplicate = worker.sentMessages.length;
  for (const fn of worker.listeners.onCompleted) {
    fn({tabId: 1, frameId: 0});
  }
  await worker.clock.advance(80);
  assert.equal(worker.counts.getAllFrames, 1);
  assert.equal(worker.sentMessages.length, sentBeforeDuplicate, 'unchanged snapshot must not be sent');

  // Trigger onTabReplaced -> full cache refresh
  worker.resetCounts();
  worker.tabs.delete(2);
  worker.tabs.set(99, {id: 99, windowId: 1, url: 'https://example.test/replaced', audible: false, active: false});
  worker.targets.set(99, {id: 'target-99', tabId: 99});
  worker.frames.set(99, [{frameId: 0, parentFrameId: -1, documentId: 'doc-99', processId: 1099, documentLifecycle: 'active'}]);
  for (const fn of worker.listeners.onTabReplaced) {
    fn({replacedTabId: 2, tabId: 99});
  }
  await worker.clock.advance(80);
  assert.equal(worker.counts.tabsQuery, 1);
  assert.equal(worker.counts.debuggerGetTargets, 1);
  assert.equal(worker.counts.windowsGetAll, 1);
  assert.equal(worker.counts.getAllFrames, 5);
  const replacedSnap = [...worker.sentMessages].reverse().find(m => Array.isArray(m.tabs));
  assert.equal(replacedSnap.tabs.some(t => t.tabId === 99), true);
  assert.equal(replacedSnap.tabs.some(t => t.tabId === 2), false);

  // WebSocket reconnect (onopen) -> full cache refresh and snapshot resent even if tabs unchanged
  worker.resetCounts();
  const sentBeforeReconnect = worker.sentMessages.length;
  worker.sockets[0].close();
  await worker.clock.advance(1000);
  assert.equal(worker.sockets.length, 2);
  worker.sockets[1].open();
  await worker.clock.advance(10);
  assert.equal(worker.counts.tabsQuery, 1);
  assert.equal(worker.counts.getAllFrames, 5);
  const reconnectSnap = worker.sentMessages.slice(sentBeforeReconnect).find(m => m.reason === 'connected');
  assert.ok(reconnectSnap, 'reconnect must resend connected snapshot');
});

test('two tabs sharing a processId (one audible, one silent) remain unbound in selectLogicalOwners', async () => {
  const worker = createWorkerHarness(4, {sharedRendererTabs: true});
  const agent = createAgentPeerHarness(worker.clock.now);
  worker.onSend(raw => agent.sendRaw(raw));

  await worker.connectAndInitialSync();

  const targetIds = new Set([...worker.targets.values()].map(t => t.id));
  const byProcess = collectOwners(new Set([agent.peer]), targetIds, worker.clock.now());
  assert.equal(byProcess.get(5000)?.size, 2, 'both audible and silent tabs on shared renderer must be reported');
  assert.equal(byProcess.get(1003)?.size, 1, 'unambiguous tab on dedicated renderer must be reported');

  const ctrlShared = 'A'.repeat(32);
  const ctrlUnique = 'B'.repeat(32);
  const components = [
    {component_type: 1, render_process_id: 5000, controllerId: ctrlShared},
    {component_type: 1, render_process_id: 1003, controllerId: ctrlUnique},
  ];
  const owned = selectLogicalOwners(components, byProcess, new Map());
  assert.equal(owned.has(ctrlShared), false, 'shared renderer must fail closed and remain unbound');
  assert.equal(owned.get(ctrlUnique)?.tabId, 3);
});

test('agent consume() skips publish on heartbeat and duplicate routeKey, and enforces WebSocket security guards', () => {
  let now = 5000;
  const agent = createAgentPeerHarness(() => now);

  const tabA = {
    tabId: 1,
    windowId: 1,
    targetId: 't-1',
    audible: true,
    active: true,
    bounds: {left: 0, top: 0, width: 1000, height: 700, state: 'normal'},
    frames: [{frameId: 0, parentFrameId: -1, documentId: 'doc-1', processId: 100, lifecycle: 'active'}],
  };

  // Initial snapshot -> publishes once
  agent.sendJson({version: 1, instance: 'inst-1', seq: 1, blockedTabs: [], tabs: [tabA]});
  assert.equal(agent.state.publishes, 1);
  assert.equal(agent.state.routeChanges, 1);
  assert.equal(agent.peer.seen, 5000);

  // Heartbeat refreshes peer.seen and peer.seq without publishing or overwriting peer.latest
  now = 6000;
  agent.sendJson({version: 1, instance: 'inst-1', seq: 2, heartbeat: true});
  assert.equal(agent.peer.seq, 2);
  assert.equal(agent.peer.seen, 6000);
  assert.equal(agent.state.publishes, 1);
  assert.equal(agent.peer.latest.tabs.length, 1);

  // Duplicate snapshot with changed bounds only -> updates peer.latest.bounds, skips publish()
  now = 7000;
  const tabABounds = {...tabA, bounds: {left: 10, top: 20, width: 1200, height: 800, state: 'normal'}};
  agent.sendJson({version: 1, instance: 'inst-1', seq: 3, blockedTabs: [], tabs: [tabABounds]});
  assert.equal(agent.state.publishes, 1, 'unchanged routeKey must skip publish()');
  assert.equal(agent.peer.latest.tabs[0].bounds.width, 1200, 'bounds telemetry must still update in peer.latest');

  // Changed routeKey (new documentId) -> triggers publish()
  now = 8000;
  const tabANav = {
    ...tabABounds,
    frames: [{frameId: 0, parentFrameId: -1, documentId: 'doc-2', processId: 100, lifecycle: 'active'}],
  };
  agent.sendJson({version: 1, instance: 'inst-1', seq: 4, blockedTabs: [], tabs: [tabANav]});
  assert.equal(agent.state.publishes, 2);
  assert.equal(agent.state.routeChanges, 2);

  // Non-monotonic seq ignored
  now = 9000;
  agent.sendJson({version: 1, instance: 'inst-1', seq: 4, heartbeat: true});
  assert.equal(agent.peer.seen, 8000);

  // Invalid version ignored
  agent.sendJson({version: 2, instance: 'inst-1', seq: 5, heartbeat: true});
  assert.equal(agent.peer.seq, 4);

  // Over 512 tabs cap ignored
  const tooManyTabs = Array.from({length: 513}, (_, i) => ({...tabANav, tabId: i + 1}));
  agent.sendJson({version: 1, instance: 'inst-1', seq: 5, blockedTabs: [], tabs: tooManyTabs});
  assert.equal(agent.peer.latest.tabs.length, 1);
  assert.equal(agent.state.publishes, 2);

  // Ping frame receives Pong frame
  agent.consume(encodeMaskedFrame('hi', {opcode: 9}));
  assert.equal(agent.state.writes.length, 1);
  assert.equal(agent.state.writes[0][0] & 0x0f, 10);

  // Unmasked frame destroys socket
  const unmaskedAgent = createAgentPeerHarness(() => now);
  unmaskedAgent.consume(encodeMaskedFrame(JSON.stringify({version: 1, instance: 'i', seq: 1, heartbeat: true}), {masked: false}));
  assert.equal(unmaskedAgent.state.destroyed, true);

  // Oversized frame (> 1048576 bytes) destroys socket
  const oversizedAgent = createAgentPeerHarness(() => now);
  const fakeHeader = Buffer.alloc(10);
  fakeHeader[0] = 0x81;
  fakeHeader[1] = 0x80 | 127;
  fakeHeader.writeBigUInt64BE(1048577n, 2);
  oversizedAgent.consume(fakeHeader);
  assert.equal(oversizedAgent.state.destroyed, true);
});
