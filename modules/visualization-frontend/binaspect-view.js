// Binaspect Observatory view helpers. Rendering uses a fixed, small DOM so
// telemetry polling updates values in place without replacing live regions.
import {getLanguage, t} from './i18n.js';

const finite = value => Number.isFinite(value);
const missing = () => t('common.unavailable');
const percent = value => finite(value) ? `${(Math.max(0, Math.min(1, value)) * 100).toFixed(1)}%` : missing();
const signed = (value, digits = 2, unit = '') => finite(value) ? `${value.toFixed(digits)}${unit}` : missing();
const quantizeBar = value => String(Math.round(Math.max(0, Math.min(1, value)) * 1000) / 1000);

const BAR_COLUMNS = 40;
const HISTOGRAM_BINS = 400;
const METRIC_NAMES = ['ITD_hist', 'ILR_hist', 'ITD_spect_diff'];
const viewCache = new WeakMap();

// The native analyzer currently publishes the numeric tap point. Keep the
// diagnostic names in one place so HTTP context and live WebSocket samples
// render the same stage names without changing the wire contract.
export const TAP_LABELS = Object.freeze({
  0: 'binaural-output / post-binaural-pre-hptf',
  1: 'post-hptf',
  2: 'pre-binaural',
  3: 'post-binaural',
  4: 'pre-hptf',
  5: 'post-output-processing',
  6: 'render-ready',
  7: 'device-output',
  8: 'analysis-output',
});

export function formatCalibration(value) {
  if (typeof value === 'string' && value.trim()) return value;
  if (!value || typeof value !== 'object') return null;
  const parts = [value.source, value.compensationPolicy]
    .filter(part => typeof part === 'string' && part.trim());
  if (value.active === false) parts.push('inactive');
  return parts.length ? parts.join(' / ') : null;
}

export function normalizeHistogram(values, count = HISTOGRAM_BINS) {
  const hasSource = Array.isArray(values) || ArrayBuffer.isView(values);
  const length = hasSource ? Math.min(count, values.length) : 0;
  const out = new Array(count).fill(0);
  for (let i = 0; i < length; i++) {
    const value = Number(values[i]);
    out[i] = finite(value) ? Math.max(0, Math.min(65535, value)) / 65535 : 0;
  }
  return out;
}

function downsampleNormalizedHistogram(values, out, sourceCount = HISTOGRAM_BINS) {
  const hasSource = Array.isArray(values) || ArrayBuffer.isView(values);
  const available = hasSource ? Math.min(sourceCount, values.length) : 0;
  const columns = out.length;
  for (let column = 0; column < columns; column++) {
    const start = Math.floor(column * sourceCount / columns);
    const end = Math.max(start + 1, Math.floor((column + 1) * sourceCount / columns));
    let maximum = 0;
    const limit = Math.min(end, available);
    for (let index = start; index < limit; index++) {
      const value = Number(values[index]);
      if (finite(value)) {
        const normalized = Math.max(0, Math.min(65535, value)) / 65535;
        if (normalized > maximum) maximum = normalized;
      }
    }
    out[column] = maximum;
  }
  return out;
}

function downsampleScaled(values, out, scale = 1, maxSource = HISTOGRAM_BINS) {
  const hasSource = Array.isArray(values) || ArrayBuffer.isView(values);
  const length = hasSource ? Math.min(maxSource, values.length) : 0;
  const columns = out.length;
  for (let column = 0; column < columns; column++) {
    const start = Math.floor(column * length / columns);
    const end = Math.max(start + 1, Math.floor((column + 1) * length / columns));
    let maximum = 0;
    const limit = Math.min(end, length);
    for (let index = start; index < limit; index++) {
      const value = Number(values[index]);
      if (finite(value)) {
        const magnitude = Math.abs(value);
        if (magnitude > maximum) maximum = magnitude;
      }
    }
    out[column] = Math.max(0, Math.min(1, maximum * scale));
  }
  return out;
}

export function binaspectPoseStatus(sample = {}) {
  const pose = sample?.directPose ?? sample?.pose ?? {};
  const flags = Number(sample?.flags) || 0;
  const stale = pose.stale === true || (flags & 0x02) !== 0;
  const valid = pose.valid === true || (flags & 0x01) !== 0;
  return stale ? 'stale' : valid ? 'measured' : 'synthetic';
}

function binaspectFields(sample = {}) {
  const pose = sample.directPose ?? sample.pose ?? {};
  const flags = Number(sample.flags) || 0;
  const stale = pose.stale === true || (flags & 0x02) !== 0;
  const valid = pose.valid === true || (flags & 0x01) !== 0;
  return {
    sequence: Number.isSafeInteger(sample.sequence) ? sample.sequence : null,
    tap: sample.tapName ?? sample.tap ?? (TAP_LABELS[sample.tapPoint] ?? sample.tapPoint) ?? missing(),
    calibration: formatCalibration(sample.calibration) ?? formatCalibration(sample.headphoneCalibration) ?? formatCalibration(sample.calibrationSource) ?? missing(),
    gate: sample.gate ?? (sample.validRatioQ16 == null ? missing() : percent(Number(sample.validRatioQ16) / 65535)),
    interauralCorrelationLow: finite(sample.bandIcLowQ15) ? sample.bandIcLowQ15 / 32767 : null,
    interauralCorrelationHigh: finite(sample.bandIcHighQ15) ? sample.bandIcHighQ15 / 32767 : null,
    spectralEntropy: finite(sample.spectralEntropyQ16) ? sample.spectralEntropyQ16 / 65535 : null,
    zeroLagCorrelation: finite(sample.zeroLagIcQ15) ? sample.zeroLagIcQ15 / 32767 : null,
    peakWidthUs: finite(sample.peakWidthUs) ? sample.peakWidthUs : null,
    directPose: {
      quat: Array.isArray(pose.quat) ? pose.quat : [0, 0, 0, 1],
      position: Array.isArray(pose.position) ? pose.position : [0, 0, 0],
      valid,
      stale,
      status: stale ? 'stale' : valid ? 'measured' : 'synthetic',
      ageUs: sample.poseAgeUs ?? pose.ageUs ?? null,
    },
    hoaInput: sample.hoaInput ?? missing(),
    iamfIngress: sample.iamfIngress ?? {state: 'not-implemented'},
  };
}

export function binaspectSummary(sample = {}) {
  return {
    ...binaspectFields(sample),
    itdHist: normalizeHistogram(sample.itdHist ?? sample.ITD_hist),
    ilrHist: normalizeHistogram(sample.ilrHist ?? sample.ILR_hist),
    itdSpectDiff: Array.from(sample.itdSpectDiffQ8 ?? sample.itdSpectDiff ?? sample.ITD_spect_diff ?? []).slice(0, HISTOGRAM_BINS),
  };
}

const rowLabels = () => [
  t('app.binaspect.tap'), t('app.binaspect.calibration'), t('app.binaspect.gate'),
  t('app.binaspect.directPose'), t('app.binaspect.peakWidth'), t('app.binaspect.icLow'),
  t('app.binaspect.icHigh'), t('app.binaspect.entropy'), t('app.binaspect.hoaInput'),
  t('app.binaspect.iamfIngress'),
];

function isCacheAttached(container, cached) {
  if (!cached) return false;
  if (typeof container.contains === 'function') return container.contains(cached.rowsContainer);
  if (cached.rowsContainer.parentNode !== undefined) return cached.rowsContainer.parentNode === container;
  if (Array.isArray(container.children)) return container.children.includes(cached.rowsContainer);
  return true;
}

function buildViewDom(container, doc) {
  container.replaceChildren();
  container.setAttribute('aria-live', 'polite');
  const heading = doc.createElement('h3');
  heading.textContent = t('app.binaspect.title');
  container.append(heading);
  const rowsContainer = doc.createElement('div');
  rowsContainer.className = 'binaspect-rows';
  const rowLabelNodes = [];
  const rowValues = [];
  for (const label of rowLabels()) {
    const row = doc.createElement('div');
    row.className = 'binaspect-row';
    const name = doc.createElement('span');
    name.textContent = label;
    const output = doc.createElement('b');
    row.append(name, output);
    rowsContainer.append(row);
    rowLabelNodes.push(name);
    rowValues.push(output);
  }
  container.append(rowsContainer);
  const barItems = [];
  for (const name of METRIC_NAMES) {
    const figure = doc.createElement('figure');
    figure.className = 'binaspect-histogram';
    figure.dataset.metric = name;
    figure.setAttribute('aria-label', name);
    const label = doc.createElement('figcaption');
    label.textContent = name;
    const bars = doc.createElement('div');
    bars.className = 'binaspect-bars';
    const items = [];
    for (let index = 0; index < BAR_COLUMNS; index++) {
      const bar = doc.createElement('i');
      bars.append(bar);
      items.push(bar);
    }
    figure.append(label, bars);
    container.append(figure);
    barItems.push(items);
  }
  const cached = {
    heading,
    rowsContainer,
    rowLabelNodes,
    rowValues,
    barItems,
    locale: getLanguage(),
    buffers: [
      new Float64Array(BAR_COLUMNS),
      new Float64Array(BAR_COLUMNS),
      new Float64Array(BAR_COLUMNS),
    ],
    lastRowText: new Array(rowValues.length).fill(null),
    lastPoseState: null,
    lastBarValues: [
      new Array(BAR_COLUMNS).fill(null),
      new Array(BAR_COLUMNS).fill(null),
      new Array(BAR_COLUMNS).fill(null),
    ],
  };
  viewCache.set(container, cached);
  return cached;
}

export function renderBinaspectView(container, sample, {document: doc = globalThis.document} = {}) {
  if (!container || !doc) return null;
  const input = sample ?? {};
  const summary = binaspectFields(input);
  if (!container.classList.contains?.('binaspect-view')) container.classList.add('binaspect-view');
  let cached = viewCache.get(container);
  if (!isCacheAttached(container, cached)) {
    cached = buildViewDom(container, doc);
  } else {
    const locale = getLanguage();
    if (cached.locale !== locale) {
      cached.locale = locale;
      cached.heading.textContent = t('app.binaspect.title');
      const labels = rowLabels();
      for (let index = 0; index < labels.length; index++) {
        if (cached.rowLabelNodes[index]) cached.rowLabelNodes[index].textContent = labels[index];
      }
    }
  }
  const hoa = summary.hoaInput && typeof summary.hoaInput === 'object' ? summary.hoaInput.state ?? missing() : summary.hoaInput;
  const values = [
    String(summary.tap), String(summary.calibration), String(summary.gate), summary.directPose.status,
    signed(summary.peakWidthUs, 1, ' µs'), signed(summary.interauralCorrelationLow, 3),
    signed(summary.interauralCorrelationHigh, 3), signed(summary.spectralEntropy, 3),
    String(hoa), summary.iamfIngress?.state ?? missing(),
  ];
  for (let index = 0; index < values.length; index++) {
    const value = values[index];
    if (cached.lastRowText[index] !== value) {
      cached.lastRowText[index] = value;
      if (cached.rowValues[index]) cached.rowValues[index].textContent = value;
    }
  }
  const poseState = summary.directPose.status;
  if (cached.lastPoseState !== poseState) {
    cached.lastPoseState = poseState;
    if (cached.rowValues[3]) cached.rowValues[3].dataset.state = poseState;
  }
  const [itdBuf, ilrBuf, diffBuf] = cached.buffers;
  downsampleNormalizedHistogram(input.itdHist ?? input.ITD_hist, itdBuf);
  downsampleNormalizedHistogram(input.ilrHist ?? input.ILR_hist, ilrBuf);
  downsampleScaled(input.itdSpectDiffQ8 ?? input.itdSpectDiff ?? input.ITD_spect_diff, diffBuf, 1 / 256);
  for (let groupIndex = 0; groupIndex < cached.barItems.length; groupIndex++) {
    const items = cached.barItems[groupIndex];
    const columns = cached.buffers[groupIndex];
    const prevBars = cached.lastBarValues[groupIndex];
    for (let index = 0; index < BAR_COLUMNS; index++) {
      const next = quantizeBar(columns[index]);
      if (prevBars[index] !== next) {
        prevBars[index] = next;
        if (items[index]) items[index].style.setProperty('--bar-value', next);
      }
    }
  }
  return summary;
}
