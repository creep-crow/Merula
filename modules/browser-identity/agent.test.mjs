import {test} from 'node:test';
import assert from 'node:assert/strict';
import crypto from 'node:crypto';
import fs from 'node:fs';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import vm from 'node:vm';
import {createAgent, cdp} from './agent.mjs';
import {DIAGNOSTIC_BINDING_NAME} from './media-internals-cache.mjs';

function hex32(n) {
  return n.toString(16).toUpperCase().padStart(32, '0');
}

function sleep(ms) {
  return new Promise(r => setTimeout(r, ms));
}

async function waitFor(predicate, timeoutMs = 2000, stepMs = 10) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (predicate()) return;
    await sleep(stepMs);
  }
  assert.ok(predicate(), 'Timed out waiting for condition');
}

function createMockCdpEnvironment({initialTargets = [], browserPid = 4200} = {}) {
  const rpcCalls = [];
  let nextTargetNum = 1;
  let nextSessionNum = 1;
  const targets = new Map(initialTargets.map(t => [t.targetId, {...t}]));
  const pages = new Map();
  let activeSocket = null;
  let discoverEnabled = false;

  function ensureDiagPage(targetId) {
    let page = pages.get(targetId);
    if (!page) {
      const sent = [];
      const ctx = vm.createContext({
        window: null,
        media: {
          updateAudioComponent() {
            return 'forwarded';
          },
        },
        chrome: {
          send(cmd) {
            sent.push(cmd);
            if (cmd === 'getEverything' && page.onGetEverything) {
              page.onGetEverything(ctx);
            }
          },
        },
      });
      ctx.window = ctx;
      page = {
        targetId,
        ctx,
        sent,
        sessionId: null,
        executionContextId: 1,
        onGetEverything: null,
      };
      pages.set(targetId, page);
    }
    return page;
  }

  class MockWebSocket {
    static OPEN = 1;
    static CLOSED = 3;

    constructor(url) {
      this.url = url;
      this.readyState = 0;
      this.onopen = null;
      this.onmessage = null;
      this.onclose = null;
      this.onerror = null;
      activeSocket = this;
      queueMicrotask(() => {
        if (this.readyState === MockWebSocket.CLOSED) return;
        this.readyState = MockWebSocket.OPEN;
        this.onopen?.();
      });
    }

    emitEvent(method, params = {}, sessionId) {
      if (this.readyState !== MockWebSocket.OPEN) return;
      const frame = sessionId ? {method, params, sessionId} : {method, params};
      this.onmessage?.({data: JSON.stringify(frame)});
    }

    send(raw) {
      const msg = JSON.parse(raw);
      rpcCalls.push({
        method: msg.method,
        params: msg.params || {},
        sessionId: msg.sessionId,
        at: Date.now(),
      });
      queueMicrotask(() => {
        if (this.readyState !== MockWebSocket.OPEN) return;
        try {
          const result = handleRpc(this, msg);
          this.onmessage?.({data: JSON.stringify({id: msg.id, result})});
        } catch (err) {
          this.onmessage?.({
            data: JSON.stringify({id: msg.id, error: {message: String(err)}}),
          });
        }
      });
    }

    close() {
      if (this.readyState === MockWebSocket.CLOSED) return;
      this.readyState = MockWebSocket.CLOSED;
      this.onclose?.();
    }
  }

  function handleRpc(socket, msg) {
    const {method, params = {}, sessionId} = msg;
    if (method === 'SystemInfo.getProcessInfo') {
      return {processInfo: [{type: 'browser', id: browserPid}]};
    }
    if (method === 'Target.getTargets') {
      return {targetInfos: [...targets.values()]};
    }
    if (method === 'Target.setDiscoverTargets') {
      discoverEnabled = !!params.discover;
      return {};
    }
    if (method === 'Target.createTarget') {
      const targetId = `diag-${nextTargetNum++}`;
      const info = {targetId, url: params.url || 'edge://media-internals', type: 'page'};
      targets.set(targetId, info);
      ensureDiagPage(targetId);
      if (discoverEnabled) {
        queueMicrotask(() => socket.emitEvent('Target.targetCreated', {targetInfo: info}));
      }
      return {targetId};
    }
    if (method === 'Target.closeTarget') {
      targets.delete(params.targetId);
      pages.delete(params.targetId);
      return {success: true};
    }
    if (method === 'Target.attachToTarget') {
      const page = ensureDiagPage(params.targetId);
      const newSessionId = `session-${nextSessionNum++}`;
      page.sessionId = newSessionId;
      return {sessionId: newSessionId};
    }
    if (method === 'Runtime.enable') {
      return {};
    }
    if (method === 'Runtime.addBinding') {
      const page = [...pages.values()].find(p => p.sessionId === sessionId);
      if (!page) throw Error('Session not found');
      const bindingName = params.name;
      page.ctx[bindingName] = payload => {
        socket.emitEvent(
          'Runtime.bindingCalled',
          {
            name: bindingName,
            payload: String(payload),
            executionContextId: page.executionContextId,
          },
          sessionId,
        );
      };
      return {};
    }
    if (method === 'Runtime.evaluate') {
      const page = [...pages.values()].find(p => p.sessionId === sessionId);
      if (!page) throw Error('Session not found');
      const value = vm.runInContext(params.expression, page.ctx);
      return {result: {value}};
    }
    throw Error('Unsupported mock CDP method: ' + method);
  }

  return {
    MockWebSocket,
    rpcCalls,
    targets,
    pages,
    fetchImpl: async () => ({
      json: async () => ({webSocketDebuggerUrl: 'ws://127.0.0.1:9229/devtools/browser/mock'}),
    }),
    getSocket: () => activeSocket,
    getDiscoverEnabled: () => discoverEnabled,
    getDiagPage(diagId) {
      return pages.get(diagId);
    },
    emitTargetCreated(targetInfo) {
      targets.set(targetInfo.targetId, targetInfo);
      activeSocket?.emitEvent('Target.targetCreated', {targetInfo});
    },
    emitTargetDestroyed(targetId) {
      targets.delete(targetId);
      activeSocket?.emitEvent('Target.targetDestroyed', {targetId});
    },
    emitExecutionContextDestroyed(diagId) {
      const page = pages.get(diagId);
      assert.ok(page, 'Diagnostic page must exist');
      const oldContextId = page.executionContextId;
      // Simulate page reload wiping JS globals and creating a new execution context
      vm.runInContext(
        `delete window.__nspIdentityCache; delete window[${JSON.stringify(DIAGNOSTIC_BINDING_NAME)}];`,
        page.ctx,
      );
      page.executionContextId++;
      activeSocket?.emitEvent(
        'Runtime.executionContextDestroyed',
        {executionContextId: oldContextId},
        page.sessionId,
      );
    },
    countCalls(method, sinceIndex = 0) {
      return rpcCalls.slice(sinceIndex).filter(c => c.method === method).length;
    },
  };
}

function sendMaskedTextFrame(socket, text) {
  const payload = Buffer.from(text, 'utf8');
  const mask = crypto.randomBytes(4);
  const masked = Buffer.alloc(payload.length);
  for (let i = 0; i < payload.length; i++) masked[i] = payload[i] ^ mask[i % 4];
  let header;
  if (payload.length < 126) {
    header = Buffer.from([0x81, 0x80 | payload.length]);
  } else {
    header = Buffer.from([0x81, 0x80 | 126, payload.length >> 8, payload.length & 255]);
  }
  socket.write(Buffer.concat([header, mask, masked]));
}

async function connectExtensionPeer(port, extensionId) {
  const socket = net.connect(port, '127.0.0.1');
  await new Promise((resolve, reject) => {
    socket.once('connect', resolve);
    socket.once('error', reject);
  });
  const key = crypto.randomBytes(16).toString('base64');
  socket.write(
    [
      'GET /identity HTTP/1.1',
      `Host: 127.0.0.1:${port}`,
      'Upgrade: websocket',
      'Connection: Upgrade',
      `Origin: chrome-extension://${extensionId}`,
      `Sec-WebSocket-Key: ${key}`,
      'Sec-WebSocket-Version: 13',
      '',
      '',
    ].join('\r\n'),
  );
  await new Promise((resolve, reject) => {
    let buf = '';
    const onData = chunk => {
      buf += chunk.toString('utf8');
      if (buf.includes('\r\n\r\n')) {
        socket.off('data', onData);
        if (!buf.startsWith('HTTP/1.1 101')) {
          reject(Error('WebSocket upgrade rejected: ' + buf));
        } else {
          resolve();
        }
      }
    };
    socket.on('data', onData);
    socket.once('error', reject);
  });
  let seq = 0;
  return {
    socket,
    send(payload) {
      sendMaskedTextFrame(
        socket,
        JSON.stringify({version: 1, instance: 'ext-inst-1', seq: ++seq, ...payload}),
      );
    },
    close() {
      socket.destroy();
    },
  };
}

function createMockBackend({browserPid = 4200, clientPid = 4300, hostPid = 9001} = {}) {
  const requests = [];
  let qpc = 1000000n;
  let emitEvent = null;
  let activeLinks = [];
  return {
    requests,
    emitValidated() {
      if (!emitEvent || !activeLinks.length) return;
      qpc += 100000000n;
      emitEvent({
        event: 'validated',
        validatedQpcNs: qpc.toString(),
        links: activeLinks,
      });
    },
    emitInvalidated() {
      if (!emitEvent) return;
      qpc += 100000000n;
      activeLinks = [];
      emitEvent({
        event: 'invalidated',
        validatedQpcNs: qpc.toString(),
        links: [],
      });
    },
    ensureBackendImpl: async ctx => {
      emitEvent = ctx.emitEvent;
      return {
        sourceInfo: {browserPid, clientPid, browserStarted: '123456789'},
        async request(command) {
          requests.push(command);
          const parts = command.trim().split(/\s+/);
          const cmd = parts[0];
          const seq = Number(parts[1]);
          qpc += 100000000n;
          if (cmd === 'bind') {
            const pCount = Number(parts[2]);
            const lCount = Number(parts[3]);
            const physical = parts.slice(4, 4 + pCount);
            const logical = parts.slice(4 + pCount, 4 + pCount + lCount);
            activeLinks = logical.map((ctrl, idx) => ({
              controller: ctrl,
              waos: physical[idx % physical.length],
              queue: String(1000 + idx),
              mapping: String(2000 + idx),
              control: String(3000 + idx),
              sourcePid: clientPid,
              hostPid,
              sourceStarted: '987654321',
            }));
            return {
              seq,
              ok: true,
              wallMs: 1.5,
              links: activeLinks,
              validatedQpcNs: qpc.toString(),
            };
          }
          if (cmd === 'clear') {
            activeLinks = [];
            return {seq, ok: true, links: [], validatedQpcNs: qpc.toString()};
          }
          return {seq, ok: true, validatedQpcNs: qpc.toString()};
        },
        stop() {
          activeLinks = [];
          emitEvent = null;
        },
      };
    },
  };
}

function makeTab(tabId, targetId, processId, documentId = `doc-${tabId}`) {
  return {
    tabId,
    windowId: 1,
    targetId,
    audible: true,
    active: true,
    bounds: {left: 0, top: 0, width: 1280, height: 720, state: 'normal'},
    frames: [
      {
        frameId: 0,
        parentFrameId: -1,
        documentId,
        processId,
        lifecycle: 'active',
      },
    ],
  };
}

test('cdp() dispatches notification events by method and optional sessionId alongside RPCs', async () => {
  const mock = createMockCdpEnvironment();
  const client = await cdp('ws://127.0.0.1:9229/devtools/browser/mock', {
    WebSocketImpl: mock.MockWebSocket,
    openTimeoutMs: 2000,
  });
  const browserEvents = [];
  const sessionAEvents = [];
  const sessionBEvents = [];
  const offBrowser = client.on('Target.targetCreated', p => browserEvents.push(p));
  const offA = client.on('Runtime.bindingCalled', p => sessionAEvents.push(p), 'sess-a');
  const offB = client.on('Runtime.bindingCalled', p => sessionBEvents.push(p), 'sess-b');

  const info = await client.call('SystemInfo.getProcessInfo');
  assert.equal(info.processInfo[0].id, 4200);

  mock.getSocket().emitEvent('Target.targetCreated', {targetInfo: {targetId: 't1'}});
  mock.getSocket().emitEvent('Runtime.bindingCalled', {name: 'push', payload: 'A'}, 'sess-a');
  mock.getSocket().emitEvent('Runtime.bindingCalled', {name: 'push', payload: 'B'}, 'sess-b');

  assert.equal(browserEvents.length, 1);
  assert.equal(browserEvents[0].targetInfo.targetId, 't1');
  assert.equal(sessionAEvents.length, 1);
  assert.equal(sessionAEvents[0].payload, 'A');
  assert.equal(sessionBEvents.length, 1);
  assert.equal(sessionBEvents[0].payload, 'B');

  offBrowser();
  offA();
  offB();
  client.ws.close();
});

test('zero Target.getTargets and Runtime.evaluate during 2s steady bound window while reacting immediately to CDP pushes', async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'merula-agent-bound-'));
  const extensionId = 'abcdefghijklmnopabcdefghijklmnop';
  const mockCdp = createMockCdpEnvironment({
    initialTargets: [{targetId: 'tab-1', url: 'https://example.com', type: 'page'}],
  });
  const mockBackend = createMockBackend();
  const agent = createAgent({
    cfg: {
      enabled: true,
      devtoolsUrl: 'http://127.0.0.1:9229',
      identityFile: path.join(dir, 'identities.bin'),
      metadataPort: 0,
      extensionId,
    },
    endpoint: 'endpoint-1',
    hostPid: 9001,
    ownerPid: process.pid,
    out: dir,
    WebSocketImpl: mockCdp.MockWebSocket,
    fetchImpl: mockCdp.fetchImpl,
    ensureBackendImpl: mockBackend.ensureBackendImpl,
    watchdogMs: 5000,
    heartbeatMs: 1000,
    leaseMs: 500,
    leaseCheckMs: 100,
    hookReadyPollMs: 5,
  });

  let peer;
  let nativeTimer;
  let extHeartbeatTimer;
  try {
    await agent.start();
    await waitFor(() => agent.getState().lastStatus === 'awaiting-extension');
    assert.equal(mockCdp.getDiscoverEnabled(), true);
    assert.equal(mockCdp.countCalls('Target.getTargets'), 1);

    // Connect extension and report tab-1 + tab-2 (tab-2 not yet created in CDP)
    peer = await connectExtensionPeer(agent.getPort(), extensionId);
    const ctrl1 = hex32(1);
    const waos1 = hex32(2);
    const tab1 = makeTab(101, 'tab-1', 5001, 'doc-1');
    peer.send({reason: 'connected', blockedTabs: [], tabs: [tab1]});

    // Push audio stream via diagnostic page Runtime.bindingCalled
    const diagPage = mockCdp.getDiagPage(agent.getState().diagId);
    diagPage.ctx.media.updateAudioComponent({
      component_type: 1,
      owner_id: 1,
      component_id: 1,
      render_process_id: 5001,
      status: 'started',
      audio_log: {'0': `controller_id=${ctrl1}`},
    });
    diagPage.ctx.media.updateAudioComponent({
      component_type: 2,
      owner_id: 1,
      component_id: 2,
      status: 'started',
      audio_log: {'0': `WAOS[id=${waos1}]`},
    });

    await waitFor(() => agent.getState().lastStatus === 'bound');
    assert.equal(agent.getState().bindCount, 1);

    // Snapshot RPC count after initial handshake and bind
    const rpcIndexAfterBind = mockCdp.rpcCalls.length;
    const ownersBeforeSteady = agent.metrics.ownersComputations;

    // Simulate 10 Hz native validated events and 1 Hz extension heartbeats for 2 seconds
    nativeTimer = setInterval(() => mockBackend.emitValidated(), 100);
    extHeartbeatTimer = setInterval(() => {
      peer.send({reason: 'heartbeat', blockedTabs: [], tabs: [tab1]});
    }, 1000);

    await sleep(2050);
    clearInterval(nativeTimer);
    clearInterval(extHeartbeatTimer);
    nativeTimer = null;
    extHeartbeatTimer = null;

    // Zero Target.getTargets and zero Runtime.evaluate during the 2s steady bound window
    assert.equal(mockCdp.countCalls('Target.getTargets', rpcIndexAfterBind), 0);
    assert.equal(mockCdp.countCalls('Runtime.evaluate', rpcIndexAfterBind), 0);
    assert.equal(agent.metrics.ownersComputations, ownersBeforeSteady);
    assert.equal(agent.getState().lastStatus, 'bound');

    // Immediate reaction to Target.targetCreated and Target.targetDestroyed
    mockCdp.emitTargetCreated({targetId: 'tab-2', url: 'https://example.org', type: 'page'});
    await waitFor(() => agent.getState().targetCount === 3);

    mockCdp.emitTargetDestroyed('tab-1');
    await waitFor(() => agent.getState().lastStatus === 'awaiting-unambiguous-stream');
    assert.ok(mockBackend.requests.some(r => r.startsWith('clear ')));
  } finally {
    if (nativeTimer) clearInterval(nativeTimer);
    if (extHeartbeatTimer) clearInterval(extHeartbeatTimer);
    peer?.close();
    await agent.stop();
    fs.rmSync(dir, {recursive: true, force: true});
  }
});

test('unbound steady state writes browser-identity.json at 1/s from heartbeat with zero CDP RPCs and memoized owners()', async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'merula-agent-idle-'));
  const extensionId = 'abcdefghijklmnopabcdefghijklmnop';
  const mockCdp = createMockCdpEnvironment({
    initialTargets: [{targetId: 'tab-1', url: 'https://example.com', type: 'page'}],
  });
  const statusWrites = [];
  const statusFile = path.join(dir, 'browser-identity.json');
  const agent = createAgent({
    cfg: {
      enabled: true,
      devtoolsUrl: 'http://127.0.0.1:9229',
      identityFile: path.join(dir, 'identities.bin'),
      metadataPort: 0,
      extensionId,
    },
    endpoint: 'endpoint-1',
    hostPid: 9001,
    ownerPid: process.pid,
    out: dir,
    WebSocketImpl: mockCdp.MockWebSocket,
    fetchImpl: mockCdp.fetchImpl,
    atomicWrite: async (file, data) => {
      if (path.resolve(file) === path.resolve(statusFile)) {
        statusWrites.push({at: Date.now(), state: JSON.parse(data).state});
      }
      await fs.promises.writeFile(file, data);
      return true;
    },
    flushWrites: async () => {},
    watchdogMs: 5000,
    heartbeatMs: 1000,
    hookReadyPollMs: 5,
  });

  try {
    await agent.start();
    await waitFor(() => agent.getState().lastStatus === 'awaiting-extension');

    const rpcIndexAfterHandshake = mockCdp.rpcCalls.length;
    const writesBeforeSteady = statusWrites.length;
    const ownersBeforeSteady = agent.metrics.ownersComputations;

    await sleep(2200);

    const steadyWrites = statusWrites.length - writesBeforeSteady;
    assert.equal(mockCdp.countCalls('Target.getTargets', rpcIndexAfterHandshake), 0);
    assert.equal(mockCdp.countCalls('Runtime.evaluate', rpcIndexAfterHandshake), 0);
    assert.equal(steadyWrites, 2, `Expected 2 heartbeat writes in 2.2s, got ${steadyWrites}`);
    assert.equal(
      agent.metrics.ownersComputations,
      ownersBeforeSteady,
      'owners() must not recompute during steady state',
    );
  } finally {
    await agent.stop();
    fs.rmSync(dir, {recursive: true, force: true});
  }
});

test('Runtime.executionContextDestroyed and Target.targetDestroyed on diagId trigger immediate reconnection and getEverything rehydration', async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'merula-agent-diag-recover-'));
  const extensionId = 'abcdefghijklmnopabcdefghijklmnop';
  const mockCdp = createMockCdpEnvironment({
    initialTargets: [{targetId: 'tab-1', url: 'https://example.com', type: 'page'}],
  });
  const mockBackend = createMockBackend();
  const agent = createAgent({
    cfg: {
      enabled: true,
      devtoolsUrl: 'http://127.0.0.1:9229',
      identityFile: path.join(dir, 'identities.bin'),
      metadataPort: 0,
      extensionId,
    },
    endpoint: 'endpoint-1',
    hostPid: 9001,
    ownerPid: process.pid,
    out: dir,
    WebSocketImpl: mockCdp.MockWebSocket,
    fetchImpl: mockCdp.fetchImpl,
    ensureBackendImpl: mockBackend.ensureBackendImpl,
    // Very long watchdog proves recovery is event-driven, not timer-driven
    watchdogMs: 60000,
    heartbeatMs: 10000,
    bindRetryMs: 10,
    hookReadyPollMs: 5,
  });

  let peer;
  try {
    await agent.start();
    await waitFor(() => agent.getState().lastStatus === 'awaiting-extension');
    const firstDiagId = agent.getState().diagId;
    const firstDiagPage = mockCdp.getDiagPage(firstDiagId);
    assert.deepEqual(firstDiagPage.sent, ['getEverything']);

    peer = await connectExtensionPeer(agent.getPort(), extensionId);
    peer.send({reason: 'connected', blockedTabs: [], tabs: [makeTab(1, 'tab-1', 6001)]});

    const ctrl = hex32(0xa1);
    const waos = hex32(0xb2);
    const emitActiveAudio = ctx => {
      ctx.media.updateAudioComponent({
        component_type: 1,
        owner_id: 1,
        component_id: 1,
        render_process_id: 6001,
        status: 'started',
        audio_log: {'0': `controller_id=${ctrl}`},
      });
      ctx.media.updateAudioComponent({
        component_type: 2,
        owner_id: 1,
        component_id: 2,
        status: 'started',
        audio_log: {'0': `WAOS[id=${waos}]`},
      });
    };
    firstDiagPage.onGetEverything = emitActiveAudio;
    emitActiveAudio(firstDiagPage.ctx);
    await waitFor(() => agent.getState().lastStatus === 'bound');

    // 1. Simulate diagnostic page reload (Runtime.executionContextDestroyed)
    mockCdp.emitExecutionContextDestroyed(firstDiagId);
    await waitFor(() => firstDiagPage.sent.length === 2 && agent.getState().lastStatus === 'bound');
    assert.equal(agent.getState().diagId, firstDiagId);
    assert.equal(agent.metrics.watchdogChecks, 0);

    // 2. Simulate diagnostic tab closure (Target.targetDestroyed on diagId)
    mockCdp.emitTargetDestroyed(firstDiagId);
    await waitFor(
      () =>
        agent.getState().diagId &&
        agent.getState().diagId !== firstDiagId &&
        mockCdp.getDiagPage(agent.getState().diagId)?.sent.length === 1,
    );
    const secondDiagPage = mockCdp.getDiagPage(agent.getState().diagId);
    emitActiveAudio(secondDiagPage.ctx);
    await waitFor(() => agent.getState().lastStatus === 'bound');
    assert.equal(agent.metrics.watchdogChecks, 0);
  } finally {
    peer?.close();
    await agent.stop();
    fs.rmSync(dir, {recursive: true, force: true});
  }
});

test('preserves fail-closed rules: ambiguous renderers, retired controllers, 500ms lease expiry, and watchdog silent-reload recovery', async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'merula-agent-guardrails-'));
  const extensionId = 'abcdefghijklmnopabcdefghijklmnop';
  const mockCdp = createMockCdpEnvironment({
    initialTargets: [
      {targetId: 'tab-1', url: 'https://a.example', type: 'page'},
      {targetId: 'tab-2', url: 'https://b.example', type: 'page'},
    ],
  });
  const mockBackend = createMockBackend();
  const agent = createAgent({
    cfg: {
      enabled: true,
      devtoolsUrl: 'http://127.0.0.1:9229',
      identityFile: path.join(dir, 'identities.bin'),
      metadataPort: 0,
      extensionId,
    },
    endpoint: 'endpoint-1',
    hostPid: 9001,
    ownerPid: process.pid,
    out: dir,
    WebSocketImpl: mockCdp.MockWebSocket,
    fetchImpl: mockCdp.fetchImpl,
    ensureBackendImpl: mockBackend.ensureBackendImpl,
    watchdogMs: 60000,
    heartbeatMs: 10000,
    leaseMs: 120,
    leaseCheckMs: 30,
    bindRetryMs: 10,
    hookReadyPollMs: 5,
  });

  let peer;
  try {
    await agent.start();
    await waitFor(() => agent.getState().lastStatus === 'awaiting-extension');
    peer = await connectExtensionPeer(agent.getPort(), extensionId);

    const ctrl = hex32(0xc1);
    const waos = hex32(0xd2);
    const diagPage = mockCdp.getDiagPage(agent.getState().diagId);
    diagPage.ctx.media.updateAudioComponent({
      component_type: 1,
      owner_id: 1,
      component_id: 1,
      render_process_id: 7001,
      status: 'started',
      audio_log: {'0': `controller_id=${ctrl}`},
    });
    diagPage.ctx.media.updateAudioComponent({
      component_type: 2,
      owner_id: 1,
      component_id: 2,
      status: 'started',
      audio_log: {'0': `WAOS[id=${waos}]`},
    });

    // 1. Ambiguous multi-tab renderer (two tabs share renderer PID 7001) -> stays unbound
    peer.send({
      reason: 'connected',
      blockedTabs: [],
      tabs: [makeTab(1, 'tab-1', 7001, 'doc-1'), makeTab(2, 'tab-2', 7001, 'doc-2')],
    });
    await waitFor(() => agent.getState().lastStatus === 'awaiting-unambiguous-stream');
    assert.equal(agent.getState().bindCount, 0);

    // 2. Make tab-1 unambiguous -> binds
    peer.send({
      reason: 'updated',
      blockedTabs: [],
      tabs: [makeTab(1, 'tab-1', 7001, 'doc-1')],
    });
    await waitFor(() => agent.getState().lastStatus === 'bound');
    assert.equal(agent.getState().bindCount, 1);

    // 3. Lease expires without native validation -> re-triggers bind (fail-closed)
    await waitFor(() => agent.getState().bindCount >= 2, 1000);

    // 4. Retiring controller via invalidateTab blocks it across document replacement
    peer.send({invalidateTab: 1});
    await waitFor(() => agent.getState().lastStatus === 'awaiting-unambiguous-stream');
    peer.send({
      reason: 'committed',
      blockedTabs: [],
      tabs: [makeTab(1, 'tab-1', 7001, 'doc-1-replaced')],
    });
    await sleep(60);
    assert.equal(agent.getState().lastStatus, 'awaiting-unambiguous-stream');

    // 5. Watchdog recovers from silent diagnostic reload (cache missing without event)
    const sentBefore = diagPage.sent.length;
    vm.runInContext('delete window.__nspIdentityCache;', diagPage.ctx);
    await agent.watchdogCheck();
    await waitFor(() => diagPage.sent.length === sentBefore + 1);
  } finally {
    peer?.close();
    await agent.stop();
    fs.rmSync(dir, {recursive: true, force: true});
  }
});
