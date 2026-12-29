// Binaspect Observatory view helpers. The renderer is intentionally DOM-light
// so the same deterministic formatting is usable by the offline test harness.
import {t} from './i18n.js';

const finite = value => Number.isFinite(value);
const missing = () => t('common.unavailable');
const percent = value => finite(value) ? `${(Math.max(0, Math.min(1, value)) * 100).toFixed(1)}%` : missing();
const signed = (value, digits = 2, unit = '') => finite(value) ? `${value.toFixed(digits)}${unit}` : missing();

export function normalizeHistogram(values, count = 400) {
  const source = Array.isArray(values) || ArrayBuffer.isView(values) ? Array.from(values) : [];
  const out = new Array(count).fill(0);
  for (let i = 0; i < Math.min(count, source.length); i++) {
    const value = Number(source[i]);
    out[i] = finite(value) ? Math.max(0, Math.min(65535, value)) / 65535 : 0;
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
    tap: sample.tap ?? sample.tapName ?? missing(),
    calibration: sample.calibration ?? sample.calibrationSource ?? missing(),
    gate: sample.gate ?? (sample.validRatioQ16 == null ? missing() : percent(Number(sample.validRatioQ16) / 65535)),
    interauralCorrelationLow: finite(sample.bandIcLowQ15) ? sample.bandIcLowQ15 / 32767 : null,
    interauralCorrelationHigh: finite(sample.bandIcHighQ15) ? sample.bandIcHighQ15 / 32767 : null,
    spectralEntropy: finite(sample.spectralEntropyQ16) ? sample.spectralEntropyQ16 / 65535 : null,
    zeroLagCorrelation: finite(sample.zeroLagIcQ15) ? sample.zeroLagIcQ15 / 32767 : null,
    peakWidthUs: finite(sample.peakWidthUs) ? sample.peakWidthUs : null,
    directPose: {valid, stale, status: stale ? 'stale' : valid ? 'measured' : 'synthetic', ageUs: sample.poseAgeUs ?? pose.ageUs ?? null},
    hoaInput: sample.hoaInput ?? missing(),
    iamfIngress: sample.iamfIngress ?? {state: 'not-implemented'},
    itdHist: normalizeHistogram(sample.itdHist ?? sample.ITD_hist),
    ilrHist: normalizeHistogram(sample.ilrHist ?? sample.ILR_hist),
    itdSpectDiff: Array.from(sample.itdSpectDiff ?? sample.ITD_spect_diff ?? []).slice(0, 400),
  };
}

function addRow(parent, label, value, state = '') {
  const row = parent.ownerDocument.createElement('div');
  row.className = 'binaspect-row';
  const name = parent.ownerDocument.createElement('span');
  name.textContent = label;
  const output = parent.ownerDocument.createElement('b');
  output.textContent = value;
  if (state) output.dataset.state = state;
  row.append(name, output);
  parent.append(row);
}

export function renderBinaspectView(container, sample, {document: doc = globalThis.document} = {}) {
  if (!container || !doc) return null;
  const summary = binaspectSummary(sample);
  container.replaceChildren();
  container.classList.add('binaspect-view');
  container.setAttribute('aria-live', 'polite');
  const heading = doc.createElement('h3');
  heading.textContent = t('app.binaspect.title');
  container.append(heading);
  const rows = doc.createElement('div');
  rows.className = 'binaspect-rows';
  addRow(rows, t('app.binaspect.tap'), String(summary.tap));
  addRow(rows, t('app.binaspect.calibration'), String(summary.calibration));
  addRow(rows, t('app.binaspect.gate'), String(summary.gate));
  addRow(rows, t('app.binaspect.directPose'), summary.directPose.status, summary.directPose.status);
  addRow(rows, t('app.binaspect.peakWidth'), signed(summary.peakWidthUs, 1, ' µs'));
  addRow(rows, t('app.binaspect.icLow'), signed(summary.interauralCorrelationLow, 3));
  addRow(rows, t('app.binaspect.icHigh'), signed(summary.interauralCorrelationHigh, 3));
  addRow(rows, t('app.binaspect.entropy'), signed(summary.spectralEntropy, 3));
  addRow(rows, t('app.binaspect.hoaInput'), String(summary.hoaInput));
  addRow(rows, t('app.binaspect.iamfIngress'), summary.iamfIngress?.state ?? missing());
  container.append(rows);
  for (const [name, values] of [['ITD_hist', summary.itdHist], ['ILR_hist', summary.ilrHist], ['ITD_spect_diff', summary.itdSpectDiff]]) {
    const figure = doc.createElement('figure');
    figure.className = 'binaspect-histogram';
    figure.dataset.metric = name;
    figure.setAttribute('aria-label', name);
    const label = doc.createElement('figcaption');
    label.textContent = name;
    const bars = doc.createElement('div');
    bars.className = 'binaspect-bars';
    for (const value of values) {
      const bar = doc.createElement('i');
      bar.style.setProperty('--bar-value', String(Math.abs(Number(value)) || 0));
      bars.append(bar);
    }
    figure.append(label, bars);
    container.append(figure);
  }
  return summary;
}
