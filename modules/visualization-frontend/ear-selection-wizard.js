import {EAR_DIRECTION_OPTIONS, EarSelection, candidateKey, normalizeCandidate} from './ear-selection.js';
import SofaLibraryClient from './sofa-library.js';
import {t} from './i18n.js';

const append = (parent, ...children) => parent?.append?.(...children);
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

export class EarSelectionWizard {
  constructor({container, client = new SofaLibraryClient(), candidates = [], current = null, baseline = current, onApply = () => {}, onCancel = () => {}, config = null, candidatesFromServer = false} = {}) {
    this.container = container;
    this.client = client;
    this.current = current;
    this.baseline = baseline;
    this.onApply = onApply;
    this.onCancel = onCancel;
    this.config = config;
    this.selection = null;
    this.round = null;
    this.auditionMode = 'wav';
    this.previewId = null;
    this.livePreview = false;
    this.previewPending = false;
    this.audioContext = null;
    this.audioSource = null;
    this.previewGeneration = 0;
    this.previewNotice = '';
    this.playError = '';
    this.playBusySlot = null;
    this.playRequestId = 0;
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
      if (event.key === 'Escape') { event.preventDefault?.(); void this.cancel(); return; }
      if (this.view !== 'round') return;
      if (event.key === '1' || event.key.toLowerCase?.() === 'a') { event.preventDefault?.(); void this.handlePlay(0); }
      else if (event.key === '2' || event.key.toLowerCase?.() === 'b') { event.preventDefault?.(); void this.handlePlay(1); }
      else if (event.key === ' ') { event.preventDefault?.(); void this.handlePlay(this.lastSlot ?? 0); }
    };
    this.eventWindow?.addEventListener?.('keydown', this.keyHandler);
    this.mounted = true;
    this.render();
    return this;
  }
  unmount() {
    if (this.keyHandler) this.eventWindow?.removeEventListener?.('keydown', this.keyHandler);
    this.keyHandler = null;
    this.eventWindow = null;
    this.mounted = false;
    this.previewGeneration += 1;
    this.playBusySlot = null;
    this.audioSource?.stop?.();
    this.audioSource = null;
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
    this.playError = '';
    this.playBusySlot = null;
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
  async start(rounds = 7, auditionMode = 'wav', lockHptf = false) {
    const wasMounted = this.mounted;
    const generation = ++this.previewGeneration;
    const isCancelled = () => generation !== this.previewGeneration || (wasMounted && !this.mounted);
    this.auditionMode = auditionMode;
    this.lockHptf = Boolean(lockHptf);
    this.previewNotice = '';
    if (!this.serverCandidatesAttempted && typeof this.client?.candidates === 'function') {
      this.serverCandidatesAttempted = true;
      try {
        const response = await this.client.candidates({current: this.config?.binaural?.sofaFile ?? null, maxCandidates: 6});
        if (isCancelled()) return null;
        const serverCandidates = Array.isArray(response) ? response : response?.candidates;
        if (Array.isArray(serverCandidates) && serverCandidates.length) {
          this.setCandidates(serverCandidates);
          this.current = (Array.isArray(response) ? null : response.control) ?? this.current;
          if (this.current) this.current = normalizeCandidate(this.current, this.candidates.length, new Set(this.candidateById.keys()));
          if (this.current) this.candidateById.set(candidateKey(this.current), this.current);
        }
      } catch (error) {
        if (isCancelled()) return null;
        this.previewNotice = errorText(error);
      }
    }
    if (isCancelled()) return null;
    this.selection = new EarSelection({candidates: this.candidates, current: this.current, baseline: this.baseline, rounds});
    this.round = this.selection.start();
    if (!this.round) {
      this.view = 'setup';
      if (!this.previewNotice) this.previewNotice = t('config.earWizard.noCandidates');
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
      } catch (error) {
        if (this.previewId === previewId) {
          this.previewPending = false;
          this.livePreview = false;
          this.previewId = null;
        }
        if (isCancelled()) return null;
        if (error?.code !== 'BinauralPreviewUnavailable') throw error;
        this.auditionMode = 'wav';
        this.previewNotice = t('config.earWizard.previewUnavailable');
      }
      if (this.previewId === previewId) {
        this.previewPending = false;
      }
      if (isCancelled()) {
        this.livePreview = false;
        if (this.previewId === previewId) this.previewId = null;
        await this.#restorePreview(previewId, {keepalive: true});
        return null;
      }
      if (this.auditionMode === 'live-preview' && this.previewId === previewId) {
        this.livePreview = true;
      }
    }
    if (isCancelled()) return null;
    this.view = 'round';
    this.render();
    return this.round;
  }
  async play(slot) {
    if (!this.round) return false;
    this.lastSlot = slot;
    const wasMounted = this.mounted;
    const generation = ++this.previewGeneration;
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
      const buffer = await this.client.auditionAudio(payload);
      if (generation !== this.previewGeneration || !this.mounted) return false;
      const AudioCtor = globalThis.AudioContext ?? globalThis.webkitAudioContext;
      if (typeof AudioCtor === 'function' && buffer) {
        this.audioContext ??= new AudioCtor();
        const decoded = await this.audioContext.decodeAudioData(buffer.slice ? buffer.slice(0) : buffer);
        if (generation !== this.previewGeneration || !this.mounted) return false;
        this.audioSource?.stop?.();
        this.audioSource = this.audioContext.createBufferSource();
        this.audioSource.buffer = decoded;
        this.audioSource.connect(this.audioContext.destination);
        this.audioSource.start();
      }
      return true;
    }
    return false;
  }
  async handlePlay(slot) {
    const requestId = ++this.playRequestId;
    const generation = this.previewGeneration + (this.round ? 1 : 0);
    this.playBusySlot = slot;
    this.playError = '';
    const button = this.container?.querySelector?.(`[data-ear-wizard-slot="${slot}"]`);
    button?.setAttribute?.('aria-busy', 'true');
    if (button) button.disabled = true;
    this.renderPlayStatus();
    try { await this.play(slot); }
    catch (error) {
      if (this.playRequestId === requestId && this.previewGeneration === generation) {
        this.playError = errorText(error);
      }
    }
    finally {
      const isCurrent = this.playRequestId === requestId && this.previewGeneration === generation;
      if (button && (isCurrent || this.playBusySlot !== slot)) {
        button.disabled = false;
        button.setAttribute('aria-busy', 'false');
      }
      if (isCurrent) {
        this.playBusySlot = null;
        this.renderPlayStatus();
      }
    }
  }
  renderPlayStatus() {
    const status = this.container?.querySelector?.('[data-ear-wizard-status]');
    if (!status) return;
    status.textContent = this.playError || (this.playBusySlot === null ? '' : t('config.earWizard.playing'));
    status.dataset.tone = this.playError ? 'error' : 'live';
  }
  answer(slot, score = 1, perceivedDirection = null) {
    if (!this.selection) return null;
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
    const previewId = (this.livePreview || this.previewPending) ? this.previewId : null;
    this.livePreview = false;
    this.previewPending = false;
    this.previewId = null;
    const baseline = this.selection?.cancel() ?? this.baseline;
    this.view = 'setup';
    const restorePromise = previewId ? this.#restorePreview(previewId, {keepalive}) : Promise.resolve();
    if (keepalive) {
      this.onCancel(baseline);
      this.unmount();
      await restorePromise;
    } else {
      await restorePromise;
      this.onCancel(baseline);
      this.unmount();
    }
    return baseline;
  }
  apply() {
    const winner = this.selection?.winner;
    if (this.selection?.decision === 'select-candidate' && winner) this.onApply(winner);
    this.view = 'setup';
    this.unmount();
    return winner;
  }
  renderReveal(reveal) {
    const selected = reveal?.decision === 'select-candidate';
    const banner = make('p', t(selected ? 'config.earWizard.recommendationReady' : 'config.earWizard.recommendationKeep'), {className: 'ear-wizard-recommendation', role: 'status'});
    const scoreList = make('dl', '', {className: 'ear-wizard-score-summary'});
    for (const [label, value] of [[t('config.earWizard.localizationScore'), reveal?.localizationScores ? Object.values(reveal.localizationScores).reduce((sum, score) => sum + Number(score), 0).toFixed(2) : '0.00'], [t('config.earWizard.timbreScore'), reveal?.timbreScores ? Object.values(reveal.timbreScores).reduce((sum, score) => sum + Number(score), 0).toFixed(2) : '0.00'], [t('config.earWizard.holdoutConsistency'), reveal?.holdoutConsistent ? t('config.earWizard.consistent') : t('config.earWizard.inconsistent')]]) {
      append(scoreList, make('dt', label), make('dd', value));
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
      const target = round.target?.region || (round.target ? `${round.target.azimuthDeg}° / ${round.target.elevationDeg}°` : t('config.earWizard.notApplicable'));
      const perceived = answer?.perceivedDirection?.region || t('config.earWizard.notApplicable');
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
    this.container.replaceChildren?.();
    append(this.container, make('h3', t('config.earWizard.title')));
    if (this.view === 'setup') {
      const form = make('form', '', {className: 'ear-wizard-setup'});
      const rounds = make('select', '', {dataset: {'earWizardRounds': 'true'}, 'aria-label': t('config.earWizard.rounds')});
      for (const count of [6, 7, 8]) append(rounds, make('option', t('config.earWizard.roundOption', {count}), {value: count}));
      rounds.value = '7';
      const mode = make('select', '', {dataset: {'earWizardMode': 'true'}, 'aria-label': t('config.earWizard.auditionMode')});
      append(mode, make('option', t('config.earWizard.wav'), {value: 'wav'}), make('option', t('config.earWizard.live'), {value: 'live-preview'}));
      const lock = make('input', '', {type: 'checkbox', dataset: {'earWizardLockHptf': 'true'}});
      const lockLabel = make('label', t('config.earWizard.lockHptf')); lockLabel?.append?.(lock);
      const start = make('button', t('config.earWizard.start'), {type: 'submit', dataset: {'earWizardAction': 'start'}});
      const cancel = make('button', t('common.close'), {type: 'button', dataset: {'earWizardAction': 'cancel'}});
      append(form, rounds, mode, lockLabel, start, cancel);
      if (this.previewNotice) append(this.container, make('p', this.previewNotice, {className: 'ear-wizard-notice', role: 'status'}));
      form?.addEventListener?.('submit', async event => {
        event.preventDefault?.();
        try {
          await this.start(Number(rounds.value), mode.value, Boolean(lock.checked));
        } catch (error) {
          if (!this.mounted) return;
          this.previewNotice = errorText(error);
          this.view = 'setup';
          this.render();
        }
      });
      cancel?.addEventListener?.('click', () => { void this.cancel(); });
      append(this.container, form);
    } else if (this.view === 'round' && this.round) {
      const phaseKey = {localization: 'config.earWizard.phase.localization', timbre: 'config.earWizard.phase.timbre', holdout: 'config.earWizard.phase.holdout'}[this.round.phase];
      append(this.container, make('p', t('config.earWizard.progress', {round: this.round.index + 1, total: this.selection.roundLimit, phase: t(phaseKey)})));
      append(this.container, make('p', t('config.earWizard.hiddenTruth')));
      const controls = make('div', '', {className: 'ear-wizard-controls'});
      for (const [slot, label] of [[0, t('config.earWizard.playA')], [1, t('config.earWizard.playB')]]) {
        const button = make('button', label, {type: 'button', dataset: {'earWizardSlot': slot}, 'aria-busy': this.playBusySlot === slot ? 'true' : 'false'});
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
      const submit = make('button', t('config.earWizard.submit'), {type: 'button'});
      submit?.addEventListener?.('click', () => this.answer(Number(choose.value), 1, perceived?.value || null));
      const cancel = make('button', t('common.close'), {type: 'button'}); cancel?.addEventListener?.('click', () => { void this.cancel(); });
      append(this.container, choose, perceived, submit, cancel);
      this.renderPlayStatus();
    } else if (this.view === 'reveal') {
      append(this.container, make('p', t('config.earWizard.reveal')));
      this.renderReveal(this.selection?.reveal());
      const apply = make('button', t('config.earWizard.apply'), {type: 'button'}); apply?.addEventListener?.('click', () => this.apply());
      const keep = make('button', t('config.earWizard.keep'), {type: 'button'}); keep?.addEventListener?.('click', () => { void this.cancel(); });
      append(this.container, apply, keep);
    }
    return this.container;
  }
}

export function mountEarSelectionWizard(container, options = {}) { return new EarSelectionWizard({container, ...options}).mount(); }
export default EarSelectionWizard;
