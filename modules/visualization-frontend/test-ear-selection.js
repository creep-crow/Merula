import assert from 'node:assert/strict';
import {EarSelection,mulberry32} from './ear-selection.js';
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
