// Detect a measured depth arrangement, never an inferred projectile or sound path.
export const MAX_STREAKS = 512;
const MIN_RATIO_FRAC = 0.55 / 1.55;
const MAX_RATIO_FRAC = 1.8 / 2.8;
const radius = p => Math.sqrt(p[0] * p[0] + p[1] * p[1] + p[2] * p[2]);
const key = o => `${o.objectKey.sessionId}:${o.objectKey.streamEpoch}:${o.objectKey.slot}:${o.objectKey.generation}`;
const empty = () => ({ valid: false, kind: null, anchors: [], span: 0, frames: 0, sourceTimeUs: null });

function lowerBound(objects, lo, hi, targetZ) {
  while (lo < hi) {
    const mid = (lo + hi) >>> 1;
    if (objects[mid].p[2] < targetZ) lo = mid + 1;
    else hi = mid;
  }
  return lo;
}

function upperBound(objects, lo, hi, targetZ) {
  while (lo < hi) {
    const mid = (lo + hi) >>> 1;
    if (objects[mid].p[2] <= targetZ) lo = mid + 1;
    else hi = mid;
  }
  return lo;
}

function isHigherPriority(a, b) {
  if (a.isPrior !== b.isPrior) return a.isPrior > b.isPrior;
  if (a.score !== b.score) return a.score > b.score;
  if (a.frames !== b.frames) return a.frames > b.frames;
  if (a.aKey !== b.aKey) return a.aKey < b.aKey;
  if (a.bKey !== b.bKey) return a.bKey < b.bKey;
  return a.cKey < b.cKey;
}

function heapPush(heap, entry) {
  let idx = heap.length;
  heap.push(entry);
  while (idx > 0) {
    const parent = (idx - 1) >>> 1;
    if (isHigherPriority(heap[parent], entry)) {
      heap[idx] = heap[parent];
      idx = parent;
    } else break;
  }
  heap[idx] = entry;
}

function heapReplaceRoot(heap, entry) {
  const len = heap.length;
  let idx = 0;
  while (true) {
    const left = (idx << 1) + 1;
    if (left >= len) break;
    const right = left + 1;
    const worseChild = right < len && isHigherPriority(heap[left], heap[right]) ? right : left;
    if (isHigherPriority(entry, heap[worseChild])) {
      heap[idx] = heap[worseChild];
      idx = worseChild;
    } else break;
  }
  heap[idx] = entry;
}

export class SpatialPattern {
  constructor(options = {}) {
    const limit = typeof options === 'number' ? options : options?.maxStreaks;
    this.maxStreaks = Number.isInteger(limit) && limit >= 0 ? limit : MAX_STREAKS;
    this.reset();
  }

  reset() {
    this.previous = null;
    this.streaks = new Map();
    this.result = empty();
  }

  ingest(snapshot) {
    const tap = snapshot.taps?.['decoded-input'];
    const scope = `${snapshot.routeId}:${snapshot.sessionId}:${snapshot.streamEpoch}:${snapshot.meterRevision}`;
    const previous = this.previous;
    const continuous = Boolean(
      previous
      && previous.scope === scope
      && snapshot.sourceTimeUs > previous.time
      && snapshot.sourceTimeUs - previous.time <= 250000
      && previous.end === snapshot.sourceSequenceRange.start,
    );
    if (!continuous) this.streaks.clear();
    this.previous = { scope, time: snapshot.sourceTimeUs, end: snapshot.sourceSequenceRange.endExclusive };
    if (!tap || tap.quality !== 'live' || !tap.snapshotComplete) {
      this.streaks.clear();
      return this.result = empty();
    }

    const positioned = [];
    const radii = [];
    for (let idx = 0; idx < tap.objects.length; idx++) {
      const o = tap.objects[idx];
      const p = o.spatial?.position;
      if (o.kind !== 'dynamic' || !o.spatial?.positionValid || !p || p.length < 3) continue;
      const x = p[0], y = p[1], z = p[2];
      if (!Number.isFinite(x) || !Number.isFinite(y) || !Number.isFinite(z)) continue;
      if (p.length > 3 && !p.every(Number.isFinite)) continue;
      const r = radius(p);
      positioned.push({ o, p, r });
      if (r > 1e-5) radii.push(r);
    }
    radii.sort((a, b) => a - b);
    const scale = radii[Math.floor(radii.length / 2)] || 0;
    if (!scale) return this.result = empty();

    const minRadius = scale * 0.017;
    const corridorLimit = scale * 0.17;
    const objects = [];
    for (let idx = 0; idx < positioned.length; idx++) {
      const { o, p, r } = positioned[idx];
      const db = o.meter.rmsDbfs;
      if (db !== null && db > -52 && r > minRadius && Math.abs(p[0]) < corridorLimit && Math.abs(p[1]) < corridorLimit) {
        objects.push({ key: key(o), sourceIdent: o.sourceIdent, p, r, db });
      }
    }
    objects.sort((a, b) => a.p[2] - b.p[2]);

    const nearLimit = scale * 0.1;
    const nearIndices = [];
    for (let k = 2; k < objects.length; k++) {
      if (objects[k].r <= nearLimit) nearIndices.push(k);
    }
    if (!nearIndices.length) {
      this.streaks = new Map();
      return this.result = empty();
    }

    let priorByA = null;
    if (continuous && this.streaks.size > 0) {
      priorByA = new Map();
      for (const [sig, record] of this.streaks) {
        const firstSep = sig.indexOf('|');
        const secondSep = sig.indexOf('|', firstSep + 1);
        if (firstSep < 0 || secondSep < 0) continue;
        const aKey = sig.slice(0, firstSep);
        const bKey = sig.slice(firstSep + 1, secondSep);
        const cKey = sig.slice(secondSep + 1);
        let byC = priorByA.get(aKey);
        if (!byC) {
          byC = new Map();
          priorByA.set(aKey, byC);
        }
        let byB = byC.get(cKey);
        if (!byB) {
          byB = new Map();
          byC.set(cKey, byB);
        }
        byB.set(bKey, record);
      }
    }

    const minSpan = scale * 0.55;
    const maxSpan = scale * 1.4;
    const minSeg = scale * 0.16;
    const maxError = scale * 0.08;
    const maxErrorSq = maxError * maxError;
    const invScale = 1 / scale;
    const eps = scale * 1e-12;
    const maxStreaks = this.maxStreaks;
    const heap = [];
    let best = null;
    let nearStart = 0;

    for (let i = 0; i < objects.length - 2; i++) {
      const a = objects[i];
      const ax = a.p[0], ay = a.p[1], az = a.p[2];
      while (nearStart < nearIndices.length && (nearIndices[nearStart] < i + 2 || objects[nearIndices[nearStart]].p[2] - az < minSpan)) {
        nearStart++;
      }
      if (nearStart >= nearIndices.length) break;

      const aIdent = a.sourceIdent;
      const aDb = a.db;
      const aKey = a.key;
      const priorA = priorByA ? priorByA.get(aKey) : undefined;
      let jLow = i + 1;
      let jHigh = i + 1;

      for (let m = nearStart; m < nearIndices.length; m++) {
        const k = nearIndices[m];
        const c = objects[k];
        const cz = c.p[2];
        const span = cz - az;
        if (span > maxSpan) break;
        if (aIdent === c.sourceIdent) continue;

        const minFirst = Math.max(minSeg, span * MIN_RATIO_FRAC);
        const maxFirst = Math.min(span - minSeg, span * MAX_RATIO_FRAC);
        if (minFirst > maxFirst) continue;

        const lo = lowerBound(objects, jLow, k, az + minFirst - eps);
        const hi = upperBound(objects, lo > jHigh ? lo : jHigh, k, az + maxFirst + eps);
        jLow = lo;
        jHigh = hi;
        if (lo >= hi) continue;

        const cIdent = c.sourceIdent;
        const cKey = c.key;
        const dxAC = c.p[0] - ax;
        const dyAC = c.p[1] - ay;
        const acDb = aDb + c.db + 156;
        const priorAC = priorA ? priorA.get(cKey) : undefined;
        const invSpan = 1 / span;

        for (let j = lo; j < hi; j++) {
          const b = objects[j];
          if (b.sourceIdent === aIdent || b.sourceIdent === cIdent) continue;
          const bz = b.p[2];
          const first = bz - az;
          const second = cz - bz;
          if (first < minSeg || second < minSeg) continue;
          const ratio = first / second;
          if (ratio < 0.55 || ratio > 1.8) continue;

          const t = first * invSpan;
          const ex = b.p[0] - ax - dxAC * t;
          const ey = b.p[1] - ay - dyAC * t;
          const errSq = ex * ex + ey * ey;
          if (errSq > maxErrorSq) continue;

          const prior = priorAC ? priorAC.get(b.key) : undefined;
          const isPrior = prior ? 1 : 0;
          const frames = prior ? prior.frames + 1 : 1;
          const baseScore = Math.min(frames, 8) * 0.25 + (acDb + b.db) / 90;

          if (!isPrior && maxStreaks > 0 && heap.length === maxStreaks) {
            const worst = heap[0];
            if (worst.isPrior === 1 || baseScore < worst.score) continue;
          }

          const score = baseScore - Math.sqrt(errSq) * invScale;
          const canBeBest = frames >= 3 && (!best || score > best.score);
          const canEnterHeap = maxStreaks > 0 && (
            heap.length < maxStreaks
            || isPrior > heap[0].isPrior
            || (isPrior === heap[0].isPrior && score >= heap[0].score)
          );
          if (!canBeBest && !canEnterHeap) continue;

          const d1 = b.db - aDb;
          const d2 = c.db - b.db;
          const gradientDirection = d1 >= 3 && d2 >= 3 ? 'far-to-near-rising' : d1 <= -3 && d2 <= -3 ? 'far-to-near-falling' : null;
          const gradientFrames = gradientDirection ? (prior?.gradientDirection === gradientDirection ? prior.gradientFrames + 1 : 1) : 0;

          if (canBeBest) {
            best = {
              a, b, c, span, frames, gradientDirection, gradientFrames, score,
            };
          }
          if (canEnterHeap) {
            const entry = {
              aKey, bKey: b.key, cKey, isPrior, frames, gradientDirection, gradientFrames, score,
            };
            if (heap.length < maxStreaks) {
              heapPush(heap, entry);
            } else if (isHigherPriority(entry, heap[0])) {
              heapReplaceRoot(heap, entry);
            }
          }
        }
      }
    }

    heap.sort((x, y) => (isHigherPriority(x, y) ? -1 : isHigherPriority(y, x) ? 1 : 0));
    const next = new Map();
    for (let idx = 0; idx < heap.length; idx++) {
      const e = heap[idx];
      next.set(`${e.aKey}|${e.bKey}|${e.cKey}`, {
        frames: e.frames,
        gradientDirection: e.gradientDirection,
        gradientFrames: e.gradientFrames,
        score: e.score,
      });
    }
    this.streaks = next;

    if (!best) return this.result = empty();
    return this.result = {
      valid: true,
      kind: 'depth-chain',
      anchors: [
        { key: best.a.key, position: [...best.a.p], db: best.a.db },
        { key: best.b.key, position: [...best.b.p], db: best.b.db },
        { key: best.c.key, position: [...best.c.p], db: best.c.db },
      ],
      span: best.span,
      frames: best.frames,
      sourceTimeUs: snapshot.sourceTimeUs,
      gradientDirection: best.gradientDirection,
      gradientFrames: best.gradientFrames,
      gradientValid: best.gradientFrames >= 3,
      score: best.score,
    };
  }
}
