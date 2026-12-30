/** Draft isolation for output configuration. */
const clone = value => value == null ? value : structuredClone(value);
const keysFor = path => String(path).split('.').filter(Boolean);
function readAt(root, path, fallback) {
  let value = root;
  for (const key of keysFor(path)) {
    if (value == null || !Object.hasOwn(value, key)) return fallback;
    value = value[key];
  }
  return value;
}
function writeAt(root, path, value) {
  const keys = keysFor(path);
  if (!keys.length) throw new TypeError('path required');
  let node = root;
  for (const key of keys.slice(0, -1)) {
    if (!node[key] || typeof node[key] !== 'object' || Array.isArray(node[key])) node[key] = {};
    node = node[key];
  }
  node[keys.at(-1)] = clone(value);
}
function mergeInto(target, source) {
  for (const [key, value] of Object.entries(source ?? {})) {
    if (value && typeof value === 'object' && !Array.isArray(value) && target[key] && typeof target[key] === 'object' && !Array.isArray(target[key])) mergeInto(target[key], value);
    else target[key] = clone(value);
  }
  return target;
}

export class OutputDrafts {
  constructor(initial = {}, rendererDrafts = {}) {
    this.raw = clone(initial) ?? {};
    this.rendererDrafts = mergeInto(clone(this.raw), clone(rendererDrafts) ?? {});
    this.outputs = {asio: {}, wasapi: {}, aoip: {}};
    this.rates = {};
    this.headphoneCalibration = null;
    this.lowLatencyMode = 'auto';
    this.rawDirty = false;
    this.formDirty = false;
    this.undoStack = [];
    this.revision = null;
    this.conflict = null;
    this._syncDerived();
  }
  _syncDerived() {
    for (const key of Object.keys(this.outputs)) this.outputs[key] = clone(this.rendererDrafts[key] ?? {});
    this.rates = clone(this.rendererDrafts.rates ?? {});
    this.headphoneCalibration = clone(this.rendererDrafts.outputProcessing?.headphoneCalibration ?? this.rendererDrafts.headphoneCalibration ?? null);
    this.lowLatencyMode = this.rendererDrafts.binaural?.lowLatencyMode ?? this.rendererDrafts.lowLatencyMode ?? 'auto';
  }
  get(path, fallback) { return readAt(this.rendererDrafts, path, fallback); }
  set(path, value) {
    const previous = clone(this.get(path));
    this.undoStack.push({path: String(path), value: previous});
    writeAt(this.rendererDrafts, path, value);
    this.formDirty = true;
    this._syncDerived();
    return this;
  }
  patch(value) {
    if (!value || typeof value !== 'object' || Array.isArray(value)) throw new TypeError('draft must be an object');
    this.undoStack.push({path: '', value: clone(this.rendererDrafts)});
    mergeInto(this.rendererDrafts, value);
    this.formDirty = true;
    this._syncDerived();
    return this;
  }
  markRawDirty(value = true) { this.rawDirty = Boolean(value); return this; }
  undo(path = null) {
    const index = path == null ? this.undoStack.length - 1 : this.undoStack.findLastIndex(entry => entry.path === String(path));
    if (index < 0) return false;
    const entry = this.undoStack.splice(index, 1)[0];
    if (entry.path) writeAt(this.rendererDrafts, entry.path, entry.value);
    else this.rendererDrafts = clone(entry.value);
    this.formDirty = true;
    this._syncDerived();
    return true;
  }
  reset() {
    this.rendererDrafts = clone(this.raw) ?? {};
    this.rawDirty = false;
    this.formDirty = false;
    this.undoStack = [];
    this.conflict = null;
    this._syncDerived();
    return this;
  }
  toJson({confirm = false, space = 0} = {}) {
    if (this.rawDirty && !confirm) {
      throw Object.assign(new Error('Raw JSON changes require confirmation'), {code: 'DraftConfirmationRequired'});
    }
    return JSON.stringify(this.rendererDrafts, null, space);
  }
  fromJson(raw, {discardDirty = false} = {}) {
    if ((this.rawDirty || this.formDirty) && !discardDirty) {
      throw Object.assign(new Error('Dirty drafts would be discarded'), {code: 'DraftDiscardConfirmationRequired'});
    }
    const parsed = typeof raw === 'string' ? JSON.parse(raw) : clone(raw);
    if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) throw new TypeError('configuration must be an object');
    this.raw = clone(parsed);
    this.rendererDrafts = clone(parsed);
    this.rawDirty = false;
    this.formDirty = false;
    this.undoStack = [];
    this.conflict = null;
    this._syncDerived();
    return this;
  }
  markRevision(revision) { this.revision = revision ?? null; return this; }
  markConflict(detail = {}) { this.conflict = {code: 'RevisionConflict', ...detail}; return this; }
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
