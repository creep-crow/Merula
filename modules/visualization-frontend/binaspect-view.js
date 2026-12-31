// Binaspect Observatory view helpers. Rendering uses a fixed, small DOM so
// telemetry polling updates values in place without replacing live regions.
import {t} from './i18n.js';
import {
  formatBinaspectCalibration,
  formatBinaspectHistogramCaption,
  formatBinaspectIngressState,
  formatBinaspectPoseStatus,
  formatBinaspectTap,
} from './i18n-mappers.js';

const finite = value => Number.isFinite(value);
const missing = () => t('common.unavailable');
const percent = value => finite(value) ? `${(Math.max(0, Math.min(1, value)) * 100).toFixed(1)}%` : missing();
const signed = (value, digits = 2, unit = '') => finite(value) ? `${value.toFixed(digits)}${unit}` : missing();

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

export function normalizeHistogram(values, count = 400) {
  const source = Array.isArray(values) || ArrayBuffer.isView(values) ? Array.from(values) : [];
  const out = new Array(count).fill(0);
  for (let i = 0; i < Math.min(count, source.length); i++) {
    const value = Number(source[i]);
    out[i] = finite(value) ? Math.max(0, Math.min(65535, value)) / 65535 : 0;
  }
  return out;
}

function downsample(values, count = 40, scale = 1) {
  const source = Array.isArray(values) || ArrayBuffer.isView(values) ? Array.from(values) : [];
  const out = new Array(count).fill(0);
  for (let column = 0; column < count; column++) {
    const start = Math.floor(column * source.length / count);
    const end = Math.max(start + 1, Math.floor((column + 1) * source.length / count));
    let maximum = 0;
    for (let index = start; index < Math.min(end, source.length); index++) {
      const value = Number(source[index]);
      if (finite(value)) maximum = Math.max(maximum, Math.abs(value));
    }
    out[column] = Math.max(0, Math.min(1, maximum * scale));
  }
  return out;
}

export function binaspectSummary(sample = {}) {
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
    itdHist: normalizeHistogram(sample.itdHist ?? sample.ITD_hist),
    ilrHist: normalizeHistogram(sample.ilrHist ?? sample.ILR_hist),
    itdSpectDiff: Array.from(sample.itdSpectDiffQ8 ?? sample.itdSpectDiff ?? sample.ITD_spect_diff ?? []).slice(0, 400),
  };
}

function addRow(parent, label) {
  const row = parent.ownerDocument.createElement('div');
  row.className = 'binaspect-row';
  const name = parent.ownerDocument.createElement('span');
  name.textContent = label;
  const output = parent.ownerDocument.createElement('b');
  row.append(name, output);
  parent.append(row);
}

const rowLabels = () => [
  t('app.binaspect.tap'), t('app.binaspect.calibration'), t('app.binaspect.gate'),
  t('app.binaspect.directPose'), t('app.binaspect.peakWidth'), t('app.binaspect.icLow'),
  t('app.binaspect.icHigh'), t('app.binaspect.entropy'), t('app.binaspect.hoaInput'),
  t('app.binaspect.iamfIngress'),
];

export function renderBinaspectView(container, sample, {document: doc = globalThis.document} = {}) {
  if (!container || !doc) return null;
  const summary = binaspectSummary(sample);
  container.classList.add('binaspect-view');
  if (!container.querySelector?.('.binaspect-rows')) {
    container.replaceChildren();
    container.setAttribute('aria-live', 'polite');
    const heading = doc.createElement('h3');
    heading.textContent = t('app.binaspect.title');
    container.append(heading);
    const rows = doc.createElement('div');
    rows.className = 'binaspect-rows';
    rowLabels().forEach(label => addRow(rows, label));
    container.append(rows);
    for (const name of ['ITD_hist', 'ILR_hist', 'ITD_spect_diff']) {
      const caption = formatBinaspectHistogramCaption(name);
      const figure = doc.createElement('figure');
      figure.className = 'binaspect-histogram';
      figure.dataset.metric = name;
      figure.setAttribute('aria-label', caption);
      const label = doc.createElement('figcaption');
      label.textContent = caption;
      const bars = doc.createElement('div');
      bars.className = 'binaspect-bars';
      for (let index = 0; index < 40; index++) bars.append(doc.createElement('i'));
      figure.append(label, bars);
      container.append(figure);
    }
  } else {
    const figures = container.querySelectorAll?.('.binaspect-histogram') ?? [];
    for (const figure of figures) {
      const metric = figure.dataset?.metric;
      if (!metric) continue;
      const caption = formatBinaspectHistogramCaption(metric);
      figure.setAttribute?.('aria-label', caption);
      const label = figure.querySelector?.('figcaption');
      if (label) label.textContent = caption;
    }
  }
  const tapLabel = formatBinaspectTap(summary.tap);
  const calibrationLabel = formatBinaspectCalibration(sample?.calibration)
    ?? formatBinaspectCalibration(sample?.headphoneCalibration)
    ?? formatBinaspectCalibration(sample?.calibrationSource)
    ?? formatBinaspectCalibration(summary.calibration)
    ?? missing();
  const poseLabel = formatBinaspectPoseStatus(summary.directPose.status);
  const hoaLabel = formatBinaspectIngressState(summary.hoaInput);
  const iamfLabel = formatBinaspectIngressState(summary.iamfIngress);
  const values = [
    tapLabel, calibrationLabel, String(summary.gate), poseLabel,
    signed(summary.peakWidthUs, 1, ' µs'), signed(summary.interauralCorrelationLow, 3),
    signed(summary.interauralCorrelationHigh, 3), signed(summary.spectralEntropy, 3),
    hoaLabel, iamfLabel,
  ];
  const rowValues = container.querySelectorAll?.('.binaspect-row b') ?? [];
  values.forEach((value, index) => { if (rowValues[index]) rowValues[index].textContent = value; });
  if (rowValues[3]) rowValues[3].dataset.state = summary.directPose.status;
  const bars = container.querySelectorAll?.('.binaspect-histogram .binaspect-bars') ?? [];
  const columns = [downsample(summary.itdHist), downsample(summary.ilrHist), downsample(summary.itdSpectDiff, 40, 1 / 256)];
  bars.forEach((group, groupIndex) => {
    const items = group.querySelectorAll?.('i') ?? [];
    columns[groupIndex].forEach((value, index) => { if (items[index]) items[index].style.setProperty('--bar-value', String(value)); });
  });
  return summary;
}
