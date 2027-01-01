import {test} from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import vm from 'node:vm';
import crypto from 'node:crypto';
import {fileURLToPath} from 'node:url';
import {NATIVE_LEASE_MS, buildBindingKey, collectOwners, createBackendConsumer, createBindingPublisher, createPeerConsumer, formatBackendPublishCommand, hasSameRouteState} from './agent.mjs';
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

function decodeServerTextFrames(buf) {
  const messages = [];
  let offset = 0;
  while (offset + 2 <= buf.length) {
    const opcode = buf[offset] & 0x0f;
    const masked = Boolean(buf[offset + 1] & 0x80);
    assert.equal(masked, false, 'server-to-client WebSocket frames must be unmasked');
    let length = buf[offset + 1] & 0x7f;
    let at = offset + 2;
    if (length === 126) {
      length = buf.readUInt16BE(at);
      at += 2;
    } else if (length === 127) {
      length = Number(buf.readBigUInt64BE(at));
      at += 8;
    }
    const payload = buf.subarray(at, at + length);
    offset = at + length;
    if (opcode === 1) {
      messages.push(payload.toString('utf8'));
    }
  }
  return messages;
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
    for (let i = 0; i < 4; i++) {
      await new Promise(resolve => setImmediate(resolve));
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

function createWorkerHarness(tabCount, {sharedRendererTabs = false, hooks = {}, mockDate = false, extraGlobals = null} = {}) {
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
      this.onmessage = null;
      this.onclose = null;
      this.onerror = null;
      sockets.push(this);
    }

    open() {
      this.readyState = FakeWebSocket.OPEN;
      if (this.onopen) this.onopen();
    }

    receive(raw) {
      if (this.readyState !== FakeWebSocket.OPEN) return;
      if (this.onmessage) this.onmessage({data: raw});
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
        if (hooks.tabsQuery) return hooks.tabsQuery(() => [...tabs.values()].map(t => ({...t})));
        return [...tabs.values()].map(t => ({...t}));
      },
      async get(tabId) {
        counts.tabsGet++;
        if (hooks.tabsGet) {
          return hooks.tabsGet(tabId, () => {
            const t = tabs.get(tabId);
            if (!t) throw new Error('No tab');
            return {...t};
          });
        }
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
        if (hooks.getTargets) return hooks.getTargets(() => [...targets.values()].map(t => ({...t})));
        return [...targets.values()].map(t => ({...t}));
      },
    },
    windows: {
      async getAll() {
        counts.windowsGetAll++;
        if (hooks.windowsGetAll) return hooks.windowsGetAll(() => [...windows.values()].map(w => ({...w})));
        return [...windows.values()].map(w => ({...w}));
      },
      onBoundsChanged: {addListener: fn => listeners.onBoundsChanged.push(fn)},
    },
    webNavigation: {
      async getAllFrames({tabId}) {
        counts.getAllFrames++;
        counts.getAllFramesTabIds.push(tabId);
        if (hooks.getAllFrames) {
          return hooks.getAllFrames(tabId, () => (frames.get(tabId) || []).map(f => ({...f})));
        }
        return (frames.get(tabId) || []).map(f => ({...f}));
      },
      onBeforeNavigate: {addListener: fn => listeners.onBeforeNavigate.push(fn)},
      onCommitted: {addListener: fn => listeners.onCommitted.push(fn)},
      onErrorOccurred: {addListener: fn => listeners.onErrorOccurred.push(fn)},
      onCompleted: {addListener: fn => listeners.onCompleted.push(fn)},
      onTabReplaced: {addListener: fn => listeners.onTabReplaced.push(fn)},
    },
  };

  const ctxGlobals = {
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
  };
  if (mockDate) {
    class FakeDate extends Date {
      constructor(...args) {
        super(...(args.length === 0 ? [clock.now()] : args));
      }
      static now() {
        return clock.now();
      }
    }
    ctxGlobals.Date = FakeDate;
  }
  if (extraGlobals) {
    Object.assign(ctxGlobals, extraGlobals);
  }
  const ctx = vm.createContext(ctxGlobals);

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

function createAgentPeerHarness(nowFn = () => Date.now(), {onWrite = null} = {}) {
  const peer = {
    socket: null,
    latest: null,
    seen: 0,
    seq: 0,
    instance: null,
    routeKey: undefined,
    snapshotValid: false,
    snapshotSeq: 0,
  };
  const state = {
    ended: false,
    destroyed: false,
    writes: [],
    invalidatedTabs: [],
    invalidatedAll: 0,
    routeChanges: 0,
    publishes: 0,
  };
  const socket = {
    write(buf) {
      const copy = Buffer.from(buf);
      state.writes.push(copy);
      if (onWrite) onWrite(copy);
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
    onInvalidateAll() {
      state.invalidatedAll++;
      state.routeChanges++;
      state.publishes++;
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
    assert.equal(worker.counts.debuggerGetTargets, 1, `onCommitted must reconcile target IDs in O(1) (${tabCount} tabs)`);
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
    assert.equal(worker.counts.debuggerGetTargets, 1, `onCompleted must reconcile target IDs in O(1) (${tabCount} tabs)`);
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

  // Over 512 tabs cap invalidates immediately without requesting resync
  const tooManyTabs = Array.from({length: 513}, (_, i) => ({...tabANav, tabId: i + 1}));
  agent.sendJson({version: 1, instance: 'inst-1', seq: 5, blockedTabs: [], tabs: tooManyTabs});
  assert.equal(agent.peer.snapshotValid, false);
  assert.equal(agent.peer.latest, null);
  assert.equal(agent.state.publishes, 3);
  assert.equal(agent.state.writes.length, 0);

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

test('two-tab shared-renderer fixture with failed frame enumeration rejects partial ownership, retries with bounded backoff, and recovers both candidates', async () => {
  let tab2FailuresRemaining = 2;
  const worker = createWorkerHarness(2, {
    sharedRendererTabs: true,
    hooks: {
      async getAllFrames(tabId, defaultImpl) {
        if (tabId === 2 && tab2FailuresRemaining > 0) {
          tab2FailuresRemaining--;
          throw new Error('transient getAllFrames failure');
        }
        return defaultImpl();
      },
    },
  });
  const agent = createAgentPeerHarness(worker.clock.now);
  worker.onSend(raw => agent.sendRaw(raw));

  const targetIds = new Set([...worker.targets.values()].map(t => t.id));
  const ctrlShared = 'C'.repeat(32);
  const components = [{component_type: 1, render_process_id: 5000, controllerId: ctrlShared}];

  await worker.connectAndInitialSync();

  // Immediately after failed initial enumeration: no partial snapshot sent, no apparent sole owner
  assert.equal(agent.peer.snapshotValid, false);
  assert.equal(agent.peer.latest, null);
  assert.equal(collectOwners(new Set([agent.peer]), targetIds, worker.clock.now()).size, 0);
  assert.equal(selectLogicalOwners(components, collectOwners(new Set([agent.peer]), targetIds, worker.clock.now()), new Map()).size, 0);

  // First retry at +250ms also fails for tab 2 -> still no partial ownership
  await worker.clock.advance(250);
  assert.equal(agent.peer.snapshotValid, false);
  assert.equal(collectOwners(new Set([agent.peer]), targetIds, worker.clock.now()).size, 0);

  // Second retry at +500ms succeeds -> recovers BOTH candidates and withholds selection
  await worker.clock.advance(500);
  assert.equal(agent.peer.snapshotValid, true);
  const ownersAfterRecovery = collectOwners(new Set([agent.peer]), targetIds, worker.clock.now());
  assert.equal(ownersAfterRecovery.get(5000)?.size, 2, 'both shared-renderer tabs must be recovered');
  const owned = selectLogicalOwners(components, ownersAfterRecovery, new Map());
  assert.equal(owned.has(ctrlShared), false, 'shared renderer must withhold selection after recovery');

  // Advance to 10 seconds total: selection remains withheld and idle heartbeats make 0 IPC calls
  worker.resetCounts();
  await worker.clock.advance(9250);
  assert.equal(worker.counts.getAllFrames, 0);
  const ownersAt10s = collectOwners(new Set([agent.peer]), targetIds, worker.clock.now());
  assert.equal(ownersAt10s.get(5000)?.size, 2);
  assert.equal(selectLogicalOwners(components, ownersAt10s, new Map()).has(ctrlShared), false);
});

test('persistent frame enumeration failure keeps connection liveness separate from snapshot validity over 10s with bounded backoff', async () => {
  const retryTimes = [];
  const worker = createWorkerHarness(2, {
    sharedRendererTabs: true,
    hooks: {
      async getAllFrames(tabId, defaultImpl) {
        if (tabId === 2) {
          retryTimes.push(worker.clock.now());
          throw new Error('persistent getAllFrames failure');
        }
        return defaultImpl();
      },
    },
  });
  const agent = createAgentPeerHarness(worker.clock.now);
  worker.onSend(raw => agent.sendRaw(raw));

  const targetIds = new Set([...worker.targets.values()].map(t => t.id));
  const ctrlShared = 'D'.repeat(32);
  const components = [{component_type: 1, render_process_id: 5000, controllerId: ctrlShared}];

  await worker.connectAndInitialSync();

  for (let sec = 1; sec <= 10; sec++) {
    await worker.clock.advance(1000);
    // Connection remains alive via heartbeats
    assert.ok(worker.clock.now() - agent.peer.seen <= 1000, `connection must remain live at t=${sec}s`);
    // Snapshot validity stays false so tab 1 is NEVER exposed as a sole apparent owner
    assert.equal(agent.peer.snapshotValid, false, `snapshot must remain invalid at t=${sec}s`);
    const owners = collectOwners(new Set([agent.peer]), targetIds, worker.clock.now());
    assert.equal(owners.size, 0, `no apparent owner allowed at t=${sec}s`);
    assert.equal(selectLogicalOwners(components, owners, new Map()).has(ctrlShared), false);
  }

  // Backoff intervals must grow exponentially up to 4000ms cap (250, 500, 1000, 2000, 4000 -> ~6 attempts in 10s)
  assert.ok(retryTimes.length >= 4 && retryTimes.length <= 7, `expected bounded retries, got ${retryTimes.length}`);
  assert.equal(retryTimes[1] - retryTimes[0], 250);
  assert.equal(retryTimes[2] - retryTimes[1], 500);
  assert.equal(retryTimes[3] - retryTimes[2], 1000);
  assert.equal(retryTimes[4] - retryTimes[3], 2000);
  if (retryTimes.length >= 6) {
    assert.equal(retryTimes[5] - retryTimes[4], 4000);
  }
});

test('failed dirty-tab refresh retains failed dirty ID, invalidates previous snapshot, and retries with bounded backoff', async () => {
  let failTab2Once = false;
  const worker = createWorkerHarness(2, {
    sharedRendererTabs: true,
    hooks: {
      async getAllFrames(tabId, defaultImpl) {
        if (tabId === 2 && failTab2Once) {
          failTab2Once = false;
          throw new Error('dirty refresh failure');
        }
        return defaultImpl();
      },
    },
  });
  const agent = createAgentPeerHarness(worker.clock.now);
  worker.onSend(raw => agent.sendRaw(raw));

  await worker.connectAndInitialSync();
  assert.equal(agent.peer.snapshotValid, true);
  worker.resetCounts();

  // Tab 2 commits a navigation and its getAllFrames fails once
  failTab2Once = true;
  worker.frames.set(2, [
    {frameId: 0, parentFrameId: -1, documentId: 'doc-2-v2', processId: 5000, documentLifecycle: 'active'},
  ]);
  for (const fn of worker.listeners.onCommitted) {
    fn({tabId: 2, frameId: 0});
  }
  await worker.clock.advance(80);

  // Worker must invalidate the previous snapshot rather than keep stale/partial identity alive
  assert.equal(agent.peer.snapshotValid, false);
  assert.equal(agent.peer.latest, null);
  assert.equal(agent.state.invalidatedAll, 1);
  assert.deepEqual(worker.counts.getAllFramesTabIds, [2]);

  // Retry after 250ms backoff queries ONLY retained dirty tab 2 and restores valid snapshot
  await worker.clock.advance(250);
  assert.deepEqual(worker.counts.getAllFramesTabIds, [2, 2]);
  assert.equal(agent.peer.snapshotValid, true);
  assert.equal(agent.peer.latest.tabs.find(t => t.tabId === 2).frames[0].documentId, 'doc-2-v2');
});

test('initial debugger.getTargets failure retries with bounded backoff and recovers valid snapshot', async () => {
  let failuresRemaining = 2;
  const attemptTimes = [];
  const worker = createWorkerHarness(3, {
    hooks: {
      async getTargets(defaultImpl) {
        attemptTimes.push(worker.clock.now());
        if (failuresRemaining > 0) {
          failuresRemaining--;
          throw new Error('debugger.getTargets unavailable');
        }
        return defaultImpl();
      },
    },
  });
  const agent = createAgentPeerHarness(worker.clock.now);
  worker.onSend(raw => agent.sendRaw(raw));

  await worker.connectAndInitialSync();
  assert.equal(attemptTimes.length, 1);
  assert.equal(agent.peer.snapshotValid, false);
  assert.equal(agent.peer.latest, null);

  // First retry at +250ms fails
  await worker.clock.advance(250);
  assert.equal(attemptTimes.length, 2);
  assert.equal(agent.peer.snapshotValid, false);

  // Second retry at +500ms succeeds
  await worker.clock.advance(500);
  assert.equal(attemptTimes.length, 3);
  assert.equal(attemptTimes[1] - attemptTimes[0], 250);
  assert.equal(attemptTimes[2] - attemptTimes[1], 500);
  assert.equal(agent.peer.snapshotValid, true);
  assert.equal(agent.peer.latest?.tabs?.length, 3);
});

test('navigation during a full refresh does not let an obsolete document back into the snapshot', async () => {
  let releaseFirstTab1Frames = null;
  let tab1Calls = 0;
  const worker = createWorkerHarness(2, {
    hooks: {
      async getAllFrames(tabId, defaultImpl) {
        if (tabId === 1) {
          tab1Calls++;
          if (tab1Calls === 1) {
            return new Promise(resolve => {
              releaseFirstTab1Frames = () =>
                resolve([
                  {
                    frameId: 0,
                    parentFrameId: -1,
                    documentId: 'doc-1-obsolete',
                    processId: 1001,
                    documentLifecycle: 'active',
                  },
                ]);
            });
          }
        }
        return defaultImpl();
      },
    },
  });
  const agent = createAgentPeerHarness(worker.clock.now);
  worker.onSend(raw => agent.sendRaw(raw));

  // Start initial connect full refresh; tab 1 getAllFrames is paused in flight
  await worker.connectAndInitialSync();
  assert.ok(releaseFirstTab1Frames, 'initial full refresh must have paused on tab 1 getAllFrames');

  // While full refresh is in flight, tab 1 navigates to doc-1-current
  worker.frames.set(1, [
    {frameId: 0, parentFrameId: -1, documentId: 'doc-1-current', processId: 1001, documentLifecycle: 'active'},
  ]);
  for (const fn of worker.listeners.onBeforeNavigate) {
    fn({tabId: 1, frameId: 0, url: 'https://example.test/tab-1-new'});
  }
  for (const fn of worker.listeners.onCommitted) {
    fn({tabId: 1, frameId: 0, url: 'https://example.test/tab-1-new'});
  }

  // Now resolve the obsolete in-flight getAllFrames response
  releaseFirstTab1Frames();
  await worker.clock.flushMicrotasks();

  // Obsolete document must NEVER appear in any sent snapshot
  for (const msg of worker.sentMessages) {
    if (!Array.isArray(msg.tabs)) continue;
    const t1 = msg.tabs.find(t => t.tabId === 1);
    assert.notEqual(t1?.frames?.[0]?.documentId, 'doc-1-obsolete', 'obsolete document must not enter snapshot');
  }

  // Advance past debounce for the follow-up dirty refresh -> snapshot has doc-1-current
  await worker.clock.advance(80);
  assert.equal(agent.peer.snapshotValid, true);
  assert.equal(agent.peer.latest.tabs.find(t => t.tabId === 1).frames[0].documentId, 'doc-1-current');
});

test('connection generation guard discards stale async results across disconnect and reconnect', async () => {
  let releaseConn1Frames = null;
  let tab1Calls = 0;
  const worker = createWorkerHarness(1, {
    hooks: {
      async getAllFrames(tabId, defaultImpl) {
        if (tabId === 1) {
          tab1Calls++;
          if (tab1Calls === 1) {
            return new Promise(resolve => {
              releaseConn1Frames = () =>
                resolve([
                  {
                    frameId: 0,
                    parentFrameId: -1,
                    documentId: 'doc-1-stale-conn1',
                    processId: 1001,
                    documentLifecycle: 'active',
                  },
                ]);
            });
          }
        }
        return defaultImpl();
      },
    },
  });
  const agent = createAgentPeerHarness(worker.clock.now);
  worker.onSend(raw => agent.sendRaw(raw));

  // Connection 1 starts full refresh and pauses on getAllFrames
  await worker.connectAndInitialSync();
  assert.ok(releaseConn1Frames);

  // Connection 1 closes; document updates; connection 2 opens and completes sync
  worker.sockets[0].close();
  worker.frames.set(1, [
    {frameId: 0, parentFrameId: -1, documentId: 'doc-1-fresh-conn2', processId: 1001, documentLifecycle: 'active'},
  ]);
  await worker.clock.advance(1000);
  assert.equal(worker.sockets.length, 2);
  worker.sockets[1].open();
  await worker.clock.flushMicrotasks();
  assert.equal(agent.peer.snapshotValid, true);
  assert.equal(agent.peer.latest.tabs[0].frames[0].documentId, 'doc-1-fresh-conn2');

  // Now connection 1's stale getAllFrames resolves -> must be discarded completely
  releaseConn1Frames();
  await worker.clock.flushMicrotasks();
  assert.equal(agent.peer.latest.tabs[0].frames[0].documentId, 'doc-1-fresh-conn2');
  for (const msg of worker.sentMessages) {
    if (!Array.isArray(msg.tabs)) continue;
    assert.notEqual(msg.tabs[0]?.frames?.[0]?.documentId, 'doc-1-stale-conn1');
  }
});

test('agent separates connection liveness from snapshot validity, rejects partial ownership data, and requires a new valid snapshot after instance change', () => {
  let now = 5000;
  const agent = createAgentPeerHarness(() => now);
  const targetIds = new Set(['t-1', 't-2']);

  const tabA = {
    tabId: 1,
    windowId: 1,
    targetId: 't-1',
    audible: true,
    active: true,
    bounds: {left: 0, top: 0, width: 1000, height: 700, state: 'normal'},
    frames: [{frameId: 0, parentFrameId: -1, documentId: 'doc-1', processId: 100, lifecycle: 'active'}],
  };

  // Heartbeat before any valid snapshot keeps connection live but snapshotValid remains false
  agent.sendJson({version: 1, instance: 'inst-1', seq: 1, heartbeat: true});
  assert.equal(agent.peer.seen, 5000);
  assert.equal(agent.peer.snapshotValid, false);
  assert.equal(collectOwners(new Set([agent.peer]), targetIds, now).size, 0);

  // Valid snapshot enables ownership
  now = 5500;
  agent.sendJson({version: 1, instance: 'inst-1', seq: 2, blockedTabs: [], tabs: [tabA]});
  assert.equal(agent.peer.snapshotValid, true);
  assert.equal(collectOwners(new Set([agent.peer]), targetIds, now).get(100)?.size, 1);
  const publishesAfterValid = agent.state.publishes;

  // Partial ownership data (missing frames array) is rejected and clears snapshot validity
  now = 6000;
  agent.sendJson({
    version: 1,
    instance: 'inst-1',
    seq: 3,
    blockedTabs: [],
    tabs: [tabA, {tabId: 2, windowId: 1, targetId: 't-2', frames: null}],
  });
  assert.equal(agent.peer.snapshotValid, false);
  assert.equal(agent.peer.latest, null);
  assert.equal(agent.state.publishes, publishesAfterValid + 1);
  assert.equal(collectOwners(new Set([agent.peer]), targetIds, now).size, 0);

  // Restore valid snapshot for inst-1
  now = 6500;
  agent.sendJson({version: 1, instance: 'inst-1', seq: 4, blockedTabs: [], tabs: [tabA]});
  assert.equal(agent.peer.snapshotValid, true);
  assert.equal(collectOwners(new Set([agent.peer]), targetIds, now).get(100)?.size, 1);
  const publishesBeforeInstanceChange = agent.state.publishes;

  // Instance change followed by heartbeat clears old snapshot and requires a new valid snapshot
  now = 7000;
  agent.sendJson({version: 1, instance: 'inst-2', seq: 1, heartbeat: true});
  assert.equal(agent.peer.instance, 'inst-2');
  assert.equal(agent.peer.seen, 7000, 'connection liveness updates on new instance heartbeat');
  assert.equal(agent.peer.snapshotValid, false, 'instance change must invalidate prior snapshot');
  assert.equal(agent.peer.latest, null);
  assert.equal(agent.state.publishes, publishesBeforeInstanceChange + 1);
  assert.equal(collectOwners(new Set([agent.peer]), targetIds, now).size, 0);

  // Subsequent heartbeats on inst-2 still do not restore ownership without a valid snapshot
  now = 7500;
  agent.sendJson({version: 1, instance: 'inst-2', seq: 2, heartbeat: true, snapshotValid: true});
  assert.equal(agent.peer.seen, 7500);
  assert.equal(agent.peer.snapshotValid, false);
  assert.equal(collectOwners(new Set([agent.peer]), targetIds, now).size, 0);

  // New valid snapshot for inst-2 restores ownership under inst-2
  now = 8000;
  const tabB = {
    ...tabA,
    tabId: 2,
    targetId: 't-2',
    frames: [{frameId: 0, parentFrameId: -1, documentId: 'doc-2', processId: 200, lifecycle: 'active'}],
  };
  agent.sendJson({version: 1, instance: 'inst-2', seq: 3, blockedTabs: [], tabs: [tabB]});
  assert.equal(agent.peer.snapshotValid, true);
  const ownersInst2 = collectOwners(new Set([agent.peer]), targetIds, now);
  assert.equal(ownersInst2.has(100), false);
  assert.equal(ownersInst2.get(200)?.get('inst-2:2')?.documentId, 'doc-2');

  // Heartbeat with snapshotValid: false keeps connection alive while invalidating ownership
  now = 8500;
  agent.sendJson({version: 1, instance: 'inst-2', seq: 4, heartbeat: true, snapshotValid: false});
  assert.equal(agent.peer.seen, 8500);
  assert.equal(agent.peer.snapshotValid, false);
  assert.equal(collectOwners(new Set([agent.peer]), targetIds, now).size, 0);
});

test('pending getAllFrames promise for 10s invalidates old snapshot through deadlines and heartbeats, then recovers cleanly', async () => {
  let hangTab2 = false;
  const hungResolvers = [];
  const attemptTimes = [];
  const worker = createWorkerHarness(2, {
    sharedRendererTabs: true,
    hooks: {
      async getAllFrames(tabId, defaultImpl) {
        if (tabId === 2 && hangTab2) {
          attemptTimes.push(worker.clock.now());
          return new Promise(resolve => {
            hungResolvers.push(() =>
              resolve([
                {
                  frameId: 0,
                  parentFrameId: -1,
                  documentId: 'doc-2-late-hung',
                  processId: 5000,
                  documentLifecycle: 'active',
                },
              ]),
            );
          });
        }
        return defaultImpl();
      },
    },
  });
  const agent = createAgentPeerHarness(worker.clock.now);
  worker.onSend(raw => agent.sendRaw(raw));

  const targetIds = new Set([...worker.targets.values()].map(t => t.id));
  const ctrlShared = 'E'.repeat(32);
  const components = [{component_type: 1, render_process_id: 5000, controllerId: ctrlShared}];

  await worker.connectAndInitialSync();
  assert.equal(agent.peer.snapshotValid, true);
  assert.equal(collectOwners(new Set([agent.peer]), targetIds, worker.clock.now()).get(5000)?.size, 2);

  // Tab 2 commits a navigation whose getAllFrames promise hangs for 10 seconds
  hangTab2 = true;
  worker.frames.set(2, [
    {frameId: 0, parentFrameId: -1, documentId: 'doc-2-recovered', processId: 5000, documentLifecycle: 'active'},
  ]);
  for (const fn of worker.listeners.onCommitted) {
    fn({tabId: 2, frameId: 0});
  }

  for (let sec = 1; sec <= 10; sec++) {
    await worker.clock.advance(1000);
    assert.ok(worker.clock.now() - agent.peer.seen <= 1000, `connection must remain live at t=${sec}s`);
    assert.equal(agent.peer.snapshotValid, false, `old snapshot must NOT stay valid during pending frame read at t=${sec}s`);
    assert.equal(agent.peer.latest, null, `peer.latest must be cleared while frame read is pending at t=${sec}s`);
    const owners = collectOwners(new Set([agent.peer]), targetIds, worker.clock.now());
    assert.equal(owners.size, 0, `no apparent owner allowed during pending frame read at t=${sec}s`);
    assert.equal(selectLogicalOwners(components, owners, new Map()).has(ctrlShared), false);
  }

  // Discovery deadline must have timed out and retried with bounded backoff (not stuck on a single hung promise)
  assert.ok(attemptTimes.length >= 3 && attemptTimes.length <= 6, `expected bounded deadline retries over 10s, got ${attemptTimes.length}`);

  // Let any currently active hung attempt hit its discovery deadline too, then resolve ALL timed-out promises
  await worker.clock.advance(2000);
  const timedOutResolvers = hungResolvers.splice(0, hungResolvers.length);
  hangTab2 = false;
  for (const resolveOld of timedOutResolvers) resolveOld();
  await worker.clock.flushMicrotasks();

  // Late resolutions from already-timed-out discovery calls must NEVER enter any sent snapshot
  for (const msg of worker.sentMessages) {
    if (!Array.isArray(msg.tabs)) continue;
    assert.notEqual(msg.tabs.find(t => t.tabId === 2)?.frames?.[0]?.documentId, 'doc-2-late-hung');
  }

  // Advance past backoff retry -> fresh discovery call recovers current document
  await worker.clock.advance(5000);

  assert.equal(agent.peer.snapshotValid, true);
  assert.equal(agent.peer.latest.tabs.find(t => t.tabId === 2).frames[0].documentId, 'doc-2-recovered');
  const recoveredOwners = collectOwners(new Set([agent.peer]), targetIds, worker.clock.now());
  assert.equal(recoveredOwners.get(5000)?.size, 2);
  assert.equal(selectLogicalOwners(components, recoveredOwners, new Map()).has(ctrlShared), false);
});

test('empty frame arrays are rejected fail-closed in worker and agent so a shared renderer never has a single apparent owner', async () => {
  let emptyTab2CallsRemaining = 2;
  const worker = createWorkerHarness(2, {
    sharedRendererTabs: true,
    hooks: {
      async getAllFrames(tabId, defaultImpl) {
        if (tabId === 2 && emptyTab2CallsRemaining > 0) {
          emptyTab2CallsRemaining--;
          return [];
        }
        return defaultImpl();
      },
    },
  });
  const agent = createAgentPeerHarness(worker.clock.now);
  worker.onSend(raw => agent.sendRaw(raw));

  const targetIds = new Set([...worker.targets.values()].map(t => t.id));
  const ctrlShared = 'F'.repeat(32);
  const components = [{component_type: 1, render_process_id: 5000, controllerId: ctrlShared}];

  // Initial sync sees empty frames for tab 2 -> must NOT emit partial snapshot with tab 1 as sole owner
  await worker.connectAndInitialSync();
  assert.equal(agent.peer.snapshotValid, false);
  assert.equal(collectOwners(new Set([agent.peer]), targetIds, worker.clock.now()).size, 0);
  assert.equal(selectLogicalOwners(components, collectOwners(new Set([agent.peer]), targetIds, worker.clock.now()), new Map()).size, 0);

  // First retry at +250ms also gets [] -> still invalid
  await worker.clock.advance(250);
  assert.equal(agent.peer.snapshotValid, false);
  assert.equal(collectOwners(new Set([agent.peer]), targetIds, worker.clock.now()).size, 0);

  // Second retry at +500ms returns active top frame -> recovers both candidates and withholds selection
  await worker.clock.advance(500);
  assert.equal(agent.peer.snapshotValid, true);
  const recovered = collectOwners(new Set([agent.peer]), targetIds, worker.clock.now());
  assert.equal(recovered.get(5000)?.size, 2);
  assert.equal(selectLogicalOwners(components, recovered, new Map()).has(ctrlShared), false);

  // Direct agent check: snapshot with an empty frames array for tab 2 is rejected fail-closed
  let now = 5000;
  const directAgent = createAgentPeerHarness(() => now);
  const validTab1 = {
    tabId: 1,
    windowId: 1,
    targetId: 'target-1',
    audible: true,
    active: true,
    bounds: {left: 0, top: 0, width: 1280, height: 720, state: 'normal'},
    frames: [{frameId: 0, parentFrameId: -1, documentId: 'doc-1', processId: 5000, lifecycle: 'active'}],
  };
  const validTab2 = {
    ...validTab1,
    tabId: 2,
    targetId: 'target-2',
    audible: false,
    active: false,
    frames: [{frameId: 0, parentFrameId: -1, documentId: 'doc-2', processId: 5000, lifecycle: 'active'}],
  };
  directAgent.sendJson({version: 1, instance: 'inst-1', seq: 1, blockedTabs: [], tabs: [validTab1, validTab2]});
  assert.equal(directAgent.peer.snapshotValid, true);

  directAgent.sendJson({
    version: 1,
    instance: 'inst-1',
    seq: 2,
    blockedTabs: [],
    tabs: [validTab1, {...validTab2, frames: []}],
  });
  assert.equal(directAgent.peer.snapshotValid, false);
  assert.equal(directAgent.peer.latest, null);
  assert.equal(collectOwners(new Set([directAgent.peer]), targetIds, now).size, 0);
});

test('target replacement and missing target IDs reconcile on lifecycle changes and fail closed on shared renderers', async () => {
  let omitTab2Target = false;
  const worker = createWorkerHarness(2, {
    sharedRendererTabs: true,
    hooks: {
      async getTargets(defaultImpl) {
        const list = defaultImpl();
        return omitTab2Target ? list.filter(t => t.tabId !== 2) : list;
      },
    },
  });
  const agent = createAgentPeerHarness(worker.clock.now);
  worker.onSend(raw => agent.sendRaw(raw));

  const ctrlShared = '1'.repeat(32);
  const components = [{component_type: 1, render_process_id: 5000, controllerId: ctrlShared}];

  await worker.connectAndInitialSync();
  assert.equal(agent.peer.snapshotValid, true);

  // 1. Target ID changes in Chrome CDP BEFORE worker reconciles -> agent collectOwners fails closed (no single apparent owner)
  const replacedCdpTargets = new Set(['target-1', 'target-2-replaced']);
  const staleTargetOwners = collectOwners(new Set([agent.peer]), replacedCdpTargets, worker.clock.now());
  assert.equal(staleTargetOwners.size, 0, 'stale targetId for tab 2 must not leave tab 1 as sole apparent owner');
  assert.equal(selectLogicalOwners(components, staleTargetOwners, new Map()).has(ctrlShared), false);

  // 2. Tab 2 undergoes lifecycle change (onCommitted) with replaced target ID -> worker reconciles targetByTab
  worker.targets.set(2, {id: 'target-2-replaced', tabId: 2});
  worker.frames.set(2, [
    {frameId: 0, parentFrameId: -1, documentId: 'doc-2-v2', processId: 5000, documentLifecycle: 'active'},
  ]);
  for (const fn of worker.listeners.onCommitted) {
    fn({tabId: 2, frameId: 0});
  }
  await worker.clock.advance(80);
  assert.equal(agent.peer.snapshotValid, true);
  assert.equal(agent.peer.latest.tabs.find(t => t.tabId === 2).targetId, 'target-2-replaced');
  const reconciledOwners = collectOwners(new Set([agent.peer]), replacedCdpTargets, worker.clock.now());
  assert.equal(reconciledOwners.get(5000)?.size, 2, 'reconciled target ID must preserve both shared-renderer candidates');
  assert.equal(selectLogicalOwners(components, reconciledOwners, new Map()).has(ctrlShared), false);

  // 3. Lifecycle change where target ID for existing tab 2 is temporarily missing -> worker invalidates and retries
  omitTab2Target = true;
  for (const fn of worker.listeners.onUpdated) {
    fn(2, {url: 'https://example.test/tab-2-reloaded'}, {...worker.tabs.get(2), url: 'https://example.test/tab-2-reloaded'});
  }
  await worker.clock.advance(80);
  assert.equal(agent.peer.snapshotValid, false, 'missing target ID must invalidate snapshot fail-closed');
  assert.equal(agent.peer.latest, null);
  assert.equal(collectOwners(new Set([agent.peer]), replacedCdpTargets, worker.clock.now()).size, 0);

  // Target reappears with a third target ID -> retry reconciles and restores both candidates
  omitTab2Target = false;
  worker.targets.set(2, {id: 'target-2-v3', tabId: 2});
  const v3CdpTargets = new Set(['target-1', 'target-2-v3']);
  await worker.clock.advance(250);
  assert.equal(agent.peer.snapshotValid, true);
  assert.equal(agent.peer.latest.tabs.find(t => t.tabId === 2).targetId, 'target-2-v3');
  const v3Owners = collectOwners(new Set([agent.peer]), v3CdpTargets, worker.clock.now());
  assert.equal(v3Owners.get(5000)?.size, 2);
  assert.equal(selectLogicalOwners(components, v3Owners, new Map()).has(ctrlShared), false);
});

test('agent requires a fresh valid snapshot after liveness expiry rather than reviving an expired snapshot on heartbeat', () => {
  let now = 5000;
  const agent = createAgentPeerHarness(() => now);
  const targetIds = new Set(['t-1']);

  const tabA = {
    tabId: 1,
    windowId: 1,
    targetId: 't-1',
    audible: true,
    active: true,
    bounds: {left: 0, top: 0, width: 1000, height: 700, state: 'normal'},
    frames: [{frameId: 0, parentFrameId: -1, documentId: 'doc-1', processId: 100, lifecycle: 'active'}],
  };

  agent.sendJson({version: 1, instance: 'inst-1', seq: 1, blockedTabs: [], tabs: [tabA]});
  assert.equal(agent.peer.snapshotValid, true);
  assert.equal(collectOwners(new Set([agent.peer]), targetIds, now).get(100)?.size, 1);
  const publishesBeforeExpiry = agent.state.publishes;

  // Advance past 3000ms liveness TTL without any messages
  now = 8500;
  assert.equal(collectOwners(new Set([agent.peer]), targetIds, now).size, 0, 'expired peer must not expose owners');

  // Heartbeat arrives after expiry claiming snapshotValid: true -> must NOT revive expired snapshot
  agent.sendJson({version: 1, instance: 'inst-1', seq: 2, heartbeat: true, snapshotValid: true, snapshotSeq: 1});
  assert.equal(agent.peer.seen, 8500, 'connection liveness updates on heartbeat');
  assert.equal(agent.peer.snapshotValid, false, 'expired snapshot must remain invalid on heartbeat');
  assert.equal(agent.peer.latest, null);
  assert.equal(agent.state.publishes, publishesBeforeExpiry + 1);
  assert.equal(collectOwners(new Set([agent.peer]), targetIds, now).size, 0);

  // Another heartbeat 1s later still cannot revive ownership
  now = 9500;
  agent.sendJson({version: 1, instance: 'inst-1', seq: 3, heartbeat: true, snapshotValid: true, snapshotSeq: 1});
  assert.equal(agent.peer.snapshotValid, false);
  assert.equal(collectOwners(new Set([agent.peer]), targetIds, now).size, 0);

  // Fresh valid snapshot restores ownership
  now = 10000;
  const freshTabA = {
    ...tabA,
    frames: [{frameId: 0, parentFrameId: -1, documentId: 'doc-1-fresh', processId: 100, lifecycle: 'active'}],
  };
  agent.sendJson({version: 1, instance: 'inst-1', seq: 4, blockedTabs: [], tabs: [freshTabA]});
  assert.equal(agent.peer.snapshotValid, true);
  assert.equal(collectOwners(new Set([agent.peer]), targetIds, now).get(100)?.get('inst-1:1')?.documentId, 'doc-1-fresh');
});

test('agent lease expiry while worker keeps same valid snapshot triggers explicit full-snapshot resync and recovers owner', async () => {
  const worker = createWorkerHarness(1);
  let deliverToAgent = true;
  const agent = createAgentPeerHarness(worker.clock.now, {
    onWrite(buf) {
      if (!deliverToAgent) return;
      const ws = worker.sockets[worker.sockets.length - 1];
      for (const text of decodeServerTextFrames(buf)) {
        ws.receive(text);
      }
    },
  });
  worker.onSend(raw => {
    if (deliverToAgent) agent.sendRaw(raw);
  });

  const targetIds = new Set([...worker.targets.values()].map(t => t.id));
  const ctrl = 'A'.repeat(32);
  const components = [{component_type: 1, render_process_id: 1001, controllerId: ctrl}];

  await worker.connectAndInitialSync();
  assert.equal(agent.peer.snapshotValid, true);
  assert.equal(collectOwners(new Set([agent.peer]), targetIds, worker.clock.now()).get(1001)?.size, 1);

  // Stall delivery to agent past the 3000ms lease TTL while worker keeps ticking with the same valid snapshot
  deliverToAgent = false;
  await worker.clock.advance(4000);
  assert.equal(collectOwners(new Set([agent.peer]), targetIds, worker.clock.now()).size, 0, 'expired agent lease must expose 0 owners');

  // Resume delivery: worker heartbeat reports valid, agent requests explicit full-snapshot resync,
  // worker emits full snapshot even though tab/frame state is unchanged, and agent recovers 1 owner.
  const writesBeforeResume = agent.state.writes.length;
  deliverToAgent = true;
  await worker.clock.advance(1000);

  const resyncFrames = agent.state.writes
    .slice(writesBeforeResume)
    .flatMap(buf => decodeServerTextFrames(buf))
    .map(text => JSON.parse(text));
  assert.ok(
    resyncFrames.some(m => m.version === 1 && m.resync === true),
    'agent must send explicit resync request after lease expiry',
  );
  assert.equal(agent.peer.snapshotValid, true, 'agent must recover valid snapshot after explicit resync');
  const recoveredOwners = collectOwners(new Set([agent.peer]), targetIds, worker.clock.now());
  assert.equal(recoveredOwners.get(1001)?.size, 1, 'ownership must recover to 1 owner');
  assert.equal(selectLogicalOwners(components, recoveredOwners, new Map()).get(ctrl)?.tabId, 1);
});

test('positively identified discarded tabs with empty frames are excluded while uncertain active tabs still fail closed', async () => {
  const worker = createWorkerHarness(2);
  // Tab 1 is valid active; Tab 2 is positively identified as discarded and returns empty frames + no debugger target
  worker.tabs.set(2, {
    id: 2,
    windowId: 1,
    url: 'https://example.test/discarded',
    audible: false,
    active: false,
    discarded: true,
  });
  worker.frames.set(2, []);
  worker.targets.delete(2);

  const agent = createAgentPeerHarness(worker.clock.now);
  worker.onSend(raw => agent.sendRaw(raw));

  const targetIds = new Set(['target-1']);
  const ctrl = 'B'.repeat(32);
  const components = [{component_type: 1, render_process_id: 1001, controllerId: ctrl}];

  await worker.connectAndInitialSync();
  assert.equal(agent.peer.snapshotValid, true, 'discarded tab must not invalidate active tab ownership');
  assert.deepEqual(
    agent.peer.latest.tabs.map(t => t.tabId),
    [1],
    'discarded tab must be excluded from snapshot',
  );
  const initialOwners = collectOwners(new Set([agent.peer]), targetIds, worker.clock.now());
  assert.equal(initialOwners.get(1001)?.size, 1);
  assert.equal(selectLogicalOwners(components, initialOwners, new Map()).get(ctrl)?.tabId, 1);

  // Advance across multiple seconds: discarded tab must not trigger retry invalidations
  await worker.clock.advance(5000);
  assert.equal(agent.peer.snapshotValid, true);
  assert.equal(collectOwners(new Set([agent.peer]), targetIds, worker.clock.now()).get(1001)?.size, 1);

  // Undiscard tab 2 with valid frames and target -> re-admitted into snapshot
  worker.tabs.set(2, {
    id: 2,
    windowId: 1,
    url: 'https://example.test/restored',
    audible: false,
    active: false,
    discarded: false,
  });
  worker.targets.set(2, {id: 'target-2', tabId: 2});
  worker.frames.set(2, [
    {frameId: 0, parentFrameId: -1, documentId: 'doc-2-restored', processId: 1002, documentLifecycle: 'active'},
  ]);
  targetIds.add('target-2');
  for (const fn of worker.listeners.onUpdated) {
    fn(2, {discarded: false}, worker.tabs.get(2));
  }
  await worker.clock.advance(80);
  assert.equal(agent.peer.snapshotValid, true);
  assert.deepEqual(
    agent.peer.latest.tabs.map(t => t.tabId),
    [1, 2],
  );

  // Discard tab 2 again via tabs.onUpdated -> excluded without losing tab 1 ownership
  worker.tabs.set(2, {...worker.tabs.get(2), discarded: true});
  worker.frames.set(2, []);
  worker.targets.delete(2);
  targetIds.delete('target-2');
  for (const fn of worker.listeners.onUpdated) {
    fn(2, {discarded: true}, worker.tabs.get(2));
  }
  await worker.clock.advance(80);
  assert.equal(agent.peer.snapshotValid, true);
  assert.deepEqual(
    agent.peer.latest.tabs.map(t => t.tabId),
    [1],
  );
  assert.equal(collectOwners(new Set([agent.peer]), targetIds, worker.clock.now()).get(1001)?.size, 1);

  // Now add an UNCERTAIN active tab (discarded omitted/false) returning empty frames -> MUST still fail closed
  worker.tabs.set(3, {
    id: 3,
    windowId: 1,
    url: 'https://example.test/uncertain-active',
    audible: false,
    active: false,
    discarded: false,
  });
  worker.targets.set(3, {id: 'target-3', tabId: 3});
  worker.frames.set(3, []);
  targetIds.add('target-3');
  for (const fn of worker.listeners.onCommitted) {
    fn({tabId: 3, frameId: 0});
  }
  await worker.clock.advance(80);
  assert.equal(agent.peer.snapshotValid, false, 'uncertain active tab with empty frames must fail closed');
  assert.equal(collectOwners(new Set([agent.peer]), targetIds, worker.clock.now()).size, 0);
});

test('detaching a subframe without navigation event is reconciled periodically so reassigned renderer has one valid owner', async () => {
  const worker = createWorkerHarness(2);
  // Tab 1 initially hosts a cross-origin subframe in renderer process 7000
  worker.frames.set(1, [
    {frameId: 0, parentFrameId: -1, documentId: 'doc-1-v1', processId: 1001, documentLifecycle: 'active'},
    {frameId: 10, parentFrameId: 0, documentId: 'subdoc-1', processId: 7000, documentLifecycle: 'active'},
  ]);
  worker.frames.set(2, [
    {frameId: 0, parentFrameId: -1, documentId: 'doc-2-v1', processId: 1002, documentLifecycle: 'active'},
  ]);

  const agent = createAgentPeerHarness(worker.clock.now);
  worker.onSend(raw => agent.sendRaw(raw));

  const targetIds = new Set([...worker.targets.values()].map(t => t.id));
  const ctrl = 'C'.repeat(32);
  const components = [{component_type: 1, render_process_id: 7000, controllerId: ctrl}];

  await worker.connectAndInitialSync();
  assert.equal(agent.peer.snapshotValid, true);
  assert.equal(collectOwners(new Set([agent.peer]), targetIds, worker.clock.now()).get(7000)?.get(`${agent.peer.instance}:1`)?.tabId, 1);

  // Detach the subframe from Tab 1 WITHOUT firing any webNavigation or tabs event
  worker.frames.set(1, [
    {frameId: 0, parentFrameId: -1, documentId: 'doc-1-v1', processId: 1001, documentLifecycle: 'active'},
  ]);

  // Advance 30 seconds -> periodic frame reconciliation must drop the stale subframe renderer mapping
  for (let sec = 1; sec <= 30; sec++) {
    await worker.clock.advance(1000);
  }
  const afterDetachOwners = collectOwners(new Set([agent.peer]), targetIds, worker.clock.now());
  assert.equal(afterDetachOwners.has(7000), false, 'stale detached subframe renderer mapping must be dropped within 30s');

  // Reassign renderer process 7000 to Tab 2 -> must yield 1 unambiguous owner (Tab 2), not 2 conflicting owners
  worker.frames.set(2, [
    {frameId: 0, parentFrameId: -1, documentId: 'doc-2-v2', processId: 7000, documentLifecycle: 'active'},
  ]);
  for (const fn of worker.listeners.onCommitted) {
    fn({tabId: 2, frameId: 0});
  }
  await worker.clock.advance(80);

  const reassignedOwners = collectOwners(new Set([agent.peer]), targetIds, worker.clock.now());
  assert.equal(reassignedOwners.get(7000)?.size, 1, 'reassigned renderer must have exactly 1 owner');
  assert.equal(reassignedOwners.get(7000)?.get(`${agent.peer.instance}:2`)?.tabId, 2);
  assert.equal(selectLogicalOwners(components, reassignedOwners, new Map()).get(ctrl)?.tabId, 2);
});

for (const eventKind of ['bounds', 'tab2-completed']) {
  test(`periodic reconciliation does not starve under continuous ${eventKind} events 50ms before each keepalive`, async () => {
    const worker = createWorkerHarness(2);
    worker.frames.set(1, [
      {frameId: 0, parentFrameId: -1, documentId: 'doc-1-v1', processId: 1001, documentLifecycle: 'active'},
      {frameId: 10, parentFrameId: 0, documentId: 'subdoc-1', processId: 5000, documentLifecycle: 'active'},
    ]);
    worker.frames.set(2, [
      {frameId: 0, parentFrameId: -1, documentId: 'doc-2-v1', processId: 1002, documentLifecycle: 'active'},
    ]);

    const agent = createAgentPeerHarness(worker.clock.now, {
      onWrite(buf) {
        const ws = worker.sockets[worker.sockets.length - 1];
        for (const text of decodeServerTextFrames(buf)) {
          ws.receive(text);
        }
      },
    });
    worker.onSend(raw => agent.sendRaw(raw));

    const targetIds = new Set([...worker.targets.values()].map(t => t.id));
    const ctrl = 'D'.repeat(32);
    const components = [{component_type: 1, render_process_id: 5000, controllerId: ctrl}];

    await worker.connectAndInitialSync();
    assert.equal(agent.peer.snapshotValid, true);
    assert.equal(collectOwners(new Set([agent.peer]), targetIds, worker.clock.now()).get(5000)?.size, 1);
    assert.equal(selectLogicalOwners(components, collectOwners(new Set([agent.peer]), targetIds, worker.clock.now()), new Map()).get(ctrl)?.tabId, 1);

    // Silently detach the renderer-5000 subframe from Tab 1 without firing any event for Tab 1
    worker.frames.set(1, [
      {frameId: 0, parentFrameId: -1, documentId: 'doc-1-v1', processId: 1001, documentLifecycle: 'active'},
    ]);
    worker.resetCounts();

    // Emit window bounds change or tab 2 onCompleted 50ms before each 1-second keepalive for 60 seconds
    for (let sec = 0; sec < 60; sec++) {
      await worker.clock.advance(950);
      if (eventKind === 'bounds') {
        const win = {id: 1, left: sec, top: 0, width: 1280, height: 720, state: 'normal'};
        worker.windows.set(1, win);
        for (const fn of worker.listeners.onBoundsChanged) fn(win);
      } else {
        for (const fn of worker.listeners.onCompleted) fn({tabId: 2, frameId: 0});
      }
      await worker.clock.advance(50);
    }
    await worker.clock.advance(300);

    const tab1FrameReads = worker.counts.getAllFramesTabIds.filter(id => id === 1).length;
    assert.ok(tab1FrameReads >= 3, `tab 1 must be reconciled periodically under continuous ${eventKind} events (got ${tab1FrameReads} reads)`);
    const ownersAfter60s = collectOwners(new Set([agent.peer]), targetIds, worker.clock.now());
    assert.equal(ownersAfter60s.has(5000), false, 'detached subframe renderer 5000 must not remain owned by tab 1 after 60s');
    assert.equal(selectLogicalOwners(components, ownersAfter60s, new Map()).has(ctrl), false);
  });
}

test('high-frequency continuous events cannot renew unverified ownership indefinitely and still trigger reconciliation', async () => {
  const worker = createWorkerHarness(2);
  worker.frames.set(1, [
    {frameId: 0, parentFrameId: -1, documentId: 'doc-1-v1', processId: 1001, documentLifecycle: 'active'},
    {frameId: 10, parentFrameId: 0, documentId: 'subdoc-1', processId: 5000, documentLifecycle: 'active'},
  ]);
  worker.frames.set(2, [
    {frameId: 0, parentFrameId: -1, documentId: 'doc-2-v1', processId: 1002, documentLifecycle: 'active'},
  ]);

  const agent = createAgentPeerHarness(worker.clock.now, {
    onWrite(buf) {
      const ws = worker.sockets[worker.sockets.length - 1];
      for (const text of decodeServerTextFrames(buf)) {
        ws.receive(text);
      }
    },
  });
  worker.onSend(raw => agent.sendRaw(raw));

  const targetIds = new Set([...worker.targets.values()].map(t => t.id));
  const ctrl = 'E'.repeat(32);
  const components = [{component_type: 1, render_process_id: 5000, controllerId: ctrl}];

  await worker.connectAndInitialSync();
  assert.equal(collectOwners(new Set([agent.peer]), targetIds, worker.clock.now()).get(5000)?.size, 1);

  // Detach renderer-5000 subframe silently from Tab 1
  worker.frames.set(1, [
    {frameId: 0, parentFrameId: -1, documentId: 'doc-1-v1', processId: 1001, documentLifecycle: 'active'},
  ]);
  worker.resetCounts();

  // Emit tab 2 onCompleted every 40ms (faster than 75ms debounce) for 20 seconds
  for (let i = 0; i < 500; i++) {
    for (const fn of worker.listeners.onCompleted) fn({tabId: 2, frameId: 0});
    await worker.clock.advance(40);
  }

  const tab1FrameReads = worker.counts.getAllFramesTabIds.filter(id => id === 1).length;
  assert.ok(tab1FrameReads >= 1, 'forced reconciliation must read tab 1 frames even under 40ms event storm');
  const ownersAfterStorm = collectOwners(new Set([agent.peer]), targetIds, worker.clock.now());
  assert.equal(ownersAfterStorm.has(5000), false, 'unverified ownership of detached subframe must not survive high-frequency storm');
  assert.equal(selectLogicalOwners(components, ownersAfterStorm, new Map()).has(ctrl), false);
});

test('over-cap (>512 tabs) invalidates immediately at both ends, suppresses repeated resync/frame refreshes, and recovers below cap', async () => {
  const worker = createWorkerHarness(512);
  worker.frames.set(1, [
    {frameId: 0, parentFrameId: -1, documentId: 'doc-1-v1', processId: 5000, documentLifecycle: 'active'},
  ]);

  let resyncRequests = 0;
  const agent = createAgentPeerHarness(worker.clock.now, {
    onWrite(buf) {
      const ws = worker.sockets[worker.sockets.length - 1];
      for (const text of decodeServerTextFrames(buf)) {
        const msg = JSON.parse(text);
        if (msg.resync === true) resyncRequests++;
        ws.receive(text);
      }
    },
  });
  worker.onSend(raw => agent.sendRaw(raw));

  const targetIds = new Set([...worker.targets.values()].map(t => t.id));
  const ctrl = 'F'.repeat(32);
  const components = [{component_type: 1, render_process_id: 5000, controllerId: ctrl}];

  await worker.connectAndInitialSync();
  assert.equal(agent.peer.snapshotValid, true);
  assert.equal(agent.peer.latest.tabs.length, 512);
  const initialOwners = collectOwners(new Set([agent.peer]), targetIds, worker.clock.now());
  assert.equal(initialOwners.get(5000)?.size, 1);
  assert.equal(selectLogicalOwners(components, initialOwners, new Map()).get(ctrl)?.tabId, 1);

  // Add a 513th tab sharing renderer 5000 with Tab 1
  worker.tabs.set(513, {
    id: 513,
    windowId: 1,
    url: 'https://example.test/tab-513',
    audible: false,
    active: false,
  });
  worker.targets.set(513, {id: 'target-513', tabId: 513});
  worker.frames.set(513, [
    {frameId: 0, parentFrameId: -1, documentId: 'doc-513-v1', processId: 5000, documentLifecycle: 'active'},
  ]);
  targetIds.add('target-513');
  worker.resetCounts();

  for (const fn of worker.listeners.onCommitted) {
    fn({tabId: 513, frameId: 0});
  }

  // At 900ms (before the next 1000ms heartbeat), over-cap must ALREADY be invalidated
  await worker.clock.advance(900);
  assert.equal(agent.peer.snapshotValid, false, 'over-cap update must invalidate immediately before next heartbeat');
  assert.equal(agent.peer.latest, null);
  const ownersAt900ms = collectOwners(new Set([agent.peer]), targetIds, worker.clock.now());
  assert.equal(ownersAt900ms.size, 0, 'tab 1 must not remain selected alone at 900ms when over cap');
  assert.equal(selectLogicalOwners(components, ownersAt900ms, new Map()).has(ctrl), false);

  // Advance 60 seconds while over cap: must suppress impossible resyncs and repeated frame reads
  worker.resetCounts();
  resyncRequests = 0;
  for (let sec = 0; sec < 60; sec++) {
    await worker.clock.advance(1000);
  }
  assert.equal(resyncRequests, 0, 'agent must not emit repeated resync requests while over cap');
  assert.equal(worker.counts.getAllFrames, 0, 'worker must not run repeated frame reads while over cap');
  assert.equal(agent.peer.snapshotValid, false);

  // Remove the 513th tab so count falls back to 512 -> must recover ownership cleanly
  worker.tabs.delete(513);
  worker.targets.delete(513);
  worker.frames.delete(513);
  targetIds.delete('target-513');
  for (const fn of worker.listeners.onRemoved) {
    fn(513);
  }
  await worker.clock.advance(100);

  assert.equal(agent.peer.snapshotValid, true, 'snapshot must recover when tab count falls to 512');
  assert.equal(agent.peer.latest.tabs.length, 512);
  const recoveredOwners = collectOwners(new Set([agent.peer]), targetIds, worker.clock.now());
  assert.equal(recoveredOwners.get(5000)?.size, 1);
  assert.equal(selectLogicalOwners(components, recoveredOwners, new Map()).get(ctrl)?.tabId, 1);
});

test('agent directly invalidates >512 tab snapshot, suppresses resync loop on subsequent heartbeats, and recovers at <=512', () => {
  let now = 5000;
  const agent = createAgentPeerHarness(() => now);
  const targetIds = new Set(Array.from({length: 513}, (_, i) => `t-${i + 1}`));

  const makeTab = (id, processId = 1000 + id) => ({
    tabId: id,
    windowId: 1,
    targetId: `t-${id}`,
    audible: id === 1,
    active: id === 1,
    bounds: {left: 0, top: 0, width: 1000, height: 700, state: 'normal'},
    frames: [{frameId: 0, parentFrameId: -1, documentId: `doc-${id}`, processId, lifecycle: 'active'}],
  });

  const tabs512 = Array.from({length: 512}, (_, i) => makeTab(i + 1, i === 0 ? 5000 : 1000 + i + 1));
  agent.sendJson({version: 1, instance: 'inst-1', seq: 1, blockedTabs: [], tabs: tabs512});
  assert.equal(agent.peer.snapshotValid, true);
  assert.equal(collectOwners(new Set([agent.peer]), targetIds, now).get(5000)?.size, 1);

  // Oversized 513-tab snapshot arrives directly -> immediate invalidation, 0 resyncs
  now = 5900;
  const tabs513 = [...tabs512, makeTab(513, 5000)];
  agent.sendJson({version: 1, instance: 'inst-1', seq: 2, blockedTabs: [], tabs: tabs513});
  assert.equal(agent.peer.snapshotValid, false);
  assert.equal(agent.peer.latest, null);
  assert.equal(collectOwners(new Set([agent.peer]), targetIds, now).size, 0);
  assert.equal(agent.state.writes.length, 0);

  // Subsequent heartbeats referencing the over-cap snapshot seq must NOT trigger a resync storm
  for (let i = 0; i < 5; i++) {
    now += 1000;
    agent.sendJson({version: 1, instance: 'inst-1', seq: 3 + i, heartbeat: true, snapshotValid: true, snapshotSeq: 2});
  }
  assert.equal(agent.state.writes.length, 0, 'agent must suppress resync loop for over-cap snapshot heartbeats');
  assert.equal(agent.peer.snapshotValid, false);

  // Valid <=512 snapshot restores ownership
  now += 500;
  agent.sendJson({version: 1, instance: 'inst-1', seq: 10, blockedTabs: [], tabs: tabs512});
  assert.equal(agent.peer.snapshotValid, true);
  assert.equal(collectOwners(new Set([agent.peer]), targetIds, now).get(5000)?.size, 1);
});

for (const schedule of [
  {name: '0.5-3.5s', minMs: 500, maxMs: 3500, seed: 0x13579bdf, minNavs: 120},
  {name: '1.25-4.75s', minMs: 1250, maxMs: 4750, seed: 0x2468ace1, minNavs: 85},
]) {
  test(`two-tab 5-minute offline publication test (${schedule.name} tab-2 subframe navigations) writes zero empty record lists for stable tab 1`, async () => {
    let rng = schedule.seed >>> 0;
    const nextRand = () => {
      rng = (Math.imul(1664525, rng) + 1013904223) >>> 0;
      return rng / 0x100000000;
    };
    const delayMs = (clock, ms, fn) =>
      new Promise(resolve => {
        clock.setTimeout(() => resolve(fn()), ms);
      });

    let worker;
    worker = createWorkerHarness(2, {
      mockDate: true,
      hooks: {
        tabsQuery: defaultImpl => delayMs(worker.clock, 6, defaultImpl),
        tabsGet: (_tabId, defaultImpl) => delayMs(worker.clock, 5, defaultImpl),
        getTargets: defaultImpl => delayMs(worker.clock, 7, defaultImpl),
        windowsGetAll: defaultImpl => delayMs(worker.clock, 5, defaultImpl),
        getAllFrames: (_tabId, defaultImpl) => delayMs(worker.clock, 10, defaultImpl),
      },
    });

    // Tab 1 keeps the same renderer (5000) throughout the entire 5-minute run.
    worker.frames.set(1, [
      {frameId: 0, parentFrameId: -1, documentId: 'doc-1-stable', processId: 5000, documentLifecycle: 'active'},
    ]);
    // Tab 2 has a stable main frame and a subframe (frameId: 201) that navigates repeatedly.
    worker.frames.set(2, [
      {frameId: 0, parentFrameId: -1, documentId: 'doc-2-main', processId: 6000, documentLifecycle: 'active'},
      {frameId: 201, parentFrameId: 0, documentId: 'subdoc-2-0', processId: 6001, documentLifecycle: 'active'},
    ]);

    const targetIds = new Set([...worker.targets.values()].map(t => t.id));
    const ctrl1 = '1'.repeat(32);
    const components = [{component_type: 1, render_process_id: 5000, controllerId: ctrl1}];
    const retiredControllers = new Map();

    // Simulate agent.mjs's actual published record list (currentRecords + invalidate + 100ms check).
    let lastNative = {links: [{controller: ctrl1, hostPid: 100, sourcePid: 5000}]};
    let lastNativeAt = worker.clock.now();
    let lastPublishedKey = null;
    const publishedHistory = [];
    let emptyWrites = 0;

    function computePublishedRecords() {
      const nowMs = worker.clock.now();
      if (!lastNative || nowMs - lastNativeAt > 500) return [];
      const owned = selectLogicalOwners(
        components,
        collectOwners(new Set([agent.peer]), targetIds, nowMs),
        retiredControllers,
      );
      const records = [];
      for (const link of lastNative.links) {
        const owner = owned.get(link.controller);
        if (!owner) continue;
        records.push({tabId: owner.tabId, documentId: owner.documentId, controller: link.controller});
      }
      return records;
    }

    function recordPublish(source) {
      const records = computePublishedRecords();
      const key = JSON.stringify(records);
      if (key !== lastPublishedKey) {
        lastPublishedKey = key;
        publishedHistory.push({at: worker.clock.now(), source, count: records.length, tabIds: records.map(r => r.tabId)});
        if (records.length === 0) emptyWrites++;
      }
      return records;
    }

    const peer = {
      latest: null,
      seen: 0,
      seq: 0,
      instance: null,
      routeKey: undefined,
      snapshotValid: false,
      snapshotSeq: 0,
      overCap: false,
      overCapSeq: 0,
    };
    const agent = {
      peer,
      state: {invalidatedAll: 0, invalidatedTabs: [], publishes: 0, routeChanges: 0},
    };
    const consume = createPeerConsumer({
      peer,
      socket: {
        write(buf) {
          const ws = worker.sockets[worker.sockets.length - 1];
          for (const text of decodeServerTextFrames(buf)) ws.receive(text);
        },
        end() {},
        destroy() {},
      },
      onInvalidateTab(tabId) {
        agent.state.invalidatedTabs.push(tabId);
        if (peer.latest) {
          peer.latest.blockedTabs = [...new Set([...(peer.latest.blockedTabs || []), tabId])];
        }
        lastNative = null;
        lastNativeAt = 0;
        recordPublish('invalidateTab');
      },
      onInvalidateAll() {
        agent.state.invalidatedAll++;
        lastNative = null;
        lastNativeAt = 0;
        recordPublish('invalidateAll');
      },
      onRouteChange() {
        agent.state.routeChanges++;
      },
      onPublish() {
        agent.state.publishes++;
        recordPublish('onPublish');
      },
      now: worker.clock.now,
    });
    worker.onSend(raw => consume(encodeMaskedFrame(raw)));

    await worker.connectAndInitialSync();
    await worker.clock.advance(50);
    lastNativeAt = worker.clock.now();
    const initialRecords = recordPublish('initial');
    assert.deepEqual(
      initialRecords.map(r => r.tabId),
      [1],
      'initial published record list must contain tab 1',
    );
    assert.equal(emptyWrites, 0);

    // Run 5 simulated minutes (300,000 ms) with normal 100 ms publication checks,
    // native lease refresh every 150 ms (when bound), and random tab-2 subframe navigations.
    const startMs = worker.clock.now();
    const endMs = startMs + 300_000;
    let nextNavAt = startMs + schedule.minMs;
    let navCount = 0;
    let navsNearKeepalive = 0;

    // Schedule native binding heartbeat (150ms, matching agent.mjs cycle) & 100ms publication check.
    const cycleTimer = worker.clock.setInterval(() => {
      const owned = selectLogicalOwners(
        components,
        collectOwners(new Set([agent.peer]), targetIds, worker.clock.now()),
        retiredControllers,
      );
      if (owned.size > 0) {
        lastNative = {links: [{controller: ctrl1, hostPid: 100, sourcePid: 5000}]};
        lastNativeAt = worker.clock.now();
      }
    }, 150);

    let checkTicks = 0;
    let emptyCheckTicks = 0;
    const pubCheckTimer = worker.clock.setInterval(() => {
      checkTicks++;
      const records = recordPublish('100ms-check');
      if (records.length === 0) emptyCheckTicks++;
    }, 100);

    while (nextNavAt < endMs) {
      const delta = nextNavAt - worker.clock.now();
      if (delta > 0) await worker.clock.advance(delta);

      navCount++;
      const modKeepalive = (worker.clock.now() - startMs) % 1000;
      if (modKeepalive >= 925 || modKeepalive <= 25) {
        navsNearKeepalive++;
      }

      // Subframe navigation lifecycle in tab 2: onBeforeNavigate -> onCommitted -> onCompleted
      for (const fn of worker.listeners.onBeforeNavigate) {
        fn({tabId: 2, frameId: 201, url: `https://sub.example.test/nav-${navCount}`});
      }
      await worker.clock.advance(5);
      worker.frames.set(2, [
        {frameId: 0, parentFrameId: -1, documentId: 'doc-2-main', processId: 6000, documentLifecycle: 'active'},
        {
          frameId: 201,
          parentFrameId: 0,
          documentId: `subdoc-2-${navCount}`,
          processId: 6001 + (navCount % 4),
          documentLifecycle: 'active',
        },
      ]);
      for (const fn of worker.listeners.onCommitted) {
        fn({tabId: 2, frameId: 201, url: `https://sub.example.test/nav-${navCount}`});
      }
      await worker.clock.advance(10);
      for (const fn of worker.listeners.onCompleted) {
        fn({tabId: 2, frameId: 201, url: `https://sub.example.test/nav-${navCount}`});
      }

      const gap = Math.round(schedule.minMs + nextRand() * (schedule.maxMs - schedule.minMs));
      nextNavAt = worker.clock.now() + gap;
    }

    if (worker.clock.now() < endMs) {
      await worker.clock.advance(endMs - worker.clock.now());
    }
    await worker.clock.advance(150);

    worker.clock.clearInterval(cycleTimer);
    worker.clock.clearInterval(pubCheckTimer);

    assert.ok(navCount >= schedule.minNavs, `expected at least ${schedule.minNavs} navigations, got ${navCount}`);
    assert.ok(navsNearKeepalive >= 1, `expected at least 1 navigation near a keepalive boundary, got ${navsNearKeepalive}`);
    assert.ok(checkTicks >= 2900, `expected ~3000 100ms publication checks, got ${checkTicks}`);
    assert.equal(agent.state.invalidatedAll, 0, 'unrelated tab-2 subframe navigation must never emit invalidateAll');
    assert.equal(emptyWrites, 0, `expected 0 empty published record lists, got ${emptyWrites}: ${JSON.stringify(publishedHistory.filter(h => h.count === 0))}`);
    assert.equal(emptyCheckTicks, 0, `expected 0 empty 100ms publication checks, got ${emptyCheckTicks}`);
    assert.equal(agent.peer.snapshotValid, true);
    const finalTab2 = agent.peer.latest.tabs.find(t => t.tabId === 2);
    assert.equal(finalTab2.frames.find(f => f.frameId === 201)?.documentId, `subdoc-2-${navCount}`);
  });
}

test('bounded keepalive deferral expires cleanly and does not renew uncertain ownership beyond its deadline', async () => {
  let hangTab2 = false;
  let resolveHung = null;
  const worker = createWorkerHarness(2, {
    mockDate: true,
    hooks: {
      async getAllFrames(tabId, defaultImpl) {
        if (tabId === 2 && hangTab2) {
          return new Promise(resolve => {
            resolveHung = () => resolve(defaultImpl());
          });
        }
        return defaultImpl();
      },
    },
  });
  worker.frames.set(1, [
    {frameId: 0, parentFrameId: -1, documentId: 'doc-1-stable', processId: 5000, documentLifecycle: 'active'},
  ]);
  worker.frames.set(2, [
    {frameId: 0, parentFrameId: -1, documentId: 'doc-2-main', processId: 6000, documentLifecycle: 'active'},
    {frameId: 201, parentFrameId: 0, documentId: 'subdoc-2-v1', processId: 6001, documentLifecycle: 'active'},
  ]);

  const agent = createAgentPeerHarness(worker.clock.now);
  worker.onSend(raw => agent.sendRaw(raw));
  const targetIds = new Set([...worker.targets.values()].map(t => t.id));

  await worker.connectAndInitialSync();
  assert.equal(agent.peer.snapshotValid, true);
  assert.equal(collectOwners(new Set([agent.peer]), targetIds, worker.clock.now()).get(5000)?.size, 1);

  // Advance to 950ms (50ms before the 1000ms keepalive), then hang tab 2's subframe refresh.
  await worker.clock.advance(950);
  hangTab2 = true;
  for (const fn of worker.listeners.onCommitted) {
    fn({tabId: 2, frameId: 201});
  }

  // At 1000ms (keepalive tick) + 50ms: expedited refresh is in flight within bounded deferral (300ms from 950ms).
  await worker.clock.advance(100);
  assert.equal(agent.peer.snapshotValid, true, 'bounded deferral keeps stable ownership during short in-flight window');
  assert.equal(collectOwners(new Set([agent.peer]), targetIds, worker.clock.now()).get(5000)?.size, 1);

  // Advance past the 300ms uncertainty deadline (to t=1300ms, well before 3000ms lease expiry):
  // deferred keepalive MUST expire and invalidate uncertain ownership.
  await worker.clock.advance(250);
  assert.equal(agent.peer.snapshotValid, false, 'uncertain ownership must invalidate once bounded deferral deadline expires');
  assert.equal(agent.peer.latest, null);
  assert.equal(collectOwners(new Set([agent.peer]), targetIds, worker.clock.now()).size, 0);

  // Unblock discovery and advance past retry backoff -> ownership recovers cleanly.
  hangTab2 = false;
  if (resolveHung) resolveHung();
  await worker.clock.advance(2000);
  assert.equal(agent.peer.snapshotValid, true);
  assert.equal(collectOwners(new Set([agent.peer]), targetIds, worker.clock.now()).get(5000)?.size, 1);
});

test('confirmed discovery failure during an expedited keepalive refresh invalidates immediately', async () => {
  let failTab2Once = false;
  let worker;
  worker = createWorkerHarness(2, {
    mockDate: true,
    hooks: {
      getAllFrames(tabId, defaultImpl) {
        return new Promise((resolve, reject) => {
          worker.clock.setTimeout(() => {
            if (tabId === 2 && failTab2Once) {
              failTab2Once = false;
              reject(new Error('confirmed frame read failure'));
              return;
            }
            resolve(defaultImpl());
          }, 10);
        });
      },
    },
  });
  worker.frames.set(1, [
    {frameId: 0, parentFrameId: -1, documentId: 'doc-1-stable', processId: 5000, documentLifecycle: 'active'},
  ]);
  worker.frames.set(2, [
    {frameId: 0, parentFrameId: -1, documentId: 'doc-2-main', processId: 6000, documentLifecycle: 'active'},
    {frameId: 201, parentFrameId: 0, documentId: 'subdoc-2-v1', processId: 6001, documentLifecycle: 'active'},
  ]);

  const agent = createAgentPeerHarness(worker.clock.now);
  worker.onSend(raw => agent.sendRaw(raw));

  await worker.connectAndInitialSync();
  await worker.clock.advance(50);
  assert.equal(agent.peer.snapshotValid, true);

  // Trigger subframe commit 50ms before keepalive with a confirmed 10ms failure.
  await worker.clock.advance(900);
  failTab2Once = true;
  for (const fn of worker.listeners.onCommitted) {
    fn({tabId: 2, frameId: 201});
  }

  // Keepalive at t=1000ms expedites refresh; failure at t=1010ms must invalidate IMMEDIATELY (not wait for 300ms deferral).
  await worker.clock.advance(70);
  assert.equal(agent.peer.snapshotValid, false, 'confirmed failure must invalidate immediately');
  assert.equal(agent.state.invalidatedAll, 1);

  // Retry after 250ms backoff recovers ownership cleanly.
  await worker.clock.advance(300);
  assert.equal(agent.peer.snapshotValid, true);
});

test('binding publisher deduplicates 100 steady 10 Hz validated heartbeats with 0 redundant sends and sends clear immediately on invalidation', async () => {
  const sent = [];
  let backendReady = true;
  let nextResult = {ok: true};
  const errors = [];
  const publisher = createBindingPublisher({
    isBackendReady: () => backendReady,
    sendCommand: cmd => {
      sent.push(cmd);
      return Promise.resolve(nextResult);
    },
    onError: e => errors.push(e),
  });

  const makeRecord = (validatedQpcNs, tabId = 42, generation = 1) => ({
    hostPid: 1001,
    sourcePid: 2002,
    sourceStarted: 133800000000000000n,
    queue: 0x1000n,
    mapping: 0x2000n,
    control: 0x3000n,
    validatedQpcNs,
    keyHi: 0x1122334455667788n,
    keyLo: 0x99aabbccddeeff00n,
    browserPid: 3003,
    tabId,
    windowId: 7,
    generation,
    browserStarted: 133800000000000001n,
  });

  // Two records differing only in validatedQpcNs must produce identical dedup keys.
  assert.ok(buildBindingKey([makeRecord(1000n)]).equals(buildBindingKey([makeRecord(999999999n)])));
  // Different tabId must produce different dedup keys.
  assert.equal(buildBindingKey([makeRecord(1000n, 42)]).equals(buildBindingKey([makeRecord(1000n, 43)])), false);

  // Initial bind publishes exactly once over TCP (with no timestamp field).
  assert.equal(publisher.publish([makeRecord(100_000_000n)]), true);
  assert.equal(sent.length, 1);
  assert.equal(sent[0], formatBackendPublishCommand([makeRecord(100_000_000n)]));
  assert.ok(sent[0].startsWith('publish $SEQ 1 1001 2002 '));

  // 100 steady-state 10 Hz validated heartbeats (10 seconds) with advancing validatedQpcNs
  // must trigger 0 additional publish commands.
  for (let tick = 1; tick <= 100; tick++) {
    const qpc = BigInt(100_000_000 + tick * 100_000_000);
    assert.equal(publisher.publish([makeRecord(qpc)]), false, `steady tick ${tick} must be deduplicated`);
  }
  assert.equal(sent.length, 1, 'steady 10 Hz heartbeats must produce 0 redundant publish commands');

  // Tab navigation / invalidation immediately sends clear over TCP.
  assert.equal(publisher.clear(), true);
  assert.equal(sent.length, 2);
  assert.equal(sent[1], 'clear $SEQ');

  // Subsequent redundant clear is a no-op.
  assert.equal(publisher.clear(), false);
  assert.equal(sent.length, 2);

  // Re-binding a new tab publishes immediately.
  assert.equal(publisher.publish([makeRecord(11_000_000_000n, 99, 2)]), true);
  assert.equal(sent.length, 3);
  assert.ok(sent[2].includes(' 99 7 2 '));

  // Backend-originated invalidation resets state without echoing clear back to backend.
  assert.equal(publisher.clear({fromBackend: true}), false);
  assert.equal(sent.length, 3);

  // Failed publish resets dedup cache so the next tick retries.
  nextResult = {ok: false};
  assert.equal(publisher.publish([makeRecord(12_000_000_000n, 99, 2)]), true);
  await Promise.resolve();
  await Promise.resolve();
  nextResult = {ok: true};
  assert.equal(publisher.publish([makeRecord(12_100_000_000n, 99, 2)]), true);
  assert.equal(sent.length, 5);

  // Backend disconnect resets cache; no sends while disconnected.
  backendReady = false;
  publisher.reset();
  assert.equal(publisher.publish([makeRecord(12_200_000_000n, 99, 2)]), false);
  assert.equal(sent.length, 5);
  assert.equal(errors.length, 0);
});

test('getAllFrames concurrency stays <= 16 across 512 tabs during full refresh and dirty refresh, and stops launching on disconnect', async () => {
  let active = 0;
  let peak = 0;
  const worker = createWorkerHarness(512, {
    hooks: {
      async getAllFrames(tabId, defaultImpl) {
        active++;
        if (active > peak) peak = active;
        await Promise.resolve();
        await Promise.resolve();
        const res = defaultImpl();
        active--;
        return res;
      },
    },
  });
  const agent = createAgentPeerHarness(worker.clock.now);
  worker.onSend(raw => agent.sendRaw(raw));

  // 1. Initial full-cache refresh across 512 tabs
  await worker.connectAndInitialSync();
  assert.equal(worker.counts.getAllFrames, 512);
  assert.ok(peak > 1 && peak <= 16, `expected full-refresh peak concurrency in [2, 16], got ${peak}`);
  assert.equal(agent.peer.snapshotValid, true);
  assert.equal(agent.peer.latest.tabs.length, 512);

  // 2. Dirty-tab refresh across all 512 tabs
  worker.resetCounts();
  peak = 0;
  for (let i = 1; i <= 512; i++) {
    worker.frames.set(i, [
      {frameId: 0, parentFrameId: -1, documentId: `doc-${i}-v2`, processId: 1000 + i, documentLifecycle: 'active'},
    ]);
    for (const fn of worker.listeners.onCompleted) fn({tabId: i, frameId: 0});
  }
  await worker.clock.advance(80);
  assert.equal(worker.counts.getAllFrames, 512);
  assert.ok(peak > 1 && peak <= 16, `expected dirty-refresh peak concurrency in [2, 16], got ${peak}`);
  assert.equal(agent.peer.latest.tabs.find(t => t.tabId === 512).frames[0].documentId, 'doc-512-v2');

  // 3. Disconnect mid-refresh stops launching remaining getAllFrames IPCs
  let cancelActive = 0;
  let cancelCalls = 0;
  const resolvers = [];
  const cancelWorker = createWorkerHarness(100, {
    hooks: {
      getAllFrames(tabId, defaultImpl) {
        cancelCalls++;
        cancelActive++;
        return new Promise(resolve => {
          resolvers.push(() => {
            cancelActive--;
            resolve(defaultImpl());
          });
        });
      },
    },
  });
  await cancelWorker.connectAndInitialSync();
  assert.equal(cancelActive, 16, 'initial wave must cap in-flight getAllFrames at 16');
  assert.equal(cancelCalls, 16);

  // Close socket before resolving wave 1 -> remaining 84 tabs must NOT be queried
  cancelWorker.sockets[0].close();
  while (resolvers.length > 0) resolvers.shift()();
  await cancelWorker.clock.flushMicrotasks();
  assert.equal(cancelCalls, 16, 'aborted refresh must stop launching new getAllFrames calls');
});

test('worker snapshot() runs at most one full-payload JSON.stringify per emitted snapshot and zero when unchanged', async () => {
  let fullPayloadStringifies = 0;
  const trackedJSON = {
    parse: JSON.parse,
    stringify(value, ...rest) {
      if (value && typeof value === 'object' && Array.isArray(value.tabs)) {
        fullPayloadStringifies++;
      }
      return JSON.stringify(value, ...rest);
    },
  };

  const worker = createWorkerHarness(64, {
    extraGlobals: {JSON: trackedJSON},
  });
  const agent = createAgentPeerHarness(worker.clock.now);
  worker.onSend(raw => agent.sendRaw(raw));

  // Initial connected snapshot -> exactly 1 full-payload JSON.stringify
  await worker.connectAndInitialSync();
  assert.equal(fullPayloadStringifies, 1, 'initial snapshot must run JSON.stringify once');

  // Unchanged onCompleted -> 0 full-payload JSON.stringify calls and no snapshot sent
  fullPayloadStringifies = 0;
  const sentBefore = worker.sentMessages.length;
  for (const fn of worker.listeners.onCompleted) fn({tabId: 1, frameId: 0});
  await worker.clock.advance(80);
  assert.equal(fullPayloadStringifies, 0, 'unchanged snapshot must run 0 full-payload JSON.stringify calls');
  assert.equal(worker.sentMessages.length, sentBefore, 'unchanged snapshot must not be sent');

  // Bounds change -> exactly 1 full-payload JSON.stringify call
  fullPayloadStringifies = 0;
  const nextWin = {id: 1, left: 42, top: 24, width: 1280, height: 720, state: 'normal'};
  worker.windows.set(1, nextWin);
  for (const fn of worker.listeners.onBoundsChanged) fn(nextWin);
  await worker.clock.advance(250);
  assert.equal(fullPayloadStringifies, 1, 'changed snapshot must run JSON.stringify at most once');
  assert.equal(agent.peer.latest.tabs[0].bounds.left, 42);
});

test('periodic reconcile skips getAllFrames for recently verified tabs while still verifying stale tabs within bounds', async () => {
  const worker = createWorkerHarness(10, {mockDate: true});
  const agent = createAgentPeerHarness(worker.clock.now);
  worker.onSend(raw => agent.sendRaw(raw));

  await worker.connectAndInitialSync();
  assert.equal(agent.peer.snapshotValid, true);

  // Advance 10s, then verify tabs 6..10 via onCompleted so they are fresh at t=10s
  await worker.clock.advance(10_000);
  for (let id = 6; id <= 10; id++) {
    for (const fn of worker.listeners.onCompleted) fn({tabId: id, frameId: 0});
  }
  await worker.clock.advance(100);

  // Advance to t=15.1s so tabs 1..5 are stale (>= 15s) while tabs 6..10 are only ~5s old
  worker.resetCounts();
  await worker.clock.advance(5_000);
  const queriedAt15s = [...worker.counts.getAllFramesTabIds].sort((a, b) => a - b);
  assert.deepEqual(queriedAt15s, [1, 2, 3, 4, 5], 'periodic reconcile must only query stale tabs 1..5');

  // Advance another 10s (to t=25.1s) so tabs 6..10 reach 15s age -> they must now be verified
  worker.resetCounts();
  await worker.clock.advance(10_000);
  const queriedAt25s = [...worker.counts.getAllFramesTabIds].sort((a, b) => a - b);
  assert.deepEqual(queriedAt25s, [6, 7, 8, 9, 10], 'recently verified tabs must still be reconciled once they reach 15s age');
  assert.equal(agent.peer.snapshotValid, true);
});

test('agent createPeerConsumer detects route changes without calling JSON.stringify on snapshots', () => {
  let now = 5000;
  const agent = createAgentPeerHarness(() => now);
  const makeTab = (id, docId, left = 0) => ({
    tabId: id,
    windowId: 1,
    targetId: `t-${id}`,
    audible: id === 1,
    active: id === 1,
    bounds: {left, top: 0, width: 1000, height: 700, state: 'normal'},
    frames: [{frameId: 0, parentFrameId: -1, documentId: docId, processId: 100 + id, lifecycle: 'active'}],
  });

  const snap1 = {version: 1, instance: 'inst-1', seq: 1, blockedTabs: [], tabs: [makeTab(1, 'd1', 0), makeTab(2, 'd2', 0)]};
  const snap2BoundsOnly = {version: 1, instance: 'inst-1', seq: 2, blockedTabs: [], tabs: [makeTab(1, 'd1', 50), makeTab(2, 'd2', 50)]};
  const snap3Blocked = {version: 1, instance: 'inst-1', seq: 3, blockedTabs: [2], tabs: [makeTab(1, 'd1', 50), makeTab(2, 'd2', 50)]};
  const snap4Target = {version: 1, instance: 'inst-1', seq: 4, blockedTabs: [2], tabs: [makeTab(1, 'd1', 50), {...makeTab(2, 'd2', 50), targetId: 't-2-new'}]};
  const snap5Frame = {version: 1, instance: 'inst-1', seq: 5, blockedTabs: [2], tabs: [makeTab(1, 'd1', 50), {...makeTab(2, 'd2-new', 50), targetId: 't-2-new'}]};

  assert.equal(hasSameRouteState(snap1, snap2BoundsOnly), true);
  assert.equal(hasSameRouteState(snap2BoundsOnly, snap3Blocked), false);
  assert.equal(hasSameRouteState(snap3Blocked, snap4Target), false);
  assert.equal(hasSameRouteState(snap4Target, snap5Frame), false);

  const frames = [snap1, snap2BoundsOnly, snap3Blocked, snap4Target, snap5Frame].map(s => encodeMaskedFrame(JSON.stringify(s)));

  const originalStringify = JSON.stringify;
  let stringifyCalls = 0;
  JSON.stringify = (...args) => {
    stringifyCalls++;
    return originalStringify(...args);
  };
  try {
    agent.consume(frames[0]);
    assert.equal(agent.state.routeChanges, 1);
    assert.equal(agent.state.publishes, 1);

    // Bounds-only change must not trigger routeChange or publish
    now += 500;
    agent.consume(frames[1]);
    assert.equal(agent.state.routeChanges, 1);
    assert.equal(agent.state.publishes, 1);
    assert.equal(agent.peer.latest.tabs[0].bounds.left, 50);

    // blockedTabs change triggers routeChange + publish
    now += 500;
    agent.consume(frames[2]);
    assert.equal(agent.state.routeChanges, 2);
    assert.equal(agent.state.publishes, 2);

    // targetId change triggers routeChange + publish
    now += 500;
    agent.consume(frames[3]);
    assert.equal(agent.state.routeChanges, 3);
    assert.equal(agent.state.publishes, 3);

    // frame documentId change triggers routeChange + publish
    now += 500;
    agent.consume(frames[4]);
    assert.equal(agent.state.routeChanges, 4);
    assert.equal(agent.state.publishes, 4);

    assert.equal(stringifyCalls, 0, 'createPeerConsumer must not call JSON.stringify on snapshot ingestion');
  } finally {
    JSON.stringify = originalStringify;
  }
});

test('agent rejects non-object frames cleanly without destroying socket and hasSameRouteState handles null frames safely', () => {
  let now = 5000;
  const agent = createAgentPeerHarness(() => now);
  const validTop = {frameId: 0, parentFrameId: -1, documentId: 'doc-top', processId: 101, lifecycle: 'active'};
  const validChild = {frameId: 2, parentFrameId: 0, documentId: 'doc-child', processId: 102, lifecycle: 'active'};

  const makeSnap = (seq, frames) => ({
    version: 1,
    instance: 'inst-1',
    seq,
    blockedTabs: [],
    tabs: [
      {
        tabId: 1,
        windowId: 1,
        targetId: 't-1',
        audible: true,
        active: true,
        bounds: {left: 0, top: 0, width: 1000, height: 700, state: 'normal'},
        frames,
      },
    ],
  });

  // Establish a valid 2-frame snapshot first
  const validSnap = makeSnap(1, [validChild, validTop]);
  agent.sendJson(validSnap);
  assert.equal(agent.peer.snapshotValid, true);
  assert.equal(agent.state.destroyed, false);

  // Same-length frames containing null must be rejected fail-closed without throwing or destroying the socket
  now += 200;
  const nullFrameSnap = makeSnap(2, [null, validTop]);
  agent.sendJson(nullFrameSnap);
  assert.equal(agent.state.destroyed, false, 'malformed null frame must not destroy peer socket');
  assert.equal(agent.peer.snapshotValid, false, 'malformed null frame must invalidate peer snapshot');
  assert.equal(agent.peer.latest, null);

  // Non-object primitive or array frame entries must also fail closed without destroying the socket
  now += 200;
  agent.sendJson(makeSnap(3, [[], validTop]));
  assert.equal(agent.state.destroyed, false);
  assert.equal(agent.peer.snapshotValid, false);

  // Subsequent valid snapshot recovers cleanly on the same peer socket
  now += 200;
  agent.sendJson(makeSnap(4, [validChild, validTop]));
  assert.equal(agent.state.destroyed, false);
  assert.equal(agent.peer.snapshotValid, true);

  // Direct hasSameRouteState calls with same-length null frames must never throw
  const nullFrameSnapA = makeSnap(10, [null, validTop]);
  const nullFrameSnapB = makeSnap(11, [null, validTop]);
  const undefinedFrameSnap = makeSnap(12, [undefined, validTop]);
  assert.equal(hasSameRouteState(nullFrameSnapA, nullFrameSnapB), true);
  assert.equal(hasSameRouteState(validSnap, nullFrameSnapA), false);
  assert.equal(hasSameRouteState(nullFrameSnapA, validSnap), false);
  assert.equal(hasSameRouteState(nullFrameSnapA, undefinedFrameSnap), false);
});

test('worker bounds digest distinguishes undefined, null, and 0 so bounds transitions are not skipped', async () => {
  const worker = createWorkerHarness(1);
  worker.windows.set(1, {id: 1, left: undefined, top: 0, width: 1280, height: 720, state: 'normal'});
  const agent = createAgentPeerHarness(worker.clock.now);
  worker.onSend(raw => agent.sendRaw(raw));

  await worker.connectAndInitialSync();
  assert.equal(agent.peer.latest.tabs[0].bounds.left, undefined);

  // undefined -> null must emit a new snapshot
  const sentAfterInit = worker.sentMessages.length;
  const nullLeftWin = {id: 1, left: null, top: 0, width: 1280, height: 720, state: 'normal'};
  worker.windows.set(1, nullLeftWin);
  for (const fn of worker.listeners.onBoundsChanged) fn(nullLeftWin);
  await worker.clock.advance(250);
  assert.equal(worker.sentMessages.length, sentAfterInit + 1, 'undefined -> null bounds change must not be skipped');
  assert.equal(agent.peer.latest.tabs[0].bounds.left, null);

  // null -> 0 must emit a new snapshot
  const sentAfterNull = worker.sentMessages.length;
  const zeroLeftWin = {id: 1, left: 0, top: 0, width: 1280, height: 720, state: 'normal'};
  worker.windows.set(1, zeroLeftWin);
  for (const fn of worker.listeners.onBoundsChanged) fn(zeroLeftWin);
  await worker.clock.advance(250);
  assert.equal(worker.sentMessages.length, sentAfterNull + 1, 'null -> 0 bounds change must not be skipped');
  assert.equal(agent.peer.latest.tabs[0].bounds.left, 0);

  // Identical 0 -> 0 bounds must still be deduplicated
  const sentAfterZero = worker.sentMessages.length;
  for (const fn of worker.listeners.onBoundsChanged) fn({...zeroLeftWin});
  await worker.clock.advance(250);
  assert.equal(worker.sentMessages.length, sentAfterZero, 'identical bounds must still be deduplicated');
});

test('backend heartbeat frames refresh 500 ms lease and validatedQpcNs with zero publish calls, and missing heartbeats expire after 500 ms', () => {
  assert.equal(NATIVE_LEASE_MS, 500);
  let now = 10_000;
  let publishCalls = 0;
  let currentRecordsCalls = 0;
  let buildBindingKeyCalls = 0;
  const invalidations = [];
  let invalidatedEvents = 0;
  const responses = [];

  const bindLinks = [
    {
      controller: '0123456789abcdef0123456789abcdef',
      waos: 'fedcba9876543210fedcba9876543210',
      queue: '4096',
      mapping: '8192',
      control: '12288',
      sourcePid: 2002,
      hostPid: 1001,
      sourceStarted: '133800000000000000',
    },
  ];

  const onPublish = () => {
    publishCalls++;
    currentRecordsCalls++;
    buildBindingKeyCalls++;
  };

  const consumer = createBackendConsumer({
    now: () => now,
    onPublish,
    onInvalidate: opts => invalidations.push(opts),
    onInvalidatedEvent: () => {
      invalidatedEvents++;
    },
    onResponse: r => responses.push(r),
  });

  // Initial bind response arrives as a seq response and establishes lastNative.
  consumer.consume(
    Buffer.from(
      JSON.stringify({seq: 1, ok: true, wallMs: 3.2, reason: '', links: bindLinks, validatedQpcNs: '1000000000'}) + '\n',
    ),
  );
  assert.equal(responses.length, 1);
  consumer.setBound(responses[0]);
  assert.equal(consumer.isLeaseFresh(), true);
  assert.equal(consumer.getNative().validatedQpcNs, '1000000000');
  assert.deepEqual(consumer.getNative().links, bindLinks);

  // 20 steady 4 Hz (250 ms) compact heartbeat frames (5 seconds total) must keep the
  // 500 ms lease fresh and advance validatedQpcNs with zero publish/currentRecords/buildBindingKey calls.
  for (let tick = 1; tick <= 20; tick++) {
    now += 250;
    const qpc = String(1_000_000_000 + tick * 250_000_000);
    // Split one frame across two TCP chunks to verify line framing.
    const frame = JSON.stringify({event: 'heartbeat', validatedQpcNs: qpc}) + '\n';
    if (tick === 5) {
      consumer.consume(Buffer.from(frame.slice(0, 17)));
      consumer.consume(Buffer.from(frame.slice(17)));
    } else {
      consumer.consume(Buffer.from(frame));
    }
    assert.equal(consumer.checkLease(), true, `lease must stay fresh at 4 Hz tick ${tick}`);
    assert.equal(consumer.isLeaseFresh(), true);
    assert.equal(consumer.getLastNativeAt(), now);
    assert.equal(consumer.getNative().validatedQpcNs, qpc);
    assert.deepEqual(consumer.getNative().links, bindLinks, 'heartbeat must preserve bound links');
  }
  assert.equal(publishCalls, 0, 'heartbeat frames must never call publish()');
  assert.equal(currentRecordsCalls, 0, 'heartbeat frames must never call currentRecords()');
  assert.equal(buildBindingKeyCalls, 0, 'heartbeat frames must never call buildBindingKey()');
  assert.equal(invalidations.length, 0);

  // Missing heartbeats: still valid at exactly 500 ms, expires at 501 ms.
  now += 500;
  assert.equal(consumer.isLeaseFresh(), true);
  assert.equal(consumer.checkLease(), true);
  assert.equal(invalidations.length, 0);

  now += 1;
  assert.equal(consumer.isLeaseFresh(), false);
  assert.equal(consumer.checkLease(), false);
  assert.equal(consumer.getNative(), null);
  assert.equal(invalidations.length, 1);
  assert.deepEqual(invalidations[0], {fromBackend: false});

  // A stray heartbeat after lease expiry must NOT revive cleared native state or call publish().
  now += 50;
  consumer.consume(Buffer.from(JSON.stringify({event: 'heartbeat', validatedQpcNs: '9999999999'}) + '\n'));
  assert.equal(consumer.getNative(), null);
  assert.equal(consumer.isLeaseFresh(), false);
  assert.equal(publishCalls, 0);

  // Re-bind and verify immediate backend invalidation event.
  consumer.setBound({ok: true, links: bindLinks, validatedQpcNs: '10000000000'});
  assert.equal(consumer.isLeaseFresh(), true);
  now += 100;
  consumer.consume(
    Buffer.from(JSON.stringify({event: 'invalidated', validatedQpcNs: '10100000000', links: []}) + '\n'),
  );
  assert.equal(invalidatedEvents, 1);
  assert.equal(consumer.getNative(), null);
  assert.equal(invalidations.length, 2);
  assert.deepEqual(invalidations[1], {fromBackend: true});
  assert.equal(publishCalls, 0);
});
