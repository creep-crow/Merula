// Modified by the Merula project, 2026-12-28. See MODIFICATIONS.md.
// Identity/lifecycle only. No tabCapture, getUserMedia or audio processing.
let socket = null;
let instance = '';
let seq = 0;
let revision = 0;
let debounceTimer = null;
let debounceIsBoundsOnly = false;
let snapshotInFlight = false;
let pendingReason = null;
let pendingIsBoundsOnly = false;
let needsFullRefresh = true;
let lastSnapshotPayload = null;

const SNAPSHOT_DEBOUNCE_MS = 75;
const BOUNDS_DEBOUNCE_MS = 250;
const KEEPALIVE_INTERVAL_MS = 1000;
const WEB_URL_RE = /^(https?|file):/;

const blocked = new Set();
const tabCache = new Map();
const frameCache = new Map();
const targetByTab = new Map();
const windowBounds = new Map();
const dirtyTabs = new Set();
const removedDuringFlight = new Set();

function isWebUrl(url) {
  return WEB_URL_RE.test(url || '');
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

function sendKeepalive() {
  if (socket?.readyState !== WebSocket.OPEN) return;
  socket.send(JSON.stringify({version: 1, instance, seq: ++seq, heartbeat: true}));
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
      frames: frameCache.get(tabId) || [],
    };
  });
}

async function refreshFullCache() {
  const [tabs, targets, windows] = await Promise.all([
    chrome.tabs.query({}),
    chrome.debugger.getTargets(),
    chrome.windows.getAll(),
  ]);
  const nextTabs = new Map();
  const webTabs = [];
  for (const t of tabs) {
    if (t.id !== undefined && isWebUrl(t.url) && !removedDuringFlight.has(t.id)) {
      nextTabs.set(t.id, {
        tabId: t.id,
        windowId: t.windowId,
        url: t.url,
        audible: !!t.audible,
        active: !!t.active,
      });
      webTabs.push(t);
    }
  }
  const nextTargets = new Map();
  for (const t of targets) {
    if (t.tabId !== undefined && !removedDuringFlight.has(t.tabId)) {
      nextTargets.set(t.tabId, t.id);
    }
  }
  const nextBounds = new Map();
  for (const w of windows) {
    if (w.id !== undefined) {
      nextBounds.set(w.id, normalizeBounds(w));
    }
  }
  const frameEntries = await Promise.all(
    webTabs.map(async t => {
      const frames = await chrome.webNavigation.getAllFrames({tabId: t.id}).catch(() => []);
      return [t.id, normalizeFrames(frames)];
    }),
  );

  tabCache.clear();
  for (const [id, entry] of nextTabs) {
    if (!removedDuringFlight.has(id)) tabCache.set(id, entry);
  }
  targetByTab.clear();
  for (const [id, targetId] of nextTargets) {
    if (!removedDuringFlight.has(id)) targetByTab.set(id, targetId);
  }
  windowBounds.clear();
  for (const [id, b] of nextBounds) {
    windowBounds.set(id, b);
  }
  frameCache.clear();
  for (const [id, frames] of frameEntries) {
    if (tabCache.has(id) && !removedDuringFlight.has(id)) {
      frameCache.set(id, frames);
    }
  }
}

async function refreshDirtyTabs(dirtyIds) {
  const unresolvedIds = dirtyIds.filter(id => !tabCache.has(id));
  if (unresolvedIds.length > 0 && typeof chrome.tabs.get === 'function') {
    await Promise.all(
      unresolvedIds.map(async tabId => {
        const tab = await chrome.tabs.get(tabId).catch(() => null);
        if (tab && !removedDuringFlight.has(tabId)) upsertTab(tab);
      }),
    );
  }

  const webDirtyIds = dirtyIds.filter(id => tabCache.has(id) && !removedDuringFlight.has(id));
  if (webDirtyIds.some(id => !targetByTab.has(id))) {
    const targets = await chrome.debugger.getTargets();
    for (const t of targets) {
      if (t.tabId !== undefined && !removedDuringFlight.has(t.tabId)) {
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
    for (const w of windows) {
      if (w.id !== undefined) windowBounds.set(w.id, normalizeBounds(w));
    }
  }

  if (webDirtyIds.length > 0) {
    const results = await Promise.all(
      webDirtyIds.map(async tabId => {
        const frames = await chrome.webNavigation.getAllFrames({tabId}).catch(() => []);
        return [tabId, normalizeFrames(frames)];
      }),
    );
    for (const [tabId, frames] of results) {
      if (tabCache.has(tabId) && !removedDuringFlight.has(tabId)) {
        frameCache.set(tabId, frames);
      }
    }
  }
}

async function snapshot(reason) {
  if (socket?.readyState !== WebSocket.OPEN) return;
  if (snapshotInFlight) {
    pendingReason = reason;
    pendingIsBoundsOnly = false;
    return;
  }
  snapshotInFlight = true;
  removedDuringFlight.clear();
  const rev = ++revision;
  const doFull = needsFullRefresh;
  const dirtyIds = doFull ? [] : [...dirtyTabs];
  if (doFull) {
    needsFullRefresh = false;
    dirtyTabs.clear();
  } else {
    dirtyTabs.clear();
  }
  try {
    if (doFull) {
      await refreshFullCache();
    } else if (dirtyIds.length > 0) {
      await refreshDirtyTabs(dirtyIds);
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
        for (const w of windows) {
          if (w.id !== undefined) windowBounds.set(w.id, normalizeBounds(w));
        }
      }
    }

    if (rev !== revision || socket?.readyState !== WebSocket.OPEN) return;
    const blockedTabs = [...blocked].sort((a, b) => a - b);
    const rows = buildRows();
    const payloadKey = JSON.stringify({blockedTabs, tabs: rows});
    if (payloadKey === lastSnapshotPayload) return;
    lastSnapshotPayload = payloadKey;
    socket.send(JSON.stringify({version: 1, instance, seq: ++seq, reason, blockedTabs, tabs: rows}));
  } catch (e) {
    if (doFull) needsFullRefresh = true;
    console.debug('Merula identity snapshot', String(e));
  } finally {
    snapshotInFlight = false;
    removedDuringFlight.clear();
    if (pendingReason !== null && debounceTimer === null && socket?.readyState === WebSocket.OPEN) {
      const nextReason = pendingReason;
      pendingReason = null;
      pendingIsBoundsOnly = false;
      snapshot(nextReason);
    }
  }
}

function scheduleSnapshot(reason, boundsOnly = false) {
  if (socket?.readyState !== WebSocket.OPEN) return;
  if (boundsOnly && debounceTimer !== null && !debounceIsBoundsOnly) {
    return;
  }
  if (boundsOnly && snapshotInFlight && pendingReason !== null && !pendingIsBoundsOnly) {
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
    if (snapshotInFlight || pendingReason === null) return;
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
  if (details.frameId === 0) {
    blocked.add(details.tabId);
    sendInvalidateTab(details.tabId);
  }
  if (details.tabId !== undefined) dirtyTabs.add(details.tabId);
  scheduleSnapshot('navigation-start');
}

function committed(details) {
  if (details.frameId === 0) blocked.delete(details.tabId);
  if (details.tabId !== undefined) dirtyTabs.add(details.tabId);
  scheduleSnapshot('committed');
}

async function connect() {
  const stored = await chrome.storage.session.get('instance');
  instance = stored.instance || crypto.randomUUID();
  if (!stored.instance) await chrome.storage.session.set({instance});
  const settings = await chrome.storage.local.get('port');
  const port = Number(settings.port) || 8884;
  socket = new WebSocket('ws://127.0.0.1:' + port + '/identity');
  socket.onopen = () => {
    clearScheduledSnapshot();
    needsFullRefresh = true;
    lastSnapshotPayload = null;
    snapshot('connected');
  };
  socket.onclose = () => {
    clearScheduledSnapshot();
    socket = null;
    setTimeout(connect, 1000);
  };
  socket.onerror = () => socket?.close();
}

chrome.webNavigation.onBeforeNavigate.addListener(invalidate);
chrome.webNavigation.onCommitted.addListener(committed);
chrome.webNavigation.onErrorOccurred.addListener(d => {
  if (d.frameId === 0) blocked.delete(d.tabId);
  if (d.tabId !== undefined) dirtyTabs.add(d.tabId);
  scheduleSnapshot('navigation-error');
});
chrome.webNavigation.onCompleted.addListener(d => {
  if (d?.tabId !== undefined) dirtyTabs.add(d.tabId);
  scheduleSnapshot('completed');
});
chrome.webNavigation.onTabReplaced.addListener(d => {
  if (d?.replacedTabId !== undefined) {
    blocked.delete(d.replacedTabId);
    removeTabFromCache(d.replacedTabId);
  }
  needsFullRefresh = true;
  scheduleSnapshot('replaced');
});
chrome.tabs.onRemoved.addListener(id => {
  blocked.delete(id);
  if (snapshotInFlight) removedDuringFlight.add(id);
  removeTabFromCache(id);
  sendInvalidateTab(id);
  scheduleSnapshot('removed');
});
chrome.tabs.onUpdated.addListener((tabId, changeInfo, tab) => {
  const hasUrl = Boolean(changeInfo?.url);
  const url = changeInfo?.url ?? tab?.url ?? tabCache.get(tabId)?.url ?? '';
  const isCompleteWeb = changeInfo?.status === 'complete' && isWebUrl(url);
  if (!hasUrl && !isCompleteWeb) return;
  if (hasUrl && !isWebUrl(changeInfo.url)) {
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
