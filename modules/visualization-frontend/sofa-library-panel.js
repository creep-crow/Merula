import SofaLibraryClient, {
  isLibraryEntryAccepted,
  libraryEntryRoleLabel,
  libraryEntryStatus,
  libraryEntryStatusLabel,
  normalizeLibraryEntryRole,
} from './sofa-library.js';
import {getLanguage, t} from './i18n.js';
import {formatBinauralError, formatSofaCatalogError, formatSofaCatalogPack} from './i18n-mappers.js';
import {append, createElement as el} from './dom-helpers.js';

const accepted = isLibraryEntryAccepted;
const role = normalizeLibraryEntryRole;

function syncChildren(parent, desired) {
  if (!parent) return;
  const next = desired.filter(node => node !== null && node !== undefined);
  const current = Array.from(parent.children ?? []);
  if (current.length === next.length && current.every((node, idx) => node === next[idx])) {
    return;
  }
  if (typeof parent.insertBefore === 'function') {
    const keep = new Set(next);
    for (const child of current) {
      if (!keep.has(child)) child.remove?.();
    }
    for (let i = 0; i < next.length; i += 1) {
      const target = next[i];
      const existing = parent.children?.[i] ?? null;
      if (existing !== target) {
        parent.insertBefore(target, existing);
      }
    }
    return;
  }
  parent.replaceChildren?.(...next);
}

function catalogDataKey(packs, catalogError, defaultRoot, locale) {
  const errKey = catalogError
    ? `err:${String(catalogError?.code ?? '')}:${String(catalogError?.message ?? catalogError)}`
    : 'ok';
  const packKeys = (Array.isArray(packs) ? packs : []).map(pack => [
    pack?.id ?? '',
    pack?.name ?? '',
    pack?.region ?? '',
    pack?.subjectCount ?? '',
    pack?.sampleRateHz ?? '',
    pack?.approxSizeMb ?? '',
    pack?.license ?? '',
    pack?.commercialSafe ? '1' : '0',
    pack?.recommendedForChinese ? '1' : '0',
    pack?.installed ? '1' : '0',
    pack?.installedFiles ?? '',
    pack?.sourceUrl ?? '',
  ].join('\x1f')).join('\x1e');
  return `${locale}\x1d${errKey}\x1d${defaultRoot}\x1d${packKeys}`;
}

function librariesDataKey(libraries, activeMode, showWizard, showEmpty, hasCatalogPacks, locale) {
  const libKeys = (Array.isArray(libraries) ? libraries : []).map(lib => {
    const entries = Array.isArray(lib?.results) ? lib.results : [];
    const entryKeys = entries.map(entry => [
      entry?.path ?? entry?.sofaPath ?? '',
      entry?.role ?? '',
      entry?.status ?? '',
      entry?.duplicate ? '1' : '0',
      entry?.corrupt ? '1' : '0',
      entry?.escaped ? '1' : '0',
      entry?.room ? '1' : '0',
      entry?.reason ?? '',
      entry?.enabled === false ? '0' : '1',
    ].join('\x1f')).join('\x1e');
    return [
      lib?.id ?? '',
      lib?.name ?? '',
      lib?.enabled === false ? '0' : '1',
      lib?.revision ?? '',
      entryKeys,
    ].join('\x1d');
  }).join('\x1c');
  return `${locale}|${activeMode}|${showWizard ? '1' : '0'}|${showEmpty ? '1' : '0'}|${hasCatalogPacks ? '1' : '0'}|${libKeys}`;
}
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
  #shell = null;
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
    this.activeScanId = null;
    this.activeScanController = null;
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
    const textEl = this.#shell?.statusTextNode ?? this.container?.querySelector?.('[data-sofa-library-status-text]');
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
  async refresh(force = false, {render = true} = {}) {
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
    if (render) this.render();
    return this.libraries;
  }
  async runRefresh() {
    if (this.busyAction || this.downloadActive) return this.libraries;
    this.busyAction = {kind: 'refresh', libraryId: null, label: ''};
    this.pathValidationError = '';
    this.error = null;
    this.statusText = '';
    this.statusTone = 'live';
    this.#patchBusyEntry();
    try {
      return await this.refresh(true, {render: false});
    } finally {
      this.busyAction = null;
      this.render();
    }
  }
  updateCatalogStatusDom() {
    const statusEl = this.#shell?.catalogStatusEl ?? this.container?.querySelector?.('[data-sofa-catalog-status]');
    if (statusEl) {
      statusEl.textContent = this.downloadStatusText;
      statusEl.dataset.tone = this.downloadStatusTone;
    }
    const bar = this.#shell?.catalogProgress ?? this.container?.querySelector?.('[data-sofa-catalog-progress]');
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
      this.#patchCatalogStatus();
      return [];
    }
    if (!acknowledgeLicense) {
      this.downloadStatusTone = 'error';
      this.downloadStatusText = t('config.sofaLibrary.catalogAckRequired');
      this.#patchCatalogStatus();
      return [];
    }
    const cleanRoot = String(destination ?? '').trim().replace(/^"(.*)"$/, '$1').trim().replace(/[\\/]+$/, '');
    this.downloadActive = true;
    this.downloadCancelRequested = false;
    this.downloadStatusTone = 'live';
    this.catalogOpen = true;
    this.#patchBusyEntry();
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
      await this.refresh(true, {render: false});
      return outcomes;
    } catch (error) {
      this.downloadStatusTone = 'error';
      this.downloadStatusText = formatSofaCatalogError(error);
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
        const remainingMs = deadline > 0 ? deadline - Date.now() : 0;
        if (deadline > 0 && remainingMs <= 0) return cancelAndThrow(makeTimeoutError());
        let state;
        try {
          state = await this.client.scanStatus(scanId, {
            ...(signal ? {signal} : {}),
            ...(deadline > 0 ? {timeoutMs: remainingMs} : {}),
          });
        } catch (error) {
          if (error?.name === 'AbortError' || signal?.aborted) return cancelAndThrow(makeAbortError());
          if (error?.name === 'TimeoutError' || error?.code === 'RequestTimeout') return cancelAndThrow(makeTimeoutError());
          throw error;
        }
        const status = String(state?.status ?? '').toLowerCase();
        if (TERMINAL_SCAN_STATUSES.has(status)) return state;
        if (signal?.aborted) return cancelAndThrow(makeAbortError());
        if (deadline > 0 && Date.now() >= deadline) return cancelAndThrow(makeTimeoutError());
        const waitMs = deadline > 0 ? Math.min(this.scanPollIntervalMs, Math.max(0, deadline - Date.now())) : this.scanPollIntervalMs;
        if (waitMs > 0) {
          try {
            await sleep(waitMs);
          } catch (error) {
            if (error?.name === 'AbortError' || signal?.aborted) return cancelAndThrow(makeAbortError());
            throw error;
          }
        }
      }
    }
    return initialResult;
  }
  async #runScan({busyAction, operation, onBeforeRefresh = null, resolveSummarySource = null, rethrowOnError = false}) {
    if (this.busyAction || this.downloadActive) return null;
    const controller = typeof AbortController === 'function' ? new AbortController() : null;
    this.busyAction = busyAction;
    this.activeScanController = controller;
    this.activeScanId = null;
    this.pendingRemoveId = null;
    this.error = null;
    this.statusText = '';
    this.statusTone = 'live';
    this.startScanTimer();
    this.#patchBusyEntry();
    try {
      const requestOptions = {
        ...(controller ? {signal: controller.signal} : {}),
        ...(this.scanTimeoutMs !== null ? {timeoutMs: this.scanTimeoutMs} : {}),
      };
      const initialResult = await operation(requestOptions);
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
      onBeforeRefresh?.(result, initialResult);
      await this.refresh(true, {render: false});
      const summarySource = resolveSummarySource ? resolveSummarySource(result, initialResult) : {results: []};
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
        if (rethrowOnError) throw error;
        return null;
      }
      this.error = error;
      if (rethrowOnError) throw error;
      return null;
    } finally {
      this.stopScanTimer();
      this.activeScanController = null;
      this.activeScanId = null;
      this.busyAction = null;
      this.render();
    }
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
    return this.#runScan({
      busyAction: {kind: 'scan', libraryId: null, label: cleanName || trimmed},
      operation: requestOptions => this.client.scan(
        [{path: trimmed, kind: isFile ? 'file' : 'directory'}],
        {
          root: isFile ? undefined : trimmed,
          name: cleanName,
          enabled,
          ...requestOptions,
        },
      ),
      onBeforeRefresh: (result, initialResult) => {
        const completedLibrary = result?.library ?? initialResult?.library ?? null;
        if (completedLibrary) {
          this.libraries = [...this.libraries.filter(item => item.id !== completedLibrary.id), completedLibrary];
        }
        this.draftPath = '';
        this.draftName = '';
      },
      resolveSummarySource: (result, initialResult) => {
        const targetId = result?.library?.id ?? result?.libraryId ?? initialResult?.library?.id ?? initialResult?.libraryId ?? null;
        const refreshedLib = targetId ? this.libraries.find(item => item.id === targetId) : null;
        return refreshedLib
          ?? result?.library
          ?? (Array.isArray(result?.results) ? {results: result.results} : null)
          ?? initialResult?.library
          ?? {results: initialResult?.results ?? []};
      },
      rethrowOnError: true,
    });
  }
  async rescanLibrary(library) {
    if (this.busyAction || this.downloadActive || !library) return null;
    return this.#runScan({
      busyAction: {kind: 'rescan', libraryId: library.id, label: library.name ?? library.id},
      operation: requestOptions => this.client.rescan(library.id, requestOptions),
      resolveSummarySource: (result, initialResult) => {
        const targetId = result?.library?.id ?? result?.libraryId ?? initialResult?.library?.id ?? initialResult?.libraryId ?? library.id;
        const refreshedLib = this.libraries.find(item => item.id === targetId);
        return refreshedLib
          ?? result?.library
          ?? (Array.isArray(result?.results) ? {results: result.results} : null)
          ?? initialResult?.library
          ?? library;
      },
      rethrowOnError: false,
    });
  }
  async runAction(kind, library, action) {
    if (this.busyAction || this.downloadActive) return null;
    this.busyAction = {kind, libraryId: library?.id ?? null, label: library?.name ?? library?.id ?? ''};
    this.error = null;
    this.statusText = '';
    this.statusTone = 'live';
    this.#patchBusyEntry();
    try {
      const result = await action();
      this.syncManifestRevision(result);
      if (kind === 'remove') this.pendingRemoveId = null;
      await this.refresh(true, {render: false});
      return result;
    } catch (error) {
      if (error?.status === 409 || error?.code === 'RevisionConflict') {
        this.pendingRemoveId = null;
        await this.refresh(true, {render: false});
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
      this.#patchProfileNotice();
      return false;
    }
    if (!isLibraryRoleApplicableForMode(entryRole, mode)) {
      this.profileNotice = modeMismatchNotice(entryRole);
      this.#patchProfileNotice();
      return false;
    }
    this.profileNotice = '';
    if (config.binaural) config.binaural[entryRole === 'room' ? 'brirFile' : 'sofaFile'] = path;
    this.onChange(config, entry);
    this.#patchProfileNotice();
    return true;
  }
  #isShellMounted() {
    if (!this.#shell || !this.container || this.#shell.container !== this.container) return false;
    return Array.from(this.container.children ?? []).includes(this.#shell.header);
  }
  #ensureShell() {
    if (!this.container || !globalThis.document?.createElement) return null;
    if (this.#isShellMounted()) return this.#shell;
    const locale = getLanguage();
    const header = el('div', '', {className: 'sofa-library-header'});
    const heading = el('h3', t('config.sofaLibrary.title'));
    const revBadge = el('span', '', {className: 'sofa-library-revision'});
    append(header, heading);

    const form = el('form', '', {className: 'sofa-library-import', dataset: {'sofaLibraryForm': 'true'}});
    const pathInput = el('input', '', {
      type: 'text',
      placeholder: t('config.sofaLibrary.path'),
      dataset: {'sofaLibraryInput': 'path'},
      'aria-label': t('config.sofaLibrary.path'),
    });
    const nameInput = el('input', '', {
      type: 'text',
      placeholder: t('config.sofaLibrary.name'),
      dataset: {'sofaLibraryInput': 'name'},
      'aria-label': t('config.sofaLibrary.name'),
    });
    const submitBtn = el('button', t('config.sofaLibrary.scan'), {type: 'submit', dataset: {'sofaLibraryAction': 'scan'}});
    const refreshBtn = el('button', t('config.sofaLibrary.refresh'), {type: 'button', dataset: {'sofaLibraryAction': 'refresh'}});
    append(form, pathInput, nameInput, submitBtn, refreshBtn);

    pathInput?.addEventListener?.('input', () => {
      this.draftPath = String(pathInput.value ?? '');
      if (this.pathValidationError) {
        this.pathValidationError = '';
        this.#patchPathValidationError();
      }
    });
    nameInput?.addEventListener?.('input', () => {
      this.draftName = String(nameInput.value ?? '');
    });
    form?.addEventListener?.('submit', async event => {
      event.preventDefault?.();
      if (this.busyAction || this.downloadActive) return;
      const trimmedPath = String(pathInput?.value ?? '').trim();
      if (!trimmedPath) {
        this.draftPath = String(pathInput?.value ?? '');
        this.pathValidationError = t('config.sofaLibrary.pathRequired');
        this.#patchPathValidationError();
        pathInput?.focus?.();
        return;
      }
      this.pathValidationError = '';
      this.#patchPathValidationError();
      try { await this.scan(trimmedPath, String(nameInput?.value ?? '').trim()); } catch { /* render() already exposes the localized error */ }
    });
    refreshBtn?.addEventListener?.('click', () => { void this.runRefresh(); });

    const pathError = el('p', '', {
      id: 'sofa-library-path-error',
      className: 'sofa-library-field-error',
      role: 'alert',
      dataset: {'sofaLibraryPathError': 'true'},
    });

    const statusBar = el('div', '', {
      className: 'sofa-library-status-bar',
      role: 'status',
      'aria-live': 'polite',
      dataset: {'sofaLibraryStatus': 'true', tone: 'live'},
    });
    const statusTextNode = el('p', '', {className: 'sofa-library-status-text', dataset: {'sofaLibraryStatusText': 'true'}});
    const cancelScanBtn = el('button', t('config.sofaLibrary.cancelScan'), {type: 'button', dataset: {'sofaLibraryAction': 'cancel-scan'}});
    cancelScanBtn?.addEventListener?.('click', () => { this.cancelActiveScan(); });
    append(statusBar, statusTextNode);

    const errorBanner = el('p', '', {className: 'sofa-library-error', role: 'alert'});
    const noticeBanner = el('p', '', {className: 'sofa-library-notice', role: 'status', dataset: {'sofaLibraryNotice': 'true'}});

    const catalogDisclosure = el('details', '', {className: 'sofa-catalog-disclosure', dataset: {'sofaCatalog': 'true'}});
    catalogDisclosure?.addEventListener?.('toggle', () => { this.catalogOpen = Boolean(catalogDisclosure.open); });
    const catalogSummary = el('summary', t('config.sofaLibrary.catalogTitle'), {dataset: {'sofaCatalogSummary': 'true'}});
    const catalogHint = el('p', t('config.sofaLibrary.catalogHint'), {className: 'sofa-catalog-hint'});
    const catalogErrorBanner = el('p', '', {className: 'sofa-library-error', role: 'alert'});
    const catalogPackList = el('div', '', {className: 'sofa-catalog-list'});
    const catalogOptionsBox = el('div', '', {className: 'sofa-catalog-options'});
    const destInput = el('input', '', {
      type: 'text',
      placeholder: t('config.sofaLibrary.catalogDestination'),
      dataset: {'sofaCatalogDestination': 'true'},
      'aria-label': t('config.sofaLibrary.catalogDestination'),
    });
    destInput?.addEventListener?.('input', () => { this.catalogDestination = String(destInput.value ?? ''); });
    const autoScanLabel = el('label', '', {className: 'sofa-catalog-check'});
    const autoScanBox = el('input', '', {type: 'checkbox', dataset: {'sofaCatalogAutoScan': 'true'}});
    autoScanBox?.addEventListener?.('change', () => { this.catalogAutoScan = Boolean(autoScanBox.checked); });
    const autoScanText = el('span', t('config.sofaLibrary.catalogAutoScan'));
    append(autoScanLabel, autoScanBox, autoScanText);
    const ackLabel = el('label', '', {className: 'sofa-catalog-check'});
    const ackBox = el('input', '', {type: 'checkbox', dataset: {'sofaCatalogAck': 'true'}});
    ackBox?.addEventListener?.('change', () => { this.catalogAck = Boolean(ackBox.checked); });
    const ackText = el('span', t('config.sofaLibrary.catalogAck'));
    append(ackLabel, ackBox, ackText);
    const catalogActions = el('div', '', {className: 'sofa-catalog-controls'});
    const downloadBtn = el('button', t('config.sofaLibrary.catalogDownload'), {type: 'button', dataset: {'sofaCatalogAction': 'download'}});
    downloadBtn?.addEventListener?.('click', () => { void this.downloadSelectedCatalog().catch(() => {}); });
    const cancelDownloadBtn = el('button', t('config.sofaLibrary.catalogCancel'), {type: 'button', dataset: {'sofaCatalogAction': 'cancel'}});
    cancelDownloadBtn?.addEventListener?.('click', () => { void this.cancelActiveDownload(); });
    append(catalogActions, downloadBtn);
    const catalogProgress = el('progress', '', {className: 'sofa-catalog-progress', dataset: {'sofaCatalogProgress': 'true'}});
    const catalogStatusEl = el('p', '', {className: 'sofa-catalog-status', role: 'status', dataset: {'sofaCatalogStatus': 'true', tone: 'live'}});
    append(catalogOptionsBox, destInput, autoScanLabel, ackLabel, catalogActions, catalogProgress, catalogStatusEl);
    append(catalogDisclosure, catalogSummary, catalogHint, catalogPackList, catalogOptionsBox);

    const list = el('div', '', {className: 'sofa-library-list', dataset: {'sofaLibraryList': 'true'}});

    this.#shell = {
      container: this.container,
      locale,
      catalogKey: null,
      listKey: null,
      header,
      heading,
      revBadge,
      form,
      pathInput,
      nameInput,
      submitBtn,
      refreshBtn,
      pathError,
      statusBar,
      statusTextNode,
      cancelScanBtn,
      errorBanner,
      noticeBanner,
      catalogDisclosure,
      catalogSummary,
      catalogHint,
      catalogErrorBanner,
      catalogPackList,
      catalogPackCheckboxes: new Map(),
      catalogOptionsBox,
      destInput,
      autoScanBox,
      autoScanText,
      ackBox,
      ackText,
      catalogActions,
      downloadBtn,
      cancelDownloadBtn,
      catalogProgress,
      catalogStatusEl,
      list,
      emptyFocusPathBtn: null,
      libraryRows: new Map(),
    };
    this.container.replaceChildren?.(header, form, list);
    return this.#shell;
  }
  #syncLocale(shell) {
    const locale = getLanguage();
    if (shell.locale === locale) return locale;
    shell.locale = locale;
    if (shell.heading) shell.heading.textContent = t('config.sofaLibrary.title');
    shell.pathInput?.setAttribute?.('placeholder', t('config.sofaLibrary.path'));
    shell.pathInput?.setAttribute?.('aria-label', t('config.sofaLibrary.path'));
    shell.nameInput?.setAttribute?.('placeholder', t('config.sofaLibrary.name'));
    shell.nameInput?.setAttribute?.('aria-label', t('config.sofaLibrary.name'));
    if (shell.submitBtn) shell.submitBtn.textContent = t('config.sofaLibrary.scan');
    if (shell.refreshBtn) shell.refreshBtn.textContent = t('config.sofaLibrary.refresh');
    if (shell.cancelScanBtn) shell.cancelScanBtn.textContent = t('config.sofaLibrary.cancelScan');
    if (shell.catalogSummary) shell.catalogSummary.textContent = t('config.sofaLibrary.catalogTitle');
    if (shell.catalogHint) shell.catalogHint.textContent = t('config.sofaLibrary.catalogHint');
    shell.destInput?.setAttribute?.('aria-label', t('config.sofaLibrary.catalogDestination'));
    if (shell.autoScanText) shell.autoScanText.textContent = t('config.sofaLibrary.catalogAutoScan');
    if (shell.ackText) shell.ackText.textContent = t('config.sofaLibrary.catalogAck');
    if (shell.downloadBtn) shell.downloadBtn.textContent = t('config.sofaLibrary.catalogDownload');
    if (shell.cancelDownloadBtn) shell.cancelDownloadBtn.textContent = t('config.sofaLibrary.catalogCancel');
    return locale;
  }
  #syncTopLevel(shell) {
    const isBusy = this.busyAction !== null || this.downloadActive;
    const liveStatusText = this.currentBusyStatusText();
    const showCatalog = typeof this.client?.catalog === 'function' || this.catalogPacks.length > 0;
    const desired = [shell.header, shell.form];
    if (this.pathValidationError) desired.push(shell.pathError);
    if (isBusy || liveStatusText) desired.push(shell.statusBar);
    if (this.error) desired.push(shell.errorBanner);
    if (this.profileNotice) desired.push(shell.noticeBanner);
    if (showCatalog) desired.push(shell.catalogDisclosure);
    desired.push(shell.list);
    syncChildren(this.container, desired);
  }
  #patchHeader(shell) {
    if (this.manifestRevision !== null) {
      if (shell.revBadge) {
        shell.revBadge.textContent = t('config.sofaLibrary.manifestRevision', {revision: this.manifestRevision});
        if (shell.revBadge.dataset) shell.revBadge.dataset.sofaManifestRevision = String(this.manifestRevision);
      }
      syncChildren(shell.header, [shell.heading, shell.revBadge]);
    } else {
      syncChildren(shell.header, [shell.heading]);
    }
  }
  #patchPathValidationError(shell = null) {
    const target = shell ?? (this.#isShellMounted() ? this.#shell : null);
    if (!target) {
      if (this.container) this.render();
      return;
    }
    if (this.pathValidationError) {
      target.pathInput?.setAttribute?.('aria-invalid', 'true');
      target.pathInput?.setAttribute?.('aria-describedby', 'sofa-library-path-error');
      if (target.pathError) target.pathError.textContent = this.pathValidationError;
    } else {
      target.pathInput?.removeAttribute?.('aria-invalid');
      target.pathInput?.removeAttribute?.('aria-describedby');
      if (target.pathError) target.pathError.textContent = '';
    }
    if (!shell) this.#syncTopLevel(target);
  }
  #patchStatusBar(shell) {
    const isBusy = this.busyAction !== null || this.downloadActive;
    const isScanning = this.busyAction?.kind === 'scan' || this.busyAction?.kind === 'rescan';
    const liveStatusText = this.currentBusyStatusText();
    if (shell.statusBar?.dataset) {
      shell.statusBar.dataset.tone = isBusy ? 'live' : this.statusTone;
    }
    if (shell.statusTextNode) {
      shell.statusTextNode.textContent = liveStatusText;
    }
    syncChildren(shell.statusBar, isScanning ? [shell.statusTextNode, shell.cancelScanBtn] : [shell.statusTextNode]);
  }
  #patchErrorBanner(shell) {
    if (this.error && shell.errorBanner) {
      shell.errorBanner.textContent = t('config.sofaLibrary.loadFailed', {
        error: formatBinauralError(this.error, {fallbackKey: 'config.err.LibraryOperationFailed'}),
      });
    } else if (shell.errorBanner) {
      shell.errorBanner.textContent = '';
    }
  }
  #patchProfileNotice(shell = null) {
    const target = shell ?? (this.#isShellMounted() ? this.#shell : null);
    if (!target) {
      if (this.container) this.render();
      return;
    }
    if (target.noticeBanner) target.noticeBanner.textContent = this.profileNotice;
    if (!shell) this.#syncTopLevel(target);
  }
  #patchCatalogOpen(shell = null) {
    const target = shell ?? (this.#isShellMounted() ? this.#shell : null);
    if (!target) {
      if (this.container) this.render();
      return;
    }
    if (target.catalogDisclosure) {
      target.catalogDisclosure.open = Boolean(this.catalogOpen);
    }
  }
  #patchCatalogStatus(shell = null) {
    const target = shell ?? (this.#isShellMounted() ? this.#shell : null);
    if (!target) {
      if (this.container) this.render();
      return;
    }
    this.updateCatalogStatusDom();
  }
  #patchCatalogControls(shell) {
    if (shell.catalogDisclosure && shell.catalogDisclosure.open !== Boolean(this.catalogOpen)) {
      shell.catalogDisclosure.open = Boolean(this.catalogOpen);
    }
    for (const [packId, box] of shell.catalogPackCheckboxes.entries()) {
      if (!box) continue;
      box.checked = this.selectedPackIds.has(packId);
      box.disabled = this.downloadActive;
    }
    if (shell.destInput) {
      if (shell.destInput.value !== this.catalogDestination) shell.destInput.value = this.catalogDestination;
      shell.destInput.disabled = this.downloadActive;
    }
    if (shell.autoScanBox) {
      shell.autoScanBox.checked = this.catalogAutoScan;
      shell.autoScanBox.disabled = this.downloadActive;
    }
    if (shell.ackBox) {
      shell.ackBox.checked = this.catalogAck;
      shell.ackBox.disabled = this.downloadActive;
    }
    if (shell.downloadBtn) shell.downloadBtn.disabled = this.downloadActive;
    syncChildren(
      shell.catalogActions,
      this.downloadActive ? [shell.downloadBtn, shell.cancelDownloadBtn] : [shell.downloadBtn],
    );
    this.updateCatalogStatusDom();
  }
  #patchCatalogSection(shell, locale) {
    const showCatalog = typeof this.client?.catalog === 'function' || this.catalogPacks.length > 0;
    if (!showCatalog) return;
    const nextKey = catalogDataKey(this.catalogPacks, this.catalogError, this.catalogDefaultRoot, locale);
    if (shell.catalogKey !== nextKey) {
      shell.catalogKey = nextKey;
      if (this.catalogError) {
        if (shell.catalogErrorBanner) {
          shell.catalogErrorBanner.textContent = t('config.sofaLibrary.catalogUnavailable', {
            error: formatSofaCatalogError(this.catalogError),
          });
        }
        syncChildren(shell.catalogDisclosure, [shell.catalogSummary, shell.catalogHint, shell.catalogErrorBanner]);
      } else {
        const packNodes = [];
        shell.catalogPackCheckboxes.clear();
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
            shell.catalogPackCheckboxes.set(pack.id, box);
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
          packNodes.push(row);
        }
        shell.catalogPackList.replaceChildren?.(...packNodes);
        shell.destInput?.setAttribute?.(
          'placeholder',
          this.catalogDefaultRoot
            ? `${t('config.sofaLibrary.catalogDestination')} (${this.catalogDefaultRoot})`
            : t('config.sofaLibrary.catalogDestination'),
        );
        syncChildren(shell.catalogDisclosure, [shell.catalogSummary, shell.catalogHint, shell.catalogPackList, shell.catalogOptionsBox]);
      }
    }
    if (!this.catalogError) {
      this.#patchCatalogControls(shell);
    } else if (shell.catalogDisclosure && this.catalogOpen) {
      shell.catalogDisclosure.open = true;
    }
  }
  #syncRowConfirmBar(rowRec, isBusy) {
    const {library} = rowRec;
    const shouldShow = this.pendingRemoveId === library.id;
    if (rowRec.removeBtn) rowRec.removeBtn.disabled = isBusy || shouldShow;
    if (shouldShow && !rowRec.confirmBar) {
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
        this.#patchPendingRemove();
      });
      append(confirmActions, confirmRemove, cancelRemove);
      append(confirmBar, promptText, confirmActions);
      rowRec.confirmBar = confirmBar;
      rowRec.confirmRemoveBtn = confirmRemove;
      rowRec.cancelRemoveBtn = cancelRemove;
      syncChildren(rowRec.row, [
        rowRec.rowHeader,
        rowRec.summary,
        rowRec.controls,
        rowRec.disabledHint,
        rowRec.confirmBar,
        rowRec.entryList,
        rowRec.startWizardBtn,
      ]);
    } else if (!shouldShow && rowRec.confirmBar) {
      rowRec.confirmBar = null;
      rowRec.confirmRemoveBtn = null;
      rowRec.cancelRemoveBtn = null;
      syncChildren(rowRec.row, [
        rowRec.rowHeader,
        rowRec.summary,
        rowRec.controls,
        rowRec.disabledHint,
        rowRec.entryList,
        rowRec.startWizardBtn,
      ]);
    } else if (shouldShow && rowRec.confirmBar) {
      if (rowRec.confirmRemoveBtn) rowRec.confirmRemoveBtn.disabled = isBusy;
      if (rowRec.cancelRemoveBtn) rowRec.cancelRemoveBtn.disabled = isBusy;
    }
  }
  #patchPendingRemove(shell = null) {
    const target = shell ?? (this.#isShellMounted() ? this.#shell : null);
    if (!target) {
      if (this.container) this.render();
      return;
    }
    const isBusy = this.busyAction !== null || this.downloadActive;
    for (const rowRec of target.libraryRows.values()) {
      this.#syncRowConfirmBar(rowRec, isBusy);
    }
  }
  #patchListBusyState(shell) {
    const isBusy = this.busyAction !== null || this.downloadActive;
    if (shell.emptyFocusPathBtn) shell.emptyFocusPathBtn.disabled = isBusy;
    for (const rowRec of shell.libraryRows.values()) {
      if (rowRec.toggleBtn) rowRec.toggleBtn.disabled = isBusy;
      if (rowRec.rescanBtn) rowRec.rescanBtn.disabled = isBusy;
      this.#syncRowConfirmBar(rowRec, isBusy);
    }
  }
  #patchListSection(shell, locale) {
    const isBusy = this.busyAction !== null || this.downloadActive;
    const isScanning = this.busyAction?.kind === 'scan' || this.busyAction?.kind === 'rescan';
    const isRefreshing = this.busyAction?.kind === 'refresh';
    const activeMode = this.getConfig()?.binaural?.mode ?? 'hybrid';
    const showWizard = activeMode === 'hybrid' && typeof this.onStartWizard === 'function';
    const showEmpty = this.libraries.length === 0 && !this.error && !isScanning && !isRefreshing;
    const hasCatalogPacks = this.catalogPacks.length > 0;
    const nextKey = librariesDataKey(this.libraries, activeMode, showWizard, showEmpty, hasCatalogPacks, locale);
    if (shell.listKey !== nextKey) {
      shell.listKey = nextKey;
      shell.emptyFocusPathBtn = null;
      shell.libraryRows.clear();
      const listNodes = [];
      if (showEmpty) {
        const emptyCard = el('section', '', {className: 'sofa-library-empty', dataset: {'sofaLibraryEmpty': 'true'}});
        const emptyTitle = el('h4', t('config.sofaLibrary.emptyTitle'));
        const emptyBody = el('p', t('config.sofaLibrary.emptyBody'));
        const emptyActions = el('div', '', {className: 'sofa-library-empty-actions'});
        const focusPathBtn = el('button', t('config.sofaLibrary.emptyFocusPath'), {type: 'button', dataset: {'sofaLibraryAction': 'focus-path'}});
        if (focusPathBtn) {
          focusPathBtn.disabled = isBusy;
          focusPathBtn.addEventListener?.('click', () => {
            if (this.busyAction || this.downloadActive) return;
            shell.pathInput?.focus?.();
          });
        }
        shell.emptyFocusPathBtn = focusPathBtn;
        append(emptyActions, focusPathBtn);
        if (hasCatalogPacks) {
          const openCatalogBtn = el('button', t('config.sofaLibrary.emptyOpenCatalog'), {type: 'button', dataset: {'sofaLibraryAction': 'open-catalog'}});
          openCatalogBtn?.addEventListener?.('click', () => {
            this.catalogOpen = true;
            this.#patchCatalogOpen();
            shell.catalogSummary?.focus?.();
          });
          append(emptyActions, openCatalogBtn);
        }
        append(emptyCard, emptyTitle, emptyBody, emptyActions);
        listNodes.push(emptyCard);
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
          this.#patchPendingRemove();
        });
        const disabledHint = isDisabled
          ? el('p', disabledHintText, {className: 'sofa-library-disabled-hint', dataset: {'sofaLibraryDisabledHint': 'true'}})
          : null;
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
        let startWizardBtn = null;
        if (showWizard && heads.some(accepted)) {
          startWizardBtn = el('button', t('config.sofaLibrary.startWizard'), {
            type: 'button',
            title: isDisabled ? disabledHintText : undefined,
            'aria-disabled': isDisabled ? 'true' : undefined,
            dataset: {
              'sofaLibraryAction': 'wizard',
              ...(isDisabled ? {'libraryDisabled': 'true'} : {}),
            },
          });
          if (startWizardBtn) {
            startWizardBtn.disabled = isDisabled;
            startWizardBtn.addEventListener?.('click', () => {
              if (isDisabled) return;
              this.onStartWizard(heads.filter(accepted));
            });
          }
        }
        append(row, rowHeader, summary, controls, disabledHint, entryList, startWizardBtn);
        const rowRec = {
          library,
          row,
          rowHeader,
          summary,
          controls,
          disabledHint,
          entryList,
          startWizardBtn,
          toggleBtn: toggle,
          rescanBtn: rescan,
          removeBtn: remove,
          confirmBar: null,
          confirmRemoveBtn: null,
          cancelRemoveBtn: null,
        };
        if (this.pendingRemoveId === library.id) {
          this.#syncRowConfirmBar(rowRec, isBusy);
        }
        shell.libraryRows.set(library.id, rowRec);
        listNodes.push(row);
      }
      shell.list.replaceChildren?.(...listNodes);
    } else {
      this.#patchListBusyState(shell);
    }
  }
  #patchFormControls(shell) {
    const isBusy = this.busyAction !== null || this.downloadActive;
    const isScanning = this.busyAction?.kind === 'scan' || this.busyAction?.kind === 'rescan';
    if (shell.pathInput) {
      if (shell.pathInput.value !== this.draftPath) shell.pathInput.value = this.draftPath;
      shell.pathInput.disabled = isScanning || this.downloadActive;
    }
    if (shell.nameInput) {
      if (shell.nameInput.value !== this.draftName) shell.nameInput.value = this.draftName;
      shell.nameInput.disabled = isScanning || this.downloadActive;
    }
    if (shell.submitBtn) shell.submitBtn.disabled = isBusy;
    if (shell.refreshBtn) shell.refreshBtn.disabled = isBusy;
  }
  #patchBusyEntry() {
    if (!this.container || !globalThis.document?.createElement) return;
    if (!this.#isShellMounted()) {
      this.render();
      return;
    }
    const shell = this.#shell;
    this.#patchFormControls(shell);
    this.#patchPathValidationError(shell);
    this.#patchStatusBar(shell);
    this.#patchErrorBanner(shell);
    if ((typeof this.client?.catalog === 'function' || this.catalogPacks.length > 0) && !this.catalogError) {
      this.#patchCatalogControls(shell);
    }
    if (this.libraries.length === 0) {
      this.#patchListSection(shell, shell.locale);
    } else {
      this.#patchListBusyState(shell);
    }
    this.#syncTopLevel(shell);
  }
  render() {
    const shell = this.#ensureShell();
    if (!shell) return this.container;
    const locale = this.#syncLocale(shell);
    this.#patchHeader(shell);
    this.#patchFormControls(shell);
    this.#patchPathValidationError(shell);
    this.#patchStatusBar(shell);
    this.#patchErrorBanner(shell);
    this.#patchProfileNotice(shell);
    this.#patchCatalogSection(shell, locale);
    this.#patchListSection(shell, locale);
    this.#syncTopLevel(shell);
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
