import {EAR_DIRECTION_OPTIONS, EarSelection, candidateKey, normalizeCandidate} from './ear-selection.js';
import SofaLibraryClient from './sofa-library.js';
import {t} from './i18n.js';
import {formatEarDirection} from './i18n-mappers.js';

const append = (parent, ...children) => parent?.append?.(...children.filter(child => child !== null && child !== undefined));
const make = (tag, text = '', attrs = {}) => {
  const node = globalThis.document?.createElement?.(tag);
  if (!node) return null;
  if (text !== '') node.textContent = text;
  for (const [key, value] of Object.entries(attrs)) {
    if (key === 'className') node.className = value;
    else if (key === 'dataset' && node.dataset) Object.assign(node.dataset, value);
    else if (value !== undefined && value !== null) node.setAttribute?.(key, String(value));
  }
  return node;
};
const errorText = error => error?.message || t('config.earWizard.playFailed');
const isEditableTarget = target => {
  if (!target) return false;
  const element = target.nodeType === 3 ? target.parentElement : target;
  if (!element) return false;
  const tag = String(element.tagName ?? '').toUpperCase();
  if (tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT') return true;
  if (element.isContentEditable) return true;
  const contentEditable = element.getAttribute?.('contenteditable') ?? element.contentEditable;
  if (contentEditable === '' || contentEditable === 'true' || contentEditable === 'plaintext-only') return true;
  if (typeof element.closest === 'function' && element.closest('input, textarea, select, [contenteditable=""], [contenteditable="true"], [contenteditable="plaintext-only"]')) return true;
  return false;
};
const isPopupHost = (container, eventWindow) => Boolean(
  container?.id === 'earSelectionPopup'
  || (container?.ownerDocument && globalThis.document && container.ownerDocument !== globalThis.document)
  || (eventWindow && globalThis.window && eventWindow !== globalThis.window)
);

function randomSessionSeed(previousSeed = null) {
  let seed;
  if (typeof globalThis.crypto?.getRandomValues === 'function') {
    const buf = new Uint32Array(1);
    globalThis.crypto.getRandomValues(buf);
    seed = buf[0] >>> 0;
  } else {
    seed = ((Math.floor(Math.random() * 0x100000000) ^ (Date.now() & 0xffffffff)) >>> 0);
  }
  if (previousSeed !== null && seed === (previousSeed >>> 0)) {
    seed = (seed ^ 0x9E3779B9) >>> 0;
  }
  return seed;
}

const AUDITION_CACHE_MAX_ENTRIES = 16;

export class EarSelectionWizard {
  constructor({container, client = new SofaLibraryClient(), candidates = [], current = null, baseline = current, onApply = () => {}, onCancel = () => {}, config = null, candidatesFromServer = false, seed = null} = {}) {
    this.container = container;
    this.client = client;
    this.current = current;
    this.baseline = baseline;
    this.onApply = onApply;
    this.onCancel = onCancel;
    this.config = config;
    this.defaultSeed = seed;
    this.lastSessionSeed = null;
    this.selection = null;
    this.round = null;
    this.auditionMode = 'wav';
    this.selectedRounds = 7;
    this.selectedAuditionMode = 'wav';
    this.lockHptf = false;
    this.previewId = null;
    this.livePreview = false;
    this.previewPending = false;
    this.audioContext = null;
    this.audioSource = null;
    this.auditionCache = new Map();
    this.auditionInFlight = new Map();
    this.activeAuditionController = null;
    this.previewGeneration = 0;
    this.previewNotice = '';
    this.previewNoticeTone = 'info';
    this.playError = '';
    this.playBusy = null;
    this.applyPromise = null;
    this.serverCandidatesAttempted = Boolean(candidatesFromServer);
    this.mounted = false;
    this.view = 'setup';
    this.setCandidates(candidates);
    if (this.current) {
      this.current = normalizeCandidate(this.current, this.candidates.length, new Set(this.candidateById.keys()));
      this.candidateById.set(candidateKey(this.current), this.current);
    }
  }
  setCandidates(candidates) {
    const used = new Set();
    this.candidates = (Array.isArray(candidates) ? candidates : []).map((candidate, index) => normalizeCandidate(candidate, index, used));
    this.candidateById = new Map(this.candidates.map(candidate => [candidateKey(candidate), candidate]));
    return this.candidates;
  }
  mount() {
    if (this.mounted) return this;
    this.eventWindow = this.container?.ownerDocument?.defaultView ?? globalThis.window;
    this.keyHandler = event => {
      if (!this.mounted || event?.defaultPrevented) return;
      if (event?.ctrlKey || event?.metaKey || event?.altKey) return;
      const target = event?.target ?? null;
      if (isEditableTarget(target)) return;
      if (!isPopupHost(this.container, this.eventWindow) && this.container && typeof this.container.contains === 'function') {
        if (!target || !this.container.contains(target)) return;
      }
      if (event.key === 'Escape') { event.preventDefault?.(); void this.cancel(); return; }
      if (this.view !== 'round' || !this.round) return;
      if (event.key === '1' || event.key?.toLowerCase?.() === 'a') { event.preventDefault?.(); void this.handlePlay(0); }
      else if (event.key === '2' || event.key?.toLowerCase?.() === 'b') { event.preventDefault?.(); void this.handlePlay(1); }
      else if (event.key === ' ') { event.preventDefault?.(); void this.handlePlay(this.lastSlot ?? 0); }
    };
    this.eventWindow?.addEventListener?.('keydown', this.keyHandler);
    this.mounted = true;
    this.render();
    return this;
  }
  #getCachedAudition(key) {
    if (!this.auditionCache.has(key)) return null;
    const decoded = this.auditionCache.get(key);
    this.auditionCache.delete(key);
    this.auditionCache.set(key, decoded);
    return decoded;
  }
  #setCachedAudition(key, decoded) {
    if (!decoded) return;
    if (this.auditionCache.has(key)) this.auditionCache.delete(key);
    this.auditionCache.set(key, decoded);
    while (this.auditionCache.size > AUDITION_CACHE_MAX_ENTRIES) {
      const oldestKey = this.auditionCache.keys().next().value;
      this.auditionCache.delete(oldestKey);
    }
  }
  #startDecodedAudio(decoded) {
    const AudioCtor = globalThis.AudioContext ?? globalThis.webkitAudioContext;
    if (!this.audioContext && typeof AudioCtor === 'function') {
      this.audioContext = new AudioCtor();
    }
    if (!decoded || !this.audioContext) return;
    this.audioSource?.stop?.();
    this.audioSource = this.audioContext.createBufferSource();
    this.audioSource.buffer = decoded;
    this.audioSource.connect(this.audioContext.destination);
    this.audioSource.start();
  }
  #clearAuditionState({clearCache = false} = {}) {
    const controller = this.activeAuditionController;
    this.activeAuditionController = null;
    try { controller?.abort?.(); } catch { /* ignore abort errors */ }
    const source = this.audioSource;
    this.audioSource = null;
    try { source?.stop?.(); } catch { /* ignore audio stop errors */ }
    this.auditionInFlight.clear();
    if (clearCache) this.auditionCache.clear();
  }
  unmount() {
    if (this.keyHandler) this.eventWindow?.removeEventListener?.('keydown', this.keyHandler);
    this.keyHandler = null;
    this.eventWindow = null;
    this.mounted = false;
    this.playBusy = null;
    this.previewGeneration += 1;
    this.#clearAuditionState({clearCache: true});
    try { void this.audioContext?.close?.()?.catch?.(() => {}); } catch { /* ignore audio context close errors */ }
    this.audioContext = null;
    this.container?.setAttribute?.('hidden', '');
    if (this.container) this.container.hidden = true;
    return this;
  }
  open(candidates = this.candidates) {
    this.setCandidates(candidates);
    this.view = 'setup';
    this.previewNotice = '';
    this.previewNoticeTone = 'info';
    this.playError = '';
    this.playBusy = null;
    if (this.container) this.container.hidden = false;
    if (!this.mounted) this.mount();
    else this.render();
    return this;
  }
  async #restorePreview(previewId, {keepalive = false} = {}) {
    if (!previewId) return;
    try {
      if (typeof this.client?.restorePreview === 'function') {
        if (keepalive) await this.client.restorePreview(previewId, {keepalive: true});
        else await this.client.restorePreview(previewId);
      } else if (typeof this.client?.previewProfile === 'function') {
        if (keepalive) await this.client.previewProfile({action: 'restore', previewId}, {keepalive: true});
        else await this.client.previewProfile({action: 'restore', previewId});
      }
    } catch { /* rollback remains best effort */ }
  }
  async start(rounds = 7, auditionMode = 'wav', lockHptf = false, seed = null) {
    const generation = ++this.previewGeneration;
    this.#clearAuditionState({clearCache: true});
    const wasMounted = this.mounted;
    const isStale = () => generation !== this.previewGeneration || (wasMounted && !this.mounted);
    this.selectedRounds = [6, 7, 8].includes(Number(rounds)) ? Number(rounds) : 7;
    this.selectedAuditionMode = auditionMode;
    this.auditionMode = auditionMode;
    this.lockHptf = Boolean(lockHptf);
    this.previewNotice = '';
    this.previewNoticeTone = 'info';
    this.playError = '';
    this.playBusy = null;
    this.livePreview = false;
    this.previewPending = false;
    this.previewId = null;
    if (!this.serverCandidatesAttempted && typeof this.client?.candidates === 'function') {
      this.serverCandidatesAttempted = true;
      try {
        const response = await this.client.candidates({current: this.config?.binaural?.sofaFile ?? null, maxCandidates: 6});
        if (isStale()) return null;
        const serverCandidates = Array.isArray(response) ? response : response?.candidates;
        if (Array.isArray(serverCandidates) && serverCandidates.length) {
          this.setCandidates(serverCandidates);
          this.current = (Array.isArray(response) ? null : response.control) ?? this.current;
          if (this.current) this.current = normalizeCandidate(this.current, this.candidates.length, new Set(this.candidateById.keys()));
          if (this.current) this.candidateById.set(candidateKey(this.current), this.current);
        }
      } catch (error) {
        if (isStale()) return null;
        this.serverCandidatesAttempted = false;
        this.previewNotice = errorText(error);
        this.previewNoticeTone = 'error';
      }
    }
    if (isStale()) return null;
    const explicitSeed = seed ?? this.defaultSeed;
    const sessionSeed = explicitSeed !== null && explicitSeed !== undefined
      ? (Number(explicitSeed) >>> 0)
      : randomSessionSeed(this.lastSessionSeed);
    this.lastSessionSeed = sessionSeed;
    this.selection = new EarSelection({candidates: this.candidates, current: this.current, baseline: this.baseline, rounds: this.selectedRounds, seed: sessionSeed});
    this.round = this.selection.start();
    if (!this.round) {
      this.livePreview = false;
      this.previewPending = false;
      this.previewId = null;
      this.view = 'empty';
      this.render();
      return null;
    }
    if (auditionMode === 'live-preview') {
      const previewId = `preview-${Date.now()}-${Math.random().toString(16).slice(2)}`;
      this.previewId = previewId;
      this.previewPending = true;
      this.livePreview = false;
      try {
        await this.client.previewProfile({action: 'preview', previewId, sofaPath: null});
        if (this.previewId === previewId) {
          this.previewPending = false;
        }
        if (isStale() || this.previewId !== previewId) {
          this.livePreview = false;
          if (this.previewId === previewId) {
            this.previewId = null;
            await this.#restorePreview(previewId, {keepalive: true});
          }
          return null;
        }
        this.livePreview = true;
      } catch (error) {
        if (this.previewId === previewId) {
          this.previewPending = false;
          this.livePreview = false;
          this.previewId = null;
        }
        if (isStale()) return null;
        if (error?.code === 'BinauralPreviewUnavailable') {
          this.auditionMode = 'wav';
          this.previewNotice = t('config.earWizard.previewUnavailable');
          this.previewNoticeTone = 'info';
        } else {
          this.round = null;
          this.view = 'setup';
          this.previewNotice = errorText(error);
          this.previewNoticeTone = 'error';
          this.render();
          return null;
        }
      }
    }
    if (isStale()) return null;
    this.view = 'round';
    this.render();
    return this.round;
  }
  async play(slot, generation = ++this.previewGeneration) {
    if (!this.round) return false;
    this.lastSlot = slot;
    const wasMounted = this.mounted;
    const option = this.round.options[slot];
    const candidate = this.candidateById.get(option?.clusterId);
    const sofaPath = candidate?.sofaPath ?? candidate?.path ?? null;
    if (this.auditionMode === 'live-preview' && this.livePreview) {
      const previewId = this.previewId;
      const response = await this.client.previewProfile({action: 'preview', previewId, sofaPath});
      if (generation !== this.previewGeneration || (wasMounted && !this.mounted) || !this.livePreview) return false;
      if (response?.previewId && response.previewId !== this.previewId) return false;
      return true;
    }
    if (this.auditionMode === 'wav') {
      const target = this.selection?.rounds?.at(-1)?._target ?? {};
      const binaural = this.config?.binaural ?? {};
      const payload = {
        sofaPath,
        mode: this.round.phase === 'timbre' ? 'timbre' : 'localization',
        azimuthDeg: Number(target.azimuthDeg ?? 0),
        elevationDeg: Number(target.elevationDeg ?? 0),
        distanceM: Number(target.distanceM ?? 1.8),
        ...(binaural.decoder ? {decoder: binaural.decoder} : {}),
        ...(binaural.nearFieldDvf !== undefined ? {nearFieldDvf: binaural.nearFieldDvf} : {}),
        ...(binaural.headRadiusMm !== undefined ? {headRadiusMm: binaural.headRadiusMm} : {}),
        ...(this.lockHptf && this.config?.outputProcessing?.headphoneCalibration?.firFile ? {hptf: {firFile: this.config.outputProcessing.headphoneCalibration.firFile, digest: this.config.outputProcessing.headphoneCalibration.digest ?? ''}} : {}),
      };
      const cacheKey = JSON.stringify(payload);
      if (this.auditionCache.has(cacheKey)) {
        this.#clearAuditionState({clearCache: false});
        if (generation !== this.previewGeneration || !this.mounted) return false;
        const cached = this.#getCachedAudition(cacheKey);
        this.#startDecodedAudio(cached);
        return true;
      }
      let entry = this.auditionInFlight.get(cacheKey);
      if (!entry) {
        this.#clearAuditionState({clearCache: false});
        const controller = typeof AbortController === 'function' ? new AbortController() : null;
        this.activeAuditionController = controller;
        const requestEntry = {controller, promise: null};
        const isActiveRequest = () => (
          this.mounted
          && !controller?.signal?.aborted
          && this.auditionInFlight.get(cacheKey) === requestEntry
        );
        requestEntry.promise = (async () => {
          try {
            const buffer = await this.client.auditionAudio(payload, controller ? {signal: controller.signal} : {});
            if (!buffer || !isActiveRequest()) return null;
            const AudioCtor = globalThis.AudioContext ?? globalThis.webkitAudioContext;
            if (typeof AudioCtor !== 'function') return null;
            this.audioContext ??= new AudioCtor();
            const decoded = await this.audioContext.decodeAudioData(buffer.slice ? buffer.slice(0) : buffer);
            if (!decoded || !isActiveRequest()) return null;
            this.#setCachedAudition(cacheKey, decoded);
            return decoded;
          } finally {
            if (this.auditionInFlight.get(cacheKey) === requestEntry) {
              this.auditionInFlight.delete(cacheKey);
            }
            if (this.activeAuditionController === controller) {
              this.activeAuditionController = null;
            }
          }
        })();
        this.auditionInFlight.set(cacheKey, requestEntry);
        entry = requestEntry;
      }
      const decoded = await entry.promise;
      if (generation !== this.previewGeneration || !this.mounted) return false;
      if (decoded) this.#startDecodedAudio(decoded);
      return true;
    }
    return false;
  }
  async handlePlay(slot) {
    if (!this.round) return;
    const generation = ++this.previewGeneration;
    this.playBusy = {slot, generation};
    this.playError = '';
    this.syncPlayControls();
    try { await this.play(slot, generation); }
    catch (error) {
      if (error?.name !== 'AbortError' && generation === this.previewGeneration) this.playError = errorText(error);
    }
    finally {
      if (this.playBusy?.generation === generation) this.playBusy = null;
      this.syncPlayControls();
    }
  }
  syncPlayControls() {
    const busySlot = this.playBusy?.slot ?? null;
    for (const slot of [0, 1]) {
      const button = this.container?.querySelector?.(`[data-ear-wizard-slot="${slot}"]`);
      if (!button) continue;
      const busy = busySlot === slot;
      button.disabled = busy;
      button.setAttribute?.('aria-busy', busy ? 'true' : 'false');
    }
    this.renderPlayStatus();
  }
  renderPlayStatus() {
    const status = this.container?.querySelector?.('[data-ear-wizard-status]');
    if (!status) return;
    status.textContent = this.playError || (this.playBusy === null ? '' : t('config.earWizard.playing'));
    status.dataset.tone = this.playError ? 'error' : 'live';
  }
  answer(slot, score = 1, perceivedDirection = null) {
    if (!this.selection) return null;
    this.previewGeneration += 1;
    this.#clearAuditionState({clearCache: false});
    this.playBusy = null;
    this.playError = '';
    const result = this.selection.answer(slot, {score, perceivedDirection});
    if (result.done) { this.view = 'reveal'; this.render(); void this.submitTelemetry(); }
    else { this.round = result.round; this.render(); }
    return result;
  }
  async submitTelemetry() {
    try { await this.client.selectionSummary(this.selection.telemetrySummary(this.auditionMode)); } catch { /* telemetry is best effort */ }
  }
  async cancel({keepalive = false} = {}) {
    this.previewGeneration += 1;
    this.#clearAuditionState({clearCache: true});
    this.playBusy = null;
    const previewId = (this.livePreview || this.previewPending) ? this.previewId : null;
    this.livePreview = false;
    this.previewPending = false;
    this.previewId = null;
    const baseline = this.selection?.cancel() ?? this.baseline;
    this.view = 'setup';
    const restorePromise = previewId ? this.#restorePreview(previewId, {keepalive: true}) : Promise.resolve();
    if (keepalive) {
      this.unmount();
      this.onCancel(baseline);
      await restorePromise;
    } else {
      await restorePromise;
      this.onCancel(baseline);
      this.unmount();
    }
    return baseline;
  }
  async apply() {
    if (this.applyPromise) return this.applyPromise;
    const run = async () => {
      this.previewGeneration += 1;
      this.#clearAuditionState({clearCache: true});
      this.playBusy = null;
      const previewId = (this.livePreview || this.previewPending) ? this.previewId : null;
      this.livePreview = false;
      this.previewPending = false;
      this.previewId = null;
      const winner = this.selection?.winner;
      const canApply = this.selection?.decision === 'select-candidate' && Boolean(winner);
      this.view = 'setup';
      if (previewId) await this.#restorePreview(previewId, {keepalive: true});
      if (canApply) this.onApply(winner);
      this.unmount();
      return winner;
    };
    this.applyPromise = run();
    try {
      return await this.applyPromise;
    } finally {
      this.applyPromise = null;
    }
  }
  renderNotice() {
    if (!this.previewNotice) return;
    const isError = this.previewNoticeTone === 'error';
    append(this.container, make('p', this.previewNotice, {
      className: 'ear-wizard-notice',
      role: isError ? 'alert' : 'status',
      dataset: {earWizardNotice: 'true', tone: this.previewNoticeTone},
    }));
  }
  renderReveal(reveal) {
    const selected = reveal?.decision === 'select-candidate';
    const banner = make('p', t(selected ? 'config.earWizard.recommendationReady' : 'config.earWizard.recommendationKeep'), {className: 'ear-wizard-recommendation', role: 'status'});
    const scoreList = make('dl', '', {className: 'ear-wizard-score-summary'});
    const formatScore = (scalar, map) => (
      typeof scalar === 'number' && Number.isFinite(scalar)
        ? scalar
        : map ? Object.values(map).reduce((sum, score) => sum + Number(score), 0) : 0
    ).toFixed(2);
    for (const [label, value] of [
      [t('config.earWizard.localizationScore'), formatScore(reveal?.localizationScore, reveal?.localizationScores)],
      [t('config.earWizard.timbreScore'), formatScore(reveal?.timbreScore, reveal?.timbreScores)],
      [t('config.earWizard.holdoutConsistency'), reveal?.holdoutConsistent ? t('config.earWizard.consistent') : t('config.earWizard.inconsistent')],
    ]) {
      const item = make('div', '', {className: 'ear-wizard-score-item'});
      append(item, make('dt', label), make('dd', value));
      append(scoreList, item);
    }
    const table = make('table', '', {className: 'ear-wizard-rounds'});
    const head = make('tr');
    for (const label of [t('config.earWizard.table.round'), t('config.earWizard.table.phase'), t('config.earWizard.table.target'), t('config.earWizard.table.perceived'), t('config.earWizard.table.selected')]) append(head, make('th', label, {scope: 'col'}));
    const thead = make('thead');
    append(thead, head);
    append(table, thead);
    const body = make('tbody');
    for (const round of reveal?.rounds ?? []) {
      const answer = round.answer;
      const chosen = round.options?.find(option => option.clusterId === answer?.selectedClusterId);
      const target = round.target?.region
        ? formatEarDirection(round.target.region)
        : (round.target ? `${round.target.azimuthDeg}° / ${round.target.elevationDeg}°` : t('config.earWizard.notApplicable'));
      const perceived = answer?.perceivedDirection?.region
        ? formatEarDirection(answer.perceivedDirection.region)
        : t('config.earWizard.notApplicable');
      const row = make('tr');
      if (row) {
        for (const value of [String(round.index + 1), t(`config.earWizard.phase.${round.phase}`), target, perceived, chosen?.slot ?? t('config.earWizard.notApplicable')]) append(row, make('td', value));
        append(body, row);
      }
    }
    append(table, body);
    append(this.container, banner, scoreList, table);
  }
  render() {
    if (!this.container || !globalThis.document?.createElement) return this.container;
    const activeEl = this.container.ownerDocument?.activeElement ?? null;
    const hadFocus = Boolean(activeEl && typeof this.container.contains === 'function' && this.container.contains(activeEl));
    this.container.replaceChildren?.();
    append(this.container, make('h3', t('config.earWizard.title')));
    if (this.view === 'setup') {
      const form = make('form', '', {className: 'ear-wizard-setup'});
      const roundsField = make('label', '', {className: 'ear-wizard-field'});
      const rounds = make('select', '', {dataset: {'earWizardRounds': 'true'}, 'aria-label': t('config.earWizard.rounds')});
      for (const count of [6, 7, 8]) append(rounds, make('option', t('config.earWizard.roundOption', {count}), {value: count}));
      if (rounds) rounds.value = String(this.selectedRounds ?? 7);
      append(roundsField, make('span', t('config.earWizard.rounds')), rounds);
      const modeField = make('label', '', {className: 'ear-wizard-field'});
      const mode = make('select', '', {dataset: {'earWizardMode': 'true'}, 'aria-label': t('config.earWizard.auditionMode')});
      append(mode, make('option', t('config.earWizard.wav'), {value: 'wav'}), make('option', t('config.earWizard.live'), {value: 'live-preview'}));
      if (mode) mode.value = this.selectedAuditionMode ?? 'wav';
      append(modeField, make('span', t('config.earWizard.auditionMode')), mode);
      const lock = make('input', '', {type: 'checkbox', dataset: {'earWizardLockHptf': 'true'}});
      if (lock) lock.checked = Boolean(this.lockHptf);
      const lockLabel = make('label', '', {className: 'ear-wizard-check'});
      append(lockLabel, lock, make('span', t('config.earWizard.lockHptf')));
      const actions = make('div', '', {className: 'ear-wizard-actions'});
      const start = make('button', t('config.earWizard.start'), {type: 'submit', className: 'ear-wizard-action-primary', dataset: {'earWizardAction': 'start'}});
      const cancel = make('button', t('common.close'), {type: 'button', dataset: {'earWizardAction': 'cancel'}});
      append(actions, start, cancel);
      append(form, roundsField, modeField, lockLabel, actions);
      this.renderNotice();
      form?.addEventListener?.('submit', event => {
        event.preventDefault?.();
        void this.start(Number(rounds.value), mode.value, Boolean(lock.checked)).catch(error => {
          if (!this.mounted) return;
          this.round = null;
          this.view = 'setup';
          this.previewNotice = errorText(error);
          this.previewNoticeTone = 'error';
          this.render();
        });
      });
      cancel?.addEventListener?.('click', () => { void this.cancel(); });
      append(this.container, form);
    } else if (this.view === 'round' && this.round) {
      this.renderNotice();
      const phaseKey = {localization: 'config.earWizard.phase.localization', timbre: 'config.earWizard.phase.timbre', holdout: 'config.earWizard.phase.holdout'}[this.round.phase];
      append(this.container, make('p', t('config.earWizard.progress', {round: this.round.index + 1, total: this.selection.roundLimit, phase: t(phaseKey)})));
      append(this.container, make('p', t('config.earWizard.hiddenTruth')));
      const controls = make('div', '', {className: 'ear-wizard-controls'});
      for (const [slot, label] of [[0, t('config.earWizard.playA')], [1, t('config.earWizard.playB')]]) {
        const busy = this.playBusy?.slot === slot;
        const button = make('button', label, {type: 'button', dataset: {'earWizardSlot': slot}, 'aria-busy': busy ? 'true' : 'false'});
        if (button) button.disabled = busy;
        button?.addEventListener?.('click', () => { void this.handlePlay(slot); });
        append(controls, button);
      }
      append(this.container, controls, make('p', t('config.earWizard.shortcutHint'), {className: 'ear-wizard-shortcuts'}), make('p', '', {dataset: {'earWizardStatus': 'true'}, role: 'status'}));
      const choose = make('select', '', {dataset: {'earWizardAnswer': 'true'}, 'aria-label': t('config.earWizard.answer')});
      append(choose, make('option', t('config.earWizard.chooseA'), {value: '0'}), make('option', t('config.earWizard.chooseB'), {value: '1'}));
      const perceived = this.round.phase === 'localization' ? make('select', '', {dataset: {'earWizardPerceivedDirection': 'true'}, 'aria-label': t('config.earWizard.perceivedDirection')}) : null;
      if (perceived) {
        append(perceived, make('option', t('config.earWizard.perceivedChoose'), {value: ''}));
        for (const option of EAR_DIRECTION_OPTIONS) append(perceived, make('option', t(`config.earWizard.direction.${option.key}`), {value: option.value}));
      }
      const actions = make('div', '', {className: 'ear-wizard-actions'});
      const submit = make('button', t('config.earWizard.submit'), {type: 'button', className: 'ear-wizard-action-primary', dataset: {'earWizardAction': 'submit'}});
      submit?.addEventListener?.('click', () => this.answer(Number(choose.value), 1, perceived?.value || null));
      const cancel = make('button', t('common.close'), {type: 'button', dataset: {'earWizardAction': 'cancel'}}); cancel?.addEventListener?.('click', () => { void this.cancel(); });
      append(actions, submit, cancel);
      append(this.container, choose, perceived, actions);
      this.syncPlayControls();
    } else if (this.view === 'empty' || (this.view === 'round' && !this.round)) {
      this.renderNotice();
      append(this.container, make('p', t('config.earWizard.noCandidates'), {className: 'ear-wizard-empty', role: 'status', dataset: {'earWizardEmpty': 'true'}}));
      const actions = make('div', '', {className: 'ear-wizard-actions'});
      const back = make('button', t('config.earWizard.back'), {type: 'button', dataset: {'earWizardAction': 'back'}});
      back?.addEventListener?.('click', () => {
        this.round = null;
        this.view = 'setup';
        this.render();
      });
      const cancel = make('button', t('common.close'), {type: 'button', className: 'ear-wizard-action-primary', dataset: {'earWizardAction': 'cancel'}});
      cancel?.addEventListener?.('click', () => { void this.cancel(); });
      append(actions, back, cancel);
      append(this.container, actions);
    } else if (this.view === 'reveal') {
      const reveal = this.selection?.reveal();
      const canApply = reveal?.decision === 'select-candidate';
      append(this.container, make('p', t('config.earWizard.reveal')));
      this.renderReveal(reveal);
      const actions = make('div', '', {className: 'ear-wizard-actions'});
      const apply = make('button', t('config.earWizard.apply'), {
        type: 'button',
        className: canApply ? 'ear-wizard-action-primary' : 'ear-wizard-action-secondary',
        dataset: {'earWizardAction': 'apply'},
      });
      if (apply) {
        apply.disabled = !canApply;
        if (!canApply) apply.setAttribute?.('aria-disabled', 'true');
      }
      apply?.addEventListener?.('click', () => {
        if (!canApply || apply.disabled) return;
        apply.disabled = true;
        apply.setAttribute?.('aria-busy', 'true');
        void this.apply();
      });
      const keep = make('button', t('config.earWizard.keep'), {
        type: 'button',
        className: canApply ? 'ear-wizard-action-secondary' : 'ear-wizard-action-primary',
        dataset: {'earWizardAction': 'keep'},
      });
      keep?.addEventListener?.('click', () => { void this.cancel(); });
      append(actions, apply, keep);
      append(this.container, actions);
    }
    if (hadFocus && this.container.focus) {
      if (this.container.tabIndex === undefined || this.container.tabIndex < 0) this.container.tabIndex = -1;
      this.container.focus({preventScroll: true});
    }
    return this.container;
  }
}

export function mountEarSelectionWizard(container, options = {}) { return new EarSelectionWizard({container, ...options}).mount(); }
export default EarSelectionWizard;
