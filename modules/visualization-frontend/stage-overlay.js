// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
import {channelDisplayName} from './channel-labels.js';
import {gridHeightAt} from './ground-grid.js';
import {t} from './i18n.js';

// Read resolved semantic colors only when the theme, contrast or exposure
// changes. The WebGL and high-DPI annotation passes share these values.
function rgb(value) {
  if (value.startsWith('rgb')) return value.match(/[\d.]+/g).slice(0, 3).map(c => Number(c) / 255);
  const n = Number('0x' + value.slice(1));
  return [(n >> 16) / 255, ((n >> 8) & 255) / 255, (n & 255) / 255];
}

// Browsers leave pixels inside canvases alone, including in Windows contrast
// themes. Resolve the system colors in the document's actual color scheme.
function systemPalette(scene) {
  const probe = document.createElement('span');
  probe.hidden = true;
  probe.style.cssText = 'forced-color-adjust:none;color:Highlight;background:Canvas;border-color:CanvasText;outline-color:LinkText';
  scene.append(probe);
  const style = getComputedStyle(probe);
  const ground = style.backgroundColor, ink = style.borderLeftColor, accent = style.color;
  const base = rgb(ground), main = rgb(ink), upmix = rgb(style.outlineColor);
  probe.remove();
  const scale = [.53, .69, .84, 1].map(t => main.map((v, i) => base[i] + t * (v - base[i])));
  return {ground, ink, muted: ink, accent, activeInk: accent, base, main, secondary: main, focus: rgb(accent), upmix, scale, forced: true};
}

export function stagePalette(canvas) {
  const css = globalThis.getComputedStyle?.(canvas);
  const token = (name, fallback) => css?.getPropertyValue('--' + name).trim() || fallback;
  const font = '500 13px ' + token('font-mono', 'monospace');
  if (css && matchMedia('(forced-colors: active)').matches) return {...systemPalette(canvas.parentElement), font};
  const ground = token('stage-ground', '#0e0e0e');
  const ink = token('ink-primary', '#eae6df');
  const muted = token('ink-secondary', '#aca79e');
  const accent = token('accent', '#e39e38');
  return {
    ground, ink, muted, accent, activeInk: token('text-on-active', accent),
    font,
    base: rgb(ground), main: rgb(ink), secondary: rgb(muted), focus: rgb(accent),
    upmix: rgb(token('proto-asio', '#6fa3c7')),
    scale: [
      rgb(token('meter-low', '#5e5b55')), rgb(token('meter-mid', '#8c877e')),
      rgb(token('meter-high', '#d5cec0')), rgb(token('meter-peak', '#f0ece4')),
    ],
  };
}

// The energy field uses the same calibrated scale as the channel bank.
export function spectrumColor(db, scale, color) {
  const i = db < -24 ? 0 : db < -12 ? 1 : 2;
  const f = i === 0 ? Math.max(0, (db + 60) / 36) : i === 1 ? (db + 24) / 12 : Math.min(1, (db + 12) / 12);
  for (let c = 0; c < 3; c++) color[c] = scale[i][c] + (scale[i + 1][c] - scale[i][c]) * f;
}

const TAU = 2 * Math.PI;
const RETICLE = .47;
const degrees = [0, 180, -90, 90, -30, 30, -110, 110];
const bearings = Array.from({length: 360}, (_, i) => {
  const deg = i > 180 ? i - 360 : i;
  return {
    x: Math.sin(deg * TAU / 360), z: -Math.cos(deg * TAU / 360),
    deg,
    major: degrees.includes(deg),
    label: (deg < 0 ? '−' : deg === 0 || deg === 180 ? '' : '+') + Math.abs(deg) + '°',
  };
});
const ticks = degrees.map(deg => bearings[(deg + 360) % 360]);
const directions = [
  [1, -1], [-1, -1], [1, 1], [-1, 1], [0, -1], [0, 1],
  [1, -1.7], [-1, -1.7], [1, 1.7], [-1, 1.7],
  [1, -2], [-1, -2], [1, 2], [-1, 2], [0, -2], [0, 2],
];
const dash = [4, 5], dotted = [2, 3], solid = [];
const BOX_CELL = 64;
const clamp = (n, lo, hi) => Math.max(lo, Math.min(n, hi));

function circle(ctx, x, y, r, fill = false) {
  ctx.beginPath();
  ctx.arc(x, y, r, 0, TAU);
  if (fill) ctx.fill();
  else ctx.stroke();
}

function levelText(db) {
  if (db === null || db <= -99.5) return '−∞';
  if (!Number.isFinite(db)) return '';
  return db.toFixed(1).replace('-', '−');
}

// World positions, click targets and occlusion share one camera across the
// high-DPI annotation layer, WebGL scene and simplified Canvas 2D scene.
export class StageOverlay {
  constructor(scene) {
    this.canvas = document.createElement('canvas');
    this.ctx = this.canvas.getContext('2d');
    if (this.ctx) {
      this.canvas.className = 'stage-overlay';
      this.canvas.setAttribute('aria-hidden', 'true');
      scene.after(this.canvas);
    }
    this.xyz = [0, 0, 0];
    this.pool = [];
    this.items = [];
    this.boxes = [];
    this.markerCell = 18;
    this.markerCols = 1;
    this.markerRows = 1;
    this.markerCounts = new Int32Array(0);
    this.markerBuckets = [];
    this.markerTouched = [];
    this.markerTouchedCount = 0;
    this.boxCols = 1;
    this.boxRows = 1;
    this.boxCounts = new Int32Array(0);
    this.boxBuckets = [];
    this.boxTouched = [];
    this.boxTouchedCount = 0;
    this.boxStamp = 0;
    this.secR = NaN;
    this.secG = NaN;
    this.secB = NaN;
    this.secondaryRgb = '';
    this.depthCache = Array.from({length: 4}, () => ({far: NaN, near: NaN, cx: NaN, secRgb: '', ink: '', gradient: null}));
    this.depthCacheNext = 0;
    this.apertureGradient = null;
    this.apertureAccent = null;
    this.widths = new Map();
    this.header = scene.parentElement?.querySelector('.scene-top');
    this.footer = scene.parentElement?.querySelector('.scene-footer');
    this.offline = scene.parentElement?.querySelector('.offline-overlay');
    this.notices = Array.from(scene.parentElement?.querySelectorAll('#fallback, #pausedBadge, #viewFeedback') ?? []);
    this.measure(scene);
  }

  measure(scene) {
    this.widths.clear();
    this.sceneWidth = scene.clientWidth;
    this.sceneHeight = scene.clientHeight;
    this.top = this.header?.offsetHeight ? this.header.offsetTop + this.header.offsetHeight + 6 : 0;
    this.lowerInset = 0;
    for (const bar of [this.footer, this.offline]) {
      if (bar?.offsetHeight) this.lowerInset = Math.max(this.lowerInset, this.sceneHeight - bar.offsetTop + 6);
    }
    // On desktop these strips use only the corners. A narrow stage needs
    // their full row clear of the height speakers and selection marker.
    this.hud = this.notices.filter(n => n.offsetHeight > 0).map(n => ({
      x: n.offsetLeft - 4, y: n.offsetTop - 4, w: n.offsetWidth + 8, h: n.offsetHeight + 8,
    }));
    if (this.sceneWidth <= 610) {
      for (const rect of this.hud) this.top = Math.max(this.top, rect.y + rect.h + 4);
    }
  }

  textWidth(text) {
    if (!this.widths.has(text)) this.widths.set(text, this.ctx.measureText(text).width);
    return this.widths.get(text);
  }

  // Leave space for wrapped touch controls without rewriting the user's
  // saved zoom or moving the physical origin and the click targets apart.
  viewportScale(width, height, tilt) {
    const free = height - this.top - this.lowerInset;
    // Frontal views need a vertical elevation arc. At high tilt it is the
    // projected azimuth scale that constrains height. Interpolate through
    // the transition so manual orbit and zoom stay continuous.
    const incline = Math.abs(Math.sin(tilt));
    const frontal = Math.max(0, 1 - incline / .32);
    const overhead = Math.max(0, (incline - .5) * 2);
    const vertical = .8 + .25 * frontal * frontal + .28 * overhead;
    return clamp(Math.min(free / (vertical * height), width / (1.14 * height)), .28, 1);
  }

  resetMarkerGrid() {
    const cell = this.compact ? 13 : 18;
    const cols = Math.max(1, Math.ceil((this.w || 0) / cell));
    const rows = Math.max(1, Math.ceil((this.h || 0) / cell));
    this.markerCell = cell;
    this.markerCols = cols;
    this.markerRows = rows;
    const needed = cols * rows;
    if (needed > this.markerCounts.length) {
      this.markerCounts = new Int32Array(needed);
    } else {
      for (let i = 0; i < this.markerTouchedCount; i++) this.markerCounts[this.markerTouched[i]] = 0;
    }
    this.markerTouchedCount = 0;
  }

  resetBoxGrid() {
    const cols = Math.max(1, Math.ceil((this.w || 0) / BOX_CELL));
    const rows = Math.max(1, Math.ceil((this.h || 0) / BOX_CELL));
    this.boxCols = cols;
    this.boxRows = rows;
    this.boxCount = 0;
    const needed = cols * rows;
    if (needed > this.boxCounts.length) {
      this.boxCounts = new Int32Array(needed);
    } else {
      for (let i = 0; i < this.boxTouchedCount; i++) this.boxCounts[this.boxTouched[i]] = 0;
    }
    this.boxTouchedCount = 0;
  }

  invalidateGradients() {
    for (let i = 0; i < this.depthCache.length; i++) this.depthCache[i].gradient = null;
    this.depthCacheNext = 0;
    this.apertureGradient = null;
    this.apertureAccent = null;
  }

  syncPalette(colors) {
    const sec = colors?.secondary;
    if (sec && (sec[0] !== this.secR || sec[1] !== this.secG || sec[2] !== this.secB)) {
      this.secR = sec[0];
      this.secG = sec[1];
      this.secB = sec[2];
      this.secondaryRgb = Math.round(sec[0] * 255) + ',' + Math.round(sec[1] * 255) + ',' + Math.round(sec[2] * 255);
    }
  }

  begin(project, width, height, dpr, colors, ground, grid, navigation, selected) {
    const dimChanged = this.w !== width || this.h !== height;
    this.project = project;
    this.w = width;
    this.h = height;
    this.colors = colors;
    this.syncPalette(colors);
    this.ground = ground;
    this.grid = grid;
    this.navigation = navigation;
    this.compact = width < 540 || height < 415;
    this.selected = selected;
    this.focus = null;
    this.items.length = 0;
    this.resetMarkerGrid();
    this.resetBoxGrid();
    this.elevated = null;
    this.hasSpeakers = false;
    if (!this.ctx) {
      if (dimChanged) this.invalidateGradients();
      return;
    }
    const w = Math.round(width * dpr), h = Math.round(height * dpr);
    if (this.canvas.width !== w || this.canvas.height !== h) {
      this.canvas.width = w;
      this.canvas.height = h;
      this.invalidateGradients();
    } else if (dimChanged) {
      this.invalidateGradients();
    }
    const ctx = this.ctx;
    ctx.setTransform(w / width, 0, 0, h / height, 0, 0);
    ctx.lineJoin = 'round';
    ctx.font = colors.font;
    ctx.textAlign = 'center';
    ctx.textBaseline = 'middle';
    this.bottom = height - this.lowerInset;
  }

  // Reuse both the normalized pick coordinates and projected marker slots.
  // A null slot identifies a speaker. LFE never acquires a direction.
  marker(key, p, meter, alpha, slot = null, dynamic = false, voice = false) {
    const i = this.items.length;
    const node = this.pool[i] ??= {q: [0, 0, 0]};
    this.project.into(p, node.q);
    node.x = (1 + node.q[0]) * .5 * this.w;
    node.y = (1 - node.q[1]) * .5 * this.h;
    node.key = key;
    node.voice = voice;
    node.slot = slot;
    node.db = meter?.silent ? null : meter?.rmsDbfs ?? undefined;
    node.alpha = alpha;
    node.strength = clamp(((node.db ?? -60) + 60) / 60, 0, 1);
    node.azimuth = Math.hypot(p[0], p[2]) > 1e-5 ? Math.atan2(p[0], -p[2]) : null;
    node.upper = slot === null && p[1] > .001;
    if (slot === null) this.hasSpeakers = true;
    if (node.upper) {
      if (this.elevated === null) this.elevated = p;
      else if (this.elevated && Math.abs(this.elevated[1] - p[1]) > .001) this.elevated = false;
    }
    node.crowded = false;
    const cell = this.markerCell;
    const cols = this.markerCols, rows = this.markerRows;
    const gx = clamp(Math.floor(node.x / cell) || 0, 0, cols - 1);
    const gy = clamp(Math.floor(node.y / cell) || 0, 0, rows - 1);
    const threshold = this.compact ? 165 : 295;
    const x0 = gx > 0 ? gx - 1 : 0, x1 = gx < cols - 1 ? gx + 1 : cols - 1;
    const y0 = gy > 0 ? gy - 1 : 0, y1 = gy < rows - 1 ? gy + 1 : rows - 1;
    for (let cy = y0; cy <= y1; cy++) {
      const rowOff = cy * cols;
      for (let cx = x0; cx <= x1; cx++) {
        const idx = rowOff + cx;
        const count = this.markerCounts[idx];
        if (!count) continue;
        const bucket = this.markerBuckets[idx];
        for (let k = 0; k < count; k++) {
          const other = bucket[k];
          const dx = other.x - node.x, dy = other.y - node.y;
          if (dx * dx + dy * dy < threshold) other.crowded = node.crowded = true;
        }
      }
    }
    const cellIdx = gy * cols + gx;
    const cellCount = this.markerCounts[cellIdx];
    if (cellCount === 0) {
      this.markerTouched[this.markerTouchedCount++] = cellIdx;
      if (!this.markerBuckets[cellIdx]) this.markerBuckets[cellIdx] = [];
    }
    this.markerBuckets[cellIdx][cellCount] = node;
    this.markerCounts[cellIdx] = cellCount + 1;
    node.drop = this.navigation && (node.upper || dynamic);
    if (node.drop) {
      this.point(p[0], gridHeightAt(this.grid, this.ground, p[0], p[2]), p[2]);
      node.baseX = this.xyz[0];
      node.baseY = this.xyz[1];
    }
    this.items.push(node);
    if (key === this.selected) this.focus = node;
    return node;
  }

  point(x, y, z) {
    this.project.xyz(x, y, z, this.xyz);
    this.xyz[0] = (1 + this.xyz[0]) * .5 * this.w;
    this.xyz[1] = (1 - this.xyz[1]) * .5 * this.h;
  }

  // Visibility follows projected depth. A top-down view has no near/far
  // bias, while the far edge of a low orbit recedes behind the sources.
  depthInk(radius, height) {
    const {ctx, colors, project} = this;
    this.point(project.sy * radius, height, -project.cy * radius);
    const far = this.xyz[1];
    this.point(-project.sy * radius, height, project.cy * radius);
    const near = this.xyz[1];
    if (Math.abs(near - far) < 4 || project.cx < .1) return colors.muted;
    this.syncPalette(colors);
    const cx = project.cx, secRgb = this.secondaryRgb, ink = colors.ink;
    for (let i = 0; i < this.depthCache.length; i++) {
      const entry = this.depthCache[i];
      if (entry.gradient && entry.far === far && entry.near === near && entry.cx === cx && entry.secRgb === secRgb && entry.ink === ink) {
        return entry.gradient;
      }
    }
    const gradient = ctx.createLinearGradient(0, far, 0, near);
    gradient.addColorStop(0, 'rgba(' + secRgb + ',' + (1 - .69 * cx) + ')');
    gradient.addColorStop(.56, 'rgba(' + secRgb + ',' + (1 - .19 * cx) + ')');
    gradient.addColorStop(1, ink);
    const entry = this.depthCache[this.depthCacheNext];
    this.depthCacheNext = (this.depthCacheNext + 1) & (this.depthCache.length - 1);
    entry.far = far;
    entry.near = near;
    entry.cx = cx;
    entry.secRgb = secRgb;
    entry.ink = ink;
    entry.gradient = gradient;
    return gradient;
  }

  polarLine(bearing, start, end, y) {
    const {ctx} = this;
    this.point(bearing.x * start, y, bearing.z * start);
    ctx.moveTo(this.xyz[0], this.xyz[1]);
    this.point(bearing.x * end, y, bearing.z * end);
    ctx.lineTo(this.xyz[0], this.xyz[1]);
  }

  orbit(radius, height, start = 0, end = TAU) {
    const ctx = this.ctx;
    const count = Math.max(2, Math.ceil(Math.abs(end - start) * 32));
    ctx.beginPath();
    for (let i = 0; i <= count; i++) {
      const angle = start + (end - start) * i / count;
      this.point(radius * Math.sin(angle), height, -radius * Math.cos(angle));
      ctx.lineTo(this.xyz[0], this.xyz[1]);
    }
    ctx.stroke();
  }

  elevationGuide() {
    const {ctx, project, colors} = this;
    // The horizontal dial becomes edge-on in front and side views. Trace
    // the unit vertical meridian through the camera's right and up axes.
    ctx.strokeStyle = colors.muted;
    ctx.globalAlpha = .36;
    ctx.beginPath();
    for (let i = 0; i <= 180; i += 2) {
      const a = bearings[i];
      this.point(-project.cy * a.z, a.x, -project.sy * a.z);
      ctx.lineTo(this.xyz[0], this.xyz[1]);
    }
    ctx.stroke();
    ctx.setLineDash(dash);
    ctx.globalAlpha = .22;
    ctx.beginPath();
    for (let i = 180; i <= 360; i += 2) {
      const a = bearings[i % 360];
      this.point(-project.cy * a.z, a.x, -project.sy * a.z);
      ctx.lineTo(this.xyz[0], this.xyz[1]);
    }
    ctx.stroke();
    ctx.setLineDash(solid);
    ctx.globalAlpha = .45;
    ctx.beginPath();
    for (let i = 0; i < 360; i += 5) {
      const a = bearings[i], radius = i % 30 ? 1.02 : 1.06;
      this.point(-project.cy * a.z, a.x, -project.sy * a.z);
      ctx.moveTo(this.xyz[0], this.xyz[1]);
      this.point(-project.cy * a.z * radius, a.x * radius, -project.sy * a.z * radius);
      ctx.lineTo(this.xyz[0], this.xyz[1]);
    }
    ctx.stroke();
  }

  referencePlane() {
    const {ctx, colors, project} = this;
    const size = project.scale * this.h / 2;
    if (Math.abs(project.sx) < .15) {
      this.elevationGuide();
      return;
    }
    const rail = 1.33;
    const depth = this.depthInk(rail, 0);
    ctx.strokeStyle = depth;
    ctx.globalAlpha = .48;
    ctx.lineWidth = 1;
    this.orbit(1, 0);
    // Speaker bearings pass through the bed circle. Height channels get
    // their own real elevation track and a dotted vertical projection.
    if (this.elevated) {
      const [x, y, z] = this.elevated;
      ctx.strokeStyle = this.depthInk(Math.hypot(x, z), y);
      ctx.globalAlpha = .43;
      ctx.setLineDash(dash);
      this.orbit(Math.hypot(x, z), y);
      ctx.setLineDash(solid);
    }
    if (size < 65) return;
    ctx.strokeStyle = depth;
    ctx.globalAlpha = this.compact ? .27 : .41;
    this.orbit(rail, 0);
    // Resolution depends on the projected size, never on signal strength.
    // Long ticks every 30°, intermediate 10°, minor 2° or 5°.
    const step = size < 110 ? 10 : size < 202 ? 5 : 2;
    for (let group = 0; group < 3; group++) {
      ctx.beginPath();
      for (let i = 0; i < 360; i += step) {
        const type = i % 30 === 0 ? 2 : i % 10 === 0 ? 1 : 0;
        if (type !== group) continue;
        this.polarLine(bearings[i], rail + .017, rail + (.043 + .024 * group), 0);
      }
      ctx.globalAlpha = (.34 + .18 * group) * (this.compact ? .8 : 1);
      ctx.lineWidth = group === 2 ? 1.25 : 1;
      ctx.stroke();
    }
    ctx.lineWidth = 1;
    ctx.strokeStyle = colors.muted;
    ctx.globalAlpha = this.compact ? .14 : .25;
    ctx.beginPath();
    for (let deg = 0; deg < 360; deg += 90) this.polarLine(bearings[deg], .58, rail, 0);
    ctx.stroke();
    if (this.compact || size < 150) return;
    ctx.setLineDash(dotted);
    ctx.globalAlpha = .22;
    ctx.beginPath();
    for (const node of this.items) {
      if (node.slot !== null || node.upper || node.azimuth === null) continue;
      const x = Math.sin(node.azimuth), z = -Math.cos(node.azimuth);
      this.point(x * .76, 0, z * .76);
      ctx.moveTo(this.xyz[0], this.xyz[1]);
      this.point(x * rail, 0, z * rail);
      ctx.lineTo(this.xyz[0], this.xyz[1]);
    }
    ctx.stroke();
    ctx.setLineDash(solid);
  }

  guides() {
    if (!this.navigation) return;
    const {ctx, colors, ground, focus} = this;
    ctx.lineWidth = 1;
    if (this.hasSpeakers) this.referencePlane();
    ctx.strokeStyle = colors.accent;
    ctx.globalAlpha = .98;
    ctx.lineWidth = 1.2;
    this.orbit(RETICLE, ground);
    for (const major of [false, true]) {
      ctx.beginPath();
      const length = major ? .04 : .016;
      for (let deg = 0; deg < 360; deg += 10) {
        const bearing = bearings[deg];
        if (bearing.major !== major) continue;
        this.polarLine(bearing, RETICLE - length, RETICLE + length, ground);
      }
      ctx.lineWidth = major ? 1.4 : 1;
      ctx.globalAlpha = major ? 1 : .74;
      ctx.stroke();
    }
    if (!focus || focus.azimuth === null) return;
    // Clockwise from the listener's forward axis. The arc is the shortest
    // signed bearing to the current object, not the camera's rotation.
    const a = focus.azimuth, radius = RETICLE - .042;
    ctx.globalAlpha = .91;
    ctx.lineWidth = 1.5;
    this.orbit(radius, ground, 0, a);
    this.point(radius * Math.sin(a), ground, -radius * Math.cos(a));
    const x = this.xyz[0], y = this.xyz[1];
    ctx.lineWidth = 1;
    ctx.beginPath();
    ctx.moveTo(x, y);
    ctx.lineTo(focus.drop ? focus.baseX : focus.x, focus.drop ? focus.baseY : focus.y);
    ctx.setLineDash(dotted);
    ctx.stroke();
    ctx.setLineDash(solid);
    ctx.fillStyle = colors.accent;
    circle(ctx, x, y, 2.8, true);
  }

  listener() {
    const {ctx, colors} = this;
    if (!this.navigation || !this.head) return;
    const {lines, hidden, core, lowerRim} = this.head;
    ctx.strokeStyle = colors.ink;
    ctx.lineWidth = 1.2;
    ctx.beginPath();
    for (let i = 0; i < lines.length; i++) {
      const [a, b] = lines[i];
      if (hidden[i] || lowerRim[i]) continue;
      this.point(a[0], a[1], a[2]);
      ctx.moveTo(this.xyz[0], this.xyz[1]);
      this.point(b[0], b[1], b[2]);
      ctx.lineTo(this.xyz[0], this.xyz[1]);
    }
    ctx.globalAlpha = 1;
    ctx.stroke();
    this.point(core[0], core[1], core[2]);
    const [x, y] = this.xyz;
    ctx.fillStyle = colors.ground;
    circle(ctx, x, y, this.compact ? 4 : 5.5, true);
    ctx.fillStyle = colors.accent;
    circle(ctx, x, y, this.compact ? 2.6 : 3.6, true);
  }

  projection(node) {
    const {ctx, colors} = this;
    const focused = node === this.focus;
    if (!node.drop || Math.hypot(node.baseX - node.x, node.baseY - node.y) < 5) return;
    ctx.strokeStyle = ctx.fillStyle = focused ? colors.accent : colors.ink;
    ctx.lineWidth = 1;
    ctx.globalAlpha = (focused ? .9 : node.crowded ? .15 : .24) * node.alpha;
    if (node.upper) ctx.setLineDash(dotted);
    ctx.beginPath();
    ctx.moveTo(node.x, node.y);
    ctx.lineTo(node.baseX, node.baseY);
    ctx.stroke();
    if (node.upper) ctx.setLineDash(solid);
    ctx.globalAlpha = (focused ? .96 : .4) * node.alpha;
    circle(ctx, node.baseX, node.baseY, focused ? 3 : 1.7, true);
    if (focused) circle(ctx, node.baseX, node.baseY, 7);
  }

  node(node) {
    const {ctx, colors, compact} = this;
    const {x, y, strength, alpha, upper, slot} = node;
    const focused = node === this.focus;
    const ink = focused ? colors.accent : colors.ink;
    if (slot === null) {
      const radius = compact ? 4 : 5;
      ctx.beginPath();
      if (upper) {
        ctx.moveTo(x, y - radius * 1.28);
        ctx.lineTo(x - radius * 1.13, y + radius);
        ctx.lineTo(x + radius * 1.13, y + radius);
        ctx.closePath();
      } else ctx.rect(x - radius, y - radius, radius * 2, radius * 2);
      ctx.globalAlpha = .9;
      ctx.fillStyle = colors.ground;
      ctx.fill();
      ctx.strokeStyle = ink;
      ctx.lineWidth = focused ? 2 : 1.25;
      ctx.globalAlpha = focused ? 1 : .56 + .43 * strength * alpha;
      ctx.stroke();
      return;
    }
    const close = node.crowded && !focused;
    const radius = (compact ? 2.1 : 3) + 1.9 * strength - (close ? 1 : 0);
    ctx.globalAlpha = .82 * alpha;
    ctx.fillStyle = colors.ground;
    circle(ctx, x, y, radius + 1.15, true);
    ctx.fillStyle = ctx.strokeStyle = ink;
    ctx.lineWidth = focused ? 1.5 : 1;
    ctx.globalAlpha = (focused ? 1 : .34 + .66 * strength) * alpha;
    circle(ctx, x, y, radius, true);
    if ((!node.drop || close || node.voice) && !focused) return;
    ctx.globalAlpha = (focused ? .15 : .11 * strength) * alpha;
    circle(ctx, x, y, focused ? radius + 11 : radius + 7, true);
    ctx.globalAlpha = (focused ? 1 : .21 + .45 * strength) * alpha;
    circle(ctx, x, y, radius + (focused ? 6.5 : 2.7));
    if (focused) {
      ctx.lineWidth = 1;
      ctx.globalAlpha = .78 * alpha;
      circle(ctx, x, y, radius + (node.voice ? 9 : 13));
    }
  }

  // Reserve the callout first, then hardware labels, then the azimuth scale.
  // Narrow or edge-on projections shed crowded labels before hiding a source.
  available(x, y, w, h) {
    if (x < 4 || x + w > this.w - 4 || y < this.top || y + h > this.bottom) return false;
    const stamp = ++this.boxStamp;
    const cols = this.boxCols, rows = this.boxRows;
    const x0 = clamp(Math.floor(x / BOX_CELL) || 0, 0, cols - 1);
    const x1 = clamp(Math.floor((x + w) / BOX_CELL) || 0, 0, cols - 1);
    const y0 = clamp(Math.floor(y / BOX_CELL) || 0, 0, rows - 1);
    const y1 = clamp(Math.floor((y + h) / BOX_CELL) || 0, 0, rows - 1);
    for (let cy = y0; cy <= y1; cy++) {
      const rowOff = cy * cols;
      for (let cx = x0; cx <= x1; cx++) {
        const idx = rowOff + cx;
        const count = this.boxCounts[idx];
        if (!count) continue;
        const bucket = this.boxBuckets[idx];
        for (let k = 0; k < count; k++) {
          const box = bucket[k];
          if (box.stamp === stamp) continue;
          box.stamp = stamp;
          if (x < box.right && box.left < x + w && y < box.bottom && box.top < y + h) return false;
        }
      }
    }
    return true;
  }

  reserve(x, y, w, h) {
    const box = this.boxes[this.boxCount++] ??= {};
    box.left = x;
    box.top = y;
    box.right = x + w;
    box.bottom = y + h;
    box.stamp = 0;
    const cols = this.boxCols, rows = this.boxRows;
    const x0 = clamp(Math.floor(box.left / BOX_CELL) || 0, 0, cols - 1);
    const x1 = clamp(Math.floor(box.right / BOX_CELL) || 0, 0, cols - 1);
    const y0 = clamp(Math.floor(box.top / BOX_CELL) || 0, 0, rows - 1);
    const y1 = clamp(Math.floor(box.bottom / BOX_CELL) || 0, 0, rows - 1);
    for (let cy = y0; cy <= y1; cy++) {
      const rowOff = cy * cols;
      for (let cx = x0; cx <= x1; cx++) {
        const idx = rowOff + cx;
        const count = this.boxCounts[idx];
        if (count === 0) {
          this.boxTouched[this.boxTouchedCount++] = idx;
          if (!this.boxBuckets[idx]) this.boxBuckets[idx] = [];
        }
        this.boxBuckets[idx][count] = box;
        this.boxCounts[idx] = count + 1;
      }
    }
  }

  label(text, x, y) {
    const {ctx, colors} = this;
    const width = this.textWidth(text) + 6;
    x = Math.round(x);
    y = Math.round(y);
    if (!this.available(x - width / 2, y - 9, width, 18)) return false;
    this.reserve(x - width / 2, y - 9, width, 18);
    ctx.lineWidth = 3;
    ctx.strokeStyle = colors.ground;
    ctx.strokeText(text, x, y);
    ctx.fillStyle = colors.muted;
    ctx.fillText(text, x, y);
    return true;
  }

  labels() {
    const {ctx, ground, project} = this;
    ctx.globalAlpha = 1;
    for (const node of this.items) {
      if (node.slot !== null || node === this.focus) continue;
      const text = channelDisplayName(node.key);
      const dx = node.x < this.w / 2 ? -1 : 1;
      const dy = node.y < (1 - project.offsetY) * this.h / 2 ? -1 : 1;
      const padding = this.textWidth(text) / 2 + 12;
      this.label(text, node.x + dx * padding, node.y + dy * 10)
        || this.label(text, node.x, node.y + dy * 19)
        || this.label(text, node.x - dx * padding, node.y + dy * 10)
        || this.label(text, node.x + dx * padding, node.y - dy * 10)
        || this.label(text, node.x, node.y - dy * 19);
    }
    if (!this.navigation || Math.abs(project.sx) < .17 || project.scale * this.h < 160) return;
    for (const tick of ticks) {
      this.point(tick.x * .63, ground, tick.z * .63);
      const x = this.xyz[0], y = this.xyz[1];
      this.point(tick.x * .5, ground, tick.z * .5);
      const dy = y < this.xyz[1] ? -1 : 1;
      const gap = Math.abs(y - this.xyz[1]);
      const labelY = y + dy * Math.max(0, 16 - gap);
      const outward = x < this.w / 2 ? -1 : 1;
      this.label(tick.label, x, labelY)
        || this.label(tick.label, x, labelY + dy * 10)
        || this.label(tick.label, x + outward * 8, labelY - dy * 10);
    }
  }

  callout() {
    const {focus, ctx, colors} = this;
    if (!focus) return;
    const {x, y, slot, db, key} = focus;
    if (x < 0 || x > this.w || y < 0 || y > this.h) return;
    const title = slot === null ? channelDisplayName(key) : t('app.scene.objectSlot', {slot: String(slot).padStart(2, '0')});
    const reading = levelText(db);
    const text = title + (reading ? ' · ' + reading + ' dBFS' : '');
    const template = reading ? title + ' · −100.0 dBFS' : title;
    const width = Math.ceil(this.textWidth(template)) + 16;
    const height = 26, pad = this.compact ? 31 : 46;
    if (width > this.w - 12 || this.top + height > this.bottom) return;
    let left, top, best = Infinity;
    for (const [dx, dy] of directions) {
      const targetX = x + dx * pad - (1 - dx) * width / 2;
      const targetY = dy === -2 ? this.top : dy === 2 ? this.bottom - height : y + dy * pad - height / 2;
      const l = clamp(targetX, 6, this.w - width - 6);
      const t = clamp(targetY, this.top, this.bottom - height);
      let penalty = Math.abs(l - targetX) + Math.abs(t - targetY);
      if (Math.abs(dy) === 1.7) penalty += 9;
      if (Math.abs(dy) === 2) penalty += 20 + Math.abs(y - targetY) * .3;
      const stamp = ++this.boxStamp;
      const cols = this.boxCols, rows = this.boxRows;
      const x0 = clamp(Math.floor(l / BOX_CELL) || 0, 0, cols - 1);
      const x1 = clamp(Math.floor((l + width) / BOX_CELL) || 0, 0, cols - 1);
      const y0 = clamp(Math.floor(t / BOX_CELL) || 0, 0, rows - 1);
      const y1 = clamp(Math.floor((t + height) / BOX_CELL) || 0, 0, rows - 1);
      for (let cy = y0; cy <= y1; cy++) {
        const rowOff = cy * cols;
        for (let cx = x0; cx <= x1; cx++) {
          const idx = rowOff + cx;
          const count = this.boxCounts[idx];
          if (!count) continue;
          const bucket = this.boxBuckets[idx];
          for (let k = 0; k < count; k++) {
            const box = bucket[k];
            if (box.stamp === stamp) continue;
            box.stamp = stamp;
            const overlapX = Math.min(l + width, box.right) - Math.max(l, box.left);
            const overlapY = Math.min(t + height, box.bottom) - Math.max(t, box.top);
            if (overlapX > 0 && overlapY > 0) penalty += 30 + overlapX * overlapY;
          }
        }
      }
      if (penalty < best) { best = penalty; left = l; top = t; }
      if (!penalty) break;
    }
    left = Math.round(left) + .5;
    top = Math.round(top) + .5;
    this.reserve(left - 3, top - 2, width + 6, height + 4);
    ctx.globalAlpha = 1;
    ctx.lineWidth = 1;
    ctx.strokeStyle = colors.accent;
    const endX = clamp(x, left, left + width), endY = top + height / 2;
    const length = Math.hypot(endX - x, endY - y);
    // A docked readout in a dense view must not cut across other bearings.
    if (length > 18 && length < (this.compact ? 72 : 140)) {
      ctx.beginPath();
      ctx.moveTo(x + (endX - x) * 15 / length, y + (endY - y) * 15 / length);
      ctx.lineTo(endX, endY);
      ctx.stroke();
    }
    ctx.beginPath();
    ctx.roundRect(left, top, width, height, 4);
    ctx.fillStyle = colors.ground;
    ctx.fill();
    ctx.stroke();
    // The light theme's line accent is below 4.5:1 on analysis gray.
    // Keep the stronger text ink independent of the age of the signal.
    ctx.fillStyle = focus.alpha < .5 ? colors.muted : colors.activeInk;
    ctx.fillText(text, Math.round(left + width / 2), Math.round(endY));
  }

  // The receiver continues to accept telemetry while paused. Repaint only
  // these cached screen positions and levels when selection changes.
  reselect(key) {
    if (!this.ctx || !this.project || key === this.selected) return;
    this.selected = key;
    this.focus = this.items.find(item => item.key === key) ?? null;
    this.paint();
  }

  paint() {
    if (!this.ctx) return;
    const {ctx, w, h, focus} = this;
    this.resetBoxGrid();
    for (const rect of this.hud) this.reserve(rect.x, rect.y, rect.w, rect.h);
    ctx.clearRect(0, 0, w, h);
    if (focus?.strength) {
      // One localized aperture, bounded by the room and the measured RMS.
      const {x, y, strength, alpha} = focus;
      const radius = Math.min(190, .28 * Math.min(w, h)) * (.6 + .4 * strength);
      if (radius > 0) {
        if (!this.apertureGradient || this.apertureAccent !== this.colors.accent) {
          const aperture = ctx.createRadialGradient(0, 0, 0, 0, 0, 1);
          aperture.addColorStop(0, this.colors.accent);
          aperture.addColorStop(1, 'transparent');
          this.apertureGradient = aperture;
          this.apertureAccent = this.colors.accent;
        }
        ctx.save();
        ctx.translate(x, y);
        ctx.scale(radius, radius);
        ctx.fillStyle = this.apertureGradient;
        ctx.globalAlpha = .28 * strength * alpha;
        ctx.fillRect(-1, -1, 2, 2);
        ctx.restore();
      }
    }
    this.guides();
    for (const node of this.items) {
      this.projection(node);
      const r = node === this.focus ? 17 : node.slot === null ? 7 : 6;
      this.reserve(node.x - r, node.y - r, 2 * r, 2 * r);
      if (node === this.focus && node.drop) this.reserve(node.baseX - 8, node.baseY - 8, 16, 16);
    }
    this.listener();
    // Preserve a static input object's center dot on top of its output
    // speaker. The two can legitimately share the same direction.
    for (const node of this.items) if (node.slot === null && node !== this.focus) this.node(node);
    for (const node of this.items) if (node.slot !== null && node !== this.focus) this.node(node);
    if (this.navigation) {
      this.point(0, this.ground, 0);
      const radius = this.project.scale * this.h * .1;
      this.reserve(this.xyz[0] - radius, this.xyz[1] - radius, 2 * radius, 2 * radius);
    }
    if (this.focus) {
      this.node(this.focus);
      this.callout();
    }
    this.labels();
  }
}
