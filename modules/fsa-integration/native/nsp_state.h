// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
#ifndef FSA_NSP_STATE_H
#define FSA_NSP_STATE_H
enum { NSP_RUNNING=0, NSP_STOPPED=10, NSP_BUSY=11, NSP_PREFLIGHT=12, NSP_UNKNOWN=20 };
typedef enum {
    NSP_SPATIAL_FMT_NONE=0,
    NSP_SPATIAL_FMT_WINDOWS_SONIC,
    NSP_SPATIAL_FMT_ATMOS_HEADPHONES,
    NSP_SPATIAL_FMT_ATMOS_SPEAKERS,
    NSP_SPATIAL_FMT_ATMOS_HT,
    NSP_SPATIAL_FMT_DTS_HEADPHONES,
    NSP_SPATIAL_FMT_DTS_ULTRA,
    NSP_SPATIAL_FMT_DTS_HT
} NSP_SpatialFormat;
/* Sonic alone never means Merula. An unknown observation keeps control locked. */
static inline int nsp_verified(int observation,int sonic,int fault) {
    return observation==NSP_RUNNING && sonic && !fault;
}
static inline int nsp_blocks_rules(int observation) {return observation!=NSP_STOPPED;}
#endif
