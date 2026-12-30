/** Deterministic blind ear-model selection wizard. */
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
const keyOf = candidate => String(candidate?.id ?? candidate?.digest ?? candidate?.name ?? 'candidate');
const publicCandidate = candidate => ({id: keyOf(candidate), label: candidate?.label ?? candidate?.name ?? keyOf(candidate)});

export function sanitizeCandidate(candidate) {
  return publicCandidate(candidate);
}

export class EarSelection {
  constructor({candidates = [], current = null, seed = 0x4D455255, rounds = 8} = {}) {
    this.seed = Number(seed) >>> 0;
    this.random = mulberry32(this.seed);
    this.candidates = candidates.map(clone);
    this.current = current ? clone(current) : null;
    this.roundLimit = Math.max(6, Math.min(8, Number(rounds) || 8));
    this.rounds = [];
    this.answers = [];
    this.startedAt = null;
    this.finishedAt = null;
    this.phase = 'idle';
    this.winner = null;
  }
  start(now = Date.now()) {
    this.startedAt = now;
    this.finishedAt = null;
    this.rounds = [];
    this.answers = [];
    this.phase = 'localization';
    this.winner = null;
    return this.nextRound();
  }
  comparableCandidates(pool = this.candidates) {
    return pool.filter(candidate => candidate && candidate.available !== false).slice().sort((a, b) => keyOf(a).localeCompare(keyOf(b)));
  }
  nextRound() {
    if (this.phase === 'idle') this.start();
    if (this.rounds.length >= this.roundLimit || this.phase === 'complete') return null;
    const index = this.rounds.length;
    const localizationRounds = Math.min(5, Math.max(3, this.roundLimit - 3));
    let phase = index < localizationRounds ? 'localization' : index === localizationRounds ? 'timbre' : 'holdout';
    if (index >= localizationRounds + 1) phase = 'holdout';
    const pool = this.comparableCandidates();
    if (!pool.length) return null;
    const shuffled = pool.map((candidate, order) => ({candidate, order: order + this.random()})).sort((a, b) => a.order - b.order).map(item => item.candidate);
    const options = phase === 'holdout' && this.current ? [this.current, ...shuffled.filter(candidate => keyOf(candidate) !== keyOf(this.current)).slice(0, 1)] : shuffled.slice(0, Math.min(2, shuffled.length));
    const round = {index, phase, options: options.map(publicCandidate), startedAt: Date.now()};
    this.rounds.push(round);
    return clone(round);
  }
  answer(choice, {score = 1, at = Date.now()} = {}) {
    const round = this.rounds.at(-1);
    if (!round || this.phase === 'complete') throw new Error('No active round');
    const selected = typeof choice === 'number' ? round.options[choice] : publicCandidate(choice);
    if (!selected) throw new RangeError('Unknown selection');
    const answer = {round: round.index, phase: round.phase, selected: keyOf(selected), score: Number.isFinite(score) ? Math.max(0, Math.min(1, score)) : 0, at};
    this.answers.push(answer);
    if (this.rounds.length >= this.roundLimit) {
      this.finishedAt = at;
      this.phase = 'complete';
      this.winner = this.#chooseWinner();
      return {done: true, winner: clone(this.winner), answer: clone(answer)};
    }
    this.phase = round.phase === 'localization' && this.rounds.length >= Math.min(5, Math.max(3, this.roundLimit - 3)) ? 'timbre' : round.phase;
    return {done: false, round: this.nextRound(), answer: clone(answer)};
  }
  #chooseWinner() {
    const totals = new Map();
    for (const answer of this.answers) totals.set(answer.selected, (totals.get(answer.selected) ?? 0) + answer.score);
    if (this.current) totals.set(keyOf(this.current), (totals.get(keyOf(this.current)) ?? 0) * 0.98);
    const winner = [...totals.entries()].sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0]))[0]?.[0];
    return this.candidates.find(candidate => keyOf(candidate) === winner) ?? this.current ?? this.candidates[0] ?? null;
  }
  toTelemetrySummary() {
    const byPhase = {};
    for (const answer of this.answers) byPhase[answer.phase] = (byPhase[answer.phase] ?? 0) + 1;
    return {seed: this.seed, rounds: this.answers.length, completed: this.phase === 'complete', phases: byPhase, winner: this.winner ? keyOf(this.winner) : null};
  }
}

export function createEarSelection(options) { return new EarSelection(options); }
export default EarSelection;
