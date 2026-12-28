# ROAR loudspeaker patches for Merula
<!-- Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md. -->

[RoarSource.ps1](../RoarSource.ps1) pins the public [AOMediaCodec/roar
v1.2.1 source](https://github.com/AOMediaCodec/roar/tree/9db9db327af0e578e0098fa4176cdb98f34b90bb)
at `9db9db327af0e578e0098fa4176cdb98f34b90bb`. Merula ported its
[1.1 integration](roar-1.1-validated.patch) to this revision and implemented
the following layers against the public source. Each layer applies to the
result of the preceding layer.

| Order | Patch | Change and scope |
| --- | --- | --- |
| 1 | [host](roar-1.2.1-host.patch) | Prepare shared speaker geometry, support sparse inputs and per-element resets, and map the 7.1.4 bed to the 7.1.6 and 9.1.4 output layouts. Expose the host's stable batch constructor behind `nsp-olr-batch-experiment`. |
| 2 | [recovery](roar-1.2.1-recovery.patch) | Resume metadata at the next available sample after a gap. Check durations and propagate position errors. |
| 3 | [realtime](roar-1.2.1-realtime.patch) | Store one pending position for a fixed mono block. Keep queued metadata when additional updates or subframes require it. |
| 4 | [silence](roar-1.2.1-silence.patch) | Validate the buffers and skip mixing only when every overlapping input sample is +0 or −0. Preserve ramp timing. |
| 5 | [reuse](roar-1.2.1-reuse.patch) | Cache four exact position keys per interpreter for eligible gain calculators with fixed geometry. Clear the cache on reset. |
| 6 | [lookup](roar-1.2.1-lookup.patch) | Index individual renderers and binary-search sorted element IDs. Retain the lookup and duplicate checks for unordered input. |
| 7 | [opt5](roar-1.2.1-opt5.patch) | Keep a single active processing block, queue future metadata separately and accumulate eligible whole-frame mono sources directly into the group's mix. |

The speaker path excludes `roar-1.2.1-obr.patch`. Merula's [headphone
renderer](../../binaural-renderer/README.md) operates on the input scene.
The ROAR sources and patches retain the upstream [license](../../../licenses/ROAR-LICENSE)
and [patent terms](../../../licenses/ROAR-PATENTS).

## Reproduce and verify

Use the [Windows build guide](../../../docs/build.md) to prepare
`work/roar-1.2.1`. Cargo uses a separate checkout at
`work/roar-product-1.2.1`. The bootstrap and [standalone build](../Build.ps1)
apply all seven patches in a temporary Git index, then reverse them from
`opt5` to `host` and compare the restored tree to the pinned tree.
The expected patched tree includes all tracked files. Extra files, even
ignored ones, invalidate the product checkout. Keep the patch bytes intact,
including context whitespace and line endings.

The [Core suite](../../../tools/ci/Test-Candidate.ps1) runs
[checkout recovery tests](../../../tools/ci/Test-PrepareWindows.ps1),
[prepared element tests](../tests/olr_prepared_elements.rs) and the
[OLR matrix](../tests/olr_matrix.rs). The matrix compares prepared and
generic mixing for full and sparse inputs on seven layouts. It checks
stable batches on full input, counts allocations and frees for prepared
individual callbacks, and verifies bed routing and binaural exclusions.

The earlier `olr-*.patch` files and `roar-1.1-validated.patch` remain for
[historical reference](https://github.com/creep-crow/Merula/blob/a407be9aa59eb3f19af5211e4f3de439c4289dd3/modules/croksor/patches/README.md).
They are outside the 1.2.1 build sequence.
