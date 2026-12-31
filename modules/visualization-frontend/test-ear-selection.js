import assert from 'node:assert/strict';
import {EAR_DIRECTION_OPTIONS,EarSelection,mulberry32} from './ear-selection.js';
import {EarSelectionWizard} from './ear-selection-wizard.js';
assert.deepEqual(EAR_DIRECTION_OPTIONS.map(option => option.value), [
  'front-left', 'front', 'front-right', 'left', 'right',
  'back-left', 'back', 'back-right', 'elevated-front', 'elevated-back', 'below',
]);
assert.equal(new Set(EAR_DIRECTION_OPTIONS.map(option => option.key)).size, EAR_DIRECTION_OPTIONS.length);
const a = mulberry32(42), b = mulberry32(42);
assert.deepEqual(Array.from({length:5}, () => a()), Array.from({length:5}, () => b()));
const candidates = [{id:'a',label:'A',path:'C:/secret/a.sofa'},{id:'b',label:'B',subjectId:'private'}];
const wizard = new EarSelection({candidates,current:candidates[0],seed:7,rounds:6});
let round = wizard.start(100);
assert.equal(round.phase, 'localization');
while (round) {
  const result = wizard.answer(0, {score: .8, at: 101 + wizard.answers.length});
  if (result.done) break;
  round = result.round;
}
assert.equal(wizard.phase, 'complete');
const summary = wizard.toTelemetrySummary();
assert.equal(summary.rounds, 6);
assert.equal(Object.hasOwn(summary, 'path'), false);
assert.equal(Object.hasOwn(summary, 'subjectId'), false);
console.log('PASS deterministic ear-selection wizard and privacy-safe summary');

for (const roundCount of [6, 7, 8]) {
  const selection = new EarSelection({
    candidates: [{clusterId: 'cluster-0', sofaPath: 'C:/secret/head-a.sofa'}, {clusterId: 'cluster-1', sofaPath: 'C:/secret/head-b.sofa'}],
    current: {clusterId: 'control', sofaPath: 'C:/secret/current.sofa'},
    rounds: roundCount,
    seed: 11,
  });
  let currentRound = selection.start(200);
  const seen = [];
  while (currentRound) {
    seen.push(currentRound);
    if (currentRound.phase === 'localization') {
      assert.equal(currentRound.target, null, 'localization truth stays hidden');
      assert.equal(Object.hasOwn(currentRound, '_target'), false, 'internal target is not returned');
    }
    const index = currentRound.options.findIndex(option => option.clusterId === 'cluster-0');
    const result = selection.answer(index < 0 ? 0 : index, {score: currentRound.phase === 'timbre' ? 0.75 : 1, at: 200 + seen.length});
    if (result.done) break;
    currentRound = result.round;
  }
  assert.equal(seen.length, roundCount);
  const localizationCount = roundCount === 6 ? 3 : roundCount === 7 ? 4 : 5;
  assert.deepEqual(seen.slice(0, localizationCount).map(round => round.phase), Array(localizationCount).fill('localization'));
  assert.equal(seen[localizationCount].phase, 'timbre');
  assert.equal(seen.at(-1).phase, 'holdout');
  const firstHoldout = seen.at(-2).options.map(option => option.clusterId);
  const secondHoldout = seen.at(-1).options.map(option => option.clusterId);
  assert.deepEqual(secondHoldout, firstHoldout.slice().reverse(), 'holdout A/B order is swapped');
  const reveal = selection.reveal();
  assert.equal(typeof reveal.localizationScores['cluster-0'], 'number');
  assert.equal(typeof reveal.timbreScores['cluster-0'], 'number');
}
console.log('PASS 6/7/8-round schedules, withheld truth, separated scores, and swapped holdouts');

const tie = new EarSelection({
  candidates: [{clusterId: 'cluster-0', path: 'C:/private/a.sofa'}, {clusterId: 'cluster-1', path: 'C:/private/b.sofa'}],
  current: {clusterId: 'control', sofaPath: 'C:/private/current.sofa'},
  rounds: 6,
  seed: 3,
});
let tieRound = tie.start();
while (tieRound) {
  const result = tie.answer(0, {score: 0});
  if (result.done) break;
  tieRound = result.round;
}
assert.equal(tie.decision, 'keep-current');
assert.equal(tie.telemetrySummary('wav').winnerClusterId, 'control');

const baseline = {clusterId: 'control', sofaPath: 'C:/private/current.sofa', digest: 'a'.repeat(64)};
const cancelled = new EarSelection({candidates, current: baseline, baseline, rounds: 7});
cancelled.start();
assert.deepEqual(cancelled.cancel(), baseline);
const cancelledTelemetry = cancelled.telemetrySummary('live-preview');
assert.equal(cancelledTelemetry.decision, 'cancelled');
assert.equal(cancelledTelemetry.winnerClusterId, null);
const telemetryText = JSON.stringify(cancelledTelemetry);
for (const privateValue of ['C:/private', 'sofaPath', 'digest', 'subjectId', 'name']) assert.equal(telemetryText.includes(privateValue), false);
console.log('PASS conservative ties, cancel rollback, and zero-PII telemetry');

const privateIds = new EarSelection({
  candidates: [{clusterId: 'D:/private/head-one.sofa', sofaPath: 'D:/private/head-one.sofa'}, {id: 'head-two.sofa', path: 'D:/private/head-two.sofa'}],
  rounds: 6,
  seed: 19,
});
let privateRound = privateIds.start();
while (privateRound) {
  const result = privateIds.answer(0, {perceivedDirection: privateRound.phase === 'localization' ? 'front-left' : null});
  if (result.done) break;
  privateRound = result.round;
}
const privateTelemetry = JSON.stringify(privateIds.telemetrySummary());
assert.match(privateTelemetry, /cluster-0|cluster-1/);
for (const privateValue of ['D:/private', 'head-one.sofa', 'head-two.sofa']) assert.equal(privateTelemetry.includes(privateValue), false);
assert.equal(privateIds.reveal().rounds[0].answer.perceivedDirection.region, 'front-left');
console.log('PASS path-like candidate IDs become opaque clusters and perceived direction is retained');

let auditionPayload;
const wizardClient = {
  candidates: async () => ({candidates: [{clusterId: 'cluster-server', sofaPath: 'D:/private/server.sofa'}], control: {clusterId: 'control', sofaPath: 'D:/private/current.sofa'}}),
  auditionAudio: async payload => { auditionPayload = payload; return null; },
  selectionSummary: async () => {},
};
const earWizard = new EarSelectionWizard({container: null, client: wizardClient, candidates: [{clusterId: 'cluster-local', sofaPath: 'D:/private/local.sofa'}], config: {binaural: {decoder: 'bimagls', nearFieldDvf: true, headRadiusMm: 88}}});
await earWizard.start(6, 'wav');
await earWizard.play(0);
assert.match(auditionPayload.sofaPath, /\.sofa$/);
assert.equal(auditionPayload.decoder, 'bimagls');
assert.equal(auditionPayload.nearFieldDvf, true);
assert.equal(auditionPayload.headRadiusMm, 88);
let wizardRound = earWizard.round;
while (wizardRound) {
  const result = earWizard.answer(0, 1, wizardRound.phase === 'localization' ? 'front-left' : null);
  if (result.done) break;
  wizardRound = result.round;
}
assert.equal(earWizard.selection.reveal().rounds[0].answer.perceivedDirection.region, 'front-left');
let added = 0;
let removed = 0;
globalThis.window = {addEventListener: () => {added += 1;}, removeEventListener: () => {removed += 1;}};
earWizard.mount();
earWizard.unmount();
assert.equal(added, 1);
assert.equal(removed, 1);
delete globalThis.window;
console.log('PASS wizard candidate playback, direction capture, and key-handler cleanup');
