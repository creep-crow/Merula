import SofaLibraryClient, {
  isLibraryEntryAccepted,
  libraryEntryRoleLabel,
  libraryEntryStatus,
  libraryEntryStatusLabel,
  normalizeLibraryEntryRole,
} from './sofa-library.js';
import {t} from './i18n.js';
import {formatSofaCatalogError, formatSofaCatalogPack} from './i18n-mappers.js';

const append = (parent, ...children) => parent?.append?.(...children);
const el = (tag, text = '', attrs = {}) => {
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
const accepted = isLibraryEntryAccepted;
const role = normalizeLibraryEntryRole;
export function isLibraryRoleApplicableForMode(entryOrRole, mode) {
  const entryRole = typeof entryOrRole === 'string' ? entryOrRole : role(entryOrRole);
  const activeMode = mode ?? 'hybrid';
  if (activeMode === 'brir') return entryRole === 'room';
  if (activeMode === 'hybrid') return entryRole === 'head';
  return false;
}
function modeMismatchNotice(entryRole) {
  return t(entryRole === 'room' ? 'config.sofaLibrary.roomRequiresBrir' : 'config.sofaLibrary.headRequiresHybrid');
}
const CATALOG_PHASE_KEYS = {
  downloading: 'config.sofaLibrary.catalogPhase.downloading',
  extracting: 'config.sofaLibrary.catalogPhase.extracting',
  scanning: 'config.sofaLibrary.catalogPhase.scanning',
  complete: 'config.sofaLibrary.catalogPhase.complete',
  cancelled: 'config.sofaLibrary.catalogPhase.cancelled',
  failed: 'config.sofaLibrary.catalogPhase.failed',
};

export class SofaLibraryPanel {
  constructor({container, client = new SofaLibraryClient(), getConfig = () => ({}), onChange = () => {}, onStartWizard = () => {}, onLibrariesChanged = () => {}, loadLibraries = null} = {}) {
    this.container = container;
    this.client = client;
    this.getConfig = getConfig;
    this.onChange = onChange;
    this.onStartWizard = typeof onStartWizard === 'function' ? onStartWizard : null;
    this.onLibrariesChanged = onLibrariesChanged;
    this.loadLibraries = typeof loadLibraries === 'function' ? loadLibraries : null;
    this.libraries = [];
    this.error = null;
    this.profileNotice = '';
    this.draftPath = '';
    this.draftName = '';
    this.catalogPacks = [];
    this.catalogDefaultRoot = '';
    this.catalogError = null;
    this.catalogOpen = false;
    this.selectedPackIds = new Set();
    this.catalogDestination = '';
    this.catalogAutoScan = true;
    this.catalogAck = false;
    this.downloadActive = false;
    this.activeDownloadId = null;
    this.downloadStatusText = '';
    this.downloadStatusTone = 'live';
    this.downloadProgressValue = 0;
    this.downloadProgressMax = 0;
    this.downloadCancelRequested = false;
  }
  async refreshCatalog() {
    if (typeof this.client?.catalog !== 'function') return this.catalogPacks;
    try {
      const result = await this.client.catalog();
      this.catalogPacks = Array.isArray(result?.packs) ? result.packs : [];
      this.catalogDefaultRoot = String(result?.defaultRoot ?? '');
      this.catalogError = null;
    } catch (error) {
      this.catalogError = error;
    }
    return this.catalogPacks;
  }
  async refresh(force = false) {
    try {
      const result = await (this.loadLibraries ? this.loadLibraries(force) : this.client.libraries());
      this.libraries = Array.isArray(result?.libraries) ? result.libraries : [];
      this.error = null;
    } catch (error) { this.error = error; }
    this.onLibrariesChanged(this.libraries);
    await this.refreshCatalog();
    this.render();
    return this.libraries;
  }
  updateCatalogStatusDom() {
    const statusEl = this.container?.querySelector?.('[data-sofa-catalog-status]');
    if (statusEl) {
      statusEl.textContent = this.downloadStatusText;
      statusEl.dataset.tone = this.downloadStatusTone;
    }
    const bar = this.container?.querySelector?.('[data-sofa-catalog-progress]');
    if (bar) {
      bar.hidden = !this.downloadActive;
      bar.max = Math.max(1, this.downloadProgressMax || 1);
      bar.value = Math.min(bar.max, this.downloadProgressValue || 0);
    }
  }
  async cancelActiveDownload() {
    this.downloadCancelRequested = true;
    if (this.activeDownloadId && typeof this.client?.cancelCatalogDownload === 'function') {
      await this.client.cancelCatalogDownload(this.activeDownloadId).catch(() => {});
    }
  }
  async downloadSelectedCatalog({packIds = [...this.selectedPackIds], destination = this.catalogDestination, autoScan = this.catalogAutoScan, acknowledgeLicense = this.catalogAck, intervalMs = 600} = {}) {
    const ids = (Array.isArray(packIds) ? packIds : []).filter(Boolean);
    if (!ids.length) {
      this.downloadStatusTone = 'error';
      this.downloadStatusText = t('config.sofaLibrary.catalogSelectFirst');
      this.render();
      return [];
    }
    if (!acknowledgeLicense) {
      this.downloadStatusTone = 'error';
      this.downloadStatusText = t('config.sofaLibrary.catalogAckRequired');
      this.render();
      return [];
    }
    const cleanRoot = String(destination ?? '').trim().replace(/^"(.*)"$/, '$1').trim().replace(/[\\/]+$/, '');
    this.downloadActive = true;
    this.downloadCancelRequested = false;
    this.downloadStatusTone = 'live';
    this.catalogOpen = true;
    this.render();
    const outcomes = [];
    let completedPacks = 0;
    try {
      for (let i = 0; i < ids.length; i += 1) {
        if (this.downloadCancelRequested) break;
        const packId = ids[i];
        const pack = this.catalogPacks.find(item => item.id === packId);
        const packName = pack?.name ?? packId;
        const displayPackName = pack ? formatSofaCatalogPack(pack).name : packId;
        const packDest = cleanRoot ? `${cleanRoot}/${packId}` : '';
        const started = await this.client.startCatalogDownload({packId, destination: packDest, name: packName, autoScan, acknowledgeLicense: true});
        this.activeDownloadId = started?.downloadId ?? null;
        const finalState = typeof this.client?.waitCatalogDownload === 'function' && this.activeDownloadId
          ? await this.client.waitCatalogDownload(this.activeDownloadId, {
            intervalMs,
            onProgress: state => {
              const phaseKey = CATALOG_PHASE_KEYS[String(state?.status ?? 'downloading').toLowerCase()] ?? CATALOG_PHASE_KEYS.downloading;
              const phase = t(phaseKey);
              this.downloadProgressValue = Number(state?.completed ?? 0);
              this.downloadProgressMax = Number(state?.total ?? pack?.subjectCount ?? 1);
              this.downloadStatusText = t('config.sofaLibrary.catalogProgress', {
                index: i + 1,
                totalPacks: ids.length,
                name: displayPackName,
                phase,
                completed: this.downloadProgressValue,
                total: this.downloadProgressMax,
                file: state?.currentFile ? String(state.currentFile) : '',
              });
              this.updateCatalogStatusDom();
            },
          })
          : started;
        outcomes.push(finalState);
        const status = String(finalState?.status ?? '').toLowerCase();
        if (status === 'complete' || status === 'completed' || status === 'done') {
          completedPacks += 1;
        } else if (status === 'cancelled') {
          this.downloadStatusTone = 'live';
          this.downloadStatusText = t('config.sofaLibrary.catalogPhase.cancelled');
          break;
        } else if (status === 'failed' || status === 'error') {
          const code = finalState?.error || 'CatalogDownloadFailed';
          throw Object.assign(new Error(code), {code});
        }
      }
      if (!this.downloadCancelRequested && completedPacks > 0) {
        this.downloadStatusTone = 'live';
        this.downloadStatusText = t('config.sofaLibrary.catalogDone', {count: completedPacks});
      }
      await this.refresh(true);
      return outcomes;
    } catch (error) {
      this.downloadStatusTone = 'error';
      this.downloadStatusText = formatSofaCatalogError(error);
      this.render();
      throw error;
    } finally {
      this.downloadActive = false;
      this.activeDownloadId = null;
      this.render();
    }
  }
  async scan(input, name = '', enabled = true) {
    const raw = String(input ?? '').trim();
    const trimmed = raw.replace(/^"(.*)"$/, '$1').trim();
    const cleanName = String(name ?? '').trim();
    this.draftPath = trimmed;
    this.draftName = cleanName;
    const isFile = /\.sofa$/i.test(trimmed);
    try {
      const result = await this.client.scan([{path: trimmed, kind: isFile ? 'file' : 'directory'}], {root: isFile ? undefined : trimmed, name: cleanName, enabled});
      if (result?.library) this.libraries = [...this.libraries.filter(item => item.id !== result.library.id), result.library];
      this.draftPath = '';
      this.draftName = '';
      await this.refresh(true);
      return result;
    } catch (error) {
      this.error = error;
      this.render();
      throw error;
    }
  }
  setProfile(entry) {
    const config = this.getConfig() ?? {};
    const mode = config.binaural?.mode ?? 'hybrid';
    const entryRole = role(entry);
    const path = entry?.path ?? entry?.sofaPath;
    if (!path) return false;
    if (!isLibraryRoleApplicableForMode(entryRole, mode)) {
      this.profileNotice = modeMismatchNotice(entryRole);
      this.render();
      return false;
    }
    this.profileNotice = '';
    if (config.binaural) config.binaural[entryRole === 'room' ? 'brirFile' : 'sofaFile'] = path;
    this.onChange(config, entry);
    this.render();
    return true;
  }
  render() {
    if (!this.container || !globalThis.document?.createElement) return this.container;
    this.container.replaceChildren?.();
    const heading = el('h3', t('config.sofaLibrary.title'));
    const form = el('form', '', {className: 'sofa-library-import', dataset: {'sofaLibraryForm': 'true'}});
    const path = el('input', '', {type: 'text', placeholder: t('config.sofaLibrary.path'), dataset: {'sofaLibraryInput': 'path'}, 'aria-label': t('config.sofaLibrary.path')});
    const name = el('input', '', {type: 'text', placeholder: t('config.sofaLibrary.name'), dataset: {'sofaLibraryInput': 'name'}, 'aria-label': t('config.sofaLibrary.name')});
    if (path) {
      path.value = this.draftPath;
      path.addEventListener?.('input', () => { this.draftPath = String(path.value ?? ''); });
    }
    if (name) {
      name.value = this.draftName;
      name.addEventListener?.('input', () => { this.draftName = String(name.value ?? ''); });
    }
    const submit = el('button', t('config.sofaLibrary.scan'), {type: 'submit', dataset: {'sofaLibraryAction': 'scan'}});
    const refresh = el('button', t('config.sofaLibrary.refresh'), {type: 'button', dataset: {'sofaLibraryAction': 'refresh'}});
    append(form, path, name, submit, refresh);
    form?.addEventListener?.('submit', async event => {
      event.preventDefault?.();
      if (!String(path?.value ?? '').trim()) return;
      submit.disabled = true;
      try { await this.scan(String(path.value).trim(), String(name?.value ?? '').trim()); } catch { /* render() already exposes the localized error */ } finally { submit.disabled = false; }
    });
    refresh?.addEventListener?.('click', async () => {
      refresh.disabled = true;
      try { await this.refresh(true); } finally { refresh.disabled = false; }
    });
    append(this.container, heading, form);
    if (this.error) append(this.container, el('p', t('config.sofaLibrary.loadFailed', {error: formatSofaCatalogError(this.error)}), {className: 'sofa-library-error'}));
    if (this.profileNotice) append(this.container, el('p', this.profileNotice, {className: 'sofa-library-notice', role: 'status', dataset: {'sofaLibraryNotice': 'true'}}));
    if (typeof this.client?.catalog === 'function' || this.catalogPacks.length > 0) {
      const disclosure = el('details', '', {className: 'sofa-catalog-disclosure', dataset: {'sofaCatalog': 'true'}});
      if (disclosure && this.catalogOpen) disclosure.open = true;
      disclosure?.addEventListener?.('toggle', () => { this.catalogOpen = Boolean(disclosure.open); });
      const summaryEl = el('summary', t('config.sofaLibrary.catalogTitle'));
      const hintEl = el('p', t('config.sofaLibrary.catalogHint'), {className: 'sofa-catalog-hint'});
      append(disclosure, summaryEl, hintEl);
      if (this.catalogError) {
        append(disclosure, el('p', t('config.sofaLibrary.catalogUnavailable', {error: formatSofaCatalogError(this.catalogError)}), {className: 'sofa-library-error'}));
      } else {
        const packList = el('div', '', {className: 'sofa-catalog-list'});
        for (const pack of this.catalogPacks) {
          const localizedPack = formatSofaCatalogPack(pack);
          const row = el('div', '', {className: 'sofa-catalog-row', dataset: {'catalogPackId': pack.id}});
          const label = el('label', '', {className: 'sofa-catalog-choice'});
          const box = el('input', '', {type: 'checkbox', dataset: {'sofaCatalogPack': pack.id}});
          if (box) {
            box.checked = this.selectedPackIds.has(pack.id);
            box.disabled = this.downloadActive;
            box.addEventListener?.('change', () => {
              if (box.checked) this.selectedPackIds.add(pack.id);
              else this.selectedPackIds.delete(pack.id);
            });
          }
          const titleText = el('span', localizedPack.name, {className: 'sofa-catalog-name'});
          append(label, box, titleText);
          const khz = Number(pack.sampleRateHz || 48000) / 1000;
          const metaParts = [
            t('config.sofaLibrary.catalogMeta', {subjects: pack.subjectCount ?? 0, khz, mb: pack.approxSizeMb ?? 0, region: localizedPack.region}),
            pack.recommendedForChinese ? t('config.sofaLibrary.catalogRecommended') : '',
            pack.commercialSafe ? t('config.sofaLibrary.catalogCommercialOk') : t('config.sofaLibrary.catalogNonCommercial'),
            pack.installed ? t('config.sofaLibrary.catalogInstalled', {count: pack.installedFiles ?? 0}) : '',
          ].filter(Boolean);
          const meta = el('p', metaParts.join(' · '), {className: 'sofa-catalog-meta'});
          const licLine = el('p', '', {className: 'sofa-catalog-license'});
          const licText = el('span', t('config.sofaLibrary.catalogLicense', {license: localizedPack.license}));
          append(licLine, licText);
          if (pack.sourceUrl) {
            const link = el('a', t('config.sofaLibrary.catalogSource'), {href: pack.sourceUrl, target: '_blank', rel: 'noopener noreferrer', className: 'sofa-catalog-link'});
            append(licLine, el('span', ' · '), link);
          }
          append(row, label, meta, licLine);
          append(packList, row);
        }
        const optionsBox = el('div', '', {className: 'sofa-catalog-options'});
        const destInput = el('input', '', {type: 'text', placeholder: this.catalogDefaultRoot ? `${t('config.sofaLibrary.catalogDestination')} (${this.catalogDefaultRoot})` : t('config.sofaLibrary.catalogDestination'), dataset: {'sofaCatalogDestination': 'true'}, 'aria-label': t('config.sofaLibrary.catalogDestination')});
        if (destInput) {
          destInput.value = this.catalogDestination;
          destInput.disabled = this.downloadActive;
          destInput.addEventListener?.('input', () => { this.catalogDestination = String(destInput.value ?? ''); });
        }
        const autoScanLabel = el('label', '', {className: 'sofa-catalog-check'});
        const autoScanBox = el('input', '', {type: 'checkbox', dataset: {'sofaCatalogAutoScan': 'true'}});
        if (autoScanBox) {
          autoScanBox.checked = this.catalogAutoScan;
          autoScanBox.disabled = this.downloadActive;
          autoScanBox.addEventListener?.('change', () => { this.catalogAutoScan = Boolean(autoScanBox.checked); });
        }
        append(autoScanLabel, autoScanBox, el('span', t('config.sofaLibrary.catalogAutoScan')));
        const ackLabel = el('label', '', {className: 'sofa-catalog-check'});
        const ackBox = el('input', '', {type: 'checkbox', dataset: {'sofaCatalogAck': 'true'}});
        if (ackBox) {
          ackBox.checked = this.catalogAck;
          ackBox.disabled = this.downloadActive;
          ackBox.addEventListener?.('change', () => { this.catalogAck = Boolean(ackBox.checked); });
        }
        append(ackLabel, ackBox, el('span', t('config.sofaLibrary.catalogAck')));
        const actions = el('div', '', {className: 'sofa-catalog-controls'});
        const downloadBtn = el('button', t('config.sofaLibrary.catalogDownload'), {type: 'button', dataset: {'sofaCatalogAction': 'download'}});
        if (downloadBtn) {
          downloadBtn.disabled = this.downloadActive;
          downloadBtn.addEventListener?.('click', () => { void this.downloadSelectedCatalog().catch(() => {}); });
        }
        append(actions, downloadBtn);
        if (this.downloadActive) {
          const cancelBtn = el('button', t('config.sofaLibrary.catalogCancel'), {type: 'button', dataset: {'sofaCatalogAction': 'cancel'}});
          cancelBtn?.addEventListener?.('click', () => { void this.cancelActiveDownload(); });
          append(actions, cancelBtn);
        }
        const progress = el('progress', '', {className: 'sofa-catalog-progress', dataset: {'sofaCatalogProgress': 'true'}});
        if (progress) {
          progress.hidden = !this.downloadActive;
          progress.max = Math.max(1, this.downloadProgressMax || 1);
          progress.value = Math.min(progress.max, this.downloadProgressValue || 0);
        }
        const statusEl = el('p', this.downloadStatusText, {className: 'sofa-catalog-status', role: 'status', dataset: {'sofaCatalogStatus': 'true', tone: this.downloadStatusTone}});
        append(optionsBox, destInput, autoScanLabel, ackLabel, actions, progress, statusEl);
        append(disclosure, packList, optionsBox);
      }
      append(this.container, disclosure);
    }
    const activeMode = this.getConfig()?.binaural?.mode ?? 'hybrid';
    const showWizard = activeMode === 'hybrid' && typeof this.onStartWizard === 'function';
    const list = el('div', '', {className: 'sofa-library-list', dataset: {'sofaLibraryList': 'true'}});
    for (const library of this.libraries) {
      const entries = Array.isArray(library.results) ? library.results : [];
      const heads = entries.filter(item => role(item) === 'head');
      const rooms = entries.filter(item => role(item) === 'room');
      const row = el('section', '', {
        className: 'sofa-library-row',
        dataset: {
          libraryId: library.id,
          ...(library.revision != null ? {libraryRevision: String(library.revision)} : {}),
        },
      });
      const title = el('h4', String(library.name ?? library.id ?? ''));
      const summary = el('p', t('config.sofaLibrary.summary', {headAccepted: heads.filter(accepted).length, headRejected: heads.length - heads.filter(accepted).length, roomAccepted: rooms.filter(accepted).length, roomRejected: rooms.length - rooms.filter(accepted).length}));
      const controls = el('div', '', {className: 'sofa-library-controls'});
      const toggle = el('button', library.enabled === false ? t('config.sofaLibrary.enable') : t('config.sofaLibrary.disable'), {type: 'button', dataset: {'sofaLibraryAction': 'toggle'}});
      const rescan = el('button', t('config.sofaLibrary.rescan'), {type: 'button', dataset: {'sofaLibraryAction': 'rescan'}});
      const remove = el('button', t('config.sofaLibrary.remove'), {type: 'button', dataset: {'sofaLibraryAction': 'remove'}});
      append(controls, toggle, rescan, remove);
      const runAction = async action => {
        try { await action(); this.error = null; await this.refresh(true); }
        catch (error) { this.error = error; this.render(); }
      };
      toggle?.addEventListener?.('click', () => runAction(() => this.client.update(library.id, {enabled: library.enabled === false, revision: library.revision})));
      rescan?.addEventListener?.('click', () => runAction(() => this.client.rescan(library.id, {})));
      remove?.addEventListener?.('click', () => runAction(() => this.client.remove(library.id, {revision: library.revision})));
      append(row, title, summary, controls);
      const entryList = el('ul', '', {className: 'sofa-library-entries'});
      for (const entry of entries) {
        const entryRole = role(entry);
        const item = el('li', '', {
          dataset: {role: entryRole, status: libraryEntryStatus(entry)},
        });
        const pathLabel = el('span', `${entry.path ?? ''} · ${libraryEntryRoleLabel(entry)} · ${libraryEntryStatusLabel(entry)}`, {className: 'sofa-library-entry-path'});
        if (accepted(entry)) {
          const applicable = isLibraryRoleApplicableForMode(entryRole, activeMode);
          const mismatch = applicable ? '' : modeMismatchNotice(entryRole);
          const use = el('button', t('config.sofaLibrary.useProfile'), {
            type: 'button',
            title: mismatch || undefined,
            'aria-disabled': applicable ? undefined : 'true',
            dataset: {'sofaLibraryAction': 'use', 'sofaEntryRole': entryRole, ...(applicable ? {} : {'modeMismatch': 'true'})},
          });
          if (use) {
            use.disabled = !applicable;
            use.addEventListener?.('click', () => this.setProfile(entry));
          }
          if (mismatch) {
            const meta = el('div', '', {className: 'sofa-library-entry-meta'});
            append(meta, pathLabel, el('small', mismatch, {className: 'sofa-library-mode-hint'}));
            append(item, meta, use);
          } else {
            append(item, pathLabel, use);
          }
        } else {
          append(item, pathLabel);
        }
        append(entryList, item);
      }
      append(row, entryList);
      if (showWizard && heads.some(accepted)) {
        const start = el('button', t('config.sofaLibrary.startWizard'), {type: 'button', dataset: {'sofaLibraryAction': 'wizard'}});
        start?.addEventListener?.('click', () => this.onStartWizard(heads.filter(accepted)));
        append(row, start);
      }
      append(list, row);
    }
    append(this.container, list);
    return this.container;
  }
}

export function mountSofaLibraryPanel(container, options = {}) {
  const panel = new SofaLibraryPanel({container, ...options});
  panel.render();
  if (options.load !== false) panel.refresh();
  return panel;
}
export default SofaLibraryPanel;
