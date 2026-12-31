// Centralized frontend i18n token and error mappers for Phase 3 binaural views.
// Resolves known machine enums, catalog metadata, and backend error codes via t()
// without altering backend wire schemas or DOM dataset machine tokens.
import {hasMessage, t} from './i18n.js';

const BINASPECT_TAP_KEYS = Object.freeze({
  '0': 'app.binaspect.tap.binauralOutput',
  '1': 'app.binaspect.tap.postHptf',
  '2': 'app.binaspect.tap.preBinaural',
  '3': 'app.binaspect.tap.postBinaural',
  '4': 'app.binaspect.tap.preHptf',
  '5': 'app.binaspect.tap.postOutputProcessing',
  '6': 'app.binaspect.tap.renderReady',
  '7': 'app.binaspect.tap.deviceOutput',
  '8': 'app.binaspect.tap.analysisOutput',
  'binaural-output / post-binaural-pre-hptf': 'app.binaspect.tap.binauralOutput',
  'binaural-output': 'app.binaspect.tap.binauralOutput',
  'post-binaural-pre-hptf': 'app.binaspect.tap.binauralOutput',
  'post-hptf': 'app.binaspect.tap.postHptf',
  'pre-binaural': 'app.binaspect.tap.preBinaural',
  'post-binaural': 'app.binaspect.tap.postBinaural',
  'pre-hptf': 'app.binaspect.tap.preHptf',
  'post-output-processing': 'app.binaspect.tap.postOutputProcessing',
  'render-ready': 'app.binaspect.tap.renderReady',
  'device-output': 'app.binaspect.tap.deviceOutput',
  'analysis-output': 'app.binaspect.tap.analysisOutput',
});

const CALIBRATION_TOKEN_KEYS = Object.freeze({
  'bypass': 'config.binaural.calibrationBypass',
  'model-5128': 'config.binaural.calibrationModel',
  'personal': 'config.binaural.calibrationPersonal',
  'auto': 'config.binaural.compensationAuto',
  'bypass-on-brir': 'config.binaural.compensationBypass',
  'force-apply': 'config.binaural.compensationForce',
  'inactive': 'app.binaspect.calibrationInactive',
  'active': 'common.active',
});

const POSE_STATUS_KEYS = Object.freeze({
  stale: 'app.binaspect.pose.stale',
  measured: 'app.binaspect.pose.measured',
  synthetic: 'app.binaspect.pose.synthetic',
});

const INGRESS_STATE_KEYS = Object.freeze({
  'not-implemented': 'app.binaspect.state.notImplemented',
  'inactive': 'app.binaspect.state.inactive',
  'idle': 'common.idle',
  'active': 'common.active',
  'unavailable': 'common.unavailable',
});

const HISTOGRAM_KEYS = Object.freeze({
  ITD_hist: 'app.binaspect.histogram.ITD_hist',
  ILR_hist: 'app.binaspect.histogram.ILR_hist',
  ITD_spect_diff: 'app.binaspect.histogram.ITD_spect_diff',
});

const SOFA_ROLE_KEYS = Object.freeze({
  head: 'config.sofaLibrary.role.head',
  listener: 'config.sofaLibrary.role.head',
  human_hrtf: 'config.sofaLibrary.role.head',
  artificial_head_5128: 'config.sofaLibrary.role.head',
  room: 'config.sofaLibrary.role.room',
  room_brir: 'config.sofaLibrary.role.room',
});

const SOFA_STATUS_KEYS = Object.freeze({
  accepted: 'config.sofaLibrary.status.accepted',
  ok: 'config.sofaLibrary.status.accepted',
  duplicate: 'config.sofaLibrary.status.duplicate',
  rejected: 'config.sofaLibrary.status.rejected',
});

const CAMEL_CODE_RE = /^[A-Z][A-Za-z0-9]+$/;

function mapToken(table, raw, locale) {
  if (raw == null) return null;
  const key = String(raw).trim();
  if (!key) return null;
  const exact = Object.hasOwn(table, key) ? table[key] : null;
  const lower = !exact && Object.hasOwn(table, key.toLowerCase()) ? table[key.toLowerCase()] : null;
  const messageKey = exact ?? lower;
  return messageKey ? t(messageKey, {}, locale) : null;
}

export function formatBinaspectTap(tapValue, locale) {
  if (tapValue == null || tapValue === '') return t('common.unavailable', {}, locale);
  const mapped = mapToken(BINASPECT_TAP_KEYS, tapValue, locale);
  return mapped ?? String(tapValue);
}

export function formatBinaspectCalibration(value, locale) {
  if (typeof value === 'string') {
    const trimmed = value.trim();
    if (!trimmed) return null;
    const parts = trimmed.split(/\s*\/\s*/).filter(Boolean);
    if (!parts.length) return null;
    return parts.map(part => mapToken(CALIBRATION_TOKEN_KEYS, part, locale) ?? part).join(' / ');
  }
  if (!value || typeof value !== 'object') return null;
  const parts = [];
  if (typeof value.source === 'string' && value.source.trim()) {
    parts.push(mapToken(CALIBRATION_TOKEN_KEYS, value.source, locale) ?? value.source.trim());
  }
  if (typeof value.compensationPolicy === 'string' && value.compensationPolicy.trim()) {
    parts.push(mapToken(CALIBRATION_TOKEN_KEYS, value.compensationPolicy, locale) ?? value.compensationPolicy.trim());
  }
  if (value.active === false) {
    parts.push(t('app.binaspect.calibrationInactive', {}, locale));
  }
  return parts.length ? parts.join(' / ') : null;
}

export function formatBinaspectPoseStatus(status, locale) {
  if (status == null || status === '') return t('common.unavailable', {}, locale);
  const mapped = mapToken(POSE_STATUS_KEYS, status, locale);
  return mapped ?? String(status);
}

export function formatBinaspectIngressState(value, locale) {
  const raw = value && typeof value === 'object' ? value.state : value;
  if (raw == null || raw === '') return t('common.unavailable', {}, locale);
  const mapped = mapToken(INGRESS_STATE_KEYS, raw, locale);
  return mapped ?? String(raw);
}

export function formatBinaspectHistogramCaption(metric, locale) {
  const mapped = mapToken(HISTOGRAM_KEYS, metric, locale);
  return mapped ?? String(metric ?? '');
}

export function formatSofaEntryRole(role, locale) {
  const mapped = mapToken(SOFA_ROLE_KEYS, role, locale);
  return mapped ?? t('config.sofaLibrary.role.head', {}, locale);
}

export function formatSofaEntryStatus(status, reason = null, locale) {
  const normalized = String(status ?? '').trim().toLowerCase();
  if (normalized === 'rejected' && reason) {
    return t('config.sofaLibrary.status.rejectedReason', {reason: String(reason)}, locale);
  }
  const mapped = mapToken(SOFA_STATUS_KEYS, normalized, locale);
  if (mapped) return mapped;
  return status ? String(status) : t('config.sofaLibrary.status.rejected', {}, locale);
}

export function formatSofaCatalogPack(pack, locale) {
  const id = String(pack?.id ?? '').trim();
  const resolveField = (field, fallback) => {
    const key = id ? `config.sofaLibrary.pack.${id}.${field}` : '';
    return key && hasMessage(key) ? t(key, {}, locale) : String(fallback ?? '');
  };
  return {
    name: resolveField('name', pack?.name ?? id),
    region: resolveField('region', pack?.region ?? ''),
    license: resolveField('license', pack?.license ?? ''),
  };
}

export function resolveBackendErrorCode(code, locale) {
  if (typeof code !== 'string') return null;
  const trimmed = code.trim();
  if (!trimmed) return null;
  const key = `config.err.${trimmed}`;
  return hasMessage(key) ? t(key, {}, locale) : null;
}

export function formatSofaCatalogError(error, locale) {
  const candidates = typeof error === 'string'
    ? [error]
    : [error?.code, error?.body?.error, error?.error, error?.message];
  for (const candidate of candidates) {
    const resolved = resolveBackendErrorCode(candidate, locale);
    if (resolved) return resolved;
  }
  const detail = typeof error === 'string' ? error.trim() : String(error?.body?.detail ?? error?.message ?? '').trim();
  if (detail && !CAMEL_CODE_RE.test(detail)) return detail;
  return t('config.err.CatalogDownloadFailed', {}, locale);
}

export function formatEarDirection(region, locale) {
  const slug = String(region ?? '').trim();
  if (!slug) return t('config.earWizard.notApplicable', {}, locale);
  const key = `config.earWizard.direction.${slug}`;
  return hasMessage(key) ? t(key, {}, locale) : slug;
}

export function formatFrCompilerError(error, response = null, locale) {
  const codes = [
    error?.code,
    error?.body?.error,
    response?.error,
    error?.message,
  ];
  for (const code of codes) {
    const resolved = resolveBackendErrorCode(code, locale);
    if (resolved) return resolved;
  }
  const detail = error?.body?.detail || response?.detail || error?.message || '';
  const trimmedDetail = typeof detail === 'string' ? detail.trim() : '';
  if (trimmedDetail && !CAMEL_CODE_RE.test(trimmedDetail)) return trimmedDetail;
  return t('config.fr.compileFailed', {}, locale);
}
