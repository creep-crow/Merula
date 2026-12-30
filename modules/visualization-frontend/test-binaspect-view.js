import assert from 'node:assert/strict';
import {binaspectSummary, normalizeHistogram, TAP_LABELS} from './binaspect-view.js';
import {directPoseTransform, DirectPoseState} from './listener-follow.js';
assert.equal(normalizeHistogram([0, 65535, 99999], 3)[1], 1);
assert.deepEqual(directPoseTransform({right:[1,0,0],front:[0,1,0],up:[0,0,1]}).front, [0,0,-1]);
const close = (actual, expected, epsilon = 1e-9) => assert.ok(Math.abs(actual - expected) <= epsilon);
const identity = directPoseTransform({quat:[0,0,0,1], position:[1,2,3], valid:true});
assert.deepEqual(identity.quat, [0,0,0,1]);
assert.deepEqual(identity.position, [1,3,-2]);
const yaw = directPoseTransform({quat:[0,0,Math.SQRT1_2,Math.SQRT1_2], position:[0,0,0], valid:true});
close(yaw.quat[0], 0); close(yaw.quat[1], Math.SQRT1_2); close(yaw.quat[2], 0); close(yaw.quat[3], Math.SQRT1_2);
assert.equal(directPoseTransform({quat:[0,0,0,0], position:[0,0,0], valid:true}), null);
assert.equal(directPoseTransform({quat:[NaN,0,0,1], position:[0,0,0], valid:true}), null);
assert.equal(directPoseTransform({quat:[0,0,0,1], position:[0,0,0], valid:false}), null);
const state = new DirectPoseState({now: () => 1000000});
state.update({right:[1,0,0],front:[0,1,0],up:[0,0,1],timestampUs:950000});
assert.equal(state.snapshot().status, 'measured');
const staleSnapshot = state.snapshot({now: 1100000});
assert.equal(staleSnapshot.status, 'stale');
assert.equal(staleSnapshot.pose.stale, true);
assert.equal(staleSnapshot.pose.provenance, 'stale');
assert.equal(binaspectSummary({tapPoint:0}).tap, TAP_LABELS[0]);
assert.equal(binaspectSummary({tapPoint:1, tapName:'custom-tap'}).tap, 'custom-tap');
assert.equal(
  binaspectSummary({headphoneCalibration:{source:'model-5128', compensationPolicy:'auto', active:true}}).calibration,
  'model-5128 / auto',
);
assert.equal(
  binaspectSummary({
    calibrationSource: 'model-5128',
    headphoneCalibration: {source: 'model-5128', compensationPolicy: 'bypass-on-brir', active: false},
  }).calibration,
  'model-5128 / bypass-on-brir / inactive',
);
assert.equal(binaspectSummary({calibrationSource:'personal'}).calibration, 'personal');
const ageState = new DirectPoseState({now: () => 1000000});
ageState.update({right:[1,0,0], front:[0,1,0], up:[0,0,1], ageUs:60000});
assert.equal(ageState.snapshot().poseAgeUs, 60000);
assert.equal(ageState.snapshot().status, 'measured');
assert.equal(ageState.snapshot({now: 1050000}).status, 'stale');
const immediatelyStale = new DirectPoseState({now: () => 1000000});
immediatelyStale.update({right:[1,0,0], front:[0,1,0], up:[0,0,1], ageUs:120000});
assert.equal(immediatelyStale.snapshot().status, 'stale');
const summary = binaspectSummary({flags:2, bandIcLowQ15:16384, spectralEntropyQ16:32768, validRatioQ16:65535});
assert.equal(summary.directPose.status, 'stale');
assert.equal(summary.itdHist.length, 400);
console.log('binaspect view tests passed');
