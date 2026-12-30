/** Browser-side SOFA library client. It does not touch source files. */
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

export class SofaLibraryClient {
  constructor({base = '/api/web/binaural', fetchImpl = globalThis.fetch, token = null} = {}) {
    this.base = String(base).replace(/\/$/, '');
    this.fetch = fetchImpl;
    this.token = token;
    this.activeScans = new Map();
  }
  headers(extra = {}) { return {'Accept': 'application/json', ...(this.token ? {'X-NSP-Token': this.token} : {}), ...extra}; }
  async request(path, options = {}) {
    if (typeof this.fetch !== 'function') throw new Error('fetch is unavailable');
    const headers = this.headers(options.body !== undefined ? {'Content-Type': 'application/json', ...options.headers} : options.headers);
    return asJson(await this.fetch(`${this.base}${path}`, {...options, headers}));
  }
  libraries() { return this.request('/libraries'); }
  async scan(inputs, options = {}) {
    const entries = (Array.isArray(inputs) ? inputs : [inputs]).map(normalizeImportEntry);
    const mode = options.mode ?? (entries.some(entry => entry.kind === 'directory') ? 'directory' : 'files');
    const request = {mode, inputs: entries.map(entry => entry.path), ...(options.root ? {root: options.root} : {})};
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
  candidates(payload = {}) { return this.request('/libraries/candidates', {method: 'POST', body: JSON.stringify(payload)}); }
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
