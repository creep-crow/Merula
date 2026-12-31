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
const PRIOR_VARIANCE = 2.0;
const MIN_VARIANCE = 0.05;
const TIMBRE_WEIGHT = 1.25;
const MIN_RUNNER_UP_MARGIN = 0.25;
const MIN_RUNNER_UP_PROB = 0.58;
const MIN_CONTROL_MARGIN = 0.35;
const MIN_CONTROL_PROB = 0.60;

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
const DIRECTION_BY_REGION = new Map(EAR_DIRECTION_OPTIONS.map(option => [option.value, option]));

const clamp = (value, min, max) => Math.max(min, Math.min(max, value));
const sigmoid = x => 1 / (1 + Math.exp(-clamp(x, -30, 30)));

function normalCdf(z) {
  const x = clamp(z, -8, 8) / Math.SQRT2;
  const sign = x < 0 ? -1 : 1;
  const ax = Math.abs(x);
  const t = 1 / (1 + 0.3275911 * ax);
  const poly = (((((1.061405429 * t - 1.453152027) * t) + 1.421413741) * t - 0.284496736) * t + 0.254829592) * t;
  const erf = sign * (1 - poly * Math.exp(-ax * ax));
  return 0.5 * (1 + erf);
}

function directionToUnitVector(azimuthDeg, elevationDeg) {
  const az = (azimuthDeg * Math.PI) / 180;
  const el = (elevationDeg * Math.PI) / 180;
  const cosEl = Math.cos(el);
  return [cosEl * Math.cos(az), cosEl * Math.sin(az), Math.sin(el)];
}

function resolveDirectionCoords(direction) {
  if (!direction) return null;
  const preset = direction.region ? DIRECTION_BY_REGION.get(direction.region) : null;
  const azimuthDeg = Number.isFinite(Number(direction.azimuthDeg))
    ? Number(direction.azimuthDeg)
    : preset?.azimuthDeg;
  const elevationDeg = Number.isFinite(Number(direction.elevationDeg))
    ? Number(direction.elevationDeg)
    : preset?.elevationDeg;
  if (!Number.isFinite(azimuthDeg) || !Number.isFinite(elevationDeg)) return null;
  return {azimuthDeg, elevationDeg};
}

export function scoreDirectionAccuracy(perceived, target) {
  if (!perceived || !target) return null;
  const perceivedCoords = resolveDirectionCoords(perceived);
  const targetCoords = resolveDirectionCoords(target);
  if (!perceivedCoords || !targetCoords) {
    if (perceived.region && target.region) {
      const exact = perceived.region === target.region;
      return {accuracy: exact ? 1 : 0, angularErrorDeg: exact ? 0 : 180, frontBackError: false, elevationErrorDeg: 0};
    }
    return null;
  }
  const uP = directionToUnitVector(perceivedCoords.azimuthDeg, perceivedCoords.elevationDeg);
  const uT = directionToUnitVector(targetCoords.azimuthDeg, targetCoords.elevationDeg);
  const dot = clamp(uP[0] * uT[0] + uP[1] * uT[1] + uP[2] * uT[2], -1, 1);
  const exactCoords = perceivedCoords.azimuthDeg === targetCoords.azimuthDeg && perceivedCoords.elevationDeg === targetCoords.elevationDeg;
  const angularErrorDeg = exactCoords ? 0 : (Math.acos(dot) * 180) / Math.PI;
  const frontBackError = (uT[0] > 0.15 && uP[0] < -0.15) || (uT[0] < -0.15 && uP[0] > 0.15);
  const elevationErrorDeg = Math.abs(perceivedCoords.elevationDeg - targetCoords.elevationDeg);
  const elevationSignFlip = targetCoords.elevationDeg * perceivedCoords.elevationDeg < 0;
  const base = Math.max(0, 1 - angularErrorDeg / 180);
  const frontBackPenalty = frontBackError ? 0.35 : 0;
  const elevationPenalty = Math.min(0.45, (elevationErrorDeg / 90) * 0.45) + (elevationSignFlip ? 0.15 : 0);
  const accuracy = clamp(base - frontBackPenalty - elevationPenalty, 0, 1);
  return {accuracy, angularErrorDeg, frontBackError, elevationErrorDeg};
}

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
    this.observedLocalizationScore = 0;
    this.observedTimbreScore = 0;
    this.localizationPosterior = new Map();
    this.timbrePosterior = new Map();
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
  #initPosteriors() {
    this.localizationPosterior = new Map();
    this.timbrePosterior = new Map();
    this.localizationScores = new Map();
    this.timbreScores = new Map();
    this.observedLocalizationScore = 0;
    this.observedTimbreScore = 0;
    const init = candidate => {
      if (!candidate) return;
      const id = candidateKey(candidate);
      if (!this.localizationPosterior.has(id)) this.localizationPosterior.set(id, {mean: 0, variance: PRIOR_VARIANCE, observations: 0});
      if (!this.timbrePosterior.has(id)) this.timbrePosterior.set(id, {mean: 0, variance: PRIOR_VARIANCE, observations: 0});
    };
    for (const candidate of this.comparableCandidates()) init(candidate);
    init(this.current);
  }
  #posteriorState(map, clusterId) {
    let state = map.get(clusterId);
    if (!state) {
      state = {mean: 0, variance: PRIOR_VARIANCE, observations: 0};
      map.set(clusterId, state);
    }
    return state;
  }
  #combinedPosterior(clusterId) {
    const loc = this.#posteriorState(this.localizationPosterior, clusterId);
    const tim = this.#posteriorState(this.timbrePosterior, clusterId);
    return {
      mean: loc.mean + TIMBRE_WEIGHT * tim.mean,
      variance: loc.variance + (TIMBRE_WEIGHT * TIMBRE_WEIGHT) * tim.variance,
      observations: loc.observations + tim.observations,
    };
  }
  #updateBradleyTerry(map, scoreMap, selectedId, otherId, outcome, weight) {
    if (!selectedId || !otherId || selectedId === otherId) return;
    const w = clamp(Number(weight) || 0, 0, 1);
    if (w <= 0) return;
    const y = clamp(Number(outcome), 0, 1);
    const a = this.#posteriorState(map, selectedId);
    const b = this.#posteriorState(map, otherId);
    const p = sigmoid(a.mean - b.mean);
    const g = w * (y - p);
    const h = w * p * (1 - p);
    const denom = 1 + h * (a.variance + b.variance);
    a.mean += (a.variance * g) / denom;
    b.mean -= (b.variance * g) / denom;
    a.variance = Math.max(MIN_VARIANCE, a.variance * (1 - (a.variance * h) / denom));
    b.variance = Math.max(MIN_VARIANCE, b.variance * (1 - (b.variance * h) / denom));
    a.observations += 1;
    b.observations += 1;
    scoreMap.set(selectedId, a.mean);
    scoreMap.set(otherId, b.mean);
  }
  #expectedInfoGain(aState, bState) {
    const vPair = aState.variance + bState.variance;
    const kappa = 1 / Math.sqrt(1 + (Math.PI / 8) * vPair);
    const pPred = sigmoid(kappa * (aState.mean - bState.mean));
    return 0.5 * Math.log(1 + pPred * (1 - pPred) * vPair);
  }
  #selectInformativePair(pool, phase) {
    if (pool.length <= 1) return pool.slice();
    const ranked = pool
      .map(candidate => {
        const id = candidateKey(candidate);
        const combined = this.#combinedPosterior(id);
        const loc = this.#posteriorState(this.localizationPosterior, id);
        return {candidate, id, combined, loc, tieBreak: this.random()};
      })
      .sort((a, b) => b.combined.mean - a.combined.mean || a.tieBreak - b.tieBreak);

    if (phase === 'timbre') {
      const finalists = ranked.slice(0, Math.min(2, ranked.length)).map(item => item.candidate);
      return this.random() < 0.5 ? finalists : finalists.slice().reverse();
    }

    const maxUcb = Math.max(...ranked.map(item => item.combined.mean + Math.sqrt(item.combined.variance)));
    let bestPair = [ranked[0].candidate, ranked[1].candidate];
    let bestAcquisition = -Infinity;
    for (let i = 0; i < ranked.length; i += 1) {
      for (let j = i + 1; j < ranked.length; j += 1) {
        const a = ranked[i];
        const b = ranked[j];
        const eig = this.#expectedInfoGain(a.loc, b.loc);
        const aUcb = a.combined.mean + Math.sqrt(a.combined.variance);
        const bUcb = b.combined.mean + Math.sqrt(b.combined.variance);
        const topRelevance = Math.exp(((aUcb + bUcb) * 0.5 - maxUcb) * 1.25);
        const unplayedBoost = (a.loc.observations === 0 && b.loc.observations === 0) ? 1.5
          : (a.loc.observations === 0 || b.loc.observations === 0) ? 1.15 : 1.0;
        const acquisition = eig * topRelevance * unplayedBoost + this.random() * 1e-6;
        if (acquisition > bestAcquisition) {
          bestAcquisition = acquisition;
          bestPair = [a.candidate, b.candidate];
        }
      }
    }
    return this.random() < 0.5 ? bestPair : bestPair.slice().reverse();
  }
  #selectHoldoutLeader(pool, control) {
    const controlId = control ? candidateKey(control) : null;
    const eligible = controlId ? pool.filter(item => candidateKey(item) !== controlId) : pool.slice();
    const candidates = eligible.length ? eligible : pool.slice();
    return candidates
      .map(candidate => {
        const id = candidateKey(candidate);
        const combined = this.#combinedPosterior(id);
        return {candidate, id, score: combined.mean};
      })
      .sort((a, b) => b.score - a.score || a.id.localeCompare(b.id));
  }
  start(now = Date.now()) {
    this.startedAt = now;
    this.finishedAt = null;
    this.rounds = [];
    this.answers = [];
    this.phase = 'localization';
    this.winner = null;
    this.decision = null;
    this.#initPosteriors();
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
    const control = this.current;
    let pair;
    let swapped = false;
    if (phase === 'holdout') {
      if (!this.holdoutPair) {
        const ranked = this.#selectHoldoutLeader(pool, control);
        const leader = ranked[0]?.candidate ?? pool[0];
        this.holdoutPair = control
          ? [leader, control]
          : [leader, ranked[1]?.candidate ?? leader];
      }
      const holdoutIndex = index - SCHEDULES[this.roundLimit] - 1;
      swapped = holdoutIndex % 2 === 1;
      pair = swapped ? this.holdoutPair.slice().reverse() : this.holdoutPair.slice();
    } else {
      pair = this.#selectInformativePair(pool, phase);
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
      ...(phase === 'holdout' ? {swapped} : {}),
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
    const other = round.options[index === 0 ? 1 : 0] ?? selected;
    const value = Number.isFinite(Number(score)) ? clamp(Number(score), 0, 1) : 0;
    const answer = {round: round.index, phase: round.phase, selectedClusterId: selected.clusterId, selected: selected.clusterId, score: value, at};
    const perceived = directionAnswer(perceivedDirection);
    let directionScore = null;
    if (perceived) {
      answer.perceivedDirection = perceived;
      if (round.phase === 'localization' && round._target) {
        directionScore = scoreDirectionAccuracy(perceived, round._target);
        if (directionScore) {
          answer.localizationAccuracy = directionScore.accuracy;
          answer.angularErrorDeg = directionScore.angularErrorDeg;
          answer.frontBackError = directionScore.frontBackError;
          answer.elevationErrorDeg = directionScore.elevationErrorDeg;
        }
      }
    }
    this.answers.push(answer);
    if (round.phase === 'localization') {
      const outcome = directionScore ? directionScore.accuracy : 1;
      this.observedLocalizationScore += value * outcome;
      this.#updateBradleyTerry(this.localizationPosterior, this.localizationScores, selected.clusterId, other.clusterId, outcome, value);
    }
    if (round.phase === 'timbre') {
      this.observedTimbreScore += value;
      this.#updateBradleyTerry(this.timbrePosterior, this.timbreScores, selected.clusterId, other.clusterId, 1, value);
    }
    if (round.phase === 'holdout') this.holdoutAnswers.push(selected.clusterId);
    if (this.rounds.length >= this.roundLimit) {
      this.finishedAt = at;
      this.phase = 'complete';
      this.#decide();
      return {done: true, winner: clone(this.winner), decision: this.decision, answer: clone(answer)};
    }
    return {done: false, round: this.nextRound(), answer: clone(answer)};
  }
  #score(clusterId) { return this.#combinedPosterior(clusterId).mean; }
  #credibleWinProbability(aId, bId) {
    const a = this.#combinedPosterior(aId);
    const b = this.#combinedPosterior(bId);
    const std = Math.sqrt(Math.max(1e-9, a.variance + b.variance));
    return normalCdf((a.mean - b.mean) / std);
  }
  #decide() {
    const ids = new Set([
      ...this.localizationPosterior.keys(),
      ...this.timbrePosterior.keys(),
      ...this.localizationScores.keys(),
      ...this.timbreScores.keys(),
    ]);
    if (this.current) ids.add(candidateKey(this.current));
    const ranked = [...ids]
      .map(clusterId => {
        const combined = this.#combinedPosterior(clusterId);
        return {clusterId, score: combined.mean, variance: combined.variance};
      })
      .sort((a, b) => b.score - a.score || a.clusterId.localeCompare(b.clusterId));
    const top = ranked[0];
    const second = ranked[1];
    const margin = top && second ? top.score - second.score : top?.score ?? 0;
    const controlId = this.current ? candidateKey(this.current) : null;
    const holdoutConsistent = this.holdoutAnswers.length === 0 || (top && this.holdoutAnswers.every(id => id === top.clusterId));
    const tied = Boolean(top && second && Math.abs(margin) < 1e-9);
    const runnerUpProb = top && second ? this.#credibleWinProbability(top.clusterId, second.clusterId) : 1;
    const controlScore = controlId ? this.#score(controlId) : 0;
    const controlMargin = top && controlId ? top.score - controlScore : top?.score ?? 0;
    const controlProb = top && controlId && top.clusterId !== controlId ? this.#credibleWinProbability(top.clusterId, controlId) : 1;
    if (
      !top
      || tied
      || !holdoutConsistent
      || top.score <= 0
      || margin < MIN_RUNNER_UP_MARGIN
      || runnerUpProb < MIN_RUNNER_UP_PROB
      || (controlId && (top.clusterId === controlId || controlMargin < MIN_CONTROL_MARGIN || controlProb < MIN_CONTROL_PROB))
    ) {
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
      localizationScore: this.observedLocalizationScore,
      timbreScore: this.observedTimbreScore,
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
      localizationScore: this.observedLocalizationScore,
      timbreScore: this.observedTimbreScore,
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
