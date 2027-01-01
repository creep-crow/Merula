import SofaLibraryClient, {
  isLibraryEntryAccepted,
  libraryEntryRoleLabel,
  libraryEntryStatus,
  libraryEntryStatusLabel,
  normalizeLibraryEntryRole,
} from './sofa-library.js';
import {t} from './i18n.js';
import {formatSofaCatalogError, formatSofaCatalogPack} from './i18n-mappers.js';

const append = (parent, ...children) => parent?.append?.(...children);
const el = (tag, text = '', attrs = {}) => {
  const node = globalThis.document?.createElement?.(tag);
  if (!node) return null;
  if (text !== '') node.textContent = text;
  for (const [key, value] of Object.entries(attrs)) {
    if (key === 'className') node.className = value;
    else if (key === 'dataset' && node.dataset) Object.assign(node.dataset, value);
    else if (value !== undefined && value !== null) node.setAttribute?.(key, String(value));
  }
  return node;
};
const accepted = isLibraryEntryAccepted;
const role = normalizeLibraryEntryRole;
export function isLibraryRoleApplicableForMode(entryOrRole, mode) {
  const entryRole = typeof entryOrRole === 'string' ? entryOrRole : role(entryOrRole);
  const activeMode = mode ?? 'hybrid';
  if (activeMode === 'brir') return entryRole === 'room';
  if (activeMode === 'hybrid') return entryRole === 'head';
  return false;
}
function modeMismatchNotice(entryRole) {
  return t(entryRole === 'room' ? 'config.sofaLibrary.roomRequiresBrir' : 'config.sofaLibrary.headRequiresHybrid');
}
const CATALOG_PHASE_KEYS = {
  downloading: 'config.sofaLibrary.catalogPhase.downloading',
  extracting: 'config.sofaLibrary.catalogPhase.extracting',
  scanning: 'config.sofaLibrary.catalogPhase.scanning',
  complete: 'config.sofaLibrary.catalogPhase.complete',
  cancelled: 'config.sofaLibrary.catalogPhase.cancelled',
  failed: 'config.sofaLibrary.catalogPhase.failed',
};
const TERMINAL_SCAN_STATUSES = new Set(['complete', 'completed', 'done', 'cancelled', 'error', 'failed']);
function isPendingScanResult(result) {
  if (!result || result.scanId === undefined || result.scanId === null || result.scanId === '') return false;
  const status = String(result.status ?? '').toLowerCase();
  return Boolean(status) && !TERMINAL_SCAN_STATUSES.has(status);
}

export class SofaLibraryPanel {
  constructor({container, client = new SofaLibraryClient(), getConfig = () => ({}), onChange = () => {}, onStartWizard = () => {}, onLibrariesChanged = () => {}, loadLibraries = null, scanTimeoutMs = null, scanPollIntervalMs = 250} = {}) {
    this.container = container;
    this.client = client;
    this.getConfig = getConfig;
    this.onChange = onChange;
    this.onStartWizard = typeof onStartWizard === 'function' ? onStartWizard : null;
    this.onLibrariesChanged = onLibrariesChanged;
    this.loadLibraries = typeof loadLibraries === 'function' ? loadLibraries : null;
    this.scanTimeoutMs = Number.isFinite(Number(scanTimeoutMs)) && Number(scanTimeoutMs) > 0 ? Number(scanTimeoutMs) : null;
    this.scanPollIntervalMs = Number.isFinite(Number(scanPollIntervalMs)) && Number(scanPollIntervalMs) >= 0 ? Number(scanPollIntervalMs) : 250;
    this.libraries = [];
    this.manifestRevision = null;
    this.error = null;
    this.profileNotice = '';
    this.statusText = '';
    this.statusTone = 'live';
    this.busyAction = null;
    this.pendingRemoveId = null;
    this.activeScanController = null;
    this.activeScanId = null;
    this.scanElapsedSeconds = 0;
    this.scanTimer = null;
    this.draftPath = '';
    this.draftName = '';
    this.pathValidationError = '';
    this.catalogPacks = [];
    this.catalogDefaultRoot = '';
    this.catalogError = null;
    this.catalogOpen = false;
    this.selectedPackIds = new Set();
    this.catalogDestination = '';
    this.catalogAutoScan = true;
    this.catalogAck = false;
    this.downloadActive = false;
    this.activeDownloadId = null;
    this.downloadStatusText = '';
    this.downloadStatusTone = 'live';
    this.downloadProgressValue = 0;
    this.downloadProgressMax = 0;
    this.downloadCancelRequested = false;
  }
  syncManifestRevision(payload) {
    const candidate = payload?.revision ?? payload?.library?.revision;
    if (candidate !== undefined && candidate !== null && Number.isFinite(Number(candidate))) {
      this.manifestRevision = Number(candidate);
    }
  }
  currentRevisionFor(library) {
    return this.manifestRevision ?? library?.revision;
  }
  summarizeLibraryCounts(library) {
    const entries = Array.isArray(library?.results) ? library.results : [];
    const heads = entries.filter(item => role(item) === 'head');
    const rooms = entries.filter(item => role(item) === 'room');
    const headAccepted = heads.filter(accepted).length;
    const roomAccepted = rooms.filter(accepted).length;
    return {
      headAccepted,
      headRejected: heads.length - headAccepted,
      roomAccepted,
      roomRejected: rooms.length - roomAccepted,
    };
  }
  isEntryFromDisabledLibrary(entry, library = null) {
    if (library?.enabled === false || entry?.enabled === false) return true;
    if (!entry) return false;
    const byRef = this.libraries.find(lib => Array.isArray(lib?.results) && lib.results.includes(entry));
    if (byRef) return byRef.enabled === false;
    const entryPath = entry?.path ?? entry?.sofaPath;
    if (!entryPath) return false;
    const matchingLibs = this.libraries.filter(
      lib => Array.isArray(lib?.results) && lib.results.some(item => (item?.path ?? item?.sofaPath) === entryPath),
    );
    return matchingLibs.length > 0 && matchingLibs.every(lib => lib.enabled === false);
  }
  currentBusyStatusText() {
    if (!this.busyAction) {
      if (this.downloadActive) return t('config.sofaLibrary.downloadBusyStatus');
      return this.statusText;
    }
    const {kind, label} = this.busyAction;
    if (kind === 'scan') return t('config.sofaLibrary.scanningStatus', {seconds: this.scanElapsedSeconds});
    if (kind === 'rescan') return t('config.sofaLibrary.rescanningStatus', {name: label, seconds: this.scanElapsedSeconds});
    if (kind === 'refresh') return t('config.sofaLibrary.refreshingStatus');
    if (kind === 'toggle') return t('config.sofaLibrary.updatingStatus', {name: label});
    if (kind === 'remove') return t('config.sofaLibrary.removingStatus', {name: label});
    return this.statusText;
  }
  updateStatusDom() {
    const textEl = this.container?.querySelector?.('[data-sofa-library-status-text]');
    if (textEl) textEl.textContent = this.currentBusyStatusText();
  }
  startScanTimer() {
    this.stopScanTimer();
    this.scanElapsedSeconds = 0;
    this.scanTimer = setInterval(() => {
      this.scanElapsedSeconds += 1;
      this.updateStatusDom();
    }, 1000);
    this.scanTimer?.unref?.();
  }
  stopScanTimer() {
    if (this.scanTimer !== null) {
      clearInterval(this.scanTimer);
      this.scanTimer = null;
    }
  }
  cancelActiveScan() {
    if (!this.activeScanController) return false;
    this.activeScanController.abort();
    return true;
  }
  async refreshCatalog() {
    if (typeof this.client?.catalog !== 'function') return this.catalogPacks;
    try {
      const result = await this.client.catalog();
      this.catalogPacks = Array.isArray(result?.packs) ? result.packs : [];
      this.catalogDefaultRoot = String(result?.defaultRoot ?? '');
      this.catalogError = null;
    } catch (error) {
      this.catalogError = error;
    }
    return this.catalogPacks;
  }
  async refresh(force = false) {
    try {
      const result = await (this.loadLibraries ? this.loadLibraries(force) : this.client.libraries());
      this.syncManifestRevision(result);
      this.libraries = Array.isArray(result?.libraries) ? result.libraries : [];
      if (this.pendingRemoveId && !this.libraries.some(item => item.id === this.pendingRemoveId)) {
        this.pendingRemoveId = null;
      }
      this.error = null;
    } catch (error) { this.error = error; }
    this.onLibrariesChanged(this.libraries);
    await this.refreshCatalog();
    this.render();
    return this.libraries;
  }
  async runRefresh() {
    if (this.busyAction || this.downloadActive) return this.libraries;
    this.busyAction = {kind: 'refresh', libraryId: null, label: ''};
    this.pathValidationError = '';
    this.error = null;
    this.statusText = '';
    this.statusTone = 'live';
    this.render();
    try {
      return await this.refresh(true);
    } finally {
      this.busyAction = null;
      this.render();
    }
  }
  updateCatalogStatusDom() {
    const statusEl = this.container?.querySelector?.('[data-sofa-catalog-status]');
    if (statusEl) {
      statusEl.textContent = this.downloadStatusText;
      statusEl.dataset.tone = this.downloadStatusTone;
    }
    const bar = this.container?.querySelector?.('[data-sofa-catalog-progress]');
    if (bar) {
      bar.hidden = !this.downloadActive;
      bar.max = Math.max(1, this.downloadProgressMax || 1);
      bar.value = Math.min(bar.max, this.downloadProgressValue || 0);
    }
  }
  async cancelActiveDownload() {
    this.downloadCancelRequested = true;
    if (this.activeDownloadId && typeof this.client?.cancelCatalogDownload === 'function') {
      await this.client.cancelCatalogDownload(this.activeDownloadId).catch(() => {});
    }
  }
  async downloadSelectedCatalog({packIds = [...this.selectedPackIds], destination = this.catalogDestination, autoScan = this.catalogAutoScan, acknowledgeLicense = this.catalogAck, intervalMs = 600} = {}) {
    const ids = (Array.isArray(packIds) ? packIds : []).filter(Boolean);
    if (!ids.length) {
      this.downloadStatusTone = 'error';
      this.downloadStatusText = t('config.sofaLibrary.catalogSelectFirst');
      this.render();
      return [];
    }
    if (!acknowledgeLicense) {
      this.downloadStatusTone = 'error';
      this.downloadStatusText = t('config.sofaLibrary.catalogAckRequired');
      this.render();
      return [];
    }
    const cleanRoot = String(destination ?? '').trim().replace(/^"(.*)"$/, '$1').trim().replace(/[\\/]+$/, '');
    this.downloadActive = true;
    this.downloadCancelRequested = false;
    this.downloadStatusTone = 'live';
    this.catalogOpen = true;
    this.render();
    const outcomes = [];
    let completedPacks = 0;
    try {
      for (let i = 0; i < ids.length; i += 1) {
        if (this.downloadCancelRequested) break;
        const packId = ids[i];
        const pack = this.catalogPacks.find(item => item.id === packId);
        const packName = pack?.name ?? packId;
        const displayPackName = pack ? formatSofaCatalogPack(pack).name : packId;
        const packDest = cleanRoot ? `${cleanRoot}/${packId}` : '';
        const started = await this.client.startCatalogDownload({packId, destination: packDest, name: packName, autoScan, acknowledgeLicense: true});
        this.activeDownloadId = started?.downloadId ?? null;
        const finalState = typeof this.client?.waitCatalogDownload === 'function' && this.activeDownloadId
          ? await this.client.waitCatalogDownload(this.activeDownloadId, {
            intervalMs,
            onProgress: state => {
              const phaseKey = CATALOG_PHASE_KEYS[String(state?.status ?? 'downloading').toLowerCase()] ?? CATALOG_PHASE_KEYS.downloading;
              const phase = t(phaseKey);
              this.downloadProgressValue = Number(state?.completed ?? 0);
              this.downloadProgressMax = Number(state?.total ?? pack?.subjectCount ?? 1);
              this.downloadStatusText = t('config.sofaLibrary.catalogProgress', {
                index: i + 1,
                totalPacks: ids.length,
                name: displayPackName,
                phase,
                completed: this.downloadProgressValue,
                total: this.downloadProgressMax,
                file: state?.currentFile ? String(state.currentFile) : '',
              });
              this.updateCatalogStatusDom();
            },
          })
          : started;
        outcomes.push(finalState);
        const status = String(finalState?.status ?? '').toLowerCase();
        if (status === 'complete' || status === 'completed' || status === 'done') {
          completedPacks += 1;
        } else if (status === 'cancelled') {
          this.downloadStatusTone = 'live';
          this.downloadStatusText = t('config.sofaLibrary.catalogPhase.cancelled');
          break;
        } else if (status === 'failed' || status === 'error') {
          const code = finalState?.error || 'CatalogDownloadFailed';
          throw Object.assign(new Error(code), {code});
        }
      }
      if (!this.downloadCancelRequested && completedPacks > 0) {
        this.downloadStatusTone = 'live';
        this.downloadStatusText = t('config.sofaLibrary.catalogDone', {count: completedPacks});
      }
      await this.refresh(true);
      return outcomes;
    } catch (error) {
      this.downloadStatusTone = 'error';
      this.downloadStatusText = formatSofaCatalogError(error);
      this.render();
      throw error;
    } finally {
      this.downloadActive = false;
      this.activeDownloadId = null;
      this.render();
    }
  }
  async awaitScanResult(initialResult, controller) {
    if (!isPendingScanResult(initialResult)) return initialResult;
    const scanId = initialResult.scanId;
    this.activeScanId = scanId;
    const signal = controller?.signal;
    const pollTimeoutMs = this.scanTimeoutMs ?? this.client?.scanTimeoutMs ?? 0;
    if (typeof this.client?.scanUntilDone === 'function') {
      return await this.client.scanUntilDone(scanId, {
        ...(signal ? {signal} : {}),
        intervalMs: this.scanPollIntervalMs,
        ...(pollTimeoutMs > 0 ? {timeoutMs: pollTimeoutMs} : {}),
      });
    }
    if (typeof this.client?.scanStatus === 'function') {
      const deadline = pollTimeoutMs > 0 ? Date.now() + pollTimeoutMs : 0;
      const makeAbortError = () => Object.assign(new Error('Scan cancelled'), {name: 'AbortError', code: 'ScanCancelled'});
      const makeTimeoutError = () => Object.assign(
        new Error(`Request timed out after ${Math.max(1, Math.round(pollTimeoutMs / 1000))}s`),
        {name: 'TimeoutError', code: 'RequestTimeout', timedOut: true, timeoutMs: pollTimeoutMs},
      );
      const cancelAndThrow = async error => {
        if (typeof this.client?.cancel === 'function') {
          await this.client.cancel(scanId).catch(() => {});
        }
        throw error;
      };
      const sleep = ms => new Promise((resolve, reject) => {
        if (signal?.aborted) {
          reject(makeAbortError());
          return;
        }
        const onAbort = () => {
          clearTimeout(timer);
          reject(makeAbortError());
        };
        const timer = setTimeout(() => {
          signal?.removeEventListener?.('abort', onAbort);
          resolve();
        }, ms);
        signal?.addEventListener?.('abort', onAbort, {once: true});
      });
      while (true) {
        if (signal?.aborted) return cancelAndThrow(makeAbortError());
        if (deadline > 0 && Date.now() >= deadline) return cancelAndThrow(makeTimeoutError());
        let state;
        try {
          state = await this.client.scanStatus(scanId, signal ? {signal} : undefined);
        } catch (error) {
          if (error?.name === 'AbortError' || signal?.aborted) return cancelAndThrow(makeAbortError());
          if (error?.name === 'TimeoutError' || error?.code === 'RequestTimeout') return cancelAndThrow(error);
          throw error;
        }
        const status = String(state?.status ?? '').toLowerCase();
        if (TERMINAL_SCAN_STATUSES.has(status)) return state;
        if (signal?.aborted) return cancelAndThrow(makeAbortError());
        if (deadline > 0 && Date.now() >= deadline) return cancelAndThrow(makeTimeoutError());
        const waitMs = deadline > 0 ? Math.min(this.scanPollIntervalMs, Math.max(1, deadline - Date.now())) : this.scanPollIntervalMs;
        try {
          await sleep(waitMs);
        } catch (error) {
          if (error?.name === 'AbortError' || signal?.aborted) return cancelAndThrow(makeAbortError());
          throw error;
        }
      }
    }
    return initialResult;
  }
  async scan(input, name = '', enabled = true) {
    if (this.busyAction || this.downloadActive) return null;
    const raw = String(input ?? '').trim();
    const trimmed = raw.replace(/^"(.*)"$/, '$1').trim();
    const cleanName = String(name ?? '').trim();
    this.draftPath = trimmed;
    this.draftName = cleanName;
    this.pathValidationError = '';
    const isFile = /\.sofa$/i.test(trimmed);
    const controller = typeof AbortController === 'function' ? new AbortController() : null;
    this.busyAction = {kind: 'scan', libraryId: null, label: cleanName || trimmed};
    this.activeScanController = controller;
    this.activeScanId = null;
    this.pendingRemoveId = null;
    this.error = null;
    this.statusText = '';
    this.statusTone = 'live';
    this.startScanTimer();
    this.render();
    try {
      const scanOptions = {
        root: isFile ? undefined : trimmed,
        name: cleanName,
        enabled,
        ...(controller ? {signal: controller.signal} : {}),
        ...(this.scanTimeoutMs !== null ? {timeoutMs: this.scanTimeoutMs} : {}),
      };
      const initialResult = await this.client.scan([{path: trimmed, kind: isFile ? 'file' : 'directory'}], scanOptions);
      if (initialResult?.scanId !== undefined && initialResult?.scanId !== null && initialResult?.scanId !== '') {
        this.activeScanId = initialResult.scanId;
      }
      const result = await this.awaitScanResult(initialResult, controller);
      const finalStatus = String(result?.status ?? '').toLowerCase();
      if (finalStatus === 'cancelled' || controller?.signal?.aborted) {
        this.error = null;
        this.statusText = t('config.sofaLibrary.scanCancelled');
        this.statusTone = 'live';
        return {...(result && typeof result === 'object' ? result : {}), cancelled: true};
      }
      if (finalStatus === 'failed' || finalStatus === 'error') {
        const code = result?.error || 'BinauralInspectFailed';
        throw Object.assign(new Error(code), {code, status: result?.status, body: result});
      }
      this.syncManifestRevision(initialResult);
      this.syncManifestRevision(result);
      const completedLibrary = result?.library ?? initialResult?.library ?? null;
      if (completedLibrary) {
        this.libraries = [...this.libraries.filter(item => item.id !== completedLibrary.id), completedLibrary];
      }
      this.draftPath = '';
      this.draftName = '';
      await this.refresh(true);
      const targetId = result?.library?.id ?? result?.libraryId ?? initialResult?.library?.id ?? initialResult?.libraryId ?? null;
      const refreshedLib = targetId ? this.libraries.find(item => item.id === targetId) : null;
      const summarySource = refreshedLib
        ?? result?.library
        ?? (Array.isArray(result?.results) ? {results: result.results} : null)
        ?? initialResult?.library
        ?? {results: initialResult?.results ?? []};
      this.statusText = t('config.sofaLibrary.scanCompleteSummary', this.summarizeLibraryCounts(summarySource));
      this.statusTone = 'live';
      return result;
    } catch (error) {
      if (error?.name === 'AbortError' || controller?.signal?.aborted) {
        this.error = null;
        this.statusText = t('config.sofaLibrary.scanCancelled');
        this.statusTone = 'live';
        return {cancelled: true};
      }
      if (error?.code === 'RequestTimeout' || error?.name === 'TimeoutError') {
        const seconds = Math.max(1, Math.round((error?.timeoutMs ?? this.scanTimeoutMs ?? this.client?.scanTimeoutMs ?? 120000) / 1000));
        this.error = null;
        this.statusText = t('config.sofaLibrary.scanTimedOut', {seconds});
        this.statusTone = 'error';
        throw error;
      }
      this.error = error;
      throw error;
    } finally {
      this.stopScanTimer();
      this.activeScanController = null;
      this.activeScanId = null;
      this.busyAction = null;
      this.render();
    }
  }
  async rescanLibrary(library) {
    if (this.busyAction || this.downloadActive || !library) return null;
    const controller = typeof AbortController === 'function' ? new AbortController() : null;
    this.busyAction = {kind: 'rescan', libraryId: library.id, label: library.name ?? library.id};
    this.activeScanController = controller;
    this.activeScanId = null;
    this.pendingRemoveId = null;
    this.error = null;
    this.statusText = '';
    this.statusTone = 'live';
    this.startScanTimer();
    this.render();
    try {
      const rescanOptions = {
        ...(controller ? {signal: controller.signal} : {}),
        ...(this.scanTimeoutMs !== null ? {timeoutMs: this.scanTimeoutMs} : {}),
      };
      const initialResult = await this.client.rescan(library.id, rescanOptions);
      if (initialResult?.scanId !== undefined && initialResult?.scanId !== null && initialResult?.scanId !== '') {
        this.activeScanId = initialResult.scanId;
      }
      const result = await this.awaitScanResult(initialResult, controller);
      const finalStatus = String(result?.status ?? '').toLowerCase();
      if (finalStatus === 'cancelled' || controller?.signal?.aborted) {
        this.error = null;
        this.statusText = t('config.sofaLibrary.scanCancelled');
        this.statusTone = 'live';
        return {...(result && typeof result === 'object' ? result : {}), cancelled: true};
      }
      if (finalStatus === 'failed' || finalStatus === 'error') {
        const code = result?.error || 'BinauralInspectFailed';
        throw Object.assign(new Error(code), {code, status: result?.status, body: result});
      }
      this.syncManifestRevision(initialResult);
      this.syncManifestRevision(result);
      await this.refresh(true);
      const targetId = result?.library?.id ?? result?.libraryId ?? initialResult?.library?.id ?? initialResult?.libraryId ?? library.id;
      const refreshedLib = this.libraries.find(item => item.id === targetId);
      const summarySource = refreshedLib
        ?? result?.library
        ?? (Array.isArray(result?.results) ? {results: result.results} : null)
        ?? initialResult?.library
        ?? library;
      this.statusText = t('config.sofaLibrary.scanCompleteSummary', this.summarizeLibraryCounts(summarySource));
      this.statusTone = 'live';
      return result;
    } catch (error) {
      if (error?.name === 'AbortError' || controller?.signal?.aborted) {
        this.error = null;
        this.statusText = t('config.sofaLibrary.scanCancelled');
        this.statusTone = 'live';
        return {cancelled: true};
      }
      if (error?.code === 'RequestTimeout' || error?.name === 'TimeoutError') {
        const seconds = Math.max(1, Math.round((error?.timeoutMs ?? this.scanTimeoutMs ?? this.client?.scanTimeoutMs ?? 120000) / 1000));
        this.error = null;
        this.statusText = t('config.sofaLibrary.scanTimedOut', {seconds});
        this.statusTone = 'error';
        return null;
      }
      this.error = error;
      return null;
    } finally {
      this.stopScanTimer();
      this.activeScanController = null;
      this.activeScanId = null;
      this.busyAction = null;
      this.render();
    }
  }
  async runAction(kind, library, action) {
    if (this.busyAction || this.downloadActive) return null;
    this.busyAction = {kind, libraryId: library?.id ?? null, label: library?.name ?? library?.id ?? ''};
    this.error = null;
    this.statusText = '';
    this.statusTone = 'live';
    this.render();
    try {
      const result = await action();
      this.syncManifestRevision(result);
      if (kind === 'remove') this.pendingRemoveId = null;
      await this.refresh(true);
      return result;
    } catch (error) {
      if (error?.status === 409 || error?.code === 'RevisionConflict') {
        this.pendingRemoveId = null;
        await this.refresh(true);
        this.error = null;
        this.statusText = t('config.sofaLibrary.revisionConflict');
        this.statusTone = 'warn';
        return null;
      }
      this.error = error;
      return null;
    } finally {
      this.busyAction = null;
      this.render();
    }
  }
  setProfile(entry, library = null) {
    const config = this.getConfig() ?? {};
    const mode = config.binaural?.mode ?? 'hybrid';
    const entryRole = role(entry);
    const path = entry?.path ?? entry?.sofaPath;
    if (!path) return false;
    if (this.isEntryFromDisabledLibrary(entry, library)) {
      this.profileNotice = t('config.sofaLibrary.disabledLibraryHint');
      this.render();
      return false;
    }
    if (!isLibraryRoleApplicableForMode(entryRole, mode)) {
      this.profileNotice = modeMismatchNotice(entryRole);
      this.render();
      return false;
    }
    this.profileNotice = '';
    if (config.binaural) config.binaural[entryRole === 'room' ? 'brirFile' : 'sofaFile'] = path;
    this.onChange(config, entry);
    this.render();
    return true;
  }
  render() {
    if (!this.container || !globalThis.document?.createElement) return this.container;
    this.container.replaceChildren?.();
    const isBusy = this.busyAction !== null || this.downloadActive;
    const isScanning = this.busyAction?.kind === 'scan' || this.busyAction?.kind === 'rescan';
    const isRefreshing = this.busyAction?.kind === 'refresh';
    const header = el('div', '', {className: 'sofa-library-header'});
    const heading = el('h3', t('config.sofaLibrary.title'));
    append(header, heading);
    if (this.manifestRevision !== null) {
      const revBadge = el('span', t('config.sofaLibrary.manifestRevision', {revision: this.manifestRevision}), {
        className: 'sofa-library-revision',
        dataset: {'sofaManifestRevision': String(this.manifestRevision)},
      });
      append(header, revBadge);
    }
    const form = el('form', '', {className: 'sofa-library-import', dataset: {'sofaLibraryForm': 'true'}});
    const path = el('input', '', {
      type: 'text',
      placeholder: t('config.sofaLibrary.path'),
      dataset: {'sofaLibraryInput': 'path'},
      'aria-label': t('config.sofaLibrary.path'),
      ...(this.pathValidationError ? {'aria-invalid': 'true', 'aria-describedby': 'sofa-library-path-error'} : {}),
    });
    const name = el('input', '', {type: 'text', placeholder: t('config.sofaLibrary.name'), dataset: {'sofaLibraryInput': 'name'}, 'aria-label': t('config.sofaLibrary.name')});
    if (path) {
      path.value = this.draftPath;
      path.disabled = isScanning || this.downloadActive;
      path.addEventListener?.('input', () => {
        this.draftPath = String(path.value ?? '');
        if (this.pathValidationError) {
          this.pathValidationError = '';
          path.removeAttribute?.('aria-invalid');
          path.removeAttribute?.('aria-describedby');
          const errNode = this.container?.querySelector?.('[data-sofa-library-path-error]');
          if (errNode?.remove) errNode.remove();
          else if (errNode) errNode.textContent = '';
        }
      });
    }
    if (name) {
      name.value = this.draftName;
      name.disabled = isScanning || this.downloadActive;
      name.addEventListener?.('input', () => { this.draftName = String(name.value ?? ''); });
    }
    const submit = el('button', t('config.sofaLibrary.scan'), {type: 'submit', dataset: {'sofaLibraryAction': 'scan'}});
    const refresh = el('button', t('config.sofaLibrary.refresh'), {type: 'button', dataset: {'sofaLibraryAction': 'refresh'}});
    if (submit) submit.disabled = isBusy;
    if (refresh) refresh.disabled = isBusy;
    append(form, path, name, submit, refresh);
    form?.addEventListener?.('submit', async event => {
      event.preventDefault?.();
      if (this.busyAction || this.downloadActive) return;
      const trimmedPath = String(path?.value ?? '').trim();
      if (!trimmedPath) {
        this.draftPath = String(path?.value ?? '');
        this.pathValidationError = t('config.sofaLibrary.pathRequired');
        this.render();
        const nextPath = this.container?.querySelector?.('[data-sofa-library-input="path"]');
        nextPath?.focus?.();
        return;
      }
      this.pathValidationError = '';
      try { await this.scan(trimmedPath, String(name?.value ?? '').trim()); } catch { /* render() already exposes the localized error */ }
    });
    refresh?.addEventListener?.('click', () => { void this.runRefresh(); });
    append(this.container, header, form);
    if (this.pathValidationError) {
      append(this.container, el('p', this.pathValidationError, {
        id: 'sofa-library-path-error',
        className: 'sofa-library-field-error',
        role: 'alert',
        dataset: {'sofaLibraryPathError': 'true'},
      }));
    }
    const liveStatusText = this.currentBusyStatusText();
    if (isBusy || liveStatusText) {
      const statusBar = el('div', '', {
        className: 'sofa-library-status-bar',
        role: 'status',
        'aria-live': 'polite',
        dataset: {'sofaLibraryStatus': 'true', tone: isBusy ? 'live' : this.statusTone},
      });
      const statusTextNode = el('p', liveStatusText, {className: 'sofa-library-status-text', dataset: {'sofaLibraryStatusText': 'true'}});
      append(statusBar, statusTextNode);
      if (isScanning) {
        const cancelScanBtn = el('button', t('config.sofaLibrary.cancelScan'), {type: 'button', dataset: {'sofaLibraryAction': 'cancel-scan'}});
        cancelScanBtn?.addEventListener?.('click', () => { this.cancelActiveScan(); });
        append(statusBar, cancelScanBtn);
      }
      append(this.container, statusBar);
    }
    if (this.error) append(this.container, el('p', t('config.sofaLibrary.loadFailed', {error: formatSofaCatalogError(this.error)}), {className: 'sofa-library-error'}));
    if (this.profileNotice) append(this.container, el('p', this.profileNotice, {className: 'sofa-library-notice', role: 'status', dataset: {'sofaLibraryNotice': 'true'}}));
    if (typeof this.client?.catalog === 'function' || this.catalogPacks.length > 0) {
      const disclosure = el('details', '', {className: 'sofa-catalog-disclosure', dataset: {'sofaCatalog': 'true'}});
      if (disclosure && this.catalogOpen) disclosure.open = true;
      disclosure?.addEventListener?.('toggle', () => { this.catalogOpen = Boolean(disclosure.open); });
      const summaryEl = el('summary', t('config.sofaLibrary.catalogTitle'), {dataset: {'sofaCatalogSummary': 'true'}});
      const hintEl = el('p', t('config.sofaLibrary.catalogHint'), {className: 'sofa-catalog-hint'});
      append(disclosure, summaryEl, hintEl);
      if (this.catalogError) {
        append(disclosure, el('p', t('config.sofaLibrary.catalogUnavailable', {error: formatSofaCatalogError(this.catalogError)}), {className: 'sofa-library-error'}));
      } else {
        const packList = el('div', '', {className: 'sofa-catalog-list'});
        for (const pack of this.catalogPacks) {
          const localizedPack = formatSofaCatalogPack(pack);
          const row = el('div', '', {className: 'sofa-catalog-row', dataset: {'catalogPackId': pack.id}});
          const label = el('label', '', {className: 'sofa-catalog-choice'});
          const box = el('input', '', {type: 'checkbox', dataset: {'sofaCatalogPack': pack.id}});
          if (box) {
            box.checked = this.selectedPackIds.has(pack.id);
            box.disabled = this.downloadActive;
            box.addEventListener?.('change', () => {
              if (box.checked) this.selectedPackIds.add(pack.id);
              else this.selectedPackIds.delete(pack.id);
            });
          }
          const titleText = el('span', localizedPack.name, {className: 'sofa-catalog-name'});
          append(label, box, titleText);
          const khz = Number(pack.sampleRateHz || 48000) / 1000;
          const metaParts = [
            t('config.sofaLibrary.catalogMeta', {subjects: pack.subjectCount ?? 0, khz, mb: pack.approxSizeMb ?? 0, region: localizedPack.region}),
            pack.recommendedForChinese ? t('config.sofaLibrary.catalogRecommended') : '',
            pack.commercialSafe ? t('config.sofaLibrary.catalogCommercialOk') : t('config.sofaLibrary.catalogNonCommercial'),
            pack.installed ? t('config.sofaLibrary.catalogInstalled', {count: pack.installedFiles ?? 0}) : '',
          ].filter(Boolean);
          const meta = el('p', metaParts.join(' · '), {className: 'sofa-catalog-meta'});
          const licLine = el('p', '', {className: 'sofa-catalog-license'});
          const licText = el('span', t('config.sofaLibrary.catalogLicense', {license: localizedPack.license}));
          append(licLine, licText);
          if (pack.sourceUrl) {
            const link = el('a', t('config.sofaLibrary.catalogSource'), {href: pack.sourceUrl, target: '_blank', rel: 'noopener noreferrer', className: 'sofa-catalog-link'});
            append(licLine, el('span', ' · '), link);
          }
          append(row, label, meta, licLine);
          append(packList, row);
        }
        const optionsBox = el('div', '', {className: 'sofa-catalog-options'});
        const destInput = el('input', '', {type: 'text', placeholder: this.catalogDefaultRoot ? `${t('config.sofaLibrary.catalogDestination')} (${this.catalogDefaultRoot})` : t('config.sofaLibrary.catalogDestination'), dataset: {'sofaCatalogDestination': 'true'}, 'aria-label': t('config.sofaLibrary.catalogDestination')});
        if (destInput) {
          destInput.value = this.catalogDestination;
          destInput.disabled = this.downloadActive;
          destInput.addEventListener?.('input', () => { this.catalogDestination = String(destInput.value ?? ''); });
        }
        const autoScanLabel = el('label', '', {className: 'sofa-catalog-check'});
        const autoScanBox = el('input', '', {type: 'checkbox', dataset: {'sofaCatalogAutoScan': 'true'}});
        if (autoScanBox) {
          autoScanBox.checked = this.catalogAutoScan;
          autoScanBox.disabled = this.downloadActive;
          autoScanBox.addEventListener?.('change', () => { this.catalogAutoScan = Boolean(autoScanBox.checked); });
        }
        append(autoScanLabel, autoScanBox, el('span', t('config.sofaLibrary.catalogAutoScan')));
        const ackLabel = el('label', '', {className: 'sofa-catalog-check'});
        const ackBox = el('input', '', {type: 'checkbox', dataset: {'sofaCatalogAck': 'true'}});
        if (ackBox) {
          ackBox.checked = this.catalogAck;
          ackBox.disabled = this.downloadActive;
          ackBox.addEventListener?.('change', () => { this.catalogAck = Boolean(ackBox.checked); });
        }
        append(ackLabel, ackBox, el('span', t('config.sofaLibrary.catalogAck')));
        const actions = el('div', '', {className: 'sofa-catalog-controls'});
        const downloadBtn = el('button', t('config.sofaLibrary.catalogDownload'), {type: 'button', dataset: {'sofaCatalogAction': 'download'}});
        if (downloadBtn) {
          downloadBtn.disabled = this.downloadActive;
          downloadBtn.addEventListener?.('click', () => { void this.downloadSelectedCatalog().catch(() => {}); });
        }
        append(actions, downloadBtn);
        if (this.downloadActive) {
          const cancelBtn = el('button', t('config.sofaLibrary.catalogCancel'), {type: 'button', dataset: {'sofaCatalogAction': 'cancel'}});
          cancelBtn?.addEventListener?.('click', () => { void this.cancelActiveDownload(); });
          append(actions, cancelBtn);
        }
        const progress = el('progress', '', {className: 'sofa-catalog-progress', dataset: {'sofaCatalogProgress': 'true'}});
        if (progress) {
          progress.hidden = !this.downloadActive;
          progress.max = Math.max(1, this.downloadProgressMax || 1);
          progress.value = Math.min(progress.max, this.downloadProgressValue || 0);
        }
        const statusEl = el('p', this.downloadStatusText, {className: 'sofa-catalog-status', role: 'status', dataset: {'sofaCatalogStatus': 'true', tone: this.downloadStatusTone}});
        append(optionsBox, destInput, autoScanLabel, ackLabel, actions, progress, statusEl);
        append(disclosure, packList, optionsBox);
      }
      append(this.container, disclosure);
    }
    const activeMode = this.getConfig()?.binaural?.mode ?? 'hybrid';
    const showWizard = activeMode === 'hybrid' && typeof this.onStartWizard === 'function';
    const list = el('div', '', {className: 'sofa-library-list', dataset: {'sofaLibraryList': 'true'}});
    if (this.libraries.length === 0 && !this.error && !isScanning && !isRefreshing) {
      const emptyCard = el('section', '', {className: 'sofa-library-empty', dataset: {'sofaLibraryEmpty': 'true'}});
      const emptyTitle = el('h4', t('config.sofaLibrary.emptyTitle'));
      const emptyBody = el('p', t('config.sofaLibrary.emptyBody'));
      const emptyActions = el('div', '', {className: 'sofa-library-empty-actions'});
      const focusPathBtn = el('button', t('config.sofaLibrary.emptyFocusPath'), {type: 'button', dataset: {'sofaLibraryAction': 'focus-path'}});
      if (focusPathBtn) {
        focusPathBtn.disabled = isBusy;
        focusPathBtn.addEventListener?.('click', () => {
          if (this.busyAction || this.downloadActive) return;
          path?.focus?.();
        });
      }
      append(emptyActions, focusPathBtn);
      if (this.catalogPacks.length > 0) {
        const openCatalogBtn = el('button', t('config.sofaLibrary.emptyOpenCatalog'), {type: 'button', dataset: {'sofaLibraryAction': 'open-catalog'}});
        openCatalogBtn?.addEventListener?.('click', () => {
          this.catalogOpen = true;
          this.render();
          const summaryNode = this.container?.querySelector?.('[data-sofa-catalog-summary]');
          summaryNode?.focus?.();
        });
        append(emptyActions, openCatalogBtn);
      }
      append(emptyCard, emptyTitle, emptyBody, emptyActions);
      append(list, emptyCard);
    }
    for (const library of this.libraries) {
      const entries = Array.isArray(library.results) ? library.results : [];
      const heads = entries.filter(item => role(item) === 'head');
      const isDisabled = library.enabled === false;
      const disabledHintText = t('config.sofaLibrary.disabledLibraryHint');
      const row = el('section', '', {
        className: 'sofa-library-row',
        dataset: {
          libraryId: library.id,
          enabled: isDisabled ? 'false' : 'true',
          ...(library.revision != null ? {libraryRevision: String(library.revision)} : {}),
        },
      });
      const rowHeader = el('div', '', {className: 'sofa-library-row-header'});
      const title = el('h4', String(library.name ?? library.id ?? ''));
      append(rowHeader, title);
      if (isDisabled) {
        append(rowHeader, el('span', t('config.sofaLibrary.disabledBadge'), {
          className: 'sofa-library-badge',
          dataset: {'sofaLibraryBadge': 'disabled'},
        }));
      }
      const summary = el('p', t('config.sofaLibrary.summary', this.summarizeLibraryCounts(library)));
      const controls = el('div', '', {className: 'sofa-library-controls'});
      const toggle = el('button', isDisabled ? t('config.sofaLibrary.enable') : t('config.sofaLibrary.disable'), {type: 'button', dataset: {'sofaLibraryAction': 'toggle'}});
      const rescan = el('button', t('config.sofaLibrary.rescan'), {type: 'button', dataset: {'sofaLibraryAction': 'rescan'}});
      const remove = el('button', t('config.sofaLibrary.remove'), {type: 'button', dataset: {'sofaLibraryAction': 'remove'}});
      if (toggle) toggle.disabled = isBusy;
      if (rescan) rescan.disabled = isBusy;
      if (remove) remove.disabled = isBusy || this.pendingRemoveId === library.id;
      append(controls, toggle, rescan, remove);
      toggle?.addEventListener?.('click', () => {
        void this.runAction('toggle', library, () => this.client.update(library.id, {enabled: isDisabled, revision: this.currentRevisionFor(library)}));
      });
      rescan?.addEventListener?.('click', () => { void this.rescanLibrary(library); });
      remove?.addEventListener?.('click', () => {
        if (this.busyAction || this.downloadActive) return;
        this.pendingRemoveId = library.id;
        this.render();
      });
      append(row, rowHeader, summary, controls);
      if (isDisabled) {
        append(row, el('p', disabledHintText, {className: 'sofa-library-disabled-hint', dataset: {'sofaLibraryDisabledHint': 'true'}}));
      }
      if (this.pendingRemoveId === library.id) {
        const confirmBar = el('div', '', {className: 'sofa-library-confirm', role: 'region', dataset: {'sofaRemoveConfirm': library.id}});
        const promptText = el('p', t('config.sofaLibrary.confirmRemovePrompt', {name: library.name ?? library.id}), {className: 'sofa-library-confirm-prompt'});
        const confirmActions = el('div', '', {className: 'sofa-library-confirm-actions'});
        const confirmRemove = el('button', t('config.sofaLibrary.confirmRemove'), {type: 'button', className: 'sofa-library-danger', dataset: {'sofaLibraryAction': 'confirm-remove'}});
        const cancelRemove = el('button', t('config.sofaLibrary.cancel'), {type: 'button', dataset: {'sofaLibraryAction': 'cancel-remove'}});
        if (confirmRemove) confirmRemove.disabled = isBusy;
        if (cancelRemove) cancelRemove.disabled = isBusy;
        confirmRemove?.addEventListener?.('click', () => {
          void this.runAction('remove', library, () => this.client.remove(library.id, {revision: this.currentRevisionFor(library)}));
        });
        cancelRemove?.addEventListener?.('click', () => {
          if (this.busyAction || this.downloadActive) return;
          this.pendingRemoveId = null;
          this.render();
        });
        append(confirmActions, confirmRemove, cancelRemove);
        append(confirmBar, promptText, confirmActions);
        append(row, confirmBar);
      }
      const entryList = el('ul', '', {className: 'sofa-library-entries'});
      for (const entry of entries) {
        const entryRole = role(entry);
        const item = el('li', '', {
          dataset: {role: entryRole, status: libraryEntryStatus(entry)},
        });
        const pathLabel = el('span', `${entry.path ?? ''} · ${libraryEntryRoleLabel(entry)} · ${libraryEntryStatusLabel(entry)}`, {className: 'sofa-library-entry-path'});
        if (accepted(entry)) {
          const applicable = isLibraryRoleApplicableForMode(entryRole, activeMode);
          const mismatch = applicable ? '' : modeMismatchNotice(entryRole);
          const canUse = !isDisabled && applicable;
          const useTitle = isDisabled ? disabledHintText : (mismatch || undefined);
          const use = el('button', t('config.sofaLibrary.useProfile'), {
            type: 'button',
            title: useTitle,
            'aria-disabled': canUse ? undefined : 'true',
            dataset: {
              'sofaLibraryAction': 'use',
              'sofaEntryRole': entryRole,
              ...(applicable ? {} : {'modeMismatch': 'true'}),
              ...(isDisabled ? {'libraryDisabled': 'true'} : {}),
            },
          });
          if (use) {
            use.disabled = !canUse;
            use.addEventListener?.('click', () => this.setProfile(entry, library));
          }
          if (mismatch && !isDisabled) {
            const meta = el('div', '', {className: 'sofa-library-entry-meta'});
            append(meta, pathLabel, el('small', mismatch, {className: 'sofa-library-mode-hint'}));
            append(item, meta, use);
          } else {
            append(item, pathLabel, use);
          }
        } else {
          append(item, pathLabel);
        }
        append(entryList, item);
      }
      append(row, entryList);
      if (showWizard && heads.some(accepted)) {
        const start = el('button', t('config.sofaLibrary.startWizard'), {
          type: 'button',
          title: isDisabled ? disabledHintText : undefined,
          'aria-disabled': isDisabled ? 'true' : undefined,
          dataset: {
            'sofaLibraryAction': 'wizard',
            ...(isDisabled ? {'libraryDisabled': 'true'} : {}),
          },
        });
        if (start) {
          start.disabled = isDisabled;
          start.addEventListener?.('click', () => {
            if (isDisabled) return;
            this.onStartWizard(heads.filter(accepted));
          });
        }
        append(row, start);
      }
      append(list, row);
    }
    append(this.container, list);
    return this.container;
  }
}

export function mountSofaLibraryPanel(container, options = {}) {
  const panel = new SofaLibraryPanel({container, ...options});
  panel.render();
  if (options.load !== false) panel.refresh();
  return panel;
}
export default SofaLibraryPanel;
