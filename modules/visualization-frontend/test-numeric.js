// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
import assert from 'node:assert/strict';
import {
  DELAY_UNITS, MAX_DELAY_FRAMES, MAX_GAIN_DB, formatDelayInput, numeric, parseDelayInput, parseGainInput,
} from './configuration-model.js';
import {
  bindNumber, delayNumber, eqNumbers, fieldNumber, gainNumber, parseNumber, pendingNumber,
  setNumberText, settleNumber,
} from './numeric.js';

for (const token of ['', ' ', '12abc', '+', '−.', '1.', '2e', '0xff', '0b100', '1e999', '1e-999', 'NaN', 'Infinity']) {
  assert.throws(() => numeric(token), token);
  assert.throws(() => parseGainInput(token, 'db'), token);
}
assert.equal(numeric('−.125'), -0.125);
assert.equal(numeric('1e−2'), 0.01);
assert.equal(parseGainInput('−∞ dB'), 0);
assert.throws(() => parseGainInput(String(MAX_GAIN_DB + 1e-8)));
assert.throws(() => parseDelayInput('1000.0000000001', 'ms'));
assert.throws(() => parseNumber('−∞', eqNumbers.gainDb));
assert.throws(() => parseNumber('0.09', eqNumbers.q));
assert.throws(() => parseNumber('1', fieldNumber('aoip.framesPerPacket', true)));
assert.throws(() => parseNumber('43', fieldNumber('lsac.virtualBass.highpassHz', false)));
assert.equal(parseNumber('0', fieldNumber('lsac.virtualBass.highpassHz', false)), 0);
const drrSpec = fieldNumber('binaural.drrFrontProtectDb', false, true);
assert.deepEqual({min: drrSpec.min, max: drrSpec.max, step: drrSpec.step, reset: drrSpec.reset, unit: drrSpec.unit},
  {min: 0, max: 24, step: 0.5, reset: 3, unit: 'dB'});
assert.equal(parseNumber('0', drrSpec), 0);
assert.equal(parseNumber('24', drrSpec), 24);
assert.throws(() => parseNumber('-0.1', drrSpec));
assert.throws(() => parseNumber('24.1', drrSpec));
for (const [index, reset] of [[0, 4.2], [1, 5], [2, 2.8]]) {
  const dimSpec = fieldNumber(`binaural.roomDimsM.${index}`, false, true);
  assert.deepEqual({min: dimSpec.min, max: dimSpec.max, step: dimSpec.step, reset: dimSpec.reset, unit: dimSpec.unit},
    {min: 2.5, max: 12, step: 0.1, reset, unit: 'm'});
  assert.equal(parseNumber('2.5', dimSpec), 2.5);
  assert.equal(parseNumber('12', dimSpec), 12);
  assert.throws(() => parseNumber('2.49', dimSpec));
  assert.throws(() => parseNumber('12.01', dimSpec));
}

for (const unit of Object.keys(DELAY_UNITS)) {
  const spec = delayNumber(unit);
  for (let frames = 0; frames <= MAX_DELAY_FRAMES; ++frames) {
    const display = formatDelayInput(frames, unit);
    assert.equal(parseDelayInput(display, unit), frames);
  }
  assert.equal(parseDelayInput(String(spec.max), unit), MAX_DELAY_FRAMES);
  assert.throws(() => parseDelayInput(String(spec.max + 0.01), unit));
}
assert.equal(parseDelayInput('0.343', 'm'), 48);
assert.equal(parseDelayInput('34.3', 'cm'), 48);
assert.equal(formatDelayInput(72, 'm'), '0.5145');
assert.equal(formatDelayInput(72, 'cm'), '51.45');
assert.throws(() => parseDelayInput('0.5', 'frames'));
console.log('PASS strict numeric tokens, aliases, bounds and all 48,001 delays in ms/m/cm/frames');

function fixture(initial, spec, raw) {
  const events = {};
  const previews = [], writes = [];
  const input = {
    dataset: {}, attrs: {}, revision: 'a', isConnected: true,
    addEventListener(key, callback) { events[key] = callback; },
    setAttribute(key, value) { this.attrs[key] = value; },
    setPointerCapture(id) { this.captured = id; },
    hasPointerCapture(id) { return this.captured === id; },
    releasePointerCapture() { delete this.captured; },
    blur() { events.blur(); },
  };
  setNumberText(input, initial);
  bindNumber(input, {
    spec, raw, identity: () => input.revision,
    preview: value => previews.push(value),
    commit: value => writes.push(value),
  });
  function send(name, detail = {}) {
    return events[name]({button: 0, pointerId: 7, clientX: 0, clientY: 0, preventDefault() {}, ...detail});
  }
  function type(value) {
    send('beforeinput');
    input.value = value;
    send('input');
  }
  return {input, send, type, previews, writes};
}

{
  const {input, send, previews, writes} = fixture(-2, eqNumbers.preampDb);
  assert.equal(input.type, 'text');
  assert.equal(input.attrs.role, 'spinbutton');
  assert.equal(input.attrs['aria-valuemin'], '-24');
  assert.equal(input.attrs['aria-valuemax'], '24');
  assert.equal(input.attrs['aria-valuetext'], '−2\u00a0dB');
  send('pointerdown');
  send('pointermove', {clientX: 2});
  assert.equal(input.value, '−2');
  assert.deepEqual(previews, []);
  send('pointermove', {clientX: 3, pointerId: 8});
  assert.equal(input.value, '−2');
  send('pointermove', {clientX: 3});
  assert.equal(input.value, '−1.25');
  send('pointermove', {clientX: 13, shiftKey: true});
  assert.equal(input.value, '−0.75', 'Switching gears does not rescale the preceding movement');
  send('keydown', {key: 'Escape'});
  send('pointerup');
  assert.equal(input.value, '−2');
  assert.equal(input.captured, undefined);
  assert.deepEqual(writes, []);
  assert.equal(previews.at(-1), null);
  for (const event of ['pointercancel', 'lostpointercapture', 'blur']) {
    send('pointerdown');
    send('pointermove', {clientY: -500});
    assert.equal(input.value, '24');
    send(event);
    assert.equal(input.value, '−2');
    assert.deepEqual(writes, []);
  }
  send('pointerdown');
  send('pointermove', {clientY: 500});
  send('pointerup');
  send('change');
  assert.deepEqual(writes, [-24], 'Pointer clamps, commits once and absorbs any subsequent change');
  send('dblclick');
  assert.deepEqual(writes, [-24, 0]);
  input.disabled = true;
  send('pointerdown');
  send('pointermove', {clientX: 10});
  send('pointerup');
  send('keydown', {key: 'ArrowUp'});
  send('dblclick');
  assert.deepEqual(writes, [-24, 0]);
  assert.equal(input.value, '0');
}

{
  const {input, send, writes} = fixture(0, fieldNumber('lsac.virtualBass.highpassHz', false));
  send('keydown', {key: 'ArrowUp', shiftKey: true});
  assert.equal(input.value, '80', 'Fine movement from off cannot select the forbidden 0–80 Hz gap');
  send('keydown', {key: 'Enter'});
  send('keydown', {key: 'ArrowDown'});
  send('keydown', {key: 'Enter'});
  assert.deepEqual(writes, [80, 0]);
}

{
  const {input, send, type, previews, writes} = fixture(1.41, eqNumbers.q);
  send('focus');
  type('2.3');
  assert.equal(previews.at(-1), 2.3);
  type('2.3abc');
  send('keydown', {key: 'Enter'});
  assert.equal(previews.at(-1), null);
  for (const invalid of ['', '30.1', '0', '0x10']) {
    type(invalid);
    send('blur');
    assert.equal(input.value, '1.41');
  }
  assert.deepEqual(writes, []);
  send('keydown', {key: 'ArrowUp'});
  send('keydown', {key: 'ArrowDown', shiftKey: true});
  send('keydown', {key: 'PageUp'});
  assert.equal(input.attrs['aria-valuenow'], '1.955');
  send('keydown', {key: 'Enter'});
  assert.deepEqual(writes, [1.955]);
  type('1.8');
  input.revision = 'b';
  send('change');
  assert.equal(input.value, '1.955');
  type('2.4');
  const rebase = pendingNumber(input);
  input.revision = 'c';
  rebase();
  assert.equal(settleNumber(input), true);
  assert.deepEqual(writes, [1.955, 2.4]);
  type('31');
  assert.equal(settleNumber(input), false);
  assert.equal(input.value, '2.4');
  type('2.7');
  input.isConnected = false;
  send('blur');
  assert.deepEqual(writes, [1.955, 2.4]);
}

{
  const original = 0.731234567891;
  const {input, send, type, writes} = fixture('−2.72', gainNumber('db'), () => original);
  send('focus');
  send('keydown', {key: 'Enter'});
  type('-2.720');
  send('blur');
  assert.deepEqual(writes, [], 'An unchanged display must not replace the unquantized gain');
  send('pointerdown');
  send('pointermove', {clientX: 4});
  send('pointerup');
  assert.ok(Math.abs(writes[0] - (20 * Math.log10(original) + 1)) < 1e-8);
  type('−∞');
  send('change');
  assert.equal(input.value, '−∞');
  assert.equal(writes[1], -Infinity);
}
console.log('PASS numeric transactions, pointer capture, dead zone, fine gear, keyboard, rollback and revision checks');
