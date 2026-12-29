// Modified by the Merula project, 2026-12-28. See MODIFICATIONS.md.
// Local metadata bridge. Does not capture, buffer, route, or submit audio.
import fs from 'node:fs';
import path from 'node:path';
import http from 'node:http';
import net from 'node:net';
import crypto from 'node:crypto';
import {spawn, execFile} from 'node:child_process';
import {fileURLToPath} from 'node:url';
import {atomicAsync, flushAtomicWrites} from './atomic-file.mjs';
import {
  DIAGNOSTIC_BINDING_NAME,
  buildDiagnosticHookScript,
  buildDiagnosticPollScript,
  selectAudioRenderers,
  selectLogicalOwners,
  selectPhysicalStreams,
} from './media-internals-cache.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const sleep = ms => new Promise(r => setTimeout(r, ms));

export async function cdp(
  url,
  {WebSocketImpl = WebSocket, openTimeoutMs = 90000, onClose = null, onCall = null} = {},
) {
  const ws = new WebSocketImpl(url);
  await new Promise((ok, no) => {
    const timer = setTimeout(() => {
      try {
        ws.close();
      } catch {}
      no(Error('Browser connection approval timeout'));
    }, openTimeoutMs);
    ws.onopen = () => {
      clearTimeout(timer);
      ok();
    };
    ws.onerror = e => {
      clearTimeout(timer);
      no(e);
    };
  });
  let id = 0;
  const requests = new Map();
  const listeners = new Set();
  const openState = WebSocketImpl.OPEN ?? 1;
  ws.onmessage = e => {
    let m;
    try {
      m = JSON.parse(e.data);
    } catch {
      return;
    }
    if (m.id !== undefined && m.id !== null) {
      if (requests.has(m.id)) {
        const p = requests.get(m.id);
        requests.delete(m.id);
        m.error ? p.reject(Error(JSON.stringify(m.error))) : p.resolve(m.result);
      }
      return;
    }
    if (m.method) {
      for (const listener of [...listeners]) {
        if (
          listener.method === m.method &&
          (listener.sessionId === undefined || listener.sessionId === m.sessionId)
        ) {
          try {
            listener.handler(m.params || {}, m);
          } catch (err) {
            console.error('Merula CDP event handler error', m.method, String(err));
          }
        }
      }
    }
  };
  ws.onclose = () => {
    for (const p of requests.values()) {
      p.reject(Error('DevTools socket closed'));
    }
    requests.clear();
    if (onClose) onClose();
  };
  return {
    ws,
    on(method, handler, sessionId) {
      const entry = {method, handler, sessionId};
      listeners.add(entry);
      return () => {
        listeners.delete(entry);
      };
    },
    call(method, params = {}, sessionId, timeoutMs = 5000) {
      if (ws.readyState !== openState) {
        return Promise.reject(Error('DevTools socket not open: ' + method));
      }
      if (onCall) onCall(method, params, sessionId);
      return new Promise((resolve, reject) => {
        const i = ++id;
        requests.set(i, {resolve, reject});
        ws.send(JSON.stringify({id: i, method, params, ...(sessionId ? {sessionId} : {})}));
        setTimeout(() => {
          if (requests.delete(i)) reject(Error('DevTools timeout ' + method));
        }, timeoutMs).unref();
      });
    },
  };
}

function exec(file, args) {
  return new Promise((resolve, reject) =>
    execFile(file, args, {windowsHide: true, timeout: 10000}, (e, out) =>
      e ? reject(e) : resolve(out),
    ),
  );
}

function frame(socket, opcode, payload = Buffer.alloc(0)) {
  const h =
    payload.length < 126
      ? Buffer.from([0x80 | opcode, payload.length])
      : Buffer.from([0x80 | opcode, 126, payload.length >> 8, payload.length & 255]);
  socket.write(Buffer.concat([h, payload]));
}

export function createAgent(options) {
  const {
    cfg,
    endpoint,
    hostPid,
    ownerPid,
    out,
    WebSocketImpl = WebSocket,
    fetchImpl = fetch,
    atomicWrite = atomicAsync,
    flushWrites = flushAtomicWrites,
    ensureBackendImpl = null,
    watchdogMs = 5000,
    heartbeatMs = 1000,
    leaseCheckMs = 100,
    leaseMs = cfg.leaseMs || 500,
    bindRetryMs = 250,
    errorRetryMs = 1000,
    backendRetryMs = 3000,
    hookReadyPolls = 40,
    hookReadyPollMs = 50,
    cdpOpenTimeoutMs = 90000,
    now = () => Date.now(),
  } = options;

  let base = cfg.devtoolsUrl || 'http://127.0.0.1:9229';
  const endpointUrl = new URL(base);
  if (
    endpointUrl.protocol !== 'http:' ||
    !['127.0.0.1', 'localhost'].includes(endpointUrl.hostname)
  ) {
    throw Error('DevTools must be local');
  }
  fs.mkdirSync(out, {recursive: true});
  fs.mkdirSync(path.dirname(cfg.identityFile), {recursive: true});
  const statusFile = path.join(out, 'browser-identity.json');
  const targetFile = cfg.identityFile + '.target.json';
  const openState = WebSocketImpl.OPEN ?? 1;

  let running = true;
  let browser = null;
  let diag = null;
  let diagId = null;
  let diagContextId = null;
  let lastCacheVersion = -1;
  let sourceInfo = null;
  let backend = null;
  let backendPeer = null;
  let backendReady = false;
  let backendController = null;
  let lastNative = null;
  let lastNativeAt = 0;
  let lastSignature = '';
  let lastPublishedBuffer = null;
  let dirty = true;
  let nextBackendTry = 0;
  let nextBindTry = 0;
  let inFlight = false;
  let reconcileQueued = false;
  let reconcilePending = false;
  let retryTimer = null;
  let sequence = 0;
  let generation = 0;
  let targetVersion = 0;
  let nextPeerId = 1;
  let cachedOwnersKey = null;
  let cachedOwnersMap = new Map();

  const peers = new Set();
  const pending = new Map();
  const identities = new Map();
  const retiredControllers = new Map();
  let lastStatus = 'starting';
  let lastError = null;
  let bindCount = 0;
  let invalidations = 0;
  let watchdogTimer = null;
  let leaseTimer = null;
  let heartbeatTimer = null;
  let started = false;

  const metrics = {
    ownersComputations: 0,
    statusWrites: 0,
    publishCalls: 0,
    bufferAllocs: 0,
    reconciles: 0,
    watchdogChecks: 0,
    cdpCalls: 0,
  };

  function owners() {
    if (!browser?.targetIds) {
      if (cachedOwnersKey !== 'none') {
        cachedOwnersKey = 'none';
        cachedOwnersMap = new Map();
      }
      return cachedOwnersMap;
    }
    const tNow = now();
    let key = String(targetVersion);
    for (const peer of peers) {
      const fresh = !!(peer.latest && tNow - peer.seen <= 3000);
      key += '|' + peer.id + ':' + peer.routeVersion + ':' + (fresh ? '1' : '0');
    }
    if (key === cachedOwnersKey) return cachedOwnersMap;
    metrics.ownersComputations++;
    const map = new Map();
    for (const peer of peers) {
      if (!peer.latest || tNow - peer.seen > 3000) continue;
      const blocked = new Set(peer.latest.blockedTabs || []);
      for (const t of peer.latest.tabs || []) {
        if (blocked.has(t.tabId) || !browser.targetIds.has(t.targetId)) continue;
        const top = t.frames?.find(f => f.frameId === 0 && f.lifecycle === 'active');
        if (!top?.documentId) continue;
        for (const f of t.frames) {
          if (f.processId < 0 || f.lifecycle !== 'active') continue;
          const owner = {
            instance: peer.instance,
            tabId: t.tabId,
            windowId: t.windowId,
            documentId: top.documentId,
            bounds: t.bounds,
          };
          const entryKey = peer.instance + ':' + t.tabId;
          const entries = map.get(f.processId) || new Map();
          entries.set(entryKey, owner);
          map.set(f.processId, entries);
        }
      }
    }
    cachedOwnersKey = key;
    cachedOwnersMap = map;
    return map;
  }

  function logicalOwners(ownersMap = owners()) {
    return selectLogicalOwners(browser?.components, ownersMap, retiredControllers);
  }

  function diagnosticSummary(ownersMap = owners()) {
    return {
      extensionPeers: peers.size,
      reportedTabs: [...peers].reduce((n, p) => n + (p.latest?.tabs?.length || 0), 0),
      targets: browser?.targetIds?.size || 0,
      components: browser?.components?.length || 0,
      ownerRenderers: [...ownersMap.keys()],
      audioRenderers: selectAudioRenderers(browser?.components),
    };
  }

  function currentRecords(owned) {
    if (!lastNative || !sourceInfo || now() - lastNativeAt > leaseMs) return [];
    const resolvedOwned = owned ?? logicalOwners();
    const records = [];
    for (const link of lastNative.links || []) {
      const owner = resolvedOwned.get(link.controller);
      if (!owner) continue;
      const key = [
        owner.instance,
        sourceInfo.browserPid,
        sourceInfo.browserStarted,
        owner.tabId,
        owner.documentId,
        link.controller,
        link.queue,
        link.mapping,
        link.control,
      ].join(':');
      let identity = identities.get(key);
      if (!identity) {
        const h = crypto
          .createHash('sha256')
          .update(
            [
              owner.instance,
              sourceInfo.browserPid,
              sourceInfo.browserStarted,
              owner.tabId,
              owner.documentId,
            ].join(':'),
          )
          .digest();
        identity = {
          keyHi: h.readBigUInt64LE(0),
          keyLo: h.readBigUInt64LE(8),
          generation: ++generation,
        };
        identities.set(key, identity);
        if (identities.size > 4096) identities.delete(identities.keys().next().value);
      }
      records.push({
        ...identity,
        hostPid: link.hostPid,
        sourcePid: link.sourcePid,
        sourceStarted: BigInt(link.sourceStarted),
        queue: BigInt(link.queue),
        mapping: BigInt(link.mapping),
        control: BigInt(link.control),
        validatedQpcNs: BigInt(lastNative.validatedQpcNs),
        browserPid: sourceInfo.browserPid,
        browserStarted: BigInt(sourceInfo.browserStarted),
        tabId: owner.tabId,
        windowId: owner.windowId,
        documentId: owner.documentId,
        controller: link.controller,
        bounds: owner.bounds,
      });
    }
    return records.slice(0, 128);
  }

  function status(state, error = null, extra) {
    lastStatus = state;
    lastError = error;
    metrics.statusWrites++;
    const ownersMap = owners();
    const owned = logicalOwners(ownersMap);
    const resolvedExtra = extra ?? {diagnostics: diagnosticSummary(ownersMap)};
    return atomicWrite(
      statusFile,
      JSON.stringify(
        {
          version: 1,
          state,
          error,
          at: new Date(now()).toISOString(),
          hostPid,
          ownerPid,
          browserPid: sourceInfo?.browserPid,
          sourcePid: sourceInfo?.clientPid,
          bindings: currentRecords(owned).map(r => ({
            ...r,
            sourceStarted: r.sourceStarted.toString(),
            browserStarted: r.browserStarted.toString(),
            validatedQpcNs: r.validatedQpcNs.toString(),
            queue: r.queue.toString(),
            mapping: r.mapping.toString(),
            control: r.control.toString(),
            keyHi: r.keyHi.toString(),
            keyLo: r.keyLo.toString(),
          })),
          bindCount,
          invalidations,
          devtoolsUrl: base,
          metadataPort: cfg.metadataPort || 8884,
          ...resolvedExtra,
        },
        null,
        2,
      ),
    ).catch(e => {
      console.error('Merula identity status error', String(e));
      return false;
    });
  }

  function setStatus(state, error = null, extra) {
    if (state === lastStatus && error === lastError) return;
    return status(state, error, extra);
  }

  function publish(owned) {
    metrics.publishCalls++;
    const records = currentRecords(owned);
    const qpc = BigInt(lastNative?.validatedQpcNs || 0);
    if (
      records.length === 0 &&
      lastPublishedBuffer &&
      lastPublishedBuffer.length === 32 &&
      lastPublishedBuffer.readBigUInt64LE(16) === qpc
    ) {
      return;
    }
    metrics.bufferAllocs++;
    const b = Buffer.alloc(32 + 96 * records.length);
    b.writeUInt32LE(0x3149424e, 0);
    b.writeUInt32LE(1, 4);
    b.writeUInt32LE(records.length, 8);
    b.writeUInt32LE(96, 12);
    b.writeBigUInt64LE(qpc, 16);
    records.forEach((r, i) => {
      const o = 32 + i * 96;
      b.writeUInt32LE(r.hostPid, o);
      b.writeUInt32LE(r.sourcePid, o + 4);
      for (const [off, v] of [
        [8, r.sourceStarted],
        [16, r.queue],
        [24, r.mapping],
        [32, r.control],
        [40, r.validatedQpcNs],
        [48, r.keyHi],
        [56, r.keyLo],
        [80, r.browserStarted],
      ]) {
        b.writeBigUInt64LE(v, o + off);
      }
      for (const [off, v] of [
        [64, r.browserPid],
        [68, r.tabId],
        [72, r.windowId],
        [76, r.generation],
      ]) {
        b.writeUInt32LE(v >>> 0, o + off);
      }
    });
    if (lastPublishedBuffer && b.equals(lastPublishedBuffer)) return;
    lastPublishedBuffer = b;
    atomicWrite(cfg.identityFile, b)
      .then(ok => {
        if (!ok && lastPublishedBuffer === b) lastPublishedBuffer = null;
      })
      .catch(e => {
        if (lastPublishedBuffer === b) lastPublishedBuffer = null;
        console.error('Merula identity publish error', String(e));
      });
  }

  function invalidate() {
    lastNative = null;
    lastNativeAt = 0;
    dirty = true;
    publish();
  }

  function clearRetry() {
    if (retryTimer !== null) {
      clearTimeout(retryTimer);
      retryTimer = null;
    }
  }

  function scheduleRetry(delayMs) {
    if (!running) return;
    clearRetry();
    retryTimer = setTimeout(() => {
      retryTimer = null;
      scheduleReconcile('retry');
    }, Math.max(1, delayMs));
    retryTimer.unref?.();
  }

  function scheduleReconcile() {
    if (!running || !started) return;
    if (inFlight) {
      reconcilePending = true;
      return;
    }
    if (reconcileQueued) return;
    reconcileQueued = true;
    queueMicrotask(() => {
      reconcileQueued = false;
      reconcile();
    });
  }

  function resetDiagnostic(clearDiagId = false) {
    if (diag?.cleanup) {
      try {
        diag.cleanup();
      } catch {}
    }
    diag = null;
    diagContextId = null;
    if (clearDiagId) diagId = null;
    if (browser) browser.components = [];
    lastCacheVersion = -1;
    invalidate();
  }

  function cleanupBrowser() {
    if (diag?.cleanup) {
      try {
        diag.cleanup();
      } catch {}
    }
    diag = null;
    diagId = null;
    diagContextId = null;
    lastCacheVersion = -1;
    if (browser) {
      for (const off of browser.unsubs || []) {
        try {
          off();
        } catch {}
      }
      try {
        browser.client.ws.close();
      } catch {}
      browser = null;
      targetVersion++;
    }
  }

  async function evaluate(client, expression) {
    const r = await client.call('Runtime.evaluate', {expression, returnByValue: true});
    if (r.exceptionDetails) throw Error(r.exceptionDetails.text);
    return r.result.value;
  }

  async function connectDiagnostic() {
    const c = browser.client;
    if (diag?.cleanup) {
      try {
        diag.cleanup();
      } catch {}
    }
    diag = null;
    diagContextId = null;
    let saved;
    try {
      saved = JSON.parse(fs.readFileSync(targetFile, 'utf8'));
    } catch {}
    let existing = null;
    for (const t of browser.targets.values()) {
      if (
        (t.targetId === diagId || t.targetId === saved?.targetId) &&
        t.url?.startsWith('edge://media-internals')
      ) {
        existing = t;
        break;
      }
    }
    if (existing) {
      diagId = existing.targetId;
    } else {
      const created = await c.call('Target.createTarget', {
        url: 'edge://media-internals',
        background: true,
      });
      diagId = created.targetId;
      if (!browser.targetIds.has(diagId)) {
        browser.targetIds.add(diagId);
        targetVersion++;
      }
      browser.targets.set(diagId, {targetId: diagId, url: 'edge://media-internals'});
    }
    await atomicWrite(targetFile, JSON.stringify({targetId: diagId}));
    const attached = await c.call('Target.attachToTarget', {targetId: diagId, flatten: true});
    const sessionId = attached.sessionId;
    const unsubs = [];
    const cleanup = () => {
      for (const off of unsubs) off();
      unsubs.length = 0;
    };
    const session = {
      ws: c.ws,
      sessionId,
      cleanup,
      call: (method, params = {}) => c.call(method, params, sessionId),
    };
    diag = session;
    unsubs.push(
      c.on(
        'Runtime.bindingCalled',
        params => {
          if (diag !== session || params.name !== DIAGNOSTIC_BINDING_NAME) return;
          if (params.executionContextId !== undefined) {
            diagContextId = params.executionContextId;
          }
          let snapshot;
          try {
            snapshot = JSON.parse(params.payload);
          } catch {
            return;
          }
          if (!snapshot || snapshot.unchanged || !Array.isArray(snapshot.components)) return;
          lastCacheVersion = snapshot.version;
          browser.components = snapshot.components;
          scheduleReconcile();
        },
        sessionId,
      ),
    );
    unsubs.push(
      c.on(
        'Runtime.executionContextCreated',
        params => {
          if (diag !== session) return;
          if (params.context?.auxData?.isDefault !== false && params.context?.id !== undefined) {
            diagContextId = params.context.id;
          }
        },
        sessionId,
      ),
    );
    await session.call('Runtime.enable');
    await session.call('Runtime.addBinding', {name: DIAGNOSTIC_BINDING_NAME});
    for (let i = 0; i < hookReadyPolls; i++) {
      if (await evaluate(session, '!!(window.media&&media.updateAudioComponent)')) break;
      await sleep(hookReadyPollMs);
    }
    lastCacheVersion = -1;
    dirty = true;
    await evaluate(session, buildDiagnosticHookScript());
    unsubs.push(
      c.on(
        'Runtime.executionContextDestroyed',
        params => {
          if (diag !== session) return;
          if (diagContextId !== null && params.executionContextId !== diagContextId) return;
          resetDiagnostic(false);
          setStatus('recovering-diagnostic-page');
          scheduleReconcile();
        },
        sessionId,
      ),
    );
  }

  async function connectBrowser() {
    let socketUrl;
    if (cfg.devtoolsActivePortFile) {
      const lines = fs
        .readFileSync(cfg.devtoolsActivePortFile, 'utf8')
        .trim()
        .split(/\r?\n/);
      const port = Number(lines[0]);
      if (
        !Number.isInteger(port) ||
        port < 1 ||
        port > 65535 ||
        !/^\/devtools\/browser\/[a-f0-9-]+$/i.test(lines[1] || '')
      ) {
        throw Error('Invalid Edge debugging port file');
      }
      base = 'http://127.0.0.1:' + port;
      socketUrl = 'ws://127.0.0.1:' + port + lines[1];
    } else {
      const response = await fetchImpl(base + '/json/version', {
        signal: AbortSignal.timeout(1500),
      });
      socketUrl = (await response.json()).webSocketDebuggerUrl;
    }
    setStatus('awaiting-browser-connection');
    const c = await cdp(socketUrl, {
      WebSocketImpl,
      openTimeoutMs: cdpOpenTimeoutMs,
      onCall: () => {
        metrics.cdpCalls++;
      },
      onClose: () => {
        if (browser?.client === c) {
          cleanupBrowser();
          invalidate();
          scheduleReconcile();
        }
      },
    });
    let info;
    try {
      info = await c.call('SystemInfo.getProcessInfo', {}, undefined, 60000);
    } catch (e) {
      c.ws.close();
      throw e;
    }
    const roots = info.processInfo.filter(p => p.type === 'browser');
    if (roots.length !== 1) {
      c.ws.close();
      throw Error('Cannot identify browser root');
    }
    const unsubs = [];
    browser = {
      client: c,
      pid: Number(roots[0].id),
      targetIds: new Set(),
      targets: new Map(),
      components: [],
      unsubs,
    };
    unsubs.push(
      c.on('Target.targetCreated', params => {
        const t = params.targetInfo;
        if (!t?.targetId || browser?.client !== c) return;
        const isNew = !browser.targetIds.has(t.targetId);
        browser.targetIds.add(t.targetId);
        browser.targets.set(t.targetId, t);
        if (isNew) {
          targetVersion++;
          scheduleReconcile();
        }
      }),
    );
    unsubs.push(
      c.on('Target.targetInfoChanged', params => {
        const t = params.targetInfo;
        if (!t?.targetId || browser?.client !== c) return;
        const isNew = !browser.targetIds.has(t.targetId);
        browser.targetIds.add(t.targetId);
        browser.targets.set(t.targetId, t);
        if (isNew) targetVersion++;
        if (
          diag &&
          t.targetId === diagId &&
          t.url &&
          !t.url.startsWith('edge://media-internals')
        ) {
          resetDiagnostic(true);
          setStatus('recovering-diagnostic-page');
          scheduleReconcile();
          return;
        }
        if (isNew) scheduleReconcile();
      }),
    );
    unsubs.push(
      c.on('Target.targetDestroyed', params => {
        const targetId = params.targetId;
        if (!targetId || browser?.client !== c) return;
        const removed = browser.targetIds.delete(targetId);
        browser.targets.delete(targetId);
        if (removed) targetVersion++;
        if (targetId === diagId) {
          resetDiagnostic(true);
          setStatus('recovering-diagnostic-page');
          scheduleReconcile();
          return;
        }
        if (removed) scheduleReconcile();
      }),
    );
    unsubs.push(
      c.on('Target.detachedFromTarget', params => {
        if (browser?.client !== c) return;
        if (diag && params.sessionId === diag.sessionId) {
          resetDiagnostic(false);
          setStatus('recovering-diagnostic-page');
          scheduleReconcile();
        }
      }),
    );

    const initialTargets = (await c.call('Target.getTargets')).targetInfos || [];
    for (const t of initialTargets) {
      if (!t?.targetId) continue;
      browser.targetIds.add(t.targetId);
      browser.targets.set(t.targetId, t);
    }
    targetVersion++;
    await c.call('Target.setDiscoverTargets', {discover: true});
    await connectDiagnostic();
  }

  function handleBackendEvent(r) {
    if (r.event === 'invalidated') {
      invalidations++;
      invalidate();
      scheduleReconcile();
    } else {
      lastNative = r;
      lastNativeAt = now();
      publish();
    }
  }

  async function stopBackend() {
    if (backendController) {
      try {
        await backendController.stop?.();
      } catch {}
      backendController = null;
    }
    if (backendPeer) {
      try {
        backendPeer.end('quit 0\n');
      } catch {}
      backendPeer.destroy();
      backendPeer = null;
    }
    backendReady = false;
    lastSignature = '';
    sourceInfo = null;
    for (const p of pending.values()) p.reject(Error('Backend stopped'));
    pending.clear();
    invalidate();
  }

  async function ensureBackend() {
    if (backendReady) return true;
    if (now() < nextBackendTry) return false;
    nextBackendTry = now() + backendRetryMs;
    if (ensureBackendImpl) {
      const injected = await ensureBackendImpl({
        browserPid: browser.pid,
        hostPid,
        emitEvent: handleBackendEvent,
        onClose: () => {
          backendReady = false;
          invalidate();
          scheduleReconcile();
        },
      });
      if (!injected) return false;
      sourceInfo = injected.sourceInfo;
      backendController = injected;
      backendReady = true;
      return true;
    }
    const raw = await exec('powershell.exe', [
      '-NoProfile',
      '-ExecutionPolicy',
      'Bypass',
      '-File',
      path.join(here, 'Inspect-Browser.ps1'),
      '-BrowserPid',
      String(browser.pid),
      '-HostPid',
      String(hostPid),
    ]);
    sourceInfo = JSON.parse(raw.trim().replace(/^\uFEFF/, ''));
    const readyFile = path.join(out, 'backend-ready.json');
    try {
      fs.unlinkSync(readyFile);
    } catch {}
    const log = fs.openSync(path.join(out, 'browser-backend.log'), 'a');
    backend = spawn(
      cfg.backendExe,
      [
        String(hostPid),
        String(sourceInfo.clientPid),
        sourceInfo.edgeBase,
        readyFile,
        endpoint,
        String(process.pid),
      ],
      {windowsHide: true, stdio: ['ignore', log, log]},
    );
    fs.closeSync(log);
    const ownedBackend = backend;
    backend.on('exit', code => {
      if (backend === ownedBackend && backendReady) stopBackend();
      status(code === 6 ? 'unsupported-browser' : 'backend-exited', String(code));
    });
    backend.on('error', e => status('backend-error', String(e)));
    let ready;
    for (let i = 0; i < 60; i++) {
      if (backend.exitCode !== null) throw Error('Backend exited ' + backend.exitCode);
      if (fs.existsSync(readyFile)) {
        ready = JSON.parse(fs.readFileSync(readyFile, 'utf8'));
        break;
      }
      await sleep(50);
    }
    if (!ready) throw Error('Backend startup timeout');
    backendPeer = net.connect(ready.port, '127.0.0.1');
    await new Promise((ok, no) => {
      backendPeer.once('connect', ok);
      backendPeer.once('error', no);
    });
    let wire = '';
    backendPeer.on('data', data => {
      wire += data.toString();
      let at;
      while ((at = wire.indexOf('\n')) >= 0) {
        const r = JSON.parse(wire.slice(0, at));
        wire = wire.slice(at + 1);
        if (r.event) {
          handleBackendEvent(r);
        } else if (pending.has(r.seq)) {
          const p = pending.get(r.seq);
          pending.delete(r.seq);
          p.resolve(r);
        }
      }
    });
    backendPeer.on('error', () => stopBackend());
    backendPeer.on('close', () => {
      backendReady = false;
      invalidate();
      scheduleReconcile();
    });
    backendReady = true;
    return true;
  }

  function request(command) {
    if (backendController) {
      const id = ++sequence;
      return backendController.request(command.replace('$SEQ', String(id)), id);
    }
    return new Promise((resolve, reject) => {
      const id = ++sequence;
      pending.set(id, {resolve, reject});
      backendPeer.write(command.replace('$SEQ', String(id)) + '\n');
      setTimeout(() => {
        if (pending.delete(id)) reject(Error('Native request timeout'));
      }, 5000).unref();
    });
  }

  async function reconcile() {
    if (inFlight || !running) {
      if (inFlight) reconcilePending = true;
      return;
    }
    inFlight = true;
    reconcilePending = false;
    metrics.reconciles++;
    try {
      if (!browser || browser.client.ws.readyState !== openState) {
        if (browser) {
          cleanupBrowser();
          await stopBackend();
        }
        await connectBrowser();
      }
      if (!diag) {
        await connectDiagnostic();
      }
      const owned = logicalOwners();
      if (!owned.size) {
        if (lastSignature && backendReady) await request('clear $SEQ');
        lastSignature = '';
        invalidate();
        setStatus(peers.size ? 'awaiting-unambiguous-stream' : 'awaiting-extension');
        return;
      }
      const physical = selectPhysicalStreams(browser.components);
      const logical = [...owned.keys()].sort();
      if (!physical.length) {
        setStatus('awaiting-physical-stream');
        return;
      }
      if (!(await ensureBackend())) {
        scheduleRetry(Math.max(1, nextBackendTry - now()));
        return;
      }
      const signature = physical.join(',') + '|' + logical.join(',');
      if (signature !== lastSignature || dirty || !lastNative) {
        const tNow = now();
        if (tNow < nextBindTry) {
          scheduleRetry(Math.max(1, nextBindTry - tNow));
          return;
        }
        nextBindTry = tNow + bindRetryMs;
        const r = await request(
          'bind $SEQ ' +
            physical.length +
            ' ' +
            logical.length +
            ' ' +
            [...physical, ...logical].join(' '),
        );
        bindCount++;
        dirty = false;
        if (r.ok) {
          lastSignature = signature;
          lastNative = r;
          lastNativeAt = now();
          publish(owned);
          status('bound', null, {lastBindMs: r.wallMs});
        } else {
          invalidate();
          setStatus('unbound', r.reason);
        }
      } else if (lastStatus !== 'bound' && lastNative) {
        setStatus('bound');
      }
    } catch (e) {
      invalidate();
      setStatus(browser ? 'identity-error' : 'awaiting-devtools', String(e));
      if (browser?.client.ws.readyState !== openState) {
        cleanupBrowser();
      } else if (String(e).includes('Runtime.') || String(e).includes('Session')) {
        resetDiagnostic(false);
      }
      nextBindTry = now() + errorRetryMs;
      scheduleRetry(errorRetryMs);
    } finally {
      inFlight = false;
      if (reconcilePending && running) {
        reconcilePending = false;
        scheduleReconcile();
      }
    }
  }

  async function watchdogCheck() {
    if (!running || inFlight) return;
    metrics.watchdogChecks++;
    if (!browser || browser.client.ws.readyState !== openState || !diag) {
      scheduleReconcile();
      return;
    }
    inFlight = true;
    try {
      const snapshot = await evaluate(diag, buildDiagnosticPollScript(lastCacheVersion));
      if (snapshot === null) {
        resetDiagnostic(false);
        setStatus('recovering-diagnostic-page');
        reconcilePending = true;
      } else if (!snapshot.unchanged) {
        lastCacheVersion = snapshot.version;
        browser.components = snapshot.components;
        reconcilePending = true;
      }
    } catch (e) {
      if (browser?.client.ws.readyState !== openState) {
        cleanupBrowser();
      } else if (String(e).includes('Runtime.') || String(e).includes('Session')) {
        resetDiagnostic(false);
      }
      reconcilePending = true;
    } finally {
      inFlight = false;
      if (reconcilePending && running) {
        reconcilePending = false;
        scheduleReconcile();
      }
    }
  }

  const server = http.createServer((req, res) => {
    res.writeHead(404);
    res.end();
  });
  server.on('upgrade', (req, socket, head) => {
    if (
      req.url !== '/identity' ||
      req.headers.origin !== 'chrome-extension://' + cfg.extensionId ||
      !req.headers['sec-websocket-key']
    ) {
      socket.destroy();
      return;
    }
    const accept = crypto
      .createHash('sha1')
      .update(req.headers['sec-websocket-key'] + '258EAFA5-E914-47DA-95CA-C5AB0DC85B11')
      .digest('base64');
    socket.write(
      'HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: ' +
        accept +
        '\r\n\r\n',
    );
    const peer = {
      id: nextPeerId++,
      socket,
      latest: null,
      seen: 0,
      seq: 0,
      instance: null,
      routeKey: '',
      routeVersion: 0,
    };
    peers.add(peer);
    let wire = head;
    let fragments = [];
    function consume() {
      try {
        while (wire.length >= 2) {
          const op = wire[0] & 15;
          const fin = !!(wire[0] & 128);
          const masked = !!(wire[1] & 128);
          let length = wire[1] & 127;
          let at = 2;
          if (!masked) throw Error('unmasked');
          if (length === 126) {
            if (wire.length < 4) return;
            length = wire.readUInt16BE(2);
            at = 4;
          } else if (length === 127) {
            if (wire.length < 10) return;
            length = Number(wire.readBigUInt64BE(2));
            at = 10;
          }
          if (length > 1048576) throw Error('oversized');
          if (wire.length < at + 4 + length) return;
          const mask = wire.subarray(at, at + 4);
          at += 4;
          const data = Buffer.from(wire.subarray(at, at + length));
          wire = wire.subarray(at + length);
          for (let i = 0; i < data.length; i++) data[i] ^= mask[i % 4];
          if (op === 8) {
            socket.end();
            return;
          }
          if (op === 9) {
            frame(socket, 10, data);
            continue;
          }
          if (op !== 0 && op !== 1) continue;
          fragments.push(data);
          if (fragments.reduce((n, x) => n + x.length, 0) > 1048576) {
            throw Error('oversized message');
          }
          if (!fin) continue;
          const m = JSON.parse(Buffer.concat(fragments).toString());
          fragments = [];
          if (m.version !== 1 || typeof m.instance !== 'string' || !Number.isSafeInteger(m.seq)) {
            continue;
          }
          if (peer.instance !== m.instance) {
            peer.instance = m.instance;
            peer.seq = 0;
          }
          if (m.seq <= peer.seq) continue;
          peer.seq = m.seq;
          const prevSeen = peer.seen;
          const tNow = now();
          peer.seen = tNow;
          if (m.invalidateTab !== undefined) {
            for (const [token, owner] of logicalOwners()) {
              if (owner.instance === peer.instance && owner.tabId === m.invalidateTab) {
                retiredControllers.set(token, owner.documentId);
              }
            }
            if (peer.latest) {
              peer.latest.blockedTabs = [
                ...new Set([...(peer.latest.blockedTabs || []), m.invalidateTab]),
              ];
              peer.routeVersion++;
            }
            invalidate();
            scheduleReconcile();
          } else if (Array.isArray(m.tabs) && m.tabs.length <= 512) {
            const routeKey = JSON.stringify([
              m.blockedTabs,
              m.tabs.map(t => [t.tabId, t.targetId, t.frames]),
            ]);
            const routeChanged = peer.routeKey !== routeKey;
            const wasStale = !peer.latest || prevSeen === 0 || tNow - prevSeen > 3000;
            peer.routeKey = routeKey;
            peer.latest = m;
            if (routeChanged || wasStale) {
              peer.routeVersion++;
              dirty = true;
              publish();
              scheduleReconcile();
            }
          }
        }
      } catch {
        socket.destroy();
      }
    }
    socket.on('data', data => {
      wire = Buffer.concat([wire, data]);
      consume();
    });
    socket.on('close', () => {
      peers.delete(peer);
      invalidate();
      scheduleReconcile();
    });
    socket.on('error', () => socket.destroy());
    consume();
  });

  async function start() {
    if (started) return;
    started = true;
    await new Promise((ok, no) => {
      server.once('error', no);
      server.listen(cfg.metadataPort ?? 8884, '127.0.0.1', ok);
    });
    publish();
    status('starting');
    watchdogTimer = setInterval(() => {
      watchdogCheck();
    }, watchdogMs);
    leaseTimer = setInterval(() => {
      if (lastNative && now() - lastNativeAt > leaseMs) {
        invalidate();
        scheduleReconcile();
      }
    }, leaseCheckMs);
    // Refresh telemetry even when no binding generation changes. After a crash the
    // previous file's timestamp makes it distinguishable from a live bound state.
    heartbeatTimer = setInterval(() => {
      status(lastStatus, lastError);
    }, heartbeatMs);
    scheduleReconcile();
  }

  async function stop() {
    running = false;
    clearRetry();
    if (watchdogTimer) clearInterval(watchdogTimer);
    if (leaseTimer) clearInterval(leaseTimer);
    if (heartbeatTimer) clearInterval(heartbeatTimer);
    watchdogTimer = null;
    leaseTimer = null;
    heartbeatTimer = null;
    await stopBackend();
    for (const peer of peers) peer.socket.destroy();
    peers.clear();
    await new Promise(resolve => server.close(() => resolve()));
    if (browser) {
      try {
        if (diagId) await browser.client.call('Target.closeTarget', {targetId: diagId});
      } catch {}
      cleanupBrowser();
    }
    await flushWrites();
    await status('stopped');
    await flushWrites();
  }

  return {
    start,
    stop,
    server,
    metrics,
    scheduleReconcile,
    watchdogCheck,
    getState() {
      return {
        lastStatus,
        lastError,
        bindCount,
        invalidations,
        diagId,
        lastCacheVersion,
        targetCount: browser?.targetIds?.size || 0,
        componentCount: browser?.components?.length || 0,
        peerCount: peers.size,
        hasLastNative: !!lastNative,
      };
    },
    getPort() {
      const addr = server.address();
      return typeof addr === 'object' && addr ? addr.port : cfg.metadataPort ?? 8884;
    },
  };
}

async function runCli() {
  const args = process.argv.slice(2);
  const arg = n => args[args.indexOf(n) + 1];
  const config = JSON.parse(fs.readFileSync(arg('--config'), 'utf8').replace(/^\uFEFF/, ''));
  const hostPid = Number(arg('--host-pid'));
  const ownerPid = Number(arg('--owner-pid'));
  const out = arg('--output');
  const cfg = config.browserIdentity ?? config.pcmCapture?.browserIdentity;
  if (!cfg?.enabled || !hostPid || !ownerPid || !out) {
    throw Error('Missing identity settings');
  }
  const endpoint = config.inputEndpointId ?? config.pcmCapture.inputEndpointId;
  const agent = createAgent({cfg, endpoint, hostPid, ownerPid, out});
  let running = true;
  await agent.start();
  process.on('SIGTERM', () => {
    running = false;
  });
  process.on('SIGINT', () => {
    running = false;
  });
  // Scheduler process ownership; a terminated parent cannot leave a resident bridge.
  while (running) {
    if (fs.existsSync(path.join(out, 'browser-identity.stop'))) {
      running = false;
      break;
    }
    try {
      process.kill(ownerPid, 0);
    } catch {
      running = false;
      break;
    }
    await sleep(500);
  }
  await agent.stop();
}

const isMain =
  Boolean(process.argv[1]) &&
  path.resolve(process.argv[1]).toLowerCase() ===
    path.resolve(fileURLToPath(import.meta.url)).toLowerCase();
if (isMain) {
  await runCli();
}
