// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
// Renderer layout labels and the corresponding telemetry IDs share one map.
export const outputAliases = Object.freeze({
  L: 'FL', R: 'FR', C: 'C', LFE: 'LFE', Ls: 'SL', Rs: 'SR', Lrs: 'BL', Rrs: 'BR',
  Lw: 'FWL', Rw: 'FWR', Ltf: 'TFL', Rtf: 'TFR', Ltm: 'TML', Rtm: 'TMR', Ltr: 'TBL', Rtr: 'TBR',
});
const displayNames = new Map(Object.entries(outputAliases).map(([label, id]) => [id, label]));

export function channelDisplayName(id) {
  return displayNames.get(id) ?? id;
}
