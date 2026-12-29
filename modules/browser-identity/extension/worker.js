// Modified by the Merula project, 2026-12-28. See MODIFICATIONS.md.
// Identity/lifecycle only. No tabCapture, getUserMedia or audio processing.
let socket = null;
let instance = '';
let seq = 0;
let connectionGeneration = 0;
let revision = 0;
let inFlightRunId = 0;
let debounceTimer = null;
let debounceIsBoundsOnly = false;
let retryTimer = null;
let retryAttempt = 0;
let pendingReason = null;
let pendingIsBoundsOnly = false;
let needsFullRefresh = true;
let snapshotValid = false;
let lastValidSnapshotSeq = 0;
let lastSnapshotPayload = null;
let currentRemovedSet = null;

const SNAPSHOT_DEBOUNCE_MS = 75;
const BOUNDS_DEBOUNCE_MS = 250;
const KEEPALIVE_INTERVAL_MS = 1000;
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
    .filter(f => f.documentLifecycle === 'active' && f.processId >= 0)
    .map(f => ({
      frameId: f.frameId,
      parentFrameId: f.parentFrameId,
      documentId: f.documentId,
      processId: f.processId,
      lifecycle: f.documentLifecycle,
    }));
}

function upsertTab(tab) {
  if (!tab || tab.id === undefined) return false;
  if (!isWebUrl(tab.url)) {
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
    socket.send(JSON.stringify({version: 1, instance, seq: ++seq, invalidateTab: tabId}));
  }
}

function invalidateSnapshotState() {
  const wasValid = snapshotValid;
  snapshotValid = false;
  lastValidSnapshotSeq = 0;
  lastSnapshotPayload = null;
  if (wasValid && socket?.readyState === WebSocket.OPEN) {
    socket.send(JSON.stringify({version: 1, instance, seq: ++seq, invalidateAll: true}));
  }
}

function sendKeepalive() {
  if (socket?.readyState !== WebSocket.OPEN) return;
  const payload = {version: 1, instance, seq: ++seq, heartbeat: true, snapshotValid};
  if (snapshotValid) payload.snapshotSeq = lastValidSnapshotSeq;
  socket.send(JSON.stringify(payload));
}

function hasCompleteFrameCache() {
  if (needsFullRefresh || dirtyTabs.size > 0) return false;
  for (const tabId of tabCache.keys()) {
    if (!frameCache.has(tabId)) return false;
  }
  return true;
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
    chrome.tabs.query({}),
    chrome.debugger.getTargets(),
    chrome.windows.getAll(),
  ]);
  if (!isRunActive(connGen, runId)) {
    return {aborted: true, hadFailure: false, hadStale: false};
  }

  const nextTabs = new Map();
  const webTabs = [];
  const staleTabs = new Set();
  for (const t of tabs) {
    if (t.id === undefined || removed.has(t.id) || !isWebUrl(t.url)) continue;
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

  const nextTargets = new Map();
  for (const t of targets) {
    if (t.tabId !== undefined && !removed.has(t.tabId)) {
      nextTargets.set(t.tabId, t.id);
    }
  }

  const nextBounds = new Map();
  for (const w of windows) {
    if (w.id !== undefined) {
      nextBounds.set(w.id, normalizeBounds(w));
    }
  }

  const frameResults = await Promise.all(
    webTabs.map(async ({tabId, expectedGen}) => {
      try {
        const frames = await chrome.webNavigation.getAllFrames({tabId});
        if (!Array.isArray(frames)) {
          return {tabId, expectedGen, ok: false, frames: null};
        }
        return {tabId, expectedGen, ok: true, frames: normalizeFrames(frames)};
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

  targetByTab.clear();
  for (const [id, targetId] of nextTargets) {
    if (!removed.has(id)) targetByTab.set(id, targetId);
  }

  windowBounds.clear();
  for (const [id, b] of nextBounds) {
    windowBounds.set(id, b);
  }

  let hadFailure = false;
  let hadStale = false;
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

  return {aborted: false, hadFailure, hadStale};
}

async function refreshDirtyTabs(dirtyIds, connGen, runId, removed) {
  let hadFailure = false;
  let hadStale = false;
  const failedIds = new Set();

  const unresolvedIds = dirtyIds.filter(id => !tabCache.has(id) && !removed.has(id));
  if (unresolvedIds.length > 0 && typeof chrome.tabs.get === 'function') {
    const resolved = await Promise.all(
      unresolvedIds.map(async tabId => {
        const callGen = getTabGeneration(tabId);
        try {
          const tab = await chrome.tabs.get(tabId);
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

  let webDirtyIds = dirtyIds.filter(id => tabCache.has(id) && !removed.has(id) && !failedIds.has(id));
  if (webDirtyIds.some(id => !targetByTab.has(id))) {
    const targets = await chrome.debugger.getTargets();
    if (!isRunActive(connGen, runId)) {
      return {aborted: true, hadFailure: false, hadStale: false};
    }
    for (const t of targets) {
      if (t.tabId !== undefined && !removed.has(t.tabId)) {
        targetByTab.set(t.tabId, t.id);
      }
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
    const windows = await chrome.windows.getAll();
    if (!isRunActive(connGen, runId)) {
      return {aborted: true, hadFailure: false, hadStale: false};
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
          const frames = await chrome.webNavigation.getAllFrames({tabId});
          if (!Array.isArray(frames)) {
            return {tabId, callGen, ok: false, frames: null};
          }
          return {tabId, callGen, ok: true, frames: normalizeFrames(frames)};
        } catch {
          return {tabId, callGen, ok: false, frames: null};
        }
      }),
    );
    if (!isRunActive(connGen, runId)) {
      return {aborted: true, hadFailure: false, hadStale: false};
    }
    for (const {tabId, callGen, ok, frames} of results) {
      if (removed.has(tabId) || !tabCache.has(tabId)) continue;
      if (getTabGeneration(tabId) !== callGen) {
        frameCache.delete(tabId);
        dirtyTabs.add(tabId);
        hadStale = true;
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

  return {aborted: false, hadFailure, hadStale};
}

async function snapshot(reason) {
  if (socket?.readyState !== WebSocket.OPEN) return;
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

  const doFull = needsFullRefresh;
  const dirtyIds = doFull ? [] : [...dirtyTabs];
  if (doFull) {
    needsFullRefresh = false;
    dirtyTabs.clear();
  } else {
    dirtyTabs.clear();
  }

  try {
    let result = {aborted: false, hadFailure: false, hadStale: false};
    if (doFull) {
      result = await refreshFullCache(connGen, runId, removed);
    } else if (dirtyIds.length > 0) {
      result = await refreshDirtyTabs(dirtyIds, connGen, runId, removed);
    } else {
      let missingWindow = false;
      for (const t of tabCache.values()) {
        if (t.windowId !== undefined && !windowBounds.has(t.windowId)) {
          missingWindow = true;
          break;
        }
      }
      if (missingWindow) {
        const windows = await chrome.windows.getAll();
        if (!isRunActive(connGen, runId)) return;
        for (const w of windows) {
          if (w.id !== undefined) windowBounds.set(w.id, normalizeBounds(w));
        }
      }
    }

    if (result.aborted || !isRunActive(connGen, runId)) return;

    if (result.hadFailure) {
      invalidateSnapshotState();
      if (!doFull && retryAttempt >= 2) {
        needsFullRefresh = true;
      }
      scheduleRetry('retry');
      return;
    }

    if (!hasCompleteFrameCache()) {
      if (pendingReason === null && debounceTimer === null) {
        pendingReason = 'stale-refresh';
        pendingIsBoundsOnly = false;
      }
      return;
    }

    retryAttempt = 0;
    const blockedTabs = [...blocked].sort((a, b) => a - b);
    const rows = buildRows();
    const payloadKey = JSON.stringify({blockedTabs, tabs: rows});
    if (snapshotValid && payloadKey === lastSnapshotPayload) return;
    lastSnapshotPayload = payloadKey;
    const nextSeq = ++seq;
    snapshotValid = true;
    lastValidSnapshotSeq = nextSeq;
    socket.send(JSON.stringify({version: 1, instance, seq: nextSeq, reason, blockedTabs, tabs: rows}));
  } catch (e) {
    if (!isRunActive(connGen, runId)) return;
    if (doFull) {
      needsFullRefresh = true;
    } else {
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
      if (pendingReason !== null && debounceTimer === null && retryTimer === null && socket?.readyState === WebSocket.OPEN) {
        const nextReason = pendingReason;
        pendingReason = null;
        pendingIsBoundsOnly = false;
        snapshot(nextReason);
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
    currentRemovedSet = null;
    clearScheduledSnapshot();
    clearRetryTimer();
    retryAttempt = 0;
    needsFullRefresh = true;
    snapshotValid = false;
    lastValidSnapshotSeq = 0;
    lastSnapshotPayload = null;
    snapshot('connected');
  };
  ws.onclose = () => {
    if (socket !== ws) return;
    connectionGeneration++;
    inFlightRunId = 0;
    currentRemovedSet = null;
    clearScheduledSnapshot();
    clearRetryTimer();
    retryAttempt = 0;
    snapshotValid = false;
    lastValidSnapshotSeq = 0;
    lastSnapshotPayload = null;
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
  scheduleSnapshot('navigation-error');
});
chrome.webNavigation.onCompleted.addListener(d => {
  if (d?.tabId !== undefined) {
    bumpTabGeneration(d.tabId);
    dirtyTabs.add(d.tabId);
  }
  scheduleSnapshot('completed');
});
chrome.webNavigation.onTabReplaced.addListener(d => {
  if (d?.replacedTabId !== undefined) {
    blocked.delete(d.replacedTabId);
    bumpTabGeneration(d.replacedTabId);
    if (currentRemovedSet) currentRemovedSet.add(d.replacedTabId);
    removeTabFromCache(d.replacedTabId);
  }
  if (d?.tabId !== undefined) {
    bumpTabGeneration(d.tabId);
  }
  needsFullRefresh = true;
  scheduleSnapshot('replaced');
});
chrome.tabs.onRemoved.addListener(id => {
  blocked.delete(id);
  bumpTabGeneration(id);
  if (currentRemovedSet) currentRemovedSet.add(id);
  removeTabFromCache(id);
  sendInvalidateTab(id);
  scheduleSnapshot('removed');
});
chrome.tabs.onUpdated.addListener((tabId, changeInfo, tab) => {
  const hasUrl = Boolean(changeInfo?.url);
  const url = changeInfo?.url ?? tab?.url ?? tabCache.get(tabId)?.url ?? '';
  const isCompleteWeb = changeInfo?.status === 'complete' && isWebUrl(url);
  if (!hasUrl && !isCompleteWeb) return;
  bumpTabGeneration(tabId);
  if (hasUrl && !isWebUrl(changeInfo.url)) {
    if (currentRemovedSet) currentRemovedSet.add(tabId);
    if (!tabCache.has(tabId)) return;
    removeTabFromCache(tabId);
    scheduleSnapshot('updated');
    return;
  }
  if (tab) {
    upsertTab({...tab, id: tab.id ?? tabId, url: tab.url || url});
  } else if (tabCache.has(tabId)) {
    tabCache.get(tabId).url = url;
  }
  dirtyTabs.add(tabId);
  scheduleSnapshot('updated');
});
chrome.tabs.onAttached.addListener((tabId, attachInfo) => {
  const cached = tabCache.get(tabId);
  if (cached && attachInfo?.newWindowId !== undefined) {
    cached.windowId = attachInfo.newWindowId;
  }
  scheduleSnapshot('attached');
});
chrome.tabs.onDetached.addListener(() => scheduleSnapshot('detached'));
chrome.windows.onBoundsChanged.addListener(win => {
  if (win && win.id !== undefined) {
    windowBounds.set(win.id, normalizeBounds(win));
  }
  scheduleSnapshot('bounds', true);
});
setInterval(sendKeepalive, KEEPALIVE_INTERVAL_MS);
connect();
