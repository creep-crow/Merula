/** Browser-side SOFA library client. It does not touch source files. */
import {formatSofaEntryRole, formatSofaEntryStatus} from './i18n-mappers.js';
const asJson = async response => {
  const body = await response?.json?.().catch?.(() => null);
  if (!response?.ok) {
    const error = Object.assign(new Error(body?.error || `HTTP ${response?.status ?? 0}`), {
      status: response?.status,
      body,
      code: body?.error || (response?.status === 409 ? 'RevisionConflict' : 'RequestFailed'),
    });
    throw error;
  }
  return body;
};

export function encodeLibraryId(id) { return encodeURIComponent(String(id)); }

export function normalizeImportEntry(entry) {
  if (typeof entry === 'string') return {path: entry, kind: 'file'};
  const path = String(entry?.path ?? entry?.name ?? '');
  return {path, kind: entry?.kind === 'directory' || entry?.directory ? 'directory' : 'file', size: entry?.size};
}

export function summarizeScanResults(result) {
  const rows = Array.isArray(result?.results) ? result.results : Array.isArray(result) ? result : [];
  return rows.map(row => ({
    path: String(row?.path ?? row?.file ?? ''),
    status: row?.status ?? (row?.error ? 'error' : 'ok'),
    duplicate: Boolean(row?.duplicate),
    corrupt: Boolean(row?.corrupt || row?.status === 'corrupt'),
    escaped: Boolean(row?.escaped || row?.status === 'outside-root'),
    room: Boolean(row?.room || row?.kind === 'room'),
    reference: row?.reference ?? row?.headphoneCalibration ?? null,
    error: row?.error ?? null,
  }));
}

export function normalizeLibraryEntryRole(row) {
  const raw = String(row?.role ?? '').toLowerCase();
  if (raw === 'room' || raw === 'room_brir' || row?.room) return 'room';
  if (raw === 'head' || raw === 'human_hrtf' || raw === 'artificial_head_5128') return 'head';
  if (raw === 'rejected') return row?.brirCompensation != null ? 'room' : 'head';
  return 'head';
}

export function isLibraryEntryAccepted(row) {
  const status = String(row?.status ?? '').toLowerCase();
  if (status) return status === 'accepted' || status === 'ok';
  const rawRole = String(row?.role ?? '').toLowerCase();
  if (!rawRole) return false;
  return rawRole !== 'rejected' && !row?.duplicate && !row?.error;
}

export function libraryEntryRoleLabel(row, locale) {
  return formatSofaEntryRole(normalizeLibraryEntryRole(row), locale);
}

export function libraryEntryStatus(row) {
  if (row?.status) return String(row.status);
  if (row?.duplicate) return 'duplicate';
  if (isLibraryEntryAccepted(row)) return 'accepted';
  return 'rejected';
}

export function libraryEntryStatusLabel(row, locale) {
  const status = libraryEntryStatus(row);
  return formatSofaEntryStatus(status, status === 'rejected' ? row?.reason : null, locale);
}

export class SofaLibraryClient {
  constructor({base = '/api/web/binaural', fetchImpl = null, token = null, getToken = null, onUnauthorized = null, scanTimeoutMs = 120000} = {}) {
    this.base = String(base).replace(/\/$/, '');
    this.fetch = fetchImpl;
    this.token = token;
    this.getToken = typeof getToken === 'function' ? getToken : null;
    this.onUnauthorized = typeof onUnauthorized === 'function' ? onUnauthorized : null;
    this.scanTimeoutMs = Number.isFinite(Number(scanTimeoutMs)) && Number(scanTimeoutMs) > 0 ? Number(scanTimeoutMs) : 120000;
    this.activeScans = new Map();
  }
  #callFetch(url, options) {
    const fetchFn = this.fetch ?? globalThis.fetch;
    if (typeof fetchFn !== 'function') throw new Error('fetch is unavailable');
    if (fetchFn === globalThis.fetch) return globalThis.fetch(url, options);
    return fetchFn(url, options);
  }
  currentToken() {
    try {
      const current = this.getToken?.();
      return current ?? this.token;
    } catch {
      return this.token;
    }
  }
  headers(extra = {}) { const token = this.currentToken(); return {'Accept': 'application/json', ...(token ? {'X-NSP-Token': token} : {}), ...extra}; }
  async #withUnauthorizedRetry(operation) {
    let retried = false;
    while (true) {
      try {
        return await operation();
      } catch (error) {
        if (error?.name === 'AbortError' || error?.name === 'TimeoutError' || error?.code === 'RequestTimeout') throw error;
        if (retried || error?.status !== 403 || error?.code !== 'WriteAuthorizationRequired' || !this.onUnauthorized) throw error;
        retried = true;
        const refreshed = await this.onUnauthorized(error);
        if (typeof refreshed === 'string' && refreshed) this.token = refreshed;
      }
    }
  }
  async #fetchWithSignals(url, fetchOptions, {signal: externalSignal, timeoutMs, abortCode = 'ScanCancelled'} = {}, parseResponse = asJson) {
    const effectiveTimeoutMs = Number.isFinite(Number(timeoutMs)) && Number(timeoutMs) > 0 ? Number(timeoutMs) : 0;
    if (!externalSignal && !effectiveTimeoutMs) {
      return parseResponse(await this.#callFetch(url, fetchOptions));
    }
    const makeAbortError = () => Object.assign(new Error('Request cancelled'), {name: 'AbortError', code: abortCode});
    const makeTimeoutError = () => Object.assign(new Error(`Request timed out after ${Math.round(effectiveTimeoutMs / 1000)}s`), {name: 'TimeoutError', code: 'RequestTimeout', timedOut: true, timeoutMs: effectiveTimeoutMs});
    if (externalSignal?.aborted) throw makeAbortError();

    const controller = typeof AbortController === 'function' ? new AbortController() : null;
    const effectiveSignal = controller ? controller.signal : externalSignal;
    let timedOut = false;
    let timerId = null;
    let onExternalAbort = null;
    let rejectOnAbort = null;

    const abortPromise = new Promise((_, reject) => {
      rejectOnAbort = reject;
    });
    // Prevent unhandled rejection if fetch settles before abort triggers.
    abortPromise.catch(() => {});

    const triggerAbort = (isTimeout) => {
      if (isTimeout) timedOut = true;
      try { controller?.abort?.(); } catch { /* ignore abort errors */ }
      rejectOnAbort?.(isTimeout ? makeTimeoutError() : makeAbortError());
    };

    if (externalSignal) {
      onExternalAbort = () => triggerAbort(false);
      externalSignal.addEventListener?.('abort', onExternalAbort, {once: true});
    }
    if (effectiveTimeoutMs > 0) {
      timerId = setTimeout(() => triggerAbort(true), effectiveTimeoutMs);
    }

    try {
      const requestOptions = {...fetchOptions, ...(effectiveSignal ? {signal: effectiveSignal} : {})};
      const fetchPromise = Promise.resolve().then(() => this.#callFetch(url, requestOptions));
      const response = await Promise.race([fetchPromise, abortPromise]);
      return await Promise.race([Promise.resolve().then(() => parseResponse(response)), abortPromise]);
    } catch (error) {
      if (timedOut) throw makeTimeoutError();
      if (externalSignal?.aborted || error?.name === 'AbortError') throw makeAbortError();
      throw error;
    } finally {
      if (timerId !== null) clearTimeout(timerId);
      if (externalSignal && onExternalAbort) externalSignal.removeEventListener?.('abort', onExternalAbort);
    }
  }
  async request(path, options = {}) {
    const {signal: externalSignal, timeoutMs, ...restOptions} = options ?? {};
    return this.#withUnauthorizedRetry(async () => {
      const headers = this.headers(restOptions.body !== undefined ? {'Content-Type': 'application/json', ...restOptions.headers} : restOptions.headers);
      return this.#fetchWithSignals(`${this.base}${path}`, {...restOptions, headers}, {signal: externalSignal, timeoutMs, abortCode: 'ScanCancelled'}, asJson);
    });
  }
  libraries() { return this.request('/libraries'); }
  catalog() { return this.request('/catalog'); }
  startCatalogDownload({packId, destination = '', name = '', autoScan = true, acknowledgeLicense = false} = {}) {
    const body = {
      packId: String(packId ?? ''),
      ...(String(destination ?? '').trim() ? {destination: String(destination).trim()} : {}),
      ...(String(name ?? '').trim() ? {name: String(name).trim()} : {}),
      autoScan: Boolean(autoScan),
      acknowledgeLicense: Boolean(acknowledgeLicense),
    };
    return this.request('/catalog/download', {method: 'POST', body: JSON.stringify(body)});
  }
  catalogDownloadStatus(id) { return this.request(`/catalog/download/${encodeLibraryId(id)}`); }
  cancelCatalogDownload(id) { return this.request(`/catalog/download/${encodeLibraryId(id)}/cancel`, {method: 'POST'}); }
  async waitCatalogDownload(id, {onProgress, signal, intervalMs = 600} = {}) {
    while (true) {
      if (signal?.aborted) {
        await this.cancelCatalogDownload(id).catch(() => {});
        throw Object.assign(new Error('Download cancelled'), {name: 'AbortError'});
      }
      const state = await this.catalogDownloadStatus(id);
      onProgress?.(state);
      if (['complete', 'completed', 'done', 'cancelled', 'error', 'failed'].includes(String(state?.status).toLowerCase())) return state;
      await new Promise(resolve => setTimeout(resolve, intervalMs));
    }
  }
  get(id) { return this.request(`/libraries/${encodeLibraryId(id)}`); }
  async scan(inputs, options = {}) {
    const {signal, timeoutMs = this.scanTimeoutMs, ...scanOptions} = options ?? {};
    const entries = (Array.isArray(inputs) ? inputs : [inputs]).map(normalizeImportEntry);
    const mode = scanOptions.mode ?? (entries.some(entry => entry.kind === 'directory') ? 'directory' : 'files');
    const request = {mode, inputs: entries.map(entry => entry.path), ...(scanOptions.root ? {root: scanOptions.root} : {}), ...(scanOptions.name !== undefined ? {name: String(scanOptions.name)} : {}), ...(scanOptions.enabled !== undefined ? {enabled: Boolean(scanOptions.enabled)} : {})};
    const body = await this.request('/libraries/scan', {method: 'POST', body: JSON.stringify(request), signal, timeoutMs});
    if (body?.scanId) this.activeScans.set(body.scanId, {cancelled: false});
    return body;
  }
  scanStatus(id, options = {}) {
    const {signal, timeoutMs} = options ?? {};
    return this.request(`/libraries/scan/${encodeLibraryId(id)}`, {
      ...(signal ? {signal} : {}),
      ...(timeoutMs !== undefined ? {timeoutMs} : {}),
    });
  }
  async cancel(id) {
    const result = await this.request(`/libraries/scan/${encodeLibraryId(id)}/cancel`, {method: 'POST'});
    this.activeScans.delete(id);
    return result;
  }
  async rescan(id, options = {}) {
    const {signal, timeoutMs = this.scanTimeoutMs, ...payload} = options ?? {};
    const body = await this.request(`/libraries/${encodeLibraryId(id)}/rescan`, {method: 'POST', body: JSON.stringify(payload), signal, timeoutMs});
    if (body?.scanId) this.activeScans.set(body.scanId, {cancelled: false});
    return body;
  }
  update(id, patch) { return this.request(`/libraries/${encodeLibraryId(id)}`, {method: 'PATCH', body: JSON.stringify(patch)}); }
  remove(id, {revision} = {}) { return this.request(`/libraries/${encodeLibraryId(id)}`, {method: 'DELETE', body: JSON.stringify({revision})}); }
  candidates(payload = {}) { return this.request('/selection/candidates', {method: 'POST', body: JSON.stringify(payload)}); }
  async auditionAudio(payload = {}, options = {}) {
    const {signal: externalSignal, timeoutMs} = options ?? {};
    return this.#withUnauthorizedRetry(async () => {
      const headers = this.headers({'Content-Type': 'application/json', Accept: 'audio/wav, application/json'});
      return this.#fetchWithSignals(
        `${this.base}/selection/audition-audio`,
        {method: 'POST', headers, body: JSON.stringify(payload)},
        {signal: externalSignal, timeoutMs, abortCode: 'AuditionCancelled'},
        async response => {
          if (!response?.ok) {
            const body = await response?.json?.().catch?.(() => null);
            throw Object.assign(new Error(body?.error || `HTTP ${response?.status ?? 0}`), {status: response?.status, body, code: body?.error || (response?.status === 409 ? 'AuditionBusy' : 'RequestFailed')});
          }
          return response.arrayBuffer();
        },
      );
    });
  }
  previewProfile(payload = {}, options = {}) {
    return this.request('/selection/preview', {
      method: 'POST',
      body: JSON.stringify(payload),
      ...(options?.keepalive ? {keepalive: true} : {}),
    });
  }
  restorePreview(previewId, options = {}) {
    return this.previewProfile(
      {action: 'restore', previewId},
      {...options, keepalive: options?.keepalive ?? true},
    );
  }
  compilePersonalL1(payload = {}) { return this.request('/calibration/compile-personal-l1', {method: 'POST', body: JSON.stringify(payload)}); }
  selectionSummary(payload = {}) { return this.request('/selection/summary', {method: 'POST', body: JSON.stringify(payload)}); }
  async scanUntilDone(id, {onProgress, signal, intervalMs = 250, timeoutMs = 0} = {}) {
    const effectiveTimeoutMs = Number.isFinite(Number(timeoutMs)) && Number(timeoutMs) > 0 ? Number(timeoutMs) : 0;
    const deadline = effectiveTimeoutMs > 0 ? Date.now() + effectiveTimeoutMs : 0;
    const makeAbortError = () => Object.assign(new Error('Scan cancelled'), {name: 'AbortError', code: 'ScanCancelled'});
    const makeTimeoutError = () => Object.assign(
      new Error(`Request timed out after ${Math.max(1, Math.round(effectiveTimeoutMs / 1000))}s`),
      {name: 'TimeoutError', code: 'RequestTimeout', timedOut: true, timeoutMs: effectiveTimeoutMs},
    );
    const cancelAndThrow = async error => {
      await this.cancel(id).catch(() => {});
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
        const remainingMs = deadline > 0 ? Math.max(1, deadline - Date.now()) : undefined;
        state = await this.scanStatus(id, {
          ...(signal ? {signal} : {}),
          ...(remainingMs !== undefined ? {timeoutMs: remainingMs} : {}),
        });
      } catch (error) {
        if (error?.name === 'AbortError' || signal?.aborted) return cancelAndThrow(makeAbortError());
        if (error?.name === 'TimeoutError' || error?.code === 'RequestTimeout') return cancelAndThrow(error);
        throw error;
      }
      onProgress?.(state);
      const status = String(state?.status ?? '').toLowerCase();
      if (['complete', 'completed', 'done', 'cancelled', 'error', 'failed'].includes(status)) {
        this.activeScans.delete(id);
        return state;
      }
      if (signal?.aborted) return cancelAndThrow(makeAbortError());
      if (deadline > 0 && Date.now() >= deadline) return cancelAndThrow(makeTimeoutError());
      const waitMs = deadline > 0 ? Math.min(intervalMs, Math.max(1, deadline - Date.now())) : intervalMs;
      try {
        await sleep(waitMs);
      } catch (error) {
        if (error?.name === 'AbortError' || signal?.aborted) return cancelAndThrow(makeAbortError());
        throw error;
      }
    }
  }
}

export default SofaLibraryClient;
