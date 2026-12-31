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
  constructor({base = '/api/web/binaural', fetchImpl = null, token = null, getToken = null, onUnauthorized = null} = {}) {
    this.base = String(base).replace(/\/$/, '');
    this.fetch = fetchImpl;
    this.token = token;
    this.getToken = typeof getToken === 'function' ? getToken : null;
    this.onUnauthorized = typeof onUnauthorized === 'function' ? onUnauthorized : null;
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
        if (retried || error?.status !== 403 || error?.code !== 'WriteAuthorizationRequired' || !this.onUnauthorized) throw error;
        retried = true;
        const refreshed = await this.onUnauthorized(error);
        if (typeof refreshed === 'string' && refreshed) this.token = refreshed;
      }
    }
  }
  async request(path, options = {}) {
    return this.#withUnauthorizedRetry(async () => {
      const headers = this.headers(options.body !== undefined ? {'Content-Type': 'application/json', ...options.headers} : options.headers);
      return asJson(await this.#callFetch(`${this.base}${path}`, {...options, headers}));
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
    const entries = (Array.isArray(inputs) ? inputs : [inputs]).map(normalizeImportEntry);
    const mode = options.mode ?? (entries.some(entry => entry.kind === 'directory') ? 'directory' : 'files');
    const request = {mode, inputs: entries.map(entry => entry.path), ...(options.root ? {root: options.root} : {}), ...(options.name !== undefined ? {name: String(options.name)} : {}), ...(options.enabled !== undefined ? {enabled: Boolean(options.enabled)} : {})};
    const body = await this.request('/libraries/scan', {method: 'POST', body: JSON.stringify(request)});
    if (body?.scanId) this.activeScans.set(body.scanId, {cancelled: false});
    return body;
  }
  scanStatus(id) { return this.request(`/libraries/scan/${encodeLibraryId(id)}`); }
  async cancel(id) {
    const result = await this.request(`/libraries/scan/${encodeLibraryId(id)}/cancel`, {method: 'POST'});
    this.activeScans.delete(id);
    return result;
  }
  rescan(id, options = {}) { return this.request(`/libraries/${encodeLibraryId(id)}/rescan`, {method: 'POST', body: JSON.stringify(options)}); }
  update(id, patch) { return this.request(`/libraries/${encodeLibraryId(id)}`, {method: 'PATCH', body: JSON.stringify(patch)}); }
  remove(id, {revision} = {}) { return this.request(`/libraries/${encodeLibraryId(id)}`, {method: 'DELETE', body: JSON.stringify({revision})}); }
  candidates(payload = {}) { return this.request('/selection/candidates', {method: 'POST', body: JSON.stringify(payload)}); }
  async auditionAudio(payload = {}) {
    return this.#withUnauthorizedRetry(async () => {
      const headers = this.headers({'Content-Type': 'application/json', Accept: 'audio/wav, application/json'});
      const response = await this.#callFetch(`${this.base}/selection/audition-audio`, {method: 'POST', headers, body: JSON.stringify(payload)});
      if (!response?.ok) {
        const body = await response?.json?.().catch?.(() => null);
        throw Object.assign(new Error(body?.error || `HTTP ${response?.status ?? 0}`), {status: response?.status, body, code: body?.error || (response?.status === 409 ? 'AuditionBusy' : 'RequestFailed')});
      }
      return response.arrayBuffer();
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
  async scanUntilDone(id, {onProgress, signal, intervalMs = 250} = {}) {
    while (true) {
      if (signal?.aborted) { await this.cancel(id); throw Object.assign(new Error('Scan cancelled'), {name: 'AbortError'}); }
      const state = await this.scanStatus(id);
      onProgress?.(state);
      if (['complete', 'completed', 'done', 'cancelled', 'error', 'failed'].includes(String(state?.status).toLowerCase())) return state;
      await new Promise(resolve => setTimeout(resolve, intervalMs));
    }
  }
}

export default SofaLibraryClient;
