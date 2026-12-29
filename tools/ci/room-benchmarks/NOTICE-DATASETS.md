# Room benchmark data notice

The room benchmark harness accepts sealed external artifacts only. Merula does
not commit room impulse responses, audio recordings, or derived binary payloads.
The development manifest contains analytic fixtures and fixed synthetic seeds.
The holdout schema intentionally contains no room names, directions, expected
measurements, or dataset hashes.

External sources used by the optional benchmark runner are attributed here:

- BRAS v3, SPDX `CC-BY-SA-4.0`, DOI `10.14279/depositonce-6726.3`.
- SRIRACHA, SPDX `CC-BY-SA-4.0`, DOI `10.14279/depositonce-23943`.
- OpenAirLib, SPDX `CC-BY-4.0`, DOI
  `10.15124/d0483441-24cb-4f34-9e48-8e651781cad3`.
- SADIE II, SPDX `Apache-2.0`, York SADIE II database release.

Users of the benchmark runner must obtain each source under its own license.
No source audio is redistributed by this repository.
