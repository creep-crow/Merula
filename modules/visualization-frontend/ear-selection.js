/** Deterministic, privacy-safe blind ear-model selection protocol. */
export function mulberry32(seed = 0) {
  let state = Number(seed) >>> 0;
  return () => {
    state = (state + 0x6D2B79F5) >>> 0;
    let value = Math.imul(state ^ state >>> 15, 1 | state);
    value ^= value + Math.imul(value ^ value >>> 7, 61 | value);
    return ((value ^ value >>> 14) >>> 0) / 4294967296;
  };
}

const clone = value => value == null ? value : structuredClone(value);
const SAFE_CLUSTER_ID = /^[A-Za-z0-9][A-Za-z0-9_-]{0,63}$/;
const PATH_LIKE = /[\\/:]|\.sofa(?:$|[?#])/i;
const SCHEDULES = Object.freeze({6: 3, 7: 4, 8: 5});

// Keep the perceived-direction choices aligned with the hidden localization
// targets. The previous five-item list omitted the cardinal and lower
// directions, which made the answer control unable to describe common
// front/back/side/up/down perceptions.
export const EAR_DIRECTION_OPTIONS = Object.freeze([
  Object.freeze({value: 'front-left', azimuthDeg: -35, elevationDeg: 0, distanceM: 1.8, key: 'front-left'}),
  Object.freeze({value: 'front', azimuthDeg: 0, elevationDeg: 0, distanceM: 1.8, key: 'front'}),
  Object.freeze({value: 'front-right', azimuthDeg: 35, elevationDeg: 0, distanceM: 1.8, key: 'front-right'}),
  Object.freeze({value: 'left', azimuthDeg: -90, elevationDeg: 0, distanceM: 2.0, key: 'left'}),
  Object.freeze({value: 'right', azimuthDeg: 90, elevationDeg: 0, distanceM: 2.0, key: 'right'}),
  Object.freeze({value: 'back-left', azimuthDeg: -145, elevationDeg: 0, distanceM: 2.4, key: 'back-left'}),
  Object.freeze({value: 'back', azimuthDeg: 180, elevationDeg: 0, distanceM: 2.4, key: 'back'}),
  Object.freeze({value: 'back-right', azimuthDeg: 145, elevationDeg: 0, distanceM: 2.4, key: 'back-right'}),
  Object.freeze({value: 'elevated-front', azimuthDeg: 0, elevationDeg: 35, distanceM: 1.8, key: 'elevated-front'}),
  Object.freeze({value: 'elevated-back', azimuthDeg: 180, elevationDeg: 35, distanceM: 2.4, key: 'elevated-back'}),
  Object.freeze({value: 'below', azimuthDeg: 0, elevationDeg: -35, distanceM: 1.8, key: 'below'}),
]);
const REGIONS = Object.freeze(EAR_DIRECTION_OPTIONS.map(option => option.value));

function safeClusterId(value) {
  const text = String(value ?? '');
  return text && SAFE_CLUSTER_ID.test(text) && !PATH_LIKE.test(text) ? text : null;
}

function allocateClusterId(candidate, index, used) {
  const explicit = safeClusterId(candidate?.clusterId);
  if (explicit && !used.has(explicit)) { used.add(explicit); return explicit; }
  let next = index;
  while (used.has(`cluster-${next}`)) next += 1;
  const generated = `cluster-${next}`;
  used.add(generated);
  return generated;
}

/** Normalize a candidate while retaining its private path only in local state. */
export function normalizeCandidate(candidate, index = 0, used = new Set()) {
  const value = clone(candidate) ?? {};
  const clusterId = allocateClusterId(value, index, used);
  return {...value, clusterId, id: clusterId, sofaPath: value.sofaPath ?? value.path ?? null};
}

export function candidateKey(candidate) {
  return safeClusterId(candidate?.clusterId) ?? 'cluster-0';
}

const candidateLabel = candidate => String(candidate?.label ?? candidate?.name ?? candidateKey(candidate));
const publicCandidate = (candidate, slot = null) => ({clusterId: candidateKey(candidate), id: candidateKey(candidate), label: candidateLabel(candidate), ...(slot ? {slot} : {})});

export function sanitizeCandidate(candidate, index = 0) {
  return publicCandidate(normalizeCandidate(candidate, index, new Set()));
}

function normalizeOptions(candidatesOrOptions, options) {
  return Array.isArray(candidatesOrOptions) ? {candidates: candidatesOrOptions, ...(options ?? {})} : (candidatesOrOptions && typeof candidatesOrOptions === 'object' ? candidatesOrOptions : {});
}

function directionAnswer(value) {
  if (typeof value === 'string' && value) return {region: value};
  if (!value || typeof value !== 'object') return null;
  return {
    region: String(value.region ?? ''),
    ...(Number.isFinite(Number(value.azimuthDeg)) ? {azimuthDeg: Number(value.azimuthDeg)} : {}),
    ...(Number.isFinite(Number(value.elevationDeg)) ? {elevationDeg: Number(value.elevationDeg)} : {}),
  };
}

export class EarSelection {
  constructor(candidatesOrOptions = {}, options = {}) {
    const config = normalizeOptions(candidatesOrOptions, options);
    this.seed = Number(config.seed ?? 0x4D455255) >>> 0;
    this.random = mulberry32(this.seed);
    const used = new Set();
    const rawCandidates = Array.isArray(config.candidates) ? config.candidates : [];
    this.candidates = rawCandidates.map((candidate, index) => normalizeCandidate(candidate, index, used));
    const currentIndex = rawCandidates.indexOf(config.current);
    this.current = config.current ? (currentIndex >= 0 ? clone(this.candidates[currentIndex]) : normalizeCandidate(config.current, this.candidates.length, used)) : null;
    this.roundLimit = [6, 7, 8].includes(Number(config.rounds)) ? Number(config.rounds) : 7;
    this.rounds = [];
    this.answers = [];
    this.startedAt = null;
    this.finishedAt = null;
    this.phase = 'idle';
    this.winner = null;
    this.decision = null;
    this.initialBaseline = clone(config.baseline ?? this.current);
    this.localizationScores = new Map();
    this.timbreScores = new Map();
    this.holdoutAnswers = [];
    this.holdoutPair = null;
  }
  comparableCandidates() { return this.candidates.filter(candidate => candidate && candidate.available !== false).slice().sort((a, b) => candidateKey(a).localeCompare(candidateKey(b))); }
  #roundPhase(index) { const localizationRounds = SCHEDULES[this.roundLimit]; return index < localizationRounds ? 'localization' : index === localizationRounds ? 'timbre' : 'holdout'; }
  #direction(index) {
    const region = REGIONS[(index + Math.floor(this.random() * REGIONS.length)) % REGIONS.length];
    const option = EAR_DIRECTION_OPTIONS.find(item => item.value === region);
    return {azimuthDeg: option.azimuthDeg, elevationDeg: option.elevationDeg, distanceM: option.distanceM, region};
  }
  start(now = Date.now()) {
    this.startedAt = now;
    this.finishedAt = null;
    this.rounds = [];
    this.answers = [];
    this.phase = 'localization';
    this.winner = null;
    this.decision = null;
    this.localizationScores = new Map();
    this.timbreScores = new Map();
    this.holdoutAnswers = [];
    this.holdoutPair = null;
    return this.nextRound();
  }
  nextRound() {
    if (this.phase === 'idle') this.start();
    if (this.rounds.length >= this.roundLimit || this.phase === 'complete' || this.phase === 'cancelled') return null;
    const index = this.rounds.length;
    const phase = this.#roundPhase(index);
    const pool = this.comparableCandidates();
    if (!pool.length) return null;
    const order = pool.map(candidate => ({candidate, order: this.random()})).sort((a, b) => a.order - b.order).map(item => item.candidate);
    const control = this.current;
    let pair;
    if (phase === 'holdout') {
      if (!this.holdoutPair) {
        const candidate = control ? (order.find(item => candidateKey(item) !== candidateKey(control)) ?? order[0]) : order[0];
        this.holdoutPair = control ? [candidate, control] : order.slice(0, 2);
        if (this.holdoutPair.length < 2) this.holdoutPair = [this.holdoutPair[0], this.holdoutPair[0]];
      }
      pair = (index - SCHEDULES[this.roundLimit]) % 2 === 1 ? this.holdoutPair.slice().reverse() : this.holdoutPair.slice();
    } else {
      pair = order.slice(0, Math.min(2, order.length));
      if (pair.length === 1 && control && candidateKey(pair[0]) !== candidateKey(control)) pair.push(control);
    }
    if (pair.length < 2) pair = [pair[0], pair[0]];
    const round = {
      index,
      phase,
      options: pair.map((candidate, slot) => publicCandidate(candidate, slot === 0 ? 'A' : 'B')),
      slotOrder: pair.map(candidateKey),
      startedAt: Date.now(),
      ...(phase === 'localization' ? {target: null, targetHidden: true, region: null} : {}),
      ...(phase === 'holdout' ? {swapped: (index - SCHEDULES[this.roundLimit]) % 2 === 1} : {}),
    };
    if (phase === 'localization') Object.defineProperty(round, '_target', {value: this.#direction(index), enumerable: false, writable: true});
    this.rounds.push(round);
    this.phase = phase;
    return clone(round);
  }
  answer(choice, {score = 1, at = Date.now(), perceivedDirection = null} = {}) {
    const round = this.rounds.at(-1);
    if (!round || this.phase === 'complete' || this.phase === 'cancelled') throw new Error('No active round');
    const index = typeof choice === 'object' && choice !== null ? round.options.findIndex(option => candidateKey(option) === candidateKey(choice)) : typeof choice === 'string' ? (choice.toUpperCase() === 'B' ? 1 : 0) : Number(choice);
    const selected = round.options[index];
    if (!selected) throw new RangeError('Unknown selection');
    const value = Number.isFinite(Number(score)) ? Math.max(0, Math.min(1, Number(score))) : 0;
    const answer = {round: round.index, phase: round.phase, selectedClusterId: selected.clusterId, selected: selected.clusterId, score: value, at};
    const perceived = directionAnswer(perceivedDirection);
    if (perceived) answer.perceivedDirection = perceived;
    this.answers.push(answer);
    if (round.phase === 'localization') this.localizationScores.set(selected.clusterId, (this.localizationScores.get(selected.clusterId) ?? 0) + value);
    if (round.phase === 'timbre') this.timbreScores.set(selected.clusterId, (this.timbreScores.get(selected.clusterId) ?? 0) + value);
    if (round.phase === 'holdout') this.holdoutAnswers.push(selected.clusterId);
    if (this.rounds.length >= this.roundLimit) {
      this.finishedAt = at;
      this.phase = 'complete';
      this.#decide();
      return {done: true, winner: clone(this.winner), decision: this.decision, answer: clone(answer)};
    }
    return {done: false, round: this.nextRound(), answer: clone(answer)};
  }
  #score(clusterId) { return (this.localizationScores.get(clusterId) ?? 0) + (this.timbreScores.get(clusterId) ?? 0) * 1.25; }
  #decide() {
    const ids = new Set([...this.localizationScores.keys(), ...this.timbreScores.keys()]);
    if (this.current) ids.add(candidateKey(this.current));
    const ranked = [...ids].map(clusterId => ({clusterId, score: this.#score(clusterId)})).sort((a, b) => b.score - a.score || a.clusterId.localeCompare(b.clusterId));
    const top = ranked[0];
    const second = ranked[1];
    const margin = top && second ? top.score - second.score : top?.score ?? 0;
    const controlId = this.current ? candidateKey(this.current) : null;
    const holdoutConsistent = this.holdoutAnswers.length === 0 || (top && this.holdoutAnswers.every(id => id === top.clusterId));
    const tied = Boolean(top && second && Math.abs(margin) < 1e-9);
    if (!top || tied || !holdoutConsistent || margin < 0.5 || (controlId && top.clusterId === controlId)) {
      this.decision = 'keep-current';
      this.winner = this.current ? clone(this.current) : null;
      return;
    }
    this.decision = 'select-candidate';
    this.winner = this.candidates.find(candidate => candidateKey(candidate) === top.clusterId) ?? null;
  }
  reveal() {
    if (this.phase !== 'complete') return null;
    return {
      rounds: this.rounds.map(round => ({index: round.index, phase: round.phase, options: clone(round.options), target: round._target ? clone(round._target) : null, answer: clone(this.answers.find(item => item.round === round.index) ?? null)})),
      localizationScores: Object.fromEntries(this.localizationScores),
      timbreScores: Object.fromEntries(this.timbreScores),
      holdoutConsistent: this.holdoutAnswers.length === 0 || this.holdoutAnswers.every(id => id === candidateKey(this.winner)),
      decision: this.decision,
      winnerClusterId: this.decision === 'select-candidate' ? candidateKey(this.winner) : 'control',
    };
  }
  summary() { const telemetry = this.telemetrySummary(); return {...telemetry, rounds: telemetry.roundCount, localizationScores: Object.fromEntries(this.localizationScores), timbreScores: Object.fromEntries(this.timbreScores)}; }
  telemetrySummary(auditionMode = 'wav') {
    const holdoutConsistent = this.holdoutAnswers.length === 0 || (this.winner && this.holdoutAnswers.every(id => id === candidateKey(this.winner)));
    return {
      sessionId: `ear-${this.seed.toString(16)}`,
      mode: 'blind-ear-selection',
      roundCount: this.answers.length,
      rounds: this.answers.map(item => ({round: item.round, phase: item.phase, selectedClusterId: safeClusterId(item.selectedClusterId) ?? 'cluster-0', score: item.score})),
      localizationScore: [...this.localizationScores.values()].reduce((sum, value) => sum + value, 0),
      timbreScore: [...this.timbreScores.values()].reduce((sum, value) => sum + value, 0),
      holdoutConsistent: Boolean(holdoutConsistent),
      decision: this.decision ?? (this.phase === 'cancelled' ? 'cancelled' : 'keep-current'),
      winnerClusterId: this.decision === 'select-candidate' ? candidateKey(this.winner) : this.decision === 'cancelled' ? null : 'control',
      auditionMode,
      candidateCount: this.candidates.length,
      completedAt: this.finishedAt ?? null,
    };
  }
  toTelemetrySummary() { const telemetry = this.telemetrySummary(); return {...telemetry, rounds: telemetry.roundCount}; }
  cancel() { this.phase = 'cancelled'; this.decision = 'cancelled'; this.winner = null; return clone(this.initialBaseline); }
}

export function createEarSelection(options) { return new EarSelection(options); }
export default EarSelection;
