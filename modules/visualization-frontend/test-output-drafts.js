import assert from 'node:assert/strict';
import {OutputDrafts,isRevisionConflict,scopedUndo} from './output-drafts.js';
const draft = new OutputDrafts({asio:{sampleRate:48000},binaural:{lowLatencyMode:'auto'}});
assert.deepEqual(Object.keys(draft.outputs).sort(), ['aoip','asio','wasapi']);
draft.set('asio.sampleRate', 96000);
assert.equal(draft.outputs.asio.sampleRate, 96000);
assert.equal(JSON.parse(draft.toJson({confirm:true})).asio.sampleRate, 96000);
assert.throws(() => draft.fromJson({asio:{sampleRate:44100}}), err => err.code === 'DraftDiscardConfirmationRequired');
draft.fromJson({asio:{sampleRate:44100}}, {discardDirty:true});
assert.equal(draft.outputs.asio.sampleRate, 44100);
scopedUndo(draft, 'asio.sampleRate', 48000);
assert.equal(draft.get('asio.sampleRate'), 48000);
assert.equal(isRevisionConflict({status:409}), true);
console.log('PASS output draft isolation and conflict confirmation');


