# SADIE Database

Copyright 2018 The University of York

This product includes data developed at The Audio Lab, University of York, UK (Cal Armstrong, Lewis Thresh, Gavin Kearney) as part of the SADIE Project.

The [SADIE II Database, version 2-2](https://doi.org/10.5281/zenodo.12092466) is licensed under the [Apache License, Version 2.0](../../../LICENSE). See the [University of York database page](https://www.york.ac.uk/sadie-project/database.html).

Cal Armstrong, Lewis Thresh, Damian Murphy and Gavin Kearney (2018). [A Perceptual Evaluation of Individual and Non-Individual HRTFs: A Case Study of the SADIE II Database](https://doi.org/10.3390/app8112029). Applied Sciences 8(11), 2029.

## Included measurement

Merula embeds the unchanged SOFA file for human subject H7 in the binaural renderer. The file is renamed to `sadie-h7.sofa`. It contains 2,818 directions, two receivers, 256 samples per response and a 48 kHz sampling rate. The original data include low-frequency extension, diffuse-field equalization and windowing.

| Item | Value |
|---|---|
| Original archive and member | [H7_HRIR_SOFA.zip](https://zenodo.org/records/12092466/files/H7_HRIR_SOFA.zip?download=1), `H7_HRIR_SOFA/H7_48K_24bit_256tap_FIR_SOFA.sofa` |
| Source of these bytes | [Pinned SOFA mirror](https://github.com/Coldsteel48/RamkolFX/blob/dd49c49910780bb73285723eb526766936e3bfa0/data/hrtf/sadie/sadie_H7.sofa) |
| Independent digest | [Original SOFA provenance table](https://github.com/Frieve-A/effetune/blob/87c8771ab952a8018d7373c8a5c8baa865ddecab/js/speaker-virtualizer/hrir-data.provenance.json) |
| Raw file length | 11,654,654 bytes |
| Raw SHA-256 | `7274886c6f5cd7f2d1dbc41e5f0aede8748af812038a82cf52e90326946b4b52` |

The original Zenodo archive could not be downloaded during integration. Merula verified the raw measurement against the independent digest and checked the Apache-2.0 license in its SOFA metadata. Older SADIE mirrors may have different terms.

## Processing by Merula

Merula transforms directions into the listener's coordinate system, estimates differential arrival times, computes the area-weighted common spectrum, and constructs 128-sample minimum-phase directional filters. It also derives third- and fourth-order Ambisonic decoders in memory. The time alignment, radius scaling, gain conventions, interpolation, near-field response and decoder design are Merula processing choices. These derived responses differ from the original measurement. Subject H7 is a general starting point. Individual fit, listening preferences and localization require separate evaluation.
