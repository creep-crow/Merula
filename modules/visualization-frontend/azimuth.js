// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
import {staticBedDirection} from './visual-space.js';
import {t} from './i18n.js';
import {channelDisplayName} from './channel-labels.js';

// +X is right, +Y is up, and forward is -Z. Never infer an azimuth for
// a purely vertical source, a missing vector, or the non-directional LFE.
export function polarPosition(vector) {
  if (!vector?.every(Number.isFinite) || vector.length !== 3) return null;
  const [x, y, z] = vector;
  const horizontal = Math.hypot(x, z);
  const radius = Math.hypot(horizontal, y);
  if (radius < 1e-8) return null;
  const azimuth = horizontal < 1e-8 ? null : Math.atan2(x, -z) * 180 / Math.PI;
  const elevation = Math.atan2(y, horizontal) * 180 / Math.PI;
  // Equidistant angular projection. The horizon is the outer ring.
  const factor = horizontal ? 45 * (1 - Math.abs(elevation) / 90) / horizontal : 0;
  return {azimuth, elevation, radius, x: (x * factor).toFixed(1), y: (z * factor).toFixed(1)};
}

export function signedAngle(degrees) {
  if (degrees == null) return '–';
  const label = Math.abs(degrees).toFixed(1);
  return (label === '0.0' ? '' : degrees < 0 ? '−' : '+') + label + '°';
}

const ticks = Array.from({length: 72}, (_, i) => {
  const a = i * Math.PI / 36;
  const length = i % 6 === 0 ? 4 : 1.6;
  const point = r => (r * Math.cos(a)).toFixed(2) + ' ' + (r * Math.sin(a)).toFixed(2);
  return 'M' + point(49) + 'L' + point(49 + length);
}).join('');

export function closestPoint(targets, x, y, limit = Infinity) {
  let found = null;
  let best = limit * limit;
  for (const [key, point] of targets) {
    const distance = (point.x - x) ** 2 + (point.y - y) ** 2;
    if (distance < best) {
      best = distance;
      found = key;
    }
  }
  return found;
}

export function stepPoint(targets, from, step) {
  const keys = [...targets.keys()];
  if (!keys.length) return null;
  const i = keys.indexOf(from);
  if (i < 0) return step > 0 ? keys[0] : keys.at(-1);
  return keys[(i + step + keys.length) % keys.length];
}

// Imported history stays cached when returning to the snapshot. A pending
// request leaves the last committed window in place until validation succeeds.
export function channelFrame(state) {
  return state.window && state.window === state.history?.requestedWindowSeconds
    ? state.history : state.snapshot;
}

export function sceneFrame(state) {
  return state.mode === 'navigation' && state.snapshot ? state.snapshot : channelFrame(state);
}

export function matchingLayout(state, frame) {
  const layout = state.layout;
  return frame && layout && layout.routeId === frame.routeId && layout.layoutRevision === frame.layoutRevision
    ? layout : null;
}

// One path for all dots. Reuse the same positions for hit testing so the
// polar plot and the 3D stage select exactly the same object or speaker.
export function updateAzimuth(state, targets = new Map()) {
  const $ = id => document.getElementById(id);
  if (!$('azimuthTicks').getAttribute('d')) $('azimuthTicks').setAttribute('d', ticks);
  const spectrum = state.mode === 'spectrum';
  const frame = sceneFrame(state);
  const channels = matchingLayout(state, frame)?.channels;
  targets.clear();
  if (spectrum) {
    for (const channel of channels ?? []) {
      if (channel.channelId === 'LFE') continue;
      const point = polarPosition(channel.direction);
      if (point) targets.set(channel.channelId, point);
    }
  } else if (state.snapshot) {
    for (const [key, {object}] of state.objects) {
      const p = object.kind === 'static' ? staticBedDirection(object.staticType, channels)
        : object.spatial.positionValid ? object.spatial.position : null;
      const point = polarPosition(p);
      if (point) targets.set(key, point);
    }
  }
  const selected = targets.get(state.selected) ?? null;
  let path = '';
  for (const point of targets.values()) {
    if (point !== selected) path += 'M' + point.x + ' ' + point.y + 'm-2 0a2 2 0 1 0 4 0a2 2 0 1 0 -4 0';
  }
  function attr(id, name, value) {
    const node = $(id);
    if (node.getAttribute(name) !== value) node.setAttribute(name, value);
  }
  attr('azimuthDots', 'd', path);
  attr('azimuthRay', 'd', selected ? 'M0 0 L' + selected.x + ' ' + selected.y : '');
  attr('azimuthCursor', 'visibility', selected ? 'visible' : 'hidden');
  let reading = '';
  if (selected) {
    const name = spectrum ? channelDisplayName(state.selected) :
      t('app.scene.objectSlot', {slot: String(state.objects.get(state.selected).object.objectKey.slot).padStart(2, '0')});
    attr('azimuthCursor', 'transform', 'translate(' + selected.x + ' ' + selected.y + ')');
    reading = name + ' · ' + signedAngle(selected.azimuth);
  }
  const count = targets.size;
  const summary = frame ? t(spectrum ? 'app.aside.directed' : 'app.aside.located', {count}) : t('common.waitingData');
  if ($('locatedCount').textContent !== summary) $('locatedCount').textContent = summary;
  if ($('azimuthValue').textContent !== reading) $('azimuthValue').textContent = reading;
  $('azimuthPicker').disabled = count === 0;
  return selected;
}
