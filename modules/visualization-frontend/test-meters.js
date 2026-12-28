// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
import assert from 'node:assert/strict';
import {channelDisplayName, outputAliases} from './channel-labels.js';
import {outputLayouts, deviceLayouts} from './layout-presets.js';
import {
  MeterBank, atFullScale, channelPeak, followLevel, heldPeak, meterDbText, meterLevel, observeMeter, postDspReading,
} from './meters.js';

for (const {channels} of [...outputLayouts, ...deviceLayouts]) {
  assert.deepEqual(channels.map(name => channelDisplayName(outputAliases[name])), channels);
}
assert.equal(channelDisplayName('Aux1'), 'Aux1');
assert.equal(meterDbText(-11.24), '−11.2');
assert.equal(meterDbText(-99.5), '−∞');
assert.equal(meterDbText(null), '–');
assert.equal(meterDbText(3.14159, true), '+3.1');
assert.equal(meterLevel(3), 1);
assert.equal(meterLevel(-12), 0.8);
assert.equal(meterLevel(-24), 0.6);
assert.equal(meterLevel(-48), 0.2);
assert.equal(meterLevel(-65), 0);
assert.equal(meterLevel(null), 0);

const liveOutput={frames:4800,overFrames:0,peak:0.5,maxPeak:1};
assert.deepEqual(postDspReading(liveOutput),{peak:'−6.0 dBFS',max:'0.0 dBFS',over:false,overFrames:0});
assert.equal(postDspReading({...liveOutput,peak:0}).peak,'−∞ dBFS');
assert.equal(postDspReading({...liveOutput,peak:0.99999}).peak,'<0.0 dBFS');
assert.equal(postDspReading({...liveOutput,peak:1.00001,maxPeak:1.1,overFrames:1}).peak,'>0.0 dBFS');
assert.equal(postDspReading({...liveOutput,peak:1.5,maxPeak:2,overFrames:12}).over,true);
for(const change of [{frames:0},{frames:1.5},{overFrames:-1},{overFrames:4801},{overFrames:1},
  {maxPeak:1.1},{peak:NaN},{peak:-1},{maxPeak:Infinity},{peak:1.2}]){
  assert.equal(postDspReading({...liveOutput,...change}),null);
}
assert.equal(postDspReading(null),null);

const near = (actual, expected) => assert.ok(Math.abs(actual - expected) < 1e-9, `${actual} ≠ ${expected}`);
near(followLevel(0, 1, 0.012), 1 - Math.exp(-1));
near(followLevel(1, 0, 0.028), Math.exp(-0.1));
near(followLevel(0.5, 0, 0.5), followLevel(0.5, 0, 1 / 30));
for (const fps of [30, 60, 90, 120]) {
  let level = 1;
  for (let frame = 0; frame < fps; frame++) level = followLevel(level, 0, 1 / fps);
  near(level, Math.exp(-1 / 0.280));
}

const loud = {sampleCount: 4800, silent: false, samplePeak: 1, peakDbfs: 0, rmsDbfs: -3};
const soft = {sampleCount: 4800, silent: false, samplePeak: 0.1, peakDbfs: -20, rmsDbfs: -26};
const quiet = {sampleCount: 4800, silent: true, samplePeak: 0, peakDbfs: null, rmsDbfs: null};
const gap = {sampleCount: 0, silent: false, samplePeak: null, peakDbfs: null, rmsDbfs: null};
assert.ok(atFullScale(loud));
assert.ok(!atFullScale({samplePeak: 0.999999}));
const latches = new Map();
observeMeter(latches, 'FL', loud, 0);
observeMeter(latches, 'FL', soft, 100);
const latch = latches.get('FL');
near(heldPeak(latch, 800), 0);
near(heldPeak(latch, 1800), -18);
near(heldPeak(latch, 2000), -20);
observeMeter(latches, 'FL', quiet, 2000);
near(heldPeak(latch, 2500), -29);
assert.equal(heldPeak(latch, 7200), null);
assert.equal(channelPeak(latch, quiet, false, 7200).clipped, true);
assert.equal(channelPeak(latch, quiet, true, 7200).clipped, false);
assert.equal(channelPeak(latch, loud, true, 7200).clipSnapshots, '≥1');
assert.equal(channelPeak(latch, loud, false, 7200).clipSnapshots, '1');
observeMeter(latches, 'FL', loud, 8000);
observeMeter(latches, 'FL', loud, 8100);
observeMeter(latches, 'FL', quiet, 8200);
near(heldPeak(latch, 8900), 0);
near(heldPeak(latch, 9000), -1.8);
assert.equal(channelPeak(latch, gap, false, 9000).clipSnapshots, '3');

// Drive the actual bank without a rendering engine. No layout reads, CSS
// height writes, easing timers or independent frame requests are available.
const element = () => ({
  classList: {toggle() {}}, style: {}, dataset: {}, hidden: false,
  append() {}, replaceChildren() {}, setAttribute() {},
});
globalThis.document = {createElement: element};
try {
  latches.clear();
  const bank = new MeterBank(element(), latches, () => {});
  bank.build(['FL']);
  const lane = bank.lanes.get('FL');
  function update(meter, now, history = false) {
    if (!history) observeMeter(latches, 'FL', meter, now);
    return bank.update([{channelId: 'FL', meter}], {history, now});
  }
  update(quiet, 0);
  assert.equal(lane.value.textContent, '−∞');
  assert.equal(lane.fill.style.transform, 'scaleY(0)');
  assert.equal(lane.marker.hidden, true);
  assert.equal(update(loud, 10).clippedCount, 1);
  bank.frame(22);
  near(lane.level, 0.95 * (1 - Math.exp(-1)));
  assert.equal(lane.marker.style.transform, 'translateY(-100%)');
  assert.equal(lane.fill.style.height, undefined);
  assert.equal(lane.marker.style.bottom, undefined);
  update(quiet, 40);
  bank.frame(810);
  assert.equal(lane.peak.textContent, '0.0');
  assert.equal(lane.marker.hidden, false);
  bank.frame(1810);
  assert.equal(lane.peak.textContent, '−18.0');
  assert.equal(lane.marker.style.transform, 'translateY(-70%)');
  assert.equal(update(soft, 2000, true).clippedCount, 0);
  bank.frame(2100);
  near(lane.level, meterLevel(soft.rmsDbfs));
  assert.equal(lane.peak.textContent, '−20.0');
  assert.equal(update(gap, 2200).clippedCount, 1);
  assert.equal(lane.marker.hidden, true);
  assert.equal(lane.fill.style.transform, 'scaleY(0)');
  latches.clear();
  assert.equal(bank.update([], {now: 2300}).clippedCount, 0);
  assert.equal(lane.peak.textContent, '–');
  assert.equal(lane.value.textContent, '–');
} finally {
  delete globalThis.document;
}
console.log('PASS channel names, RMS attack/release, peak hold/decay, full-scale latch and history isolation');
