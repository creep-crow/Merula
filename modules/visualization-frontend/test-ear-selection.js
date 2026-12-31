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

// 6-candidate noiseless convergence across 100 seeds (default 7 rounds and 8 rounds)
const sixCandidates = Array.from({length: 6}, (_, i) => ({clusterId: `cluster-${i}`, sofaPath: `C:/private/head-${i}.sofa`}));
const trueStrength = {'cluster-0': 0, 'cluster-1': 1, 'cluster-2': 2, 'cluster-3': 3, 'cluster-4': 4, 'cluster-5': 5, 'control': -1};
const oppositeDirection = {
  'front-left': 'back-right',
  'front': 'back',
  'front-right': 'back-left',
  'left': 'right',
  'right': 'left',
  'back-left': 'front-right',
  'back': 'front',
  'back-right': 'front-left',
  'elevated-front': 'below',
  'elevated-back': 'below',
  'below': 'elevated-front',
};

for (const roundBudget of [7, 8]) {
  let trueBestCount = 0;
  let falseKeepCount = 0;
  let nonLeaderHoldouts = 0;
  for (let seed = 1; seed <= 100; seed += 1) {
    const selection = new EarSelection({
      candidates: sixCandidates,
      current: {clusterId: 'control', sofaPath: 'C:/private/current.sofa'},
      rounds: roundBudget,
      seed,
    });
    let currentRound = selection.start(1000 + seed);
    let preHoldoutLeader = null;
    while (currentRound) {
      if (currentRound.phase === 'holdout' && preHoldoutLeader === null) {
        const ranked = sixCandidates
          .map(candidate => ({
            id: candidate.clusterId,
            score: (selection.localizationScores.get(candidate.clusterId) ?? 0)
              + 1.25 * (selection.timbreScores.get(candidate.clusterId) ?? 0),
          }))
          .sort((left, right) => right.score - left.score || left.id.localeCompare(right.id));
        preHoldoutLeader = ranked[0].id;
        const holdoutIds = currentRound.options.map(option => option.clusterId);
        if (!holdoutIds.includes(preHoldoutLeader) || !holdoutIds.includes('control')) {
          nonLeaderHoldouts += 1;
        }
      }
      const [optA, optB] = currentRound.options;
      const pick = trueStrength[optA.clusterId] >= trueStrength[optB.clusterId] ? 0 : 1;
      const target = selection.rounds.at(-1)._target;
      const result = selection.answer(pick, {
        score: 1,
        at: 1000 + seed + selection.answers.length,
        perceivedDirection: currentRound.phase === 'localization' ? target.region : null,
      });
      if (result.done) break;
      currentRound = result.round;
    }
    if (selection.decision === 'keep-current') falseKeepCount += 1;
    else if (selection.winner?.clusterId === 'cluster-5') trueBestCount += 1;
  }
  assert.equal(nonLeaderHoldouts, 0, `holdout must always test pre-holdout leader (${roundBudget} rounds)`);
  assert.equal(falseKeepCount, 0, `noiseless trials must not falsely keep-current (${roundBudget} rounds)`);
  assert.ok(trueBestCount >= 95, `expected >= 95/100 true best selections for ${roundBudget} rounds, got ${trueBestCount}`);
}
console.log('PASS 6-candidate 100-seed noiseless convergence and leader holdout');

// Direction sensitivity: inverting perceivedDirection alters localization posteriors and decision
function runDirectionTrial(invert) {
  const selection = new EarSelection({
    candidates: sixCandidates.slice(0, 2),
    current: {clusterId: 'control', sofaPath: 'C:/private/current.sofa'},
    rounds: 7,
    seed: 42,
  });
  let currentRound = selection.start(2000);
  while (currentRound) {
    const pick = currentRound.options.findIndex(option => option.clusterId === 'cluster-0');
    const target = selection.rounds.at(-1)._target;
    const perceivedDirection = currentRound.phase === 'localization'
      ? (invert ? oppositeDirection[target.region] : target.region)
      : null;
    const result = selection.answer(pick < 0 ? 0 : pick, {score: 1, perceivedDirection});
    if (result.done) break;
    currentRound = result.round;
  }
  return selection;
}
const accurateTrial = runDirectionTrial(false);
const invertedTrial = runDirectionTrial(true);
assert.equal(accurateTrial.decision, 'select-candidate');
assert.equal(accurateTrial.winner.clusterId, 'cluster-0');
assert.ok(accurateTrial.localizationScores.get('cluster-0') > 0);
assert.ok(invertedTrial.localizationScores.get('cluster-0') < 0);
assert.notEqual(invertedTrial.decision, accurateTrial.decision);
assert.equal(invertedTrial.decision, 'keep-current');

// Noisy / inconsistent holdout responses conservatively return keep-current
const inconsistent = new EarSelection({
  candidates: sixCandidates,
  current: {clusterId: 'control', sofaPath: 'C:/private/current.sofa'},
  rounds: 7,
  seed: 29,
});
let noisyRound = inconsistent.start(3000);
let holdoutSeen = 0;
while (noisyRound) {
  const target = inconsistent.rounds.at(-1)._target;
  let pick = 0;
  if (noisyRound.phase === 'holdout') {
    holdoutSeen += 1;
    // Contradictory holdout answers: pick leader first, then control on swapped round
    const leaderSlot = noisyRound.options.findIndex(option => option.clusterId !== 'control');
    const controlSlot = noisyRound.options.findIndex(option => option.clusterId === 'control');
    pick = holdoutSeen === 1 ? leaderSlot : controlSlot;
  } else {
    const [optA, optB] = noisyRound.options;
    pick = trueStrength[optA.clusterId] >= trueStrength[optB.clusterId] ? 0 : 1;
  }
  const result = inconsistent.answer(pick, {
    score: 1,
    perceivedDirection: noisyRound.phase === 'localization' ? target.region : null,
  });
  if (result.done) break;
  noisyRound = result.round;
}
assert.equal(inconsistent.decision, 'keep-current');
assert.equal(inconsistent.telemetrySummary().holdoutConsistent, false);
console.log('PASS direction sensitivity and conservative noisy/inconsistent holdout');

// Wizard seeding: consecutive starts produce distinct seeds unless explicit seed is supplied
const seedWizard = new EarSelectionWizard({
  container: null,
  client: {auditionAudio: async () => null, selectionSummary: async () => {}},
  candidates: sixCandidates,
  current: {clusterId: 'control', sofaPath: 'C:/private/current.sofa'},
  candidatesFromServer: true,
});
const observedSeeds = new Set();
for (let i = 0; i < 6; i += 1) {
  await seedWizard.start(7, 'wav');
  observedSeeds.add(seedWizard.selection.seed);
}
assert.ok(observedSeeds.size >= 5, `expected distinct random seeds across starts, got ${observedSeeds.size}`);

await seedWizard.start(7, 'wav', false, 0x12345678);
const explicitFirstSeed = seedWizard.selection.seed;
const explicitFirstOrder = seedWizard.round.slotOrder.slice();
await seedWizard.start(7, 'wav', false, 0x12345678);
assert.equal(seedWizard.selection.seed, explicitFirstSeed);
assert.deepEqual(seedWizard.round.slotOrder, explicitFirstOrder);
console.log('PASS wizard per-session random seeding and explicit deterministic seed override');

// Telemetry and reveal UI regression: cumulative observed scores remain non-zero under Bradley-Terry updates
const accurateTelemetry = accurateTrial.telemetrySummary('wav');
const invertedTelemetry = invertedTrial.telemetrySummary('wav');
assert.equal(accurateTelemetry.localizationScore, 4, 'accurate 7-round trial accumulates 4 localization points');
assert.equal(accurateTelemetry.timbreScore, 1, 'accurate 7-round trial accumulates 1 timbre point');
assert.ok(invertedTelemetry.localizationScore < accurateTelemetry.localizationScore, 'inverted direction lowers observed localization score');
assert.equal(tie.telemetrySummary('wav').localizationScore, 0);
assert.equal(tie.telemetrySummary('wav').timbreScore, 0);

function makeFakeElement(tag) {
  const el = {
    tagName: tag.toUpperCase(),
    className: '',
    textContent: '',
    dataset: {},
    attributes: {},
    children: [],
    hidden: false,
    append(...nodes) {
      for (const node of nodes) {
        if (node) this.children.push(node);
      }
    },
    replaceChildren(...nodes) {
      this.children = [];
      this.append(...nodes);
    },
    setAttribute(key, value) { this.attributes[key] = String(value); },
    addEventListener() {},
    querySelector() { return null; },
  };
  return el;
}

const previousDocument = globalThis.document;
try {
  globalThis.document = {createElement: tag => makeFakeElement(tag)};
  const container = makeFakeElement('div');
  let submittedTelemetry = null;
  const uiWizard = new EarSelectionWizard({
    container,
    client: {
      auditionAudio: async () => null,
      selectionSummary: async payload => { submittedTelemetry = payload; },
    },
    candidates: sixCandidates,
    current: {clusterId: 'control', sofaPath: 'C:/private/current.sofa'},
    candidatesFromServer: true,
  });
  await uiWizard.start(7, 'wav', false, 17);
  let uiRound = uiWizard.round;
  while (uiRound) {
    const [optA, optB] = uiRound.options;
    const pick = trueStrength[optA.clusterId] >= trueStrength[optB.clusterId] ? 0 : 1;
    const target = uiWizard.selection.rounds.at(-1)._target;
    const result = uiWizard.answer(pick, 1, uiRound.phase === 'localization' ? target.region : null);
    if (result.done) break;
    uiRound = result.round;
  }
  await Promise.resolve();
  assert.ok(submittedTelemetry, 'wizard submits telemetry summary on reveal');
  assert.ok(submittedTelemetry.localizationScore > 0, `expected non-zero telemetry localizationScore, got ${submittedTelemetry.localizationScore}`);
  assert.ok(submittedTelemetry.timbreScore > 0, `expected non-zero telemetry timbreScore, got ${submittedTelemetry.timbreScore}`);
  assert.equal(submittedTelemetry.localizationScore, 4);
  assert.equal(submittedTelemetry.timbreScore, 1);

  const scoreList = container.children.find(node => node.className === 'ear-wizard-score-summary');
  assert.ok(scoreList, 'reveal UI renders score summary definition list');
  const ddValues = scoreList.children.filter(node => node.tagName === 'DD').map(node => node.textContent);
  assert.equal(ddValues.length, 3);
  assert.notEqual(ddValues[0], '0.00', 'reveal UI localization score must not collapse to 0.00');
  assert.notEqual(ddValues[1], '0.00', 'reveal UI timbre score must not collapse to 0.00');
  assert.equal(ddValues[0], '4.00');
  assert.equal(ddValues[1], '1.00');
} finally {
  if (previousDocument === undefined) delete globalThis.document;
  else globalThis.document = previousDocument;
}
console.log('PASS non-zero telemetry and reveal UI cumulative observed score regression');
