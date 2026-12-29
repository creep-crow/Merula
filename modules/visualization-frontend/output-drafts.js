/**
 * Draft isolation for output configuration. Drafts are kept separate from the
 * active raw JSON until an explicit commit. The class is deliberately DOM and
 * transport independent so the configuration page can use it offline.
 */
const clone = value => value == null ? value : structuredClone(value);

export class OutputDrafts {
  constructor(initial = {}, rendererDrafts = {}) {
    this.raw = clone(initial) ?? {};
    this.rendererDrafts = clone(rendererDrafts) ?? {};
    this.outputs = {
      asio: clone(this.rendererDrafts.asio ?? this.raw.asio ?? {}),
      wasapi: clone(this.rendererDrafts.wasapi ?? this.raw.wasapi ?? {}),
      aoip: clone(this.rendererDrafts.aoip ?? this.raw.aoip ?? {}),
    };
    this.rates = clone(this.rendererDrafts.rates ?? this.raw.rates ?? {});
    this.headphoneCalibration = clone(this.rendererDrafts.headphoneCalibration ?? this.raw.outputProcessing?.headphoneCalibration ?? null);
    this.lowLatencyMode = this.rendererDrafts.lowLatencyMode ?? this.raw.binaural?.lowLatencyMode ?? 'auto';
    this.rawDirty = false;
    this.revision = null;
    this.conflict = null;
  }
  get(path, fallback) {
    const value = path.split('.').reduce((node, key) => node?.[key], this.rendererDrafts);
    return value === undefined ? fallback : value;
  }
  set(path, value) {
    const keys = String(path).split('.');
    let node = this.rendererDrafts;
    for (const key of keys.slice(0, -1)) node = node[key] ??= {};
    node[keys.at(-1)] = clone(value);
    const [root, field] = String(path).split('.');
    if (Object.hasOwn(this.outputs, root)) this.outputs[root][field] = clone(value);
    if (root === 'rates') this.rates[field] = clone(value);
    if (path === 'headphoneCalibration') this.headphoneCalibration = clone(value);
    if (path === 'lowLatencyMode') this.lowLatencyMode = value;
    this.rawDirty = true;
    return this;
  }
  patch(value) {
    if (!value || typeof value !== 'object' || Array.isArray(value)) throw new TypeError('draft must be an object');
    this.rendererDrafts = {...this.rendererDrafts, ...clone(value)};
    for (const key of ['asio', 'wasapi', 'aoip']) if (value[key]) this.outputs[key] = {...this.outputs[key], ...clone(value[key])};
    if (value.rates) this.rates = {...this.rates, ...clone(value.rates)};
    if (value.headphoneCalibration) this.headphoneCalibration = clone(value.headphoneCalibration);
    if (value.lowLatencyMode) this.lowLatencyMode = value.lowLatencyMode;
    this.rawDirty = true;
    return this;
  }
  reset() {
    this.rendererDrafts = clone(this.raw);
    this.outputs = {asio: clone(this.raw.asio ?? {}), wasapi: clone(this.raw.wasapi ?? {}), aoip: clone(this.raw.aoip ?? {})};
    this.rates = clone(this.raw.rates ?? {});
    this.headphoneCalibration = clone(this.raw.outputProcessing?.headphoneCalibration ?? null);
    this.lowLatencyMode = this.raw.binaural?.lowLatencyMode ?? 'auto';
    this.rawDirty = false;
    this.conflict = null;
    return this;
  }
  /** Serialize the draft. A dirty raw profile needs an explicit confirmation. */
  toJson({confirm = false, space = 0} = {}) {
    if (this.rawDirty && !confirm) {
      const error = Object.assign(new Error('Draft changes require confirmation'), {code: 'DraftConfirmationRequired'});
      throw error;
    }
    return JSON.stringify(this.rendererDrafts, null, space);
  }
  /** Load raw JSON. Dirty drafts are preserved unless discardDirty is explicit. */
  fromJson(raw, {discardDirty = false} = {}) {
    if (this.rawDirty && !discardDirty) {
      const error = Object.assign(new Error('Dirty drafts would be discarded'), {code: 'DraftDiscardConfirmationRequired'});
      throw error;
    }
    const parsed = typeof raw === 'string' ? JSON.parse(raw) : clone(raw);
    if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) throw new TypeError('configuration must be an object');
    this.raw = clone(parsed);
    this.rendererDrafts = clone(parsed);
    this.outputs = {asio: clone(parsed.asio ?? {}), wasapi: clone(parsed.wasapi ?? {}), aoip: clone(parsed.aoip ?? {})};
    this.rates = clone(parsed.rates ?? {});
    this.headphoneCalibration = clone(parsed.outputProcessing?.headphoneCalibration ?? null);
    this.lowLatencyMode = parsed.binaural?.lowLatencyMode ?? 'auto';
    this.rawDirty = false;
    this.conflict = null;
    return this;
  }
  markRevision(revision) { this.revision = revision ?? null; return this; }
  markConflict(detail = {}) {
    this.conflict = {code: 'RevisionConflict', ...detail};
    return this;
  }
  consumeConflict() { const current = this.conflict; this.conflict = null; return current; }
  toObject({confirm = false} = {}) { return JSON.parse(this.toJson({confirm})); }
}

export function isRevisionConflict(response) {
  return Number(response?.status) === 409 || response?.error === 'RevisionConflict' || response?.code === 'RevisionConflict';
}

export function scopedUndo(drafts, path, previous) {
  if (!drafts || typeof drafts.set !== 'function') throw new TypeError('OutputDrafts required');
  drafts.set(path, previous);
  return drafts;
}

export default OutputDrafts;
