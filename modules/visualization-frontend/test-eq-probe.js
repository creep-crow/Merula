// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
import assert from 'node:assert/strict';
import {evaluateEqMagnitudeDb} from './configuration-model.js';
import {attachResponseProbe} from './eq-probe.js';
import {getLanguage, setLanguage, t} from './i18n.js';

// Only the SVG operations used by the read-only response ruler are needed.
function element(tag, attributes = {}) {
  const listeners = new Map();
  return {
    tag, attributes, children: [],
    setAttribute(name, value) { attributes[name] = String(value); },
    append(...nodes) {
      this.children = this.children.filter(child => !nodes.includes(child));
      this.children.push(...nodes);
    },
    addEventListener(type, handler) {
      assert.ok(!listeners.has(type), 'The ruler installs listeners only once');
      listeners.set(type, handler);
    },
    emit(type, props = {}) {
      let prevented = false;
      listeners.get(type)({target: this, preventDefault() { prevented = true; }, ...props});
      return prevented;
    },
  };
}

function close(actual, expected) {
  assert.ok(Math.abs(Number(actual) - expected) < 1e-7, `${actual} should match ${expected}`);
}

const originalDocument = globalThis.document;
const originalLanguage = getLanguage();
try {
  setLanguage('en');
  globalThis.document = {activeElement: null};
  const svg = element('svg');
  const toPlot = (x, y) => x == null ? null : {x: (x - 50) / 2, y: (y - 80) / 2};
  const redraw = attachResponseProbe(svg, element, toPlot);
  const move = (x, y, props = {}) => svg.emit('pointermove', {
    clientX: 50 + 2 * x, clientY: 80 + 2 * y, pointerType: 'mouse', buttons: 0, ...props,
  });
  const key = (key, props = {}) => svg.emit('keydown', {key, ...props});
  const bands = Object.freeze([
    Object.freeze({type: 'PK', frequencyHz: 1240.26, gainDb: 6, q: 30}),
    Object.freeze({type: 'PK', frequencyHz: 1240.26, gainDb: -9, q: 2, enabled: false}),
  ]);
  const readings = [];
  let editing = false;
  const geometry = {
    left: 40, right: 940, top: 20, bottom: 200,
    x: hz => 40 + 300 * Math.log10(hz / 20),
    hz: x => 20 * 10 ** ((x - 40) / 300),
    y: db => 110 - 7.5 * Math.max(-12, Math.min(12, db)),
    response(hz) {
      readings.push(hz);
      return evaluateEqMagnitudeDb(bands, hz, -1.5);
    },
    editing: () => editing,
  };
  move(40, 110);
  assert.equal(key('ArrowRight'), false, 'No probe before the first plot');
  redraw(geometry);
  const [guide] = svg.children;
  const [line, dot, label] = guide.children;
  const description = () => svg.attributes['aria-description'];
  function hidden() {
    assert.equal(guide.attributes.visibility, 'hidden');
    assert.equal(description(), t('config.eq.probe'));
  }
  hidden();
  assert.equal(guide.attributes['pointer-events'], 'none');
  assert.equal(guide.attributes['aria-hidden'], 'true');

  // An octave is twelve keyboard steps. Shift resolves four subdivisions.
  document.activeElement = svg;
  for (let i = 0; i < 12; i++) assert.equal(key('ArrowRight'), true);
  close(readings.at(-1), 2000);
  assert.equal(key('ArrowLeft', {shiftKey: true}), true);
  close(readings.at(-1), 2000 / 2 ** (1 / 48));
  for (let i = 0; i < 3; i++) key('ArrowLeft', {shiftKey: true});
  key('ArrowRight');
  close(readings.at(-1), 2000);
  for (const [jump, beyond, limit] of [['Home', 'ArrowLeft', 20], ['End', 'ArrowRight', 20000]]) {
    assert.equal(key(jump), true);
    close(readings.at(-1), limit);
    key(beyond);
    close(readings.at(-1), limit);
  }
  key('Escape');
  hidden();

  // A narrow peak between sampled SVG vertices must be evaluated at the
  // unrounded frequency. Pointer height only determines whether it is in view.
  const peak = geometry.x(1240.26);
  move(peak, 198);
  close(readings.at(-1), 1240.26);
  close(dot.attributes.cx, peak);
  close(dot.attributes.cy, geometry.y(4.5));
  assert.equal(guide.attributes.visibility, 'visible');
  assert.equal(label.textContent, '1\u202f240.3\u00a0Hz  +4.50\u00a0dB');
  assert.equal(description(), '1\u202f240.3 Hz at +4.50 dB');
  key('ArrowRight');
  close(readings.at(-1), 1240.26 * 2 ** (1 / 12));
  const handle = {closest: selector => selector === '.eq-band-handle'};
  const count = readings.length;
  for (const props of [{ctrlKey: true}, {altKey: true}, {metaKey: true}, {target: handle}]) {
    assert.equal(key('Home', props), false);
  }
  assert.equal(key('Tab'), false);
  editing = true;
  assert.equal(key('End'), false);
  move(40, 20);
  hidden();
  editing = false;
  assert.equal(readings.length, count, 'Band edits and unrelated keys have priority');

  for (const type of ['pointerleave', 'pointerdown', 'blur']) {
    move(340, 130);
    close(readings.at(-1), 200);
    assert.equal(line.attributes.d, 'M340 20V200');
    svg.emit(type);
    hidden();
  }
  for (const props of [{pointerType: 'touch'}, {pointerType: 'pen'}, {buttons: 1}, {target: handle},
    {clientX: null}, {clientX: 129}, {clientX: 1931}, {clientY: 119}, {clientY: 481}]) {
    move(340, 130);
    const before = readings.length;
    move(340, 130, props);
    hidden();
    assert.equal(readings.length, before, 'Do not sample out of bounds or during other gestures');
  }

  // Clamp the dot, never the reading. Offset the text towards the interior
  // on each horizontal edge and below the dot near the top of the graph.
  setLanguage('zh');
  redraw({...geometry, response: hz => hz === 20 ? 25.5 : -31.75});
  hidden();
  assert.deepEqual(svg.children, [guide], 'Redraw reuses a single overlay');
  move(40, 20);
  assert.equal(label.attributes['text-anchor'], 'start');
  assert.ok(+label.attributes.x > 40 && +label.attributes.y > 20);
  close(dot.attributes.cy, 20);
  assert.equal(description(), '20 Hz 处 +25.50 dB');
  move(940, 200);
  assert.equal(label.attributes['text-anchor'], 'end');
  assert.ok(+label.attributes.x < 940 && +label.attributes.y < 200);
  close(dot.attributes.cy, 200);
  assert.equal(description(), '20\u202f000 Hz 处 −31.75 dB');
  assert.equal(label.textContent, '20\u202f000\u00a0Hz  −31.75\u00a0dB');
  document.activeElement = null;
  for (const [value, formatted] of [[0.005, '+0.01'], [-0.005, '−0.01'], [-0.004, '0.00']]) {
    redraw({...geometry, response: () => value});
    move(340, 90);
    assert.equal(label.textContent, '200\u00a0Hz  ' + formatted + '\u00a0dB');
  }
  redraw({...geometry, response: hz => hz > 200 ? NaN : -0.0001});
  move(340, 90);
  assert.equal(label.textContent, '200\u00a0Hz  0.00\u00a0dB');
  assert.equal(description(), t('config.eq.probe'), 'Hover does not replace keyboard guidance');
  move(640, 90);
  hidden();
  assert.equal(document.activeElement, null);
} finally {
  setLanguage(originalLanguage);
  if (originalDocument === undefined) delete globalThis.document;
  else globalThis.document = originalDocument;
}
console.log('PASS EQ response ruler, logarithmic probe accuracy, focus, gestures, edge labels and redraw');
