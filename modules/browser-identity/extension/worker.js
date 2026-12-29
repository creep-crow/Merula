// Modified by the Merula project, 2026-12-28. See MODIFICATIONS.md.
// Identity/lifecycle only. No tabCapture, getUserMedia or audio processing.
let socket = null;
let instance = '';
let seq = 0;
let connectionGeneration = 0;
let revision = 0;
let inFlightRunId = 0;
let inFlightIsFull = false;
let inFlightDiscovery = false;
let debounceTimer = null;
let debounceIsBoundsOnly = false;
let retryTimer = null;
let retryAttempt = 0;
let pendingReason = null;
let pendingIsBoundsOnly = false;
let needsFullRefresh = true;
let needsTargetRefresh = false;
let overTabCap = false;
let snapshotValid = false;
let lastValidSnapshotSeq = 0;
let lastSnapshotPayload = null;
let lastActivityAt = 0;
let lastReconcileAt = 0;
let keepaliveTicksSinceReconcile = 0;
let uncertaintyStartedAt = null;
let uncertaintyExpired = false;
let uncertaintyDeadlineTimer = null;
let keepaliveDeferred = false;
let currentRemovedSet = null;

const SNAPSHOT_DEBOUNCE_MS = 75;
const BOUNDS_DEBOUNCE_MS = 250;
const KEEPALIVE_INTERVAL_MS = 1000;
const FRAME_RECONCILE_INTERVAL_MS = 15000;
const FRAME_RECONCILE_TICKS = Math.ceil(FRAME_RECONCILE_INTERVAL_MS / KEEPALIVE_INTERVAL_MS);
const DISCOVERY_TIMEOUT_MS = 1500;
const SNAPSHOT_EXPIRY_MS = 3000;
const UNCERTAIN_DEFER_MS = 300;
const LEASE_SAFETY_MARGIN_MS = 500;
const MAX_UNVERIFIED_OWNERSHIP_MS = FRAME_RECONCILE_INTERVAL_MS + SNAPSHOT_EXPIRY_MS;
const MAX_UNVERIFIED_RECONCILE_TICKS = Math.ceil(MAX_UNVERIFIED_OWNERSHIP_MS / KEEPALIVE_INTERVAL_MS);
const MAX_SNAPSHOT_TABS = 512;
const RETRY_BASE_DELAY_MS = 250;
const RETRY_MAX_DELAY_MS = 4000;
const WEB_URL_RE = /^(https?|file):/;

const blocked = new Set();
const tabCache = new Map();
const frameCache = new Map();
const targetByTab = new Map();
const windowBounds = new Map();
const dirtyTabs = new Set();
const tabGenerations = new Map();

function isWebUrl(url) {
  return WEB_URL_RE.test(url || '');
}

function isDiscardedTab(tab) {
  return Boolean(tab && tab.discarded === true);
}

function hasValidTargetId(targetId) {
  return typeof targetId === 'string' && targetId.length > 0;
}

function hasValidActiveTopFrame(frames) {
  if (!Array.isArray(frames) || frames.length === 0) return false;
  return frames.some(
    f => f && typeof f === 'object' && f.frameId === 0 && f.lifecycle === 'active' && f.processId >= 0 && Boolean(f.documentId),
  );
}

function withDeadline(promise, label, timeoutMs = DISCOVERY_TIMEOUT_MS) {
  let timer = null;
  const timeout = new Promise((_, reject) => {
    timer = setTimeout(() => {
      timer = null;
      reject(new Error(`Merula discovery timeout: ${label}`));
    }, timeoutMs);
  });
  return Promise.race([Promise.resolve(promise), timeout]).finally(() => {
    if (timer !== null) {
      clearTimeout(timer);
      timer = null;
    }
  });
}

function getTabGeneration(tabId) {
  return tabGenerations.get(tabId) || 0;
}

function bumpTabGeneration(tabId) {
  if (tabId === undefined) return 0;
  const next = getTabGeneration(tabId) + 1;
  tabGenerations.set(tabId, next);
  return next;
}

function isRunActive(connGen, runId) {
  return connGen === connectionGeneration && inFlightRunId === runId && socket?.readyState === WebSocket.OPEN;
}

function normalizeBounds(win) {
  return {
    left: win.left,
    top: win.top,
    width: win.width,
    height: win.height,
    state: win.state,
  };
}

function normalizeFrames(frames) {
  return (frames || [])
    .filter(f => f && f.documentLifecycle === 'active' && f.processId >= 0)
    .map(f => ({
      frameId: f.frameId,
      parentFrameId: f.parentFrameId,
      documentId: f.documentId,
      processId: f.processId,
      lifecycle: f.documentLifecycle,
    }));
}

function reconcileTargets(targets, removed) {
  if (!Array.isArray(targets)) return false;
  const nextTargets = new Map();
  for (const t of targets) {
    if (t && t.tabId !== undefined && hasValidTargetId(t.id) && !removed.has(t.tabId)) {
      nextTargets.set(t.tabId, t.id);
    }
  }
  targetByTab.clear();
  for (const [id, targetId] of nextTargets) {
    targetByTab.set(id, targetId);
  }
  for (const tabId of tabCache.keys()) {
    if (!removed.has(tabId) && !hasValidTargetId(targetByTab.get(tabId))) {
      return false;
    }
  }
  return true;
}

function upsertTab(tab) {
  if (!tab || tab.id === undefined) return false;
  if (isDiscardedTab(tab) || !isWebUrl(tab.url)) {
    removeTabFromCache(tab.id);
    return false;
  }
  tabCache.set(tab.id, {
    tabId: tab.id,
    windowId: tab.windowId,
    url: tab.url,
    audible: !!tab.audible,
    active: !!tab.active,
  });
  return true;
}

function removeTabFromCache(tabId) {
  tabCache.delete(tabId);
  frameCache.delete(tabId);
  targetByTab.delete(tabId);
  dirtyTabs.delete(tabId);
}

function sendInvalidateTab(tabId) {
  lastSnapshotPayload = null;
  if (socket?.readyState === WebSocket.OPEN) {
    lastActivityAt = Date.now();
    socket.send(JSON.stringify({version: 1, instance, seq: ++seq, invalidateTab: tabId}));
  }
}

function clearUncertaintyDeadlineTimer() {
  if (uncertaintyDeadlineTimer !== null) {
    clearTimeout(uncertaintyDeadlineTimer);
    uncertaintyDeadlineTimer = null;
  }
}

function resetUncertaintyTracking() {
  clearUncertaintyDeadlineTimer();
  uncertaintyStartedAt = null;
  uncertaintyExpired = false;
  keepaliveDeferred = false;
}

function onUncertaintyDeadlineExpired() {
  uncertaintyDeadlineTimer = null;
  uncertaintyExpired = true;
  if (keepaliveDeferred && socket?.readyState === WebSocket.OPEN) {
    keepaliveDeferred = false;
    invalidateSnapshotState(false);
    lastActivityAt = Date.now();
    socket.send(JSON.stringify({version: 1, instance, seq: ++seq, heartbeat: true, snapshotValid: false}));
  }
}

function markOwnershipUncertain(nowMs = Date.now()) {
  if (uncertaintyStartedAt === null) {
    uncertaintyStartedAt = nowMs;
    uncertaintyExpired = false;
  }
  if (!uncertaintyExpired && uncertaintyDeadlineTimer === null) {
    let delayMs = UNCERTAIN_DEFER_MS;
    if (lastActivityAt > 0) {
      const leaseRemaining = (SNAPSHOT_EXPIRY_MS - LEASE_SAFETY_MARGIN_MS) - (nowMs - lastActivityAt);
      if (leaseRemaining <= 0) {
        uncertaintyExpired = true;
        return;
      }
      delayMs = Math.min(delayMs, leaseRemaining);
    }
    uncertaintyDeadlineTimer = setTimeout(onUncertaintyDeadlineExpired, Math.max(1, delayMs));
  }
}

function getKeepaliveDeferBudgetMs(nowMs = Date.now()) {
  if (!snapshotValid || retryTimer !== null || overTabCap || tabCache.size > MAX_SNAPSHOT_TABS) {
    return 0;
  }
  if (isUnverifiedOwnershipExpired(nowMs) || uncertaintyExpired) {
    return 0;
  }
  if (uncertaintyStartedAt === null) {
    markOwnershipUncertain(nowMs);
    if (uncertaintyExpired) return 0;
  }
  const uncertainRemaining = UNCERTAIN_DEFER_MS - (nowMs - uncertaintyStartedAt);
  if (uncertainRemaining <= 0) return 0;
  if (lastActivityAt > 0) {
    const leaseRemaining = (SNAPSHOT_EXPIRY_MS - LEASE_SAFETY_MARGIN_MS) - (nowMs - lastActivityAt);
    if (leaseRemaining <= 0) return 0;
    return Math.min(uncertainRemaining, leaseRemaining);
  }
  return uncertainRemaining;
}

function armDeferredKeepalive(budgetMs) {
  keepaliveDeferred = true;
  if (uncertaintyDeadlineTimer === null && !uncertaintyExpired) {
    uncertaintyDeadlineTimer = setTimeout(onUncertaintyDeadlineExpired, Math.max(1, budgetMs));
  }
}

function invalidateSnapshotState(sendMessage = true) {
  const wasValid = snapshotValid;
  resetUncertaintyTracking();
  snapshotValid = false;
  lastValidSnapshotSeq = 0;
  lastSnapshotPayload = null;
  if (sendMessage && wasValid && socket?.readyState === WebSocket.OPEN) {
    lastActivityAt = Date.now();
    socket.send(JSON.stringify({version: 1, instance, seq: ++seq, invalidateAll: true}));
  }
}

function hasCompleteSnapshotState() {
  if (overTabCap || tabCache.size > MAX_SNAPSHOT_TABS) return false;
  if (needsFullRefresh || needsTargetRefresh || dirtyTabs.size > 0) return false;
  for (const tabId of tabCache.keys()) {
    if (!hasValidActiveTopFrame(frameCache.get(tabId))) return false;
    if (!hasValidTargetId(targetByTab.get(tabId))) return false;
  }
  return true;
}

function isReconcileDue(nowMs = Date.now()) {
  if (overTabCap || tabCache.size > MAX_SNAPSHOT_TABS) return false;
  return (
    keepaliveTicksSinceReconcile >= FRAME_RECONCILE_TICKS ||
    (lastReconcileAt > 0 && nowMs - lastReconcileAt >= FRAME_RECONCILE_INTERVAL_MS)
  );
}

function isUnverifiedOwnershipExpired(nowMs = Date.now()) {
  if (overTabCap || tabCache.size > MAX_SNAPSHOT_TABS) return false;
  return (
    keepaliveTicksSinceReconcile >= MAX_UNVERIFIED_RECONCILE_TICKS ||
    (lastReconcileAt > 0 && nowMs - lastReconcileAt >= MAX_UNVERIFIED_OWNERSHIP_MS)
  );
}

function isOwnershipUncertain() {
  return inFlightDiscovery || !hasCompleteSnapshotState();
}

function enterOverTabCap() {
  overTabCap = true;
  needsFullRefresh = false;
  needsTargetRefresh = false;
  dirtyTabs.clear();
  frameCache.clear();
  retryAttempt = 0;
  clearRetryTimer();
  clearScheduledSnapshot();
  invalidateSnapshotState(true);
}

function handleResyncRequest(reason = 'resync') {
  if (socket?.readyState !== WebSocket.OPEN) return;
  if (overTabCap && tabCache.size > MAX_SNAPSHOT_TABS) {
    invalidateSnapshotState(true);
    return;
  }
  lastSnapshotPayload = null;
  needsFullRefresh = true;
  clearScheduledSnapshot();
  clearRetryTimer();
  if (inFlightRunId !== 0) {
    pendingReason = reason;
    pendingIsBoundsOnly = false;
    return;
  }
  snapshot(reason);
}

function sendKeepalive() {
  if (socket?.readyState !== WebSocket.OPEN) return;
  const nowMs = Date.now();
  const expired = lastActivityAt > 0 && nowMs - lastActivityAt > SNAPSHOT_EXPIRY_MS;
  if (overTabCap && tabCache.size > MAX_SNAPSHOT_TABS) {
    invalidateSnapshotState(false);
    lastActivityAt = nowMs;
    socket.send(JSON.stringify({version: 1, instance, seq: ++seq, heartbeat: true, snapshotValid: false, overCap: true}));
    return;
  }
  if (expired) {
    invalidateSnapshotState(false);
    needsFullRefresh = true;
    lastActivityAt = nowMs;
    socket.send(JSON.stringify({version: 1, instance, seq: ++seq, heartbeat: true, snapshotValid: false}));
    snapshot('expired');
    return;
  }
  keepaliveTicksSinceReconcile++;
  const reconcileDue = isReconcileDue(nowMs);
  const unverifiedExpired = isUnverifiedOwnershipExpired(nowMs);
  if (!unverifiedExpired && !keepaliveDeferred && isOwnershipUncertain()) {
    const deferBudgetMs = getKeepaliveDeferBudgetMs(nowMs);
    if (deferBudgetMs > 0) {
      if (reconcileDue && (inFlightRunId === 0 || !inFlightIsFull)) {
        needsFullRefresh = true;
      }
      armDeferredKeepalive(deferBudgetMs);
      if (inFlightRunId === 0 && retryTimer === null) {
        const nextReason = pendingReason || (reconcileDue ? 'reconcile' : 'keepalive-flush');
        clearScheduledSnapshot();
        snapshot(nextReason);
      } else if (inFlightRunId !== 0 && reconcileDue && !inFlightIsFull) {
        if (pendingReason === null) pendingReason = 'reconcile';
        pendingIsBoundsOnly = false;
      }
      return;
    }
  }
  if (unverifiedExpired || isOwnershipUncertain()) {
    invalidateSnapshotState(false);
  }
  const payload = {version: 1, instance, seq: ++seq, heartbeat: true, snapshotValid};
  if (snapshotValid) payload.snapshotSeq = lastValidSnapshotSeq;
  lastActivityAt = nowMs;
  socket.send(JSON.stringify(payload));
  if (reconcileDue) {
    if (inFlightRunId === 0 || !inFlightIsFull) {
      needsFullRefresh = true;
      markOwnershipUncertain(nowMs);
    }
    if (unverifiedExpired && inFlightRunId === 0 && retryTimer === null) {
      clearScheduledSnapshot();
      snapshot('reconcile');
    } else if (inFlightRunId === 0 && debounceTimer === null && retryTimer === null) {
      snapshot('reconcile');
    } else if (debounceTimer !== null) {
      debounceIsBoundsOnly = false;
      pendingIsBoundsOnly = false;
      if (pendingReason === null) pendingReason = 'reconcile';
    } else if (inFlightRunId !== 0 && !inFlightIsFull) {
      if (pendingReason === null) pendingReason = 'reconcile';
      pendingIsBoundsOnly = false;
    }
  }
}

function buildRows() {
  const tabIds = [...tabCache.keys()].sort((a, b) => a - b);
  return tabIds.map(tabId => {
    const t = tabCache.get(tabId);
    return {
      tabId: t.tabId,
      windowId: t.windowId,
      targetId: targetByTab.get(tabId),
      audible: t.audible,
      active: t.active,
      bounds: windowBounds.get(t.windowId),
      frames: frameCache.get(tabId),
    };
  });
}

function clearRetryTimer() {
  if (retryTimer !== null) {
    clearTimeout(retryTimer);
    retryTimer = null;
  }
}

function scheduleRetry(reason) {
  if (socket?.readyState !== WebSocket.OPEN) return;
  if (retryTimer !== null) return;
  const delay = Math.min(RETRY_BASE_DELAY_MS * (2 ** retryAttempt), RETRY_MAX_DELAY_MS);
  retryAttempt = Math.min(retryAttempt + 1, 16);
  retryTimer = setTimeout(() => {
    retryTimer = null;
    if (socket?.readyState !== WebSocket.OPEN) return;
    if (inFlightRunId !== 0) {
      pendingReason = reason;
      pendingIsBoundsOnly = false;
      return;
    }
    snapshot(reason);
  }, delay);
}

async function refreshFullCache(connGen, runId, removed) {
  const startTabGens = new Map(tabGenerations);
  const [tabs, targets, windows] = await Promise.all([
    withDeadline(chrome.tabs.query({}), 'tabs.query'),
    withDeadline(chrome.debugger.getTargets(), 'debugger.getTargets'),
    withDeadline(chrome.windows.getAll(), 'windows.getAll'),
  ]);
  if (!isRunActive(connGen, runId)) {
    return {aborted: true, hadFailure: false, hadStale: false};
  }
  if (!Array.isArray(tabs) || !Array.isArray(targets) || !Array.isArray(windows)) {
    throw new Error('Merula invalid full-refresh discovery response');
  }

  const nextTabs = new Map();
  const webTabs = [];
  const staleTabs = new Set();
  for (const t of tabs) {
    if (t.id === undefined || removed.has(t.id)) continue;
    if (isDiscardedTab(t)) {
      blocked.delete(t.id);
      continue;
    }
    if (!isWebUrl(t.url)) continue;
    const expectedGen = startTabGens.get(t.id) || 0;
    if (getTabGeneration(t.id) !== expectedGen) {
      staleTabs.add(t.id);
      if (tabCache.has(t.id)) {
        nextTabs.set(t.id, tabCache.get(t.id));
      } else {
        nextTabs.set(t.id, {
          tabId: t.id,
          windowId: t.windowId,
          url: t.url,
          audible: !!t.audible,
          active: !!t.active,
        });
      }
      continue;
    }
    nextTabs.set(t.id, {
      tabId: t.id,
      windowId: t.windowId,
      url: t.url,
      audible: !!t.audible,
      active: !!t.active,
    });
    webTabs.push({tabId: t.id, expectedGen});
  }

  const nextBounds = new Map();
  for (const w of windows) {
    if (w.id !== undefined) {
      nextBounds.set(w.id, normalizeBounds(w));
    }
  }

  if (nextTabs.size > MAX_SNAPSHOT_TABS) {
    const preservedTabs = new Map();
    for (const [id, entry] of tabCache) {
      if (!removed.has(id) && getTabGeneration(id) !== (startTabGens.get(id) || 0)) {
        preservedTabs.set(id, entry);
      }
    }
    tabCache.clear();
    for (const [id, entry] of nextTabs) {
      if (!removed.has(id)) tabCache.set(id, preservedTabs.get(id) || entry);
    }
    for (const [id, entry] of preservedTabs) {
      if (!removed.has(id) && !tabCache.has(id)) tabCache.set(id, entry);
    }
    windowBounds.clear();
    for (const [id, b] of nextBounds) {
      windowBounds.set(id, b);
    }
    frameCache.clear();
    return {aborted: false, hadFailure: false, hadStale: false, overCap: tabCache.size > MAX_SNAPSHOT_TABS};
  }

  const frameResults = await Promise.all(
    webTabs.map(async ({tabId, expectedGen}) => {
      try {
        const frames = await withDeadline(chrome.webNavigation.getAllFrames({tabId}), 'webNavigation.getAllFrames');
        if (!Array.isArray(frames)) {
          return {tabId, expectedGen, ok: false, frames: null};
        }
        const normalized = normalizeFrames(frames);
        if (!hasValidActiveTopFrame(normalized)) {
          return {tabId, expectedGen, ok: false, frames: null};
        }
        return {tabId, expectedGen, ok: true, frames: normalized};
      } catch {
        return {tabId, expectedGen, ok: false, frames: null};
      }
    }),
  );

  if (!isRunActive(connGen, runId)) {
    return {aborted: true, hadFailure: false, hadStale: false};
  }

  const preservedTabs = new Map();
  for (const [id, entry] of tabCache) {
    if (!removed.has(id) && getTabGeneration(id) !== (startTabGens.get(id) || 0)) {
      preservedTabs.set(id, entry);
      staleTabs.add(id);
    }
  }

  tabCache.clear();
  for (const [id, entry] of nextTabs) {
    if (!removed.has(id)) tabCache.set(id, preservedTabs.get(id) || entry);
  }
  for (const [id, entry] of preservedTabs) {
    if (!removed.has(id) && !tabCache.has(id)) tabCache.set(id, entry);
  }

  let hadFailure = false;
  let hadStale = false;
  if (!reconcileTargets(targets, removed)) {
    needsTargetRefresh = true;
    hadFailure = true;
  }

  windowBounds.clear();
  for (const [id, b] of nextBounds) {
    windowBounds.set(id, b);
  }

  frameCache.clear();
  for (const {tabId, expectedGen, ok, frames} of frameResults) {
    if (removed.has(tabId) || !tabCache.has(tabId)) continue;
    if (getTabGeneration(tabId) !== expectedGen) {
      dirtyTabs.add(tabId);
      hadStale = true;
    } else if (!ok) {
      dirtyTabs.add(tabId);
      hadFailure = true;
    } else {
      frameCache.set(tabId, frames);
    }
  }
  for (const tabId of staleTabs) {
    if (!removed.has(tabId) && tabCache.has(tabId)) {
      frameCache.delete(tabId);
      dirtyTabs.add(tabId);
      hadStale = true;
    }
  }

  if (tabCache.size > MAX_SNAPSHOT_TABS) {
    frameCache.clear();
    return {aborted: false, hadFailure: false, hadStale: false, overCap: true};
  }

  return {aborted: false, hadFailure, hadStale, overCap: false};
}

async function refreshDirtyTabs(dirtyIds, doTargetRefresh, connGen, runId, removed) {
  let hadFailure = false;
  let hadStale = false;
  const failedIds = new Set();

  const unresolvedIds = dirtyIds.filter(id => !tabCache.has(id) && !removed.has(id));
  if (unresolvedIds.length > 0 && typeof chrome.tabs.get === 'function') {
    const resolved = await Promise.all(
      unresolvedIds.map(async tabId => {
        const callGen = getTabGeneration(tabId);
        try {
          const tab = await withDeadline(chrome.tabs.get(tabId), 'tabs.get');
          if (!tab) return {tabId, callGen, ok: false, tab: null};
          return {tabId, callGen, ok: true, tab};
        } catch {
          return {tabId, callGen, ok: false, tab: null};
        }
      }),
    );
    if (!isRunActive(connGen, runId)) {
      return {aborted: true, hadFailure: false, hadStale: false};
    }
    for (const {tabId, callGen, ok, tab} of resolved) {
      if (removed.has(tabId)) continue;
      if (getTabGeneration(tabId) !== callGen) {
        dirtyTabs.add(tabId);
        hadStale = true;
      } else if (!ok) {
        failedIds.add(tabId);
        hadFailure = true;
      } else {
        upsertTab(tab);
      }
    }
  }

  if (tabCache.size > MAX_SNAPSHOT_TABS) {
    return {aborted: false, hadFailure: false, hadStale: false, overCap: true};
  }

  let webDirtyIds = dirtyIds.filter(id => tabCache.has(id) && !removed.has(id) && !failedIds.has(id));
  if (doTargetRefresh || webDirtyIds.some(id => !hasValidTargetId(targetByTab.get(id)))) {
    const targets = await withDeadline(chrome.debugger.getTargets(), 'debugger.getTargets');
    if (!isRunActive(connGen, runId)) {
      return {aborted: true, hadFailure: false, hadStale: false};
    }
    if (!reconcileTargets(targets, removed)) {
      needsTargetRefresh = true;
      hadFailure = true;
    }
  }

  let missingWindow = false;
  for (const t of tabCache.values()) {
    if (t.windowId !== undefined && !windowBounds.has(t.windowId)) {
      missingWindow = true;
      break;
    }
  }
  if (missingWindow) {
    const windows = await withDeadline(chrome.windows.getAll(), 'windows.getAll');
    if (!isRunActive(connGen, runId)) {
      return {aborted: true, hadFailure: false, hadStale: false};
    }
    if (!Array.isArray(windows)) {
      throw new Error('Merula invalid windows.getAll response');
    }
    for (const w of windows) {
      if (w.id !== undefined) windowBounds.set(w.id, normalizeBounds(w));
    }
  }

  webDirtyIds = dirtyIds.filter(id => tabCache.has(id) && !removed.has(id) && !failedIds.has(id));
  if (webDirtyIds.length > 0) {
    const results = await Promise.all(
      webDirtyIds.map(async tabId => {
        const callGen = getTabGeneration(tabId);
        try {
          const frames = await withDeadline(chrome.webNavigation.getAllFrames({tabId}), 'webNavigation.getAllFrames');
          if (!Array.isArray(frames)) {
            return {tabId, callGen, ok: false, discarded: false, frames: null};
          }
          const normalized = normalizeFrames(frames);
          if (!hasValidActiveTopFrame(normalized)) {
            if (typeof chrome.tabs.get === 'function') {
              try {
                const currentTab = await withDeadline(chrome.tabs.get(tabId), 'tabs.get');
                if (isDiscardedTab(currentTab)) {
                  return {tabId, callGen, ok: true, discarded: true, frames: null};
                }
              } catch {
                // Unable to positively identify discarded state; fail closed below.
              }
            }
            return {tabId, callGen, ok: false, discarded: false, frames: null};
          }
          return {tabId, callGen, ok: true, discarded: false, frames: normalized};
        } catch {
          return {tabId, callGen, ok: false, discarded: false, frames: null};
        }
      }),
    );
    if (!isRunActive(connGen, runId)) {
      return {aborted: true, hadFailure: false, hadStale: false};
    }
    for (const {tabId, callGen, ok, discarded, frames} of results) {
      if (removed.has(tabId) || !tabCache.has(tabId)) continue;
      if (getTabGeneration(tabId) !== callGen) {
        frameCache.delete(tabId);
        dirtyTabs.add(tabId);
        hadStale = true;
      } else if (discarded) {
        blocked.delete(tabId);
        removeTabFromCache(tabId);
      } else if (!ok) {
        frameCache.delete(tabId);
        failedIds.add(tabId);
        hadFailure = true;
      } else {
        frameCache.set(tabId, frames);
      }
    }
  }

  for (const tabId of failedIds) {
    if (!removed.has(tabId)) dirtyTabs.add(tabId);
  }

  return {aborted: false, hadFailure, hadStale, overCap: false};
}

async function snapshot(reason) {
  if (socket?.readyState !== WebSocket.OPEN) return;
  if (overTabCap && tabCache.size > MAX_SNAPSHOT_TABS && !needsFullRefresh) {
    dirtyTabs.clear();
    needsTargetRefresh = false;
    invalidateSnapshotState(true);
    return;
  }
  if (inFlightRunId !== 0) {
    pendingReason = reason;
    pendingIsBoundsOnly = false;
    return;
  }
  clearRetryTimer();
  const runId = ++revision;
  inFlightRunId = runId;
  const connGen = connectionGeneration;
  const removed = new Set();
  currentRemovedSet = removed;

  const doFull = needsFullRefresh || isReconcileDue(Date.now());
  inFlightIsFull = doFull;
  const doTargetRefresh = !doFull && needsTargetRefresh;
  const dirtyIds = doFull ? [] : [...dirtyTabs];
  if (doFull) {
    needsFullRefresh = false;
    needsTargetRefresh = false;
    dirtyTabs.clear();
  } else {
    needsTargetRefresh = false;
    dirtyTabs.clear();
  }
  inFlightDiscovery = doFull || doTargetRefresh || dirtyIds.length > 0;

  try {
    let result = {aborted: false, hadFailure: false, hadStale: false, overCap: false};
    if (doFull) {
      result = await refreshFullCache(connGen, runId, removed);
    } else if (tabCache.size > MAX_SNAPSHOT_TABS) {
      result.overCap = true;
    } else if (dirtyIds.length > 0) {
      result = await refreshDirtyTabs(dirtyIds, doTargetRefresh, connGen, runId, removed);
    } else {
      if (doTargetRefresh) {
        const targets = await withDeadline(chrome.debugger.getTargets(), 'debugger.getTargets');
        if (!isRunActive(connGen, runId)) return;
        if (!reconcileTargets(targets, removed)) {
          needsTargetRefresh = true;
          result.hadFailure = true;
        }
      }
      let missingWindow = false;
      for (const t of tabCache.values()) {
        if (t.windowId !== undefined && !windowBounds.has(t.windowId)) {
          missingWindow = true;
          break;
        }
      }
      if (missingWindow) {
        inFlightDiscovery = true;
        const windows = await withDeadline(chrome.windows.getAll(), 'windows.getAll');
        if (!isRunActive(connGen, runId)) return;
        if (!Array.isArray(windows)) {
          throw new Error('Merula invalid windows.getAll response');
        }
        for (const w of windows) {
          if (w.id !== undefined) windowBounds.set(w.id, normalizeBounds(w));
        }
      }
    }

    if (result.aborted || !isRunActive(connGen, runId)) return;

    if (result.overCap || tabCache.size > MAX_SNAPSHOT_TABS) {
      enterOverTabCap();
      return;
    }

    overTabCap = false;

    if (result.hadFailure) {
      invalidateSnapshotState();
      if (!doFull && retryAttempt >= 2) {
        needsFullRefresh = true;
      }
      scheduleRetry('retry');
      return;
    }

    if (!hasCompleteSnapshotState()) {
      if (snapshotValid && getKeepaliveDeferBudgetMs(Date.now()) > 0) {
        if (pendingReason === null) {
          pendingReason = 'stale-refresh';
          pendingIsBoundsOnly = false;
        }
      } else {
        invalidateSnapshotState();
        if (pendingReason === null && debounceTimer === null) {
          pendingReason = 'stale-refresh';
          pendingIsBoundsOnly = false;
        }
      }
      return;
    }

    const wasKeepaliveDeferred = keepaliveDeferred;
    resetUncertaintyTracking();
    retryAttempt = 0;
    if (doFull) {
      lastReconcileAt = Date.now();
      keepaliveTicksSinceReconcile = 0;
    }
    const blockedTabs = [...blocked].sort((a, b) => a - b);
    const rows = buildRows();
    const payloadKey = JSON.stringify({blockedTabs, tabs: rows});
    if (snapshotValid && payloadKey === lastSnapshotPayload) {
      if (wasKeepaliveDeferred) {
        lastActivityAt = Date.now();
        socket.send(
          JSON.stringify({
            version: 1,
            instance,
            seq: ++seq,
            heartbeat: true,
            snapshotValid: true,
            snapshotSeq: lastValidSnapshotSeq,
          }),
        );
      }
      return;
    }
    lastSnapshotPayload = payloadKey;
    const nextSeq = ++seq;
    snapshotValid = true;
    lastValidSnapshotSeq = nextSeq;
    lastActivityAt = Date.now();
    socket.send(JSON.stringify({version: 1, instance, seq: nextSeq, reason, blockedTabs, tabs: rows}));
  } catch (e) {
    if (!isRunActive(connGen, runId)) return;
    if (doFull) {
      needsFullRefresh = true;
    } else {
      if (doTargetRefresh) needsTargetRefresh = true;
      for (const id of dirtyIds) {
        if (!removed.has(id)) dirtyTabs.add(id);
      }
      if (retryAttempt >= 2) needsFullRefresh = true;
    }
    invalidateSnapshotState();
    scheduleRetry('retry');
    console.debug('Merula identity snapshot', String(e));
  } finally {
    if (currentRemovedSet === removed) currentRemovedSet = null;
    if (inFlightRunId === runId) {
      inFlightRunId = 0;
      inFlightIsFull = false;
      inFlightDiscovery = false;
      if (pendingReason !== null && retryTimer === null && socket?.readyState === WebSocket.OPEN) {
        if (debounceTimer === null || keepaliveDeferred) {
          const nextReason = pendingReason;
          clearScheduledSnapshot();
          snapshot(nextReason);
        }
      }
    }
  }
}

function scheduleSnapshot(reason, boundsOnly = false) {
  if (socket?.readyState !== WebSocket.OPEN) return;
  if (boundsOnly && retryTimer !== null) {
    return;
  }
  if (boundsOnly && debounceTimer !== null && !debounceIsBoundsOnly) {
    return;
  }
  if (boundsOnly && inFlightRunId !== 0 && pendingReason !== null && !pendingIsBoundsOnly) {
    return;
  }
  pendingReason = reason;
  pendingIsBoundsOnly = boundsOnly;
  const delay = boundsOnly ? BOUNDS_DEBOUNCE_MS : SNAPSHOT_DEBOUNCE_MS;
  if (debounceTimer !== null) clearTimeout(debounceTimer);
  debounceIsBoundsOnly = boundsOnly;
  debounceTimer = setTimeout(() => {
    debounceTimer = null;
    debounceIsBoundsOnly = false;
    if (inFlightRunId !== 0 || pendingReason === null) return;
    const nextReason = pendingReason;
    pendingReason = null;
    pendingIsBoundsOnly = false;
    snapshot(nextReason);
  }, delay);
}

function clearScheduledSnapshot() {
  if (debounceTimer !== null) {
    clearTimeout(debounceTimer);
    debounceTimer = null;
  }
  debounceIsBoundsOnly = false;
  pendingReason = null;
  pendingIsBoundsOnly = false;
}

function invalidate(details) {
  if (details.tabId !== undefined) {
    bumpTabGeneration(details.tabId);
    dirtyTabs.add(details.tabId);
    markOwnershipUncertain();
  }
  if (details.frameId === 0) {
    blocked.add(details.tabId);
    sendInvalidateTab(details.tabId);
  }
  scheduleSnapshot('navigation-start');
}

function committed(details) {
  if (details.frameId === 0) blocked.delete(details.tabId);
  if (details.tabId !== undefined) {
    bumpTabGeneration(details.tabId);
    dirtyTabs.add(details.tabId);
  }
  needsTargetRefresh = true;
  markOwnershipUncertain();
  scheduleSnapshot('committed');
}

async function connect() {
  const stored = await chrome.storage.session.get('instance');
  instance = stored.instance || crypto.randomUUID();
  if (!stored.instance) await chrome.storage.session.set({instance});
  const settings = await chrome.storage.local.get('port');
  const port = Number(settings.port) || 8884;
  const ws = new WebSocket('ws://127.0.0.1:' + port + '/identity');
  socket = ws;
  ws.onopen = () => {
    if (socket !== ws) return;
    connectionGeneration++;
    inFlightRunId = 0;
    inFlightIsFull = false;
    inFlightDiscovery = false;
    currentRemovedSet = null;
    clearScheduledSnapshot();
    clearRetryTimer();
    resetUncertaintyTracking();
    retryAttempt = 0;
    needsFullRefresh = true;
    needsTargetRefresh = false;
    overTabCap = false;
    snapshotValid = false;
    lastValidSnapshotSeq = 0;
    lastSnapshotPayload = null;
    lastActivityAt = Date.now();
    lastReconcileAt = 0;
    keepaliveTicksSinceReconcile = 0;
    snapshot('connected');
  };
  ws.onmessage = event => {
    if (socket !== ws) return;
    let msg;
    try {
      const raw = typeof event?.data === 'string' ? event.data : String(event?.data ?? '');
      msg = JSON.parse(raw);
    } catch {
      return;
    }
    if (!msg || msg.version !== 1) return;
    if (msg.resync === true) {
      handleResyncRequest(typeof msg.reason === 'string' && msg.reason ? msg.reason : 'resync');
    }
  };
  ws.onclose = () => {
    if (socket !== ws) return;
    connectionGeneration++;
    inFlightRunId = 0;
    inFlightIsFull = false;
    inFlightDiscovery = false;
    currentRemovedSet = null;
    clearScheduledSnapshot();
    clearRetryTimer();
    resetUncertaintyTracking();
    retryAttempt = 0;
    needsTargetRefresh = false;
    overTabCap = false;
    snapshotValid = false;
    lastValidSnapshotSeq = 0;
    lastSnapshotPayload = null;
    lastActivityAt = 0;
    lastReconcileAt = 0;
    keepaliveTicksSinceReconcile = 0;
    socket = null;
    setTimeout(connect, 1000);
  };
  ws.onerror = () => ws.close();
}

chrome.webNavigation.onBeforeNavigate.addListener(invalidate);
chrome.webNavigation.onCommitted.addListener(committed);
chrome.webNavigation.onErrorOccurred.addListener(d => {
  if (d.frameId === 0) blocked.delete(d.tabId);
  if (d.tabId !== undefined) {
    bumpTabGeneration(d.tabId);
    dirtyTabs.add(d.tabId);
  }
  needsTargetRefresh = true;
  markOwnershipUncertain();
  scheduleSnapshot('navigation-error');
});
chrome.webNavigation.onCompleted.addListener(d => {
  if (d?.tabId !== undefined) {
    bumpTabGeneration(d.tabId);
    dirtyTabs.add(d.tabId);
  }
  needsTargetRefresh = true;
  markOwnershipUncertain();
  scheduleSnapshot('completed');
});
chrome.webNavigation.onTabReplaced.addListener(d => {
  if (d?.replacedTabId !== undefined) {
    blocked.delete(d.replacedTabId);
    bumpTabGeneration(d.replacedTabId);
    if (currentRemovedSet) currentRemovedSet.add(d.replacedTabId);
    removeTabFromCache(d.replacedTabId);
    sendInvalidateTab(d.replacedTabId);
  }
  if (d?.tabId !== undefined) {
    bumpTabGeneration(d.tabId);
  }
  if (overTabCap && tabCache.size <= MAX_SNAPSHOT_TABS) {
    overTabCap = false;
  }
  needsFullRefresh = true;
  markOwnershipUncertain();
  scheduleSnapshot('replaced');
});
chrome.tabs.onRemoved.addListener(id => {
  blocked.delete(id);
  bumpTabGeneration(id);
  if (currentRemovedSet) currentRemovedSet.add(id);
  removeTabFromCache(id);
  sendInvalidateTab(id);
  if (overTabCap && tabCache.size <= MAX_SNAPSHOT_TABS) {
    overTabCap = false;
    needsFullRefresh = true;
  }
  scheduleSnapshot('removed');
});
chrome.tabs.onUpdated.addListener((tabId, changeInfo, tab) => {
  if (changeInfo?.discarded === true || isDiscardedTab(tab)) {
    bumpTabGeneration(tabId);
    blocked.delete(tabId);
    if (currentRemovedSet) currentRemovedSet.add(tabId);
    const wasCached = tabCache.has(tabId);
    removeTabFromCache(tabId);
    if (overTabCap && tabCache.size <= MAX_SNAPSHOT_TABS) {
      overTabCap = false;
      needsFullRefresh = true;
    }
    if (wasCached) {
      sendInvalidateTab(tabId);
      scheduleSnapshot('discarded');
    }
    return;
  }
  const hasUrl = Boolean(changeInfo?.url);
  const url = changeInfo?.url ?? tab?.url ?? tabCache.get(tabId)?.url ?? '';
  const isCompleteWeb = changeInfo?.status === 'complete' && isWebUrl(url);
  const isUndiscardedWeb = changeInfo?.discarded === false && isWebUrl(url);
  if (!hasUrl && !isCompleteWeb && !isUndiscardedWeb) return;
  bumpTabGeneration(tabId);
  if (hasUrl && !isWebUrl(changeInfo.url)) {
    if (currentRemovedSet) currentRemovedSet.add(tabId);
    if (!tabCache.has(tabId)) return;
    removeTabFromCache(tabId);
    if (overTabCap && tabCache.size <= MAX_SNAPSHOT_TABS) {
      overTabCap = false;
      needsFullRefresh = true;
    }
    scheduleSnapshot('updated');
    return;
  }
  if (tab) {
    upsertTab({...tab, id: tab.id ?? tabId, url: tab.url || url});
  } else if (tabCache.has(tabId)) {
    tabCache.get(tabId).url = url;
  }
  dirtyTabs.add(tabId);
  needsTargetRefresh = true;
  markOwnershipUncertain();
  scheduleSnapshot('updated');
});
chrome.tabs.onAttached.addListener((tabId, attachInfo) => {
  const cached = tabCache.get(tabId);
  if (cached && attachInfo?.newWindowId !== undefined) {
    cached.windowId = attachInfo.newWindowId;
  }
  needsTargetRefresh = true;
  markOwnershipUncertain();
  scheduleSnapshot('attached');
});
chrome.tabs.onDetached.addListener(() => {
  needsTargetRefresh = true;
  markOwnershipUncertain();
  scheduleSnapshot('detached');
});
chrome.windows.onBoundsChanged.addListener(win => {
  if (win && win.id !== undefined) {
    windowBounds.set(win.id, normalizeBounds(win));
  }
  scheduleSnapshot('bounds', true);
});
setInterval(sendKeepalive, KEEPALIVE_INTERVAL_MS);
connect();
