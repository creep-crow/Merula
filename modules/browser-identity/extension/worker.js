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
let needsPeriodicReconcile = false;
let needsTargetRefresh = false;
let overTabCap = false;
let snapshotValid = false;
let lastValidSnapshotSeq = 0;
let lastSnapshotDigest = null;
let lastActivityAt = 0;
let lastReconcileAt = 0;
let keepaliveTick = 0;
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
const MAX_FRAME_DISCOVERY_CONCURRENCY = 16;
const RETRY_BASE_DELAY_MS = 250;
const RETRY_MAX_DELAY_MS = 4000;
const WEB_URL_RE = /^(https?|file):/;

const blocked = new Set();
const tabCache = new Map();
const frameCache = new Map();
const frameDigestCache = new Map();
const targetDigestCache = new Map();
const boundsDigestCache = new Map();
const tabVerifiedAt = new Map();
const targetByTab = new Map();
const windowBounds = new Map();
const dirtyTabs = new Set();
const tabGenerations = new Map();

const imul = Math.imul;

function hashStringPair(str) {
  let h1 = 0x811c9dc5 | 0;
  let h2 = 0x9e3779b1 | 0;
  if (typeof str !== 'string') {
    h1 = imul(h1 ^ 0x01000001, 0x01000193);
    h2 = imul((h2 + 0x01000001) | 0, 0x85ebca6b);
    return [h1 >>> 0, h2 >>> 0];
  }
  const len = str.length;
  h1 = imul(h1 ^ len, 0x01000193);
  h2 = imul((h2 + len) | 0, 0x85ebca6b);
  for (let i = 0; i < len; i++) {
    const c = str.charCodeAt(i);
    h1 = imul(h1 ^ c, 0x01000193);
    h2 = imul((h2 + c) | 0, 0x85ebca6b);
  }
  return [h1 >>> 0, h2 >>> 0];
}

function computeFramesDigestTuple(frames) {
  let h1 = 0x811c9dc5 | 0;
  let h2 = 0x9e3779b1 | 0;
  let h3 = 0x85ebca77 | 0;
  let h4 = 0xc2b2ae3d | 0;
  if (!Array.isArray(frames)) {
    h1 = imul(h1 ^ 0x46524d00, 0x01000193);
    return [h1 >>> 0, h2 >>> 0, h3 >>> 0, h4 >>> 0];
  }
  const len = frames.length;
  h1 = imul(h1 ^ 0x46524d01, 0x01000193);
  h2 = imul((h2 + len) | 0, 0x85ebca6b);
  h3 = imul(h3 ^ len, 0xc2b2ae35);
  for (let i = 0; i < len; i++) {
    const f = frames[i];
    const fid = f.frameId | 0;
    const pfid = f.parentFrameId | 0;
    const pid = f.processId | 0;
    h1 = imul(h1 ^ fid, 0x01000193);
    h2 = imul((h2 + pfid) | 0, 0x85ebca6b);
    h3 = imul(h3 ^ pid, 0xc2b2ae35);
    h4 = (imul(h4 ^ (h1 >>> 13), 0x27d4eb2d) + fid + pfid + pid) | 0;
    const doc = f.documentId;
    if (typeof doc === 'string') {
      const dlen = doc.length;
      h1 = imul(h1 ^ dlen, 0x01000193);
      for (let k = 0; k < dlen; k++) {
        const c = doc.charCodeAt(k);
        h1 = imul(h1 ^ c, 0x01000193);
        h2 = imul((h2 + c) | 0, 0x85ebca6b);
      }
    } else {
      h1 = imul(h1 ^ 0x01000001, 0x01000193);
    }
    const lc = f.lifecycle;
    if (typeof lc === 'string') {
      const llen = lc.length;
      h3 = imul(h3 ^ llen, 0xc2b2ae35);
      for (let k = 0; k < llen; k++) {
        const c = lc.charCodeAt(k);
        h3 = imul(h3 ^ c, 0xc2b2ae35);
        h4 = (imul(h4 ^ c, 0x27d4eb2d) + c) | 0;
      }
    } else {
      h3 = imul(h3 ^ 0x01000001, 0xc2b2ae35);
    }
  }
  return [h1 >>> 0, h2 >>> 0, h3 >>> 0, h4 >>> 0];
}

function boundsFieldTag(v) {
  if (v === undefined) return 0;
  if (v === null) return 1;
  if (typeof v === 'number') return Number.isNaN(v) ? 3 : 2;
  return 4;
}

function computeBoundsDigestPair(b) {
  let h1 = 0x424e4401 | 0;
  let h2 = 0x9e3779b1 | 0;
  if (!b) return [0x424e4400, b === null ? 1 : 0];
  const st = b.state;
  const stTag = st === undefined ? 0 : st === null ? 1 : typeof st === 'string' ? 2 : 3;
  const tags =
    boundsFieldTag(b.left) |
    (boundsFieldTag(b.top) << 3) |
    (boundsFieldTag(b.width) << 6) |
    (boundsFieldTag(b.height) << 9) |
    (stTag << 12);
  h1 = imul(h1 ^ tags, 0x01000193);
  h2 = imul((h2 + tags) | 0, 0x85ebca6b);
  const l = b.left | 0;
  const t = b.top | 0;
  const w = b.width | 0;
  const h = b.height | 0;
  h1 = imul(h1 ^ l, 0x01000193);
  h2 = imul((h2 + t) | 0, 0x85ebca6b);
  h1 = imul(h1 ^ w, 0x01000193);
  h2 = imul((h2 + h) | 0, 0x85ebca6b);
  if (typeof st === 'string') {
    h1 = imul(h1 ^ st.length, 0x01000193);
    for (let i = 0; i < st.length; i++) {
      const c = st.charCodeAt(i);
      h1 = imul(h1 ^ c, 0x01000193);
      h2 = imul((h2 + c) | 0, 0x85ebca6b);
    }
  }
  return [h1 >>> 0, h2 >>> 0];
}

function setWindowBounds(windowId, bounds) {
  windowBounds.set(windowId, bounds);
  boundsDigestCache.set(windowId, computeBoundsDigestPair(bounds));
}

function clearWindowBounds() {
  windowBounds.clear();
  boundsDigestCache.clear();
}

function setTargetForTab(tabId, targetId) {
  targetByTab.set(tabId, targetId);
  const existing = targetDigestCache.get(tabId);
  if (!existing || existing.targetId !== targetId) {
    const [h1, h2] = hashStringPair(targetId);
    targetDigestCache.set(tabId, {targetId, h1, h2});
  }
}

function setCachedFrames(tabId, frames, verifiedNowMs) {
  frameCache.set(tabId, frames);
  frameDigestCache.set(tabId, computeFramesDigestTuple(frames));
  tabVerifiedAt.set(tabId, {at: verifiedNowMs, tick: keepaliveTick});
}

function deleteCachedFrames(tabId) {
  frameCache.delete(tabId);
  frameDigestCache.delete(tabId);
  tabVerifiedAt.delete(tabId);
}

function clearCachedFrames() {
  frameCache.clear();
  frameDigestCache.clear();
  tabVerifiedAt.clear();
}

function computeSnapshotDigest(blockedTabs, tabIds) {
  let h1 = 0x811c9dc5 | 0;
  let h2 = 0x9e3779b1 | 0;
  let h3 = 0x85ebca77 | 0;
  let h4 = 0xc2b2ae3d | 0;
  const blen = blockedTabs.length;
  h1 = imul(h1 ^ blen, 0x01000193);
  h2 = imul((h2 + blen) | 0, 0x85ebca6b);
  for (let i = 0; i < blen; i++) {
    const b = blockedTabs[i] | 0;
    h1 = imul(h1 ^ b, 0x01000193);
    h2 = imul((h2 + b) | 0, 0x85ebca6b);
  }
  const tlen = tabIds.length;
  h3 = imul(h3 ^ tlen, 0xc2b2ae35);
  h4 = (imul(h4 ^ tlen, 0x27d4eb2d) + tlen) | 0;
  for (let i = 0; i < tlen; i++) {
    const tabId = tabIds[i];
    const t = tabCache.get(tabId);
    const tid = t.tabId | 0;
    const wid = t.windowId === undefined ? -1 : (t.windowId | 0);
    const flags = (t.audible ? 2 : 0) | (t.active ? 1 : 0);
    h1 = imul(h1 ^ tid, 0x01000193);
    h2 = imul((h2 + wid) | 0, 0x85ebca6b);
    h3 = imul(h3 ^ flags, 0xc2b2ae35);
    const td = targetDigestCache.get(tabId);
    if (td) {
      h1 = imul(h1 ^ td.h1, 0x01000193);
      h2 = imul((h2 + td.h2) | 0, 0x85ebca6b);
    } else {
      h1 = imul(h1 ^ 0x01000001, 0x01000193);
    }
    const bd = boundsDigestCache.get(t.windowId);
    if (bd) {
      h3 = imul(h3 ^ bd[0], 0xc2b2ae35);
      h4 = (imul(h4 ^ bd[1], 0x27d4eb2d) + bd[0]) | 0;
    } else {
      h3 = imul(h3 ^ 0x424e4400, 0xc2b2ae35);
    }
    let fd = frameDigestCache.get(tabId);
    if (!fd) {
      fd = computeFramesDigestTuple(frameCache.get(tabId));
      frameDigestCache.set(tabId, fd);
    }
    h1 = imul(h1 ^ fd[0], 0x01000193);
    h2 = imul((h2 + fd[1]) | 0, 0x85ebca6b);
    h3 = imul(h3 ^ fd[2], 0xc2b2ae35);
    h4 = (imul(h4 ^ (h1 >>> 13), 0x27d4eb2d) + fd[3]) | 0;
  }
  h1 = imul(h1 ^ (h2 >>> 16), 0x01000193) >>> 0;
  h2 = imul(h2 ^ (h3 >>> 16), 0x85ebca6b) >>> 0;
  h3 = imul(h3 ^ (h4 >>> 16), 0xc2b2ae35) >>> 0;
  h4 = imul(h4 ^ (h1 >>> 16), 0x27d4eb2d) >>> 0;
  return (
    h1.toString(16).padStart(8, '0') +
    h2.toString(16).padStart(8, '0') +
    h3.toString(16).padStart(8, '0') +
    h4.toString(16).padStart(8, '0')
  );
}

async function mapWithConcurrency(items, limit, workerFn, shouldContinue) {
  if (items.length === 0) return [];
  const results = new Array(items.length);
  let nextIndex = 0;
  const workerCount = Math.min(Math.max(1, limit), items.length);
  const workers = Array.from({length: workerCount}, async () => {
    while (nextIndex < items.length) {
      if (shouldContinue && !shouldContinue()) return;
      const index = nextIndex++;
      results[index] = await workerFn(items[index], index);
    }
  });
  await Promise.all(workers);
  return results;
}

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
  for (let i = 0; i < frames.length; i++) {
    const f = frames[i];
    if (f && typeof f === 'object' && f.frameId === 0 && f.lifecycle === 'active' && f.processId >= 0 && Boolean(f.documentId)) {
      return true;
    }
  }
  return false;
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
    setTargetForTab(id, targetId);
  }
  for (const id of targetDigestCache.keys()) {
    if (!targetByTab.has(id)) targetDigestCache.delete(id);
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
  deleteCachedFrames(tabId);
  targetByTab.delete(tabId);
  targetDigestCache.delete(tabId);
  dirtyTabs.delete(tabId);
}

function sendInvalidateTab(tabId) {
  lastSnapshotDigest = null;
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
  lastSnapshotDigest = null;
  if (sendMessage && wasValid && socket?.readyState === WebSocket.OPEN) {
    lastActivityAt = Date.now();
    socket.send(JSON.stringify({version: 1, instance, seq: ++seq, invalidateAll: true}));
  }
}

function hasCompleteSnapshotState() {
  if (overTabCap || tabCache.size > MAX_SNAPSHOT_TABS) return false;
  if (needsFullRefresh || needsPeriodicReconcile || needsTargetRefresh || dirtyTabs.size > 0) return false;
  for (const tabId of tabCache.keys()) {
    if (!hasValidActiveTopFrame(frameCache.get(tabId))) return false;
    if (!hasValidTargetId(targetByTab.get(tabId))) return false;
  }
  return true;
}

function isTabVerificationStale(verified, nowMs) {
  if (!verified) return true;
  return keepaliveTick - verified.tick >= FRAME_RECONCILE_TICKS || nowMs - verified.at >= FRAME_RECONCILE_INTERVAL_MS;
}

function isTabVerificationExpired(verified, nowMs) {
  if (!verified) return false;
  return keepaliveTick - verified.tick >= MAX_UNVERIFIED_RECONCILE_TICKS || nowMs - verified.at >= MAX_UNVERIFIED_OWNERSHIP_MS;
}

function hasStaleTabVerification(nowMs) {
  for (const tabId of tabCache.keys()) {
    if (isTabVerificationStale(tabVerifiedAt.get(tabId), nowMs)) return true;
  }
  return false;
}

function hasExpiredTabVerification(nowMs) {
  for (const tabId of tabCache.keys()) {
    if (isTabVerificationExpired(tabVerifiedAt.get(tabId), nowMs)) return true;
  }
  return false;
}

function isReconcileDue(nowMs = Date.now()) {
  if (overTabCap || tabCache.size > MAX_SNAPSHOT_TABS) return false;
  return (
    keepaliveTicksSinceReconcile >= FRAME_RECONCILE_TICKS ||
    (lastReconcileAt > 0 && nowMs - lastReconcileAt >= FRAME_RECONCILE_INTERVAL_MS) ||
    hasStaleTabVerification(nowMs)
  );
}

function isUnverifiedOwnershipExpired(nowMs = Date.now()) {
  if (overTabCap || tabCache.size > MAX_SNAPSHOT_TABS) return false;
  return (
    keepaliveTicksSinceReconcile >= MAX_UNVERIFIED_RECONCILE_TICKS ||
    (lastReconcileAt > 0 && nowMs - lastReconcileAt >= MAX_UNVERIFIED_OWNERSHIP_MS) ||
    hasExpiredTabVerification(nowMs)
  );
}

function isOwnershipUncertain() {
  return inFlightDiscovery || !hasCompleteSnapshotState();
}

function enterOverTabCap() {
  overTabCap = true;
  needsFullRefresh = false;
  needsPeriodicReconcile = false;
  needsTargetRefresh = false;
  dirtyTabs.clear();
  clearCachedFrames();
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
  lastSnapshotDigest = null;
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
  keepaliveTick++;
  keepaliveTicksSinceReconcile++;
  const reconcileDue = isReconcileDue(nowMs);
  const unverifiedExpired = isUnverifiedOwnershipExpired(nowMs);
  const uncertain = isOwnershipUncertain();
  if (!unverifiedExpired && !keepaliveDeferred && uncertain) {
    const deferBudgetMs = getKeepaliveDeferBudgetMs(nowMs);
    if (deferBudgetMs > 0) {
      if (reconcileDue && (inFlightRunId === 0 || !inFlightIsFull)) {
        needsPeriodicReconcile = true;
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
  if (unverifiedExpired || uncertain) {
    invalidateSnapshotState(false);
  }
  const payload = {version: 1, instance, seq: ++seq, heartbeat: true, snapshotValid};
  if (snapshotValid) payload.snapshotSeq = lastValidSnapshotSeq;
  lastActivityAt = nowMs;
  socket.send(JSON.stringify(payload));
  if (reconcileDue) {
    if (inFlightRunId === 0 || !inFlightIsFull) {
      needsPeriodicReconcile = true;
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

function buildRows(sortedTabIds = [...tabCache.keys()].sort((a, b) => a - b)) {
  return sortedTabIds.map(tabId => {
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

async function refreshFullCache(connGen, runId, removed, {periodicOnly = false, dirtySet = null} = {}) {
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

  const checkNowMs = Date.now();
  const nextTabs = new Map();
  const webTabs = [];
  const preservedFrames = [];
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
    if (
      periodicOnly &&
      !(dirtySet && dirtySet.has(t.id)) &&
      hasValidActiveTopFrame(frameCache.get(t.id)) &&
      !isTabVerificationStale(tabVerifiedAt.get(t.id), checkNowMs)
    ) {
      preservedFrames.push({
        tabId: t.id,
        expectedGen,
        frames: frameCache.get(t.id),
        digest: frameDigestCache.get(t.id),
        verified: tabVerifiedAt.get(t.id),
      });
    } else {
      webTabs.push({tabId: t.id, expectedGen});
    }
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
    clearWindowBounds();
    for (const [id, b] of nextBounds) {
      setWindowBounds(id, b);
    }
    clearCachedFrames();
    return {aborted: false, hadFailure: false, hadStale: false, overCap: tabCache.size > MAX_SNAPSHOT_TABS};
  }

  const frameResults = await mapWithConcurrency(
    webTabs,
    MAX_FRAME_DISCOVERY_CONCURRENCY,
    async ({tabId, expectedGen}) => {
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
    },
    () => isRunActive(connGen, runId),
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

  clearWindowBounds();
  for (const [id, b] of nextBounds) {
    setWindowBounds(id, b);
  }

  const verifiedNowMs = Date.now();
  clearCachedFrames();
  for (const {tabId, expectedGen, frames, digest, verified} of preservedFrames) {
    if (removed.has(tabId) || !tabCache.has(tabId)) continue;
    if (getTabGeneration(tabId) !== expectedGen) {
      dirtyTabs.add(tabId);
      hadStale = true;
    } else {
      frameCache.set(tabId, frames);
      frameDigestCache.set(tabId, digest || computeFramesDigestTuple(frames));
      if (verified) tabVerifiedAt.set(tabId, verified);
    }
  }
  for (const {tabId, expectedGen, ok, frames} of frameResults) {
    if (removed.has(tabId) || !tabCache.has(tabId)) continue;
    if (getTabGeneration(tabId) !== expectedGen) {
      dirtyTabs.add(tabId);
      hadStale = true;
    } else if (!ok) {
      dirtyTabs.add(tabId);
      hadFailure = true;
    } else {
      setCachedFrames(tabId, frames, verifiedNowMs);
    }
  }
  for (const tabId of staleTabs) {
    if (!removed.has(tabId) && tabCache.has(tabId)) {
      deleteCachedFrames(tabId);
      dirtyTabs.add(tabId);
      hadStale = true;
    }
  }

  if (tabCache.size > MAX_SNAPSHOT_TABS) {
    clearCachedFrames();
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
    const resolved = await mapWithConcurrency(
      unresolvedIds,
      MAX_FRAME_DISCOVERY_CONCURRENCY,
      async tabId => {
        const callGen = getTabGeneration(tabId);
        try {
          const tab = await withDeadline(chrome.tabs.get(tabId), 'tabs.get');
          if (!tab) return {tabId, callGen, ok: false, tab: null};
          return {tabId, callGen, ok: true, tab};
        } catch {
          return {tabId, callGen, ok: false, tab: null};
        }
      },
      () => isRunActive(connGen, runId),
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
      if (w.id !== undefined) setWindowBounds(w.id, normalizeBounds(w));
    }
  }

  webDirtyIds = dirtyIds.filter(id => tabCache.has(id) && !removed.has(id) && !failedIds.has(id));
  if (webDirtyIds.length > 0) {
    const results = await mapWithConcurrency(
      webDirtyIds,
      MAX_FRAME_DISCOVERY_CONCURRENCY,
      async tabId => {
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
      },
      () => isRunActive(connGen, runId),
    );
    if (!isRunActive(connGen, runId)) {
      return {aborted: true, hadFailure: false, hadStale: false};
    }
    const verifiedNowMs = Date.now();
    for (const {tabId, callGen, ok, discarded, frames} of results) {
      if (removed.has(tabId) || !tabCache.has(tabId)) continue;
      if (getTabGeneration(tabId) !== callGen) {
        deleteCachedFrames(tabId);
        dirtyTabs.add(tabId);
        hadStale = true;
      } else if (discarded) {
        blocked.delete(tabId);
        removeTabFromCache(tabId);
      } else if (!ok) {
        deleteCachedFrames(tabId);
        failedIds.add(tabId);
        hadFailure = true;
      } else {
        setCachedFrames(tabId, frames, verifiedNowMs);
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

  const explicitFull = needsFullRefresh;
  const doFull = explicitFull || needsPeriodicReconcile || isReconcileDue(Date.now());
  const periodicOnly = doFull && !explicitFull;
  inFlightIsFull = doFull;
  const doTargetRefresh = !doFull && needsTargetRefresh;
  const dirtySet = dirtyTabs.size > 0 ? new Set(dirtyTabs) : null;
  const dirtyIds = doFull ? [] : [...dirtyTabs];
  if (doFull) {
    needsFullRefresh = false;
    needsPeriodicReconcile = false;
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
      result = await refreshFullCache(connGen, runId, removed, {periodicOnly, dirtySet});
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
          if (w.id !== undefined) setWindowBounds(w.id, normalizeBounds(w));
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
    const tabIds = [...tabCache.keys()].sort((a, b) => a - b);
    const digest = computeSnapshotDigest(blockedTabs, tabIds);
    if (snapshotValid && digest === lastSnapshotDigest) {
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
    const rows = buildRows(tabIds);
    lastSnapshotDigest = digest;
    const nextSeq = ++seq;
    snapshotValid = true;
    lastValidSnapshotSeq = nextSeq;
    lastActivityAt = Date.now();
    socket.send(JSON.stringify({version: 1, instance, seq: nextSeq, reason, blockedTabs, tabs: rows}));
  } catch (e) {
    if (!isRunActive(connGen, runId)) return;
    if (doFull) {
      if (explicitFull) needsFullRefresh = true;
      else needsPeriodicReconcile = true;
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
    needsPeriodicReconcile = false;
    needsTargetRefresh = false;
    overTabCap = false;
    snapshotValid = false;
    lastValidSnapshotSeq = 0;
    lastSnapshotDigest = null;
    clearCachedFrames();
    lastActivityAt = Date.now();
    lastReconcileAt = 0;
    keepaliveTick = 0;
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
    needsPeriodicReconcile = false;
    needsTargetRefresh = false;
    overTabCap = false;
    snapshotValid = false;
    lastValidSnapshotSeq = 0;
    lastSnapshotDigest = null;
    clearCachedFrames();
    lastActivityAt = 0;
    lastReconcileAt = 0;
    keepaliveTick = 0;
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
    setWindowBounds(win.id, normalizeBounds(win));
  }
  scheduleSnapshot('bounds', true);
});
setInterval(sendKeepalive, KEEPALIVE_INTERVAL_MS);
connect();
