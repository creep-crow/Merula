import SofaLibraryClient, {isLibraryEntryAccepted, libraryEntryStatusLabel, normalizeLibraryEntryRole} from './sofa-library.js';
import {t} from './i18n.js';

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

export class SofaLibraryPanel {
  constructor({container, client = new SofaLibraryClient(), getConfig = () => ({}), onChange = () => {}, onStartWizard = () => {}, loadLibraries = null} = {}) {
    this.container = container;
    this.client = client;
    this.getConfig = getConfig;
    this.onChange = onChange;
    this.onStartWizard = onStartWizard;
    this.loadLibraries = typeof loadLibraries === 'function' ? loadLibraries : null;
    this.libraries = [];
    this.error = null;
    this.draftPath = '';
    this.draftName = '';
  }
  async refresh(force = false) {
    try {
      const result = await (this.loadLibraries ? this.loadLibraries(force) : this.client.libraries());
      this.libraries = Array.isArray(result?.libraries) ? result.libraries : [];
      this.error = null;
    } catch (error) { this.error = error; }
    this.render();
    return this.libraries;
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
    const mode = config.binaural?.mode;
    const path = entry?.path ?? entry?.sofaPath;
    if (!path) return;
    if (config.binaural) config.binaural[mode === 'brir' || role(entry) === 'room' ? 'brirFile' : 'sofaFile'] = path;
    this.onChange(config, entry);
    this.render();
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
    if (this.error) append(this.container, el('p', t('config.sofaLibrary.loadFailed', {error: this.error.message ?? ''}), {className: 'sofa-library-error'}));
    const list = el('div', '', {className: 'sofa-library-list', dataset: {'sofaLibraryList': 'true'}});
    for (const library of this.libraries) {
      const entries = Array.isArray(library.results) ? library.results : [];
      const heads = entries.filter(item => role(item) === 'head');
      const rooms = entries.filter(item => role(item) === 'room');
      const row = el('section', '', {className: 'sofa-library-row', dataset: {'libraryId': library.id}});
      const title = el('h4', `${library.name ?? library.id} · ${library.revision ?? ''}`);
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
        const item = el('li', `${entry.path ?? ''} · ${role(entry)} · ${libraryEntryStatusLabel(entry)}`);
        if (accepted(entry)) {
          const use = el('button', t('config.sofaLibrary.useProfile'), {type: 'button', dataset: {'sofaLibraryAction': 'use'}});
          use?.addEventListener?.('click', () => this.setProfile(entry));
          append(item, use);
        }
        append(entryList, item);
      }
      append(row, entryList);
      if (heads.some(accepted)) {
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
