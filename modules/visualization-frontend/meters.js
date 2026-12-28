// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
import {syncToggleButton} from './a11y.js';
import {channelDisplayName} from './channel-labels.js';
import {t} from './i18n.js';

const HOLD_MS = 800;
const FALL_DB_PER_MS = 18 / 1000;
const DISPLAY_FLOOR = -99.5;

export function meterDbText(db, signed = false) {
  if (db == null) return '–';
  if (db <= DISPLAY_FLOOR) return '−∞';
  const value = db.toFixed(1);
  if (value === '-0.0') return '0.0';
  return (signed && db > 0 ? '+' : '') + value.replace('-', '−');
}

// Actual output-pool samples, before device SRC. The legacy limiter meter
// can be absent or frozen across bypass changes; never synthesize a reading.
export function postDspReading(data) {
  if (!data) return null;
  const {frames, overFrames, peak, maxPeak} = data;
  if (!Number.isSafeInteger(frames) || frames < 1 ||
      !Number.isSafeInteger(overFrames) || overFrames < 0 || overFrames > frames ||
      !Number.isFinite(peak) || !Number.isFinite(maxPeak) || peak < 0 || maxPeak < peak ||
      (maxPeak > 1) !== (overFrames > 0)) return null;
  const format = value => {
    if (value === 0) return '−∞ dBFS';
    const db = 20 * Math.log10(value);
    if (db > 0 && db < 0.05) return '>0.0 dBFS';
    if (db < 0 && db > -0.05) return '<0.0 dBFS';
    return meterDbText(db, true) + ' dBFS';
  };
  return {peak:format(peak), max:format(maxPeak), over:peak > 1, overFrames};
}

export function meterLevel(db) {
  return db == null ? 0 : Math.min(1, Math.max(0, (db + 60) / 60));
}

export function followLevel(level, target, seconds) {
  const tau = target > level ? 0.012 : 0.280;
  const dt = Math.max(0, Math.min(seconds, 1 / 30));
  const next = level + (target - level) * (1 - Math.exp(-dt / tau));
  return Math.abs(next - target) < 0.0001 ? target : next;
}

// The telemetry contract's overFullScale flag is strictly > 1. The panel
// also warns at full scale itself, using the unrounded, measured sample peak.
export const atFullScale = meter => meter.samplePeak >= 1;

export function heldPeak(latch, now) {
  if (latch?.peak == null) return null;
  const falling = latch.peak - Math.max(0, now - latch.releaseAt) * FALL_DB_PER_MS;
  if (latch.current != null) return Math.max(latch.current, falling);
  return falling <= DISPLAY_FLOOR ? null : falling;
}

// Ingest every snapshot, even during pause and while viewing history. Only
// a new maximum (or an equal peak) can restart the 800 ms hold.
export function observeMeter(latches, id, meter, now) {
  let latch = latches.get(id);
  if (!latch) {
    latch = {current: null, peak: null, releaseAt: 0, clipSnapshots: 0};
    latches.set(id, latch);
  }
  const previous = heldPeak(latch, now);
  latch.current = meter.peakDbfs;
  if (latch.current != null && (previous == null || latch.current >= previous)) {
    latch.peak = latch.current;
    latch.releaseAt = now + HOLD_MS;
  } else {
    latch.peak = previous;
    latch.releaseAt = Math.max(now, latch.releaseAt);
  }
  if (atFullScale(meter)) latch.clipSnapshots++;
}

export function channelPeak(latch, meter, history, now) {
  if (history) {
    const clipped = atFullScale(meter);
    return {
      peakHoldDbfs: meter.peakDbfs,
      clipped,
      clipSnapshots: clipped ? '≥1' : meter.samplePeak == null ? t('common.unavailable') : '0',
    };
  }
  return {
    peakHoldDbfs: heldPeak(latch, now),
    clipped: Boolean(latch?.clipSnapshots),
    clipSnapshots: String(latch?.clipSnapshots ?? 0),
  };
}

function channelRole(id) {
  if (id === 'LFE') return 'SUB';
  if (id.startsWith('T')) return 'TOP';
  if (id.startsWith('FW')) return 'WIDE';
  if (id.startsWith('S')) return 'SUR';
  if (id.startsWith('B')) return 'REAR';
  return 'BED';
}

function span(className, text = '') {
  const el = document.createElement('span');
  el.className = className;
  if (text) el.textContent = text;
  return el;
}

function setText(el, value) {
  if (el.textContent !== value) el.textContent = value;
}

function createLane(id, select) {
  const button = document.createElement('button');
  button.type = 'button';
  button.className = 'channel' + (id === 'LFE' ? ' lfe' : '');
  button.dataset.channel = id;
  const name = channelDisplayName(id);
  button.title = t('app.channel.tooltip', {channel: name}) + ' · ' + channelRole(id) + '\n' +
    t(id === 'LFE' ? 'app.channel.historyLfeNote' : 'app.channel.historyRmsNote');
  button.onclick = () => select(id);
  const head = span('channel-name', name);
  const role = span('channel-role sr-only', ' ' + channelRole(id));
  const badge = span('clip-badge', '≥0');
  badge.title = t('app.channel.preDspHelp');
  badge.hidden = true;
  head.append(role, badge);
  const track = span('meter-track');
  track.setAttribute('aria-hidden', 'true');
  const fill = span('meter-fill');
  const ramp = span('meter-ramp');
  fill.append(ramp);
  const marker = span('meter-peak');
  marker.hidden = true;
  track.append(fill, span('meter-zero-line'), marker);
  const rms = span('meter-rms');
  const value = span('value', '–');
  const unit = span('meter-unit', 'dB');
  unit.setAttribute('aria-hidden', 'true');
  rms.append(span('meter-rms-label sr-only', 'RMS dBFS '), value, unit);
  const peakRow = span('meter-pk');
  const prefix = span('meter-pk-prefix', 'PK');
  prefix.setAttribute('aria-hidden', 'true');
  const peak = span('peak-value', '–');
  peakRow.append(span('meter-pk-label sr-only', t('app.inspector.peakHold') + ' dBFS '), prefix, peak);
  // The button's name stays stable as the numbers in its description change.
  head.id = 'channel-name-' + id;
  rms.id = 'channel-rms-' + id;
  peakRow.id = 'channel-peak-' + id;
  button.setAttribute('aria-labelledby', head.id);
  button.setAttribute('aria-describedby', rms.id + ' ' + peakRow.id);
  button.append(head, track, rms, peakRow);
  return {button, role, badge, fill, ramp, marker, value, unit, peak, signal: null};
}

function paintLevel(lane, level) {
  if (lane.level === level) return;
  lane.level = level;
  lane.fill.style.transform = `scaleY(${level})`;
  // Keep the ramp fixed to the dB scale, so quiet signals never reach its
  // brightest band. Both operations are transforms and need no size reads.
  lane.ramp.style.transform = `scaleY(${level > 0 ? 1 / level : 1})`;
}

function paintPeak(lane, db) {
  const mark = db == null || db <= -60 || !lane.valid ? null : meterLevel(db);
  if (lane.mark !== mark) {
    lane.mark = mark;
    lane.marker.hidden = mark == null;
    if (mark != null) lane.marker.style.transform = `translateY(-${mark * 100}%)`;
  }
  const readout = db == null && lane.silent ? -Infinity : db;
  if (lane.peakDb !== readout) {
    lane.peakDb = readout;
    setText(lane.peak, meterDbText(readout, true));
  }
}

// DOM references are cached per layout. The app's animation frame ticks the
// bank independently of WebGL's lower frame-rate cap and motion preference.
export class MeterBank {
  constructor(root, latches, select) {
    this.root = root;
    this.latches = latches;
    this.select = select;
    this.lanes = new Map();
    this.moving = false;
  }

  build(ids) {
    this.lanes.clear();
    this.root.replaceChildren();
    this.root.dataset.count = String(ids.length);
    this.root.style.setProperty?.('--channel-count', String(ids.length));
    for (const id of ids) {
      const lane = createLane(id, this.select);
      this.lanes.set(id, lane);
      this.root.append(lane.button);
    }
  }

  update(channels, {history, selected, stale, now, latches = this.latches}) {
    let clippedCount = 0;
    let hasPeak = false;
    if (!this.moving) this.lastFrame = now;
    this.moving = false;
    this.root.classList.toggle('stale', stale);
    for (const [id, lane] of this.lanes) {
      const meter = channels.find(channel => channel.channelId === id)?.meter;
      const latch = latches.get(id);
      const {peakHoldDbfs, clipped} = meter ? channelPeak(latch, meter, history, now) : {};
      if (clipped) clippedCount++;
      if (peakHoldDbfs != null) hasPeak = true;
      lane.valid = Boolean(meter?.sampleCount);
      lane.silent = Boolean(meter?.silent && (history || latch));
      lane.target = meterLevel(meter?.rmsDbfs);
      const nextSignal = !history && lane.valid && !stale ? latch : null;
      if (!nextSignal || lane.signal !== nextSignal) paintLevel(lane, lane.target);
      lane.signal = nextSignal;
      if (lane.signal && (lane.level !== lane.target || peakHoldDbfs !== latch.current)) this.moving = true;
      paintPeak(lane, peakHoldDbfs);
      setText(lane.value, !meter ? '–' : !lane.valid ? t('common.noData') :
        meter.silent ? '−∞' : meterDbText(meter.rmsDbfs, true));
      if (lane.unit.hidden === lane.valid) lane.unit.hidden = !lane.valid;
      if (lane.clipped !== Boolean(clipped)) {
        lane.clipped = Boolean(clipped);
        lane.button.classList.toggle('clipped', lane.clipped);
        lane.badge.hidden = !lane.clipped;
        lane.role.hidden = lane.clipped;
      }
      if (lane.selected !== (selected === id)) {
        lane.selected = selected === id;
        syncToggleButton(lane.button, lane.selected, 'selected');
      }
    }
    return {clippedCount, hasPeak};
  }

  frame(now) {
    if (!this.moving) return;
    const seconds = (now - this.lastFrame) / 1000;
    this.lastFrame = Math.max(this.lastFrame, now);
    this.moving = false;
    for (const lane of this.lanes.values()) {
      if (!lane.signal) continue;
      if (lane.level !== lane.target) paintLevel(lane, followLevel(lane.level, lane.target, seconds));
      const db = heldPeak(lane.signal, now);
      paintPeak(lane, db);
      if (lane.level !== lane.target || db !== lane.signal.current) this.moving = true;
    }
  }
}
