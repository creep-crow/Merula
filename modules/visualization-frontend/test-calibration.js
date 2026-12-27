// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
import assert from 'node:assert/strict';
import {bindCalibrationBrush} from './calibration-brush.js';

// Exercise pointer capture and the actual event listeners without a browser,
// a live speaker, a network request, or a test-signal transport.
const view = new EventTarget();
const table = new EventTarget();
table.isConnected = true;
const columns = {};
const updates = [];
let captured = null;
let hit = null;
table.ownerDocument = {defaultView: view, elementFromPoint: () => hit};
for (const kind of ['solo', 'mute', 'invert', 'test']) {
  columns[kind] = Array.from({length: 12}, (_, index) => ({
    dataset: {calToggle: kind === 'test' ? undefined : kind},
    index,
    pressed: false,
    closest() { return this.dataset.calToggle ? this : null; },
    getAttribute(name) { return name === 'aria-pressed' ? String(this.pressed) : null; },
    setPointerCapture(id) { captured = id; },
    hasPointerCapture(id) { return captured === id; },
    releasePointerCapture() { captured = null; },
  }));
}
table.querySelectorAll = selector => columns[selector.match(/"([a-z]+)"/)[1]];
bindCalibrationBrush(table, (buttons, pressed) => {
  updates.push([buttons[0].dataset.calToggle, buttons.map(b => b.index), pressed]);
  for (const button of buttons) button.pressed = pressed;
});

function send(type, params = {}) {
  const target = type === 'pointerdown' || type === 'click' ? table : view;
  const event = new Event(type, {cancelable: true});
  for (const [key, value] of Object.entries({pointerId: 1, button: 0, buttons: 1, clientY: hit?.index * 35, ...params})) {
    Object.defineProperty(event, key, {value});
  }
  target.dispatchEvent(event);
  return event;
}
function start(button) {
  hit = button;
  send('pointerdown', {target: button});
}
function drag(button, type = 'pointermove') {
  hit = button;
  send(type);
}
const {solo, mute, invert, test} = columns;
const selected = list => list.filter(button => button.pressed).map(button => button.index);

// A high-speed pass interpolates missed rows once, skipping already-set and
// disabled keys. Crossing another column or retracing does not invert them.
solo[2].pressed = true;
solo[3].disabled = true;
start(solo[0]);
assert.equal(captured, 1);
assert.deepEqual(selected(solo), [0, 2], 'the first key responds immediately');
drag(solo[5]);
drag(mute[6]);
drag(invert[7]);
drag(test[8]);
drag(solo[1]);
drag(solo[7], 'pointerup');
assert.deepEqual(updates, [
  ['solo', [0], true],
  ['solo', [1, 4, 5], true],
  ['solo', [6, 7], true],
]);
assert.deepEqual(selected(solo), [0, 1, 2, 4, 5, 6, 7]);
assert.equal(captured, null);
assert.equal(send('click', {detail: 1}).defaultPrevented, true, 'suppress the post-capture click');
assert.equal(send('click', {detail: 0}).defaultPrevented, false, 'preserve keyboard activation');
start(solo[7]);
drag(solo[1], 'pointerup');
assert.deepEqual(selected(solo), [0], 'the initial pressed key locks the clearing direction');

for (const stop of ['pointercancel', 'blur', 'keydown', 'lostpointercapture']) {
  start(mute[0]);
  hit = mute[11];
  send('pointermove', {pointerId: 2});
  send('pointerup', {pointerId: 2});
  assert.equal(captured, 1, 'unrelated pointers cannot end this gesture');
  send(stop, {key: 'Escape'});
  assert.equal(captured, null);
  drag(mute[11]);
  assert.equal(mute[11].pressed, false, stop + ' ends the brush');
}
start(mute[3]);
drag(mute[8]);
drag(mute[3], 'pointerup');
assert.deepEqual(selected(mute), [3, 4, 5, 6, 7, 8]);
assert.equal(send('click', {detail: 0}).defaultPrevented, false);
for (const button of [invert[0], test[0], solo[3]]) {
  start(button);
  assert.equal(captured, null, 'polarity, tests and disabled controls are never brushed');
  assert.equal(send('click', {detail: 1}).defaultPrevented, false);
}
send('pointerdown', {target: mute[0], button: 2});
send('pointerdown', {target: mute[0], isPrimary: false});
assert.equal(captured, null);
start(mute[10]);
hit = mute[9];
send('pointerup', {clientY: 351});
assert.equal(mute[9].pressed, false, 'test signal hints cannot drag a stationary pointer into a different row');
start(mute[1]);
table.isConnected = false;
drag(mute[11]);
assert.equal(captured, null);
assert.equal(mute[11].pressed, false, 'a replaced layout cannot receive stale brush updates');
console.log('PASS calibration brush interpolation, direction, capture, cancellation and polarity isolation');
