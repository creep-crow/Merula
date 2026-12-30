// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
import {
  DELAY_UNITS, DSP_SAMPLE_RATE, EQ_BOUNDS, MAX_DELAY_FRAMES, MAX_GAIN_DB, MAX_LINEAR_GAIN,
  isMuteDbText, linearToDb, numeric,
} from './configuration-model.js';
import {t} from './i18n.js';

// Steps describe the gesture, not a quantization grid for typed values.
function range(min, max, step, reset, unit = '', options = {}) {
  return {min, max, step, fine: step / 10, reset, unit, ...options};
}

const db = range(-24, 24, 0.25, 0, 'dB', {fine: 0.05});
export const eqNumbers = {
  preampDb: {...db, ...EQ_BOUNDS.preampDb},
  gainDb: {...db, ...EQ_BOUNDS.gainDb},
  frequencyHz: {...range(10, 23900, 10, 1000, 'Hz'), ...EQ_BOUNDS.frequencyHz},
  q: {...range(0.1, 30, 0.05, 1.41), ...EQ_BOUNDS.q},
};

// Matches output_processing.zig, desktop_playback.zig and binaural.zig.
// Identifier fields are editable as text, never draggable.
const parameters = {
  version: range(0, 0xffffffff, 1, 1, '', {scrub: false}),
  'pcmCapture.sourcePid': range(0, 0xffffffff, 1, 0, '', {scrub: false}),
  'wasapi.periodFrames': range(128, 1920, 10, 480),
  sampleRate: range(8000, 384000, 1000, DSP_SAMPLE_RATE, 'Hz'),
  'limiter.ceiling': range(Number.MIN_VALUE, 1, 0.01, 0.99),
  'limiter.releaseMs': range(0, 10000, 1, 50, 'ms'),
  'limiter.lookaheadFrames': range(0, 4800, 10, 48),
  'binaural.externalization': range(0, 1, 0.01, 0.65),
  'binaural.headRadiusMm': range(70, 110, 0.5, 87.5, 'mm'),
  'binaural.lfeGainDb': {...db, max: 10},
  'binaural.rt60MidS': range(0.1, 0.8, 0.01, 0.28, 's'),
  'binaural.drrFrontProtectDb': range(0, 24, 0.5, 3, 'dB'),
  'binaural.drrFrComp': range(0, 1, 0.05, 0),
  'binaural.preferenceTiltDbPerOct': range(-1.2, 0.6, 0.1, 0, 'dB/oct'),
  'binaural.roomDimsM.0': range(2.5, 12, 0.1, 4.2, 'm'),
  'binaural.roomDimsM.1': range(2.5, 12, 0.1, 5, 'm'),
  'binaural.roomDimsM.2': range(2.5, 12, 0.1, 2.8, 'm'),
  'binaural.maxDirectObjects': range(0, 64, 1, 16),
  'binaural.crossfeed.angleDeg': range(15, 45, 1, 30, '°'),
  'binaural.crossfeed.feedDb': {...db, min: -12, max: 0, reset: -4.5},
  'binaural.crossfeed.lowpassHz': range(400, 1500, 10, 700, 'Hz'),
  'binaural.crossfeed.itdUs': range(0, 400, 1, 220, 'µs'),
  sourceStream: range(0, 3, 1, 0),
  bufferFrames: range(0, 65536, 10, 0),
  prebufferFrames: range(0, 48000, 10, 0),
  drainTimeoutMs: range(1, 0xffffffff, 10, 5000, 'ms'),
  'aoip.txLatencyUs': range(250, 100000, 50, 4000, 'µs'),
  'aoip.framesPerPacket': range(0, 256, 1, 32, '', {firstPositive: 2}),
  'aoip.prebufferFrames': range(32, 4800, 10, 960),
  'lsac.virtualBass.amount': range(0, 0.5, 0.01, 0),
  'lsac.virtualBass.highpassHz': range(0, 180, 1, 130, 'Hz', {firstPositive: 80}),
  'positionMapping.reference': range(Number.MIN_VALUE, Number.MAX_VALUE, 0.1, 1),
};

export function fieldNumber(path, integer, headphones) {
  const key = path.replace(/^(?:outputProcessing|lsac)\.(?=limiter\.)/, '');
  let spec = parameters[key];
  if (path.startsWith('routing.physicalChannels.')) {
    spec = range(1, 256, 1, Number(path.split('.').at(-1)) + 1);
  }
  if (!spec) return null;
  if (headphones && key === 'limiter.ceiling') spec = {...spec, reset: 10 ** (-1 / 20)};
  return {...spec, integer};
}

export function gainNumber(unit) {
  if (unit === 'linear') return range(0, MAX_LINEAR_GAIN, 0.01, 1, '×', {unitKey: unit, project: value => value, digits: 6});
  // The last fader position represents silence, not a small residual gain.
  return {...db, min: -100, max: MAX_GAIN_DB, mute: true, unitKey: unit, project: linearToDb, digits: 2};
}

export function delayNumber(unit) {
  const scale = DELAY_UNITS[unit] / DSP_SAMPLE_RATE;
  return range(0, MAX_DELAY_FRAMES * scale, {ms: 0.1, m: 0.01, cm: 1, frames: 1}[unit], 0,
    unit === 'frames' ? t('config.unit.frames') : unit,
    {unitKey: unit, compactUnit: unit === 'frames' ? t('config.unit.framesCompact') : unit,
      integer: unit === 'frames', project: frames => frames * scale, distance: unit === 'm' || unit === 'cm',
      digits: {ms: 3, m: 4, cm: 2, frames: 0}[unit]});
}

const editors = new WeakMap();
const typeset = value => String(value).replaceAll('-', '−');

// Ctrl/Cmd+S does not blur a text field. Finish its transaction before
// choosing save-only vs live apply, and never save a rejected draft.
export function settleNumber(input) {
  return editors.get(input)?.settle() ?? true;
}

// Keep an edit that began *after* a save was submitted. Acknowledgements
// are allowed to advance its revision only after the caller checked the
// session, layout and write generation.
export function pendingNumber(input) {
  return editors.get(input)?.pending() ?? null;
}

export function setNumberText(input, value) {
  input.value = value === '-inf' ? '−∞' : typeset(value);
  editors.get(input)?.refresh();
}

export function parseNumber(text, spec) {
  if (spec.mute && isMuteDbText(text)) return -Infinity;
  const value = numeric(text, spec.integer);
  if (value < spec.min || value > spec.max || (value > 0 && value < spec.firstPositive)) {
    throw Error(t('model.error.invalidNumber'));
  }
  return value;
}

// Pointer and keyboard motion can stop at a boundary. Text never takes this path.
function movedValue(value, delta, spec) {
  const gap = spec.firstPositive ? spec.firstPositive - spec.step : 0;
  let next = Number((value - (value > 0 ? gap : 0) + delta).toFixed(8));
  if (spec.integer) next = Math.round(next);
  if (gap && next > 0) next = Math.max(spec.firstPositive, next + gap);
  return Math.max(spec.min, Math.min(spec.max, next));
}

// Measure the editor with its actual font, tracking and OpenType features.
// Its containing column is fixed by the table or field grid.
function measure(input, spec) {
  if (!input.parentElement || !input.ownerDocument?.defaultView) return;
  const style = input.ownerDocument.defaultView.getComputedStyle(input);
  const sizer = input.ownerDocument.createElement('span');
  sizer.className = 'numeric-sizer';
  sizer.setAttribute('aria-hidden', 'true');
  // The computed 'font' shorthand is empty in Chromium for tabular-nums.
  for (const key of ['fontFamily', 'fontSize', 'fontWeight', 'fontStyle', 'fontStretch',
    'fontVariantNumeric', 'fontFeatureSettings', 'fontVariationSettings', 'fontKerning', 'letterSpacing']) {
    sizer.style[key] = style[key];
  }
  const digits = spec.integer ? 0 : spec.digits ?? 3;
  sizer.textContent = [typeset(spec.min.toFixed(digits)), typeset(spec.max.toFixed(digits)), input.value].join('\n');
  input.parentElement.append(sizer);
  const width = Math.ceil(sizer.getBoundingClientRect().width) + 2;
  sizer.remove();
  input.style.setProperty('--numeric-width', width + 'px');
}

// The model is only changed by commit(). A preview must remain disposable:
// no config writes, undo entries, live test tones or dirty generations.
export function bindNumber(input, {spec, identity, raw, preview, commit, draft}) {
  input.type = 'text';
  input.autocomplete = 'off';
  input.spellcheck = false;
  const options = typeof spec === 'function' ? spec : () => spec;
  let edit = null, drag = null, accepted = input.value;
  const blocked = () => input.disabled || input.readOnly;
  const valid = (text = input.value) => {
    try { return parseNumber(text, options()); } catch { return null; }
  };
  function reflect(value = valid()) {
    const {unit, min, scrub} = options();
    if (value == null || scrub === false) return;
    input.setAttribute('aria-valuenow', String(value === -Infinity ? min : value));
    input.setAttribute('aria-valuetext', input.value + (unit ? '\u00a0' + unit : ''));
  }
  function refresh() {
    const p = options();
    accepted = input.value;
    input.inputMode = p.integer ? 'numeric' : 'decimal';
    input.dataset.numeric = '';
    if (p.scrub === false) return;
    input.dataset.scrub = '';
    input.setAttribute('aria-description', [t('config.unit.scrubHint'), p.distance && t('config.unit.distanceHint')].filter(Boolean).join(' '));
    input.setAttribute('role', 'spinbutton');
    input.setAttribute('aria-valuemin', String(p.min));
    input.setAttribute('aria-valuemax', String(p.max));
    input.dataset.displayUnit = p.unit;
    if (p.unitKey) input.dataset.unitKey = p.unitKey; else delete input.dataset.unitKey;
    if (p.compactUnit) input.dataset.compactUnit = p.compactUnit; else delete input.dataset.compactUnit;
    if (input.dataset.unitKind && input.parentElement) {
      input.parentElement.dataset.displayUnit = p.unit;
      if (p.unitKey) input.parentElement.dataset.unitKey = p.unitKey; else delete input.parentElement.dataset.unitKey;
      if (p.compactUnit) input.parentElement.dataset.compactUnit = p.compactUnit; else delete input.parentElement.dataset.compactUnit;
    }
    reflect();
  }
  function begin() {
    if (blocked() || edit) return;
    const p = options();
    const original = raw ? raw() : valid();
    edit = {text: input.value, raw: original, context: identity(), spec: p, gesture: null, previewed: false};
    measure(input, p);
  }
  function release() {
    if (!drag) return;
    const {id} = drag;
    drag = null;
    delete input.dataset.dragging;
    if (input.hasPointerCapture?.(id)) input.releasePointerCapture(id);
  }
  function showDraft() {
    const next = valid();
    reflect(next);
    edit.previewed = true;
    preview?.(next);
  }
  function stale() {
    return edit && (edit.context !== identity() || input.isConnected === false);
  }
  function pending() {
    if (!edit || stale() || input.value === edit.text) return null;
    const snapshot = edit;
    return () => { if (edit === snapshot) edit.context = identity(); };
  }
  function settle() {
    if (!edit) return true;
    const ok = !blocked() && !stale() && !drag && valid() != null;
    finish(!ok);
    return ok;
  }
  function finish(cancel = false) {
    release();
    const snapshot = edit;
    const expired = stale();
    edit = null;
    const previous = snapshot?.text ?? accepted;
    const parsed = valid();
    const next = snapshot?.gesture ?? parsed;
    if (cancel || blocked() || expired || parsed == null || input.value === previous || next === valid(previous)) {
      if (input.value !== previous || snapshot) {
        input.value = expired ? accepted : previous;
        reflect();
        if (snapshot?.previewed && input.isConnected !== false) preview?.(null);
      }
      return;
    }
    setNumberText(input, next === -Infinity ? '-inf' : next);
    return commit(next);
  }
  function startingValue() {
    if (edit.gesture != null) return edit.gesture;
    if (input.value === edit.text && edit.spec.project) return edit.spec.project(edit.raw);
    return valid();
  }
  function stepFrom(value, delta, p) {
    const next = movedValue(value === -Infinity ? p.min : value, delta, p);
    edit.gesture = p.mute && next === p.min ? -Infinity : next;
    const text = p.digits != null ? Number(next.toFixed(p.digits)) : next;
    input.value = edit.gesture === -Infinity ? '−∞' : typeset(text);
    showDraft();
  }
  input.addEventListener('focus', begin);
  input.addEventListener('beforeinput', begin);
  input.addEventListener('input', () => {
    if (blocked()) return;
    // An externally supplied draft has no focus transaction. Keep it visible
    // for the form's combined validation and error navigation on submission.
    if (!edit) return draft?.();
    edit.gesture = null;
    showDraft();
    measure(input, edit.spec);
  });
  input.addEventListener('change', () => finish());
  input.addEventListener('blur', () => { if (edit) finish(Boolean(drag)); });
  input.addEventListener('keydown', event => {
    if (blocked() || event.isComposing) return;
    if (event.key === 'Escape' || event.key === 'Enter') {
      event.preventDefault();
      event.stopPropagation?.();
      finish(event.key === 'Escape');
      input.blur?.();
      return;
    }
    const direction = {ArrowUp: 1, ArrowDown: -1, PageUp: 10, PageDown: -10}[event.key];
    if (!direction || options().scrub === false) return;
    event.preventDefault();
    begin();
    const p = edit.spec;
    const increment = event.shiftKey ? p.fine : p.step;
    const value = startingValue();
    if (value != null) stepFrom(value, direction * (p.integer ? Math.max(1, increment) : increment), p);
  });
  input.addEventListener('dblclick', event => {
    if (blocked() || options().scrub === false) return;
    event.preventDefault();
    begin();
    edit.gesture = null;
    input.value = typeset(edit.spec.reset);
    finish();
    input.select?.();
  });
  input.addEventListener('pointerdown', event => {
    if (blocked() || drag || options().scrub === false || event.button !== 0 || event.isPrimary === false) return;
    begin();
    const current = startingValue();
    if (current == null || Number.isNaN(current)) return;
    drag = {id: event.pointerId, x: event.clientX, y: event.clientY, value: current, axis: null, total: 0, last: 0};
    input.setPointerCapture?.(event.pointerId);
  });
  input.addEventListener('pointermove', event => {
    if (!drag || drag.id !== event.pointerId) return;
    if (blocked() || edit.context !== identity()) return finish(true);
    const dx = event.clientX - drag.x, dy = drag.y - event.clientY;
    if (!drag.axis) {
      if (Math.max(Math.abs(dx), Math.abs(dy)) < 3) return;
      drag.axis = Math.abs(dx) >= Math.abs(dy) ? 'x' : 'y';
      input.dataset.dragging = '';
    }
    event.preventDefault();
    const p = edit.spec;
    const distance = drag.axis === 'x' ? dx : dy;
    drag.total += (distance - drag.last) * (event.shiftKey ? p.fine : p.step);
    drag.last = distance;
    stepFrom(drag.value, drag.total, p);
  });
  input.addEventListener('pointerup', event => {
    if (!drag || drag.id !== event.pointerId) return;
    if (drag.axis) return finish();
    release();
  });
  function cancelDrag(event) {
    if (drag && drag.id === event.pointerId) finish(true);
  }
  input.addEventListener('pointercancel', cancelDrag);
  input.addEventListener('lostpointercapture', cancelDrag);
  editors.set(input, {refresh, settle, pending});
  refresh();
}
