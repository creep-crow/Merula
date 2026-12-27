// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
import assert from 'node:assert/strict';
import {getLanguage, setLanguage} from './i18n.js';
import {deviceLayouts, outputLayouts} from './layout-presets.js';
import {mountSpeakerMap, speakerDirection, speakerLabel} from './speaker-map.js';

const language = getLanguage();
const originalDocument = globalThis.document;
const all = [...deviceLayouts, ...outputLayouts];

function element(tag) {
  const events = new Map();
  const attrs = new Map();
  return {
    tag, dataset: {}, children: [],
    append(...children) {
      for (const node of children) if (typeof node === 'object') node.parentNode = this;
      this.children.push(...children);
    },
    replaceChildren(...children) { this.children = []; this.append(...children); },
    setAttribute(key, value) { attrs.set(key, String(value)); },
    removeAttribute(key) { attrs.delete(key); },
    toggleAttribute(key, present) { if (present) attrs.set(key, ''); else attrs.delete(key); },
    attr(key) { return attrs.get(key); },
    addEventListener(key, callback) {
      if (!events.has(key)) events.set(key, []);
      events.get(key).push(callback);
    },
    emit(key, props = {}) {
      let prevented = false;
      for (const fn of events.get(key) ?? []) fn({target: this, preventDefault() { prevented = true; }, ...props});
      return prevented;
    },
    focus() {
      document.activeElement = this;
      this.emit('focus');
    },
    scrollIntoView(options) { this.location = options.block; },
  };
}

try {
  globalThis.document = {createElement: element, createElementNS: (_, tag) => element(tag)};
  for (const {id, channels} of all) {
    const matrix = element('details');
    const rows = channels.map((channel, index) => {
      const row = element('tr');
      row.dataset.channel = channel;
      const name = element('th');
      name.closest = () => row;
      name.id = 'calChannel' + index;
      row.querySelector = () => name;
      return row;
    });
    matrix.querySelectorAll = () => rows;
    const figure = element('figure');
    for (const locale of ['en', 'zh']) {
      setLanguage(locale);
      for (const channel of channels) {
        const label = speakerLabel(id, channel);
        assert.ok(label && !label.startsWith('channels.'), locale + ' ' + id + ' ' + channel);
      }
    }

    mountSpeakerMap(figure, matrix, id, channels);
    const [heading, plot, caption] = figure.children;
    const points = plot.children.filter(node => node.dataset.speaker);
    const buttons = [...points, ...heading.children.filter(node => node.dataset.speaker)];
    assert.equal(buttons.length, channels.length, 'One map target per physical calibration row');
    assert.equal(points.some(node => node.dataset.speaker === 'LFE'), false);
    assert.equal(points.filter(node => node.attr('tabindex') === '0').length, 1);
    points[0].focus();
    assert.equal(points[0].emit('keydown', {key: 'ArrowLeft'}), true);
    assert.equal(document.activeElement, points.at(-1));
    assert.equal(points.at(-1).emit('keydown', {key: 'ArrowRight'}), true);
    assert.equal(document.activeElement, points[0]);
    assert.equal(points[0].emit('keydown', {key: 'Tab'}), false);

    for (const node of buttons) {
      const channel = node.dataset.speaker;
      const row = rows[channels.indexOf(channel)];
      const name = row.querySelector('th');
      assert.equal(node.attr('aria-controls'), name.id);
      matrix.open = false;
      node.emit('pointerenter');
      assert.equal(matrix.open, false, 'Pointing only previews the channel');
      assert.equal(row.attr('data-located'), '');
      assert.ok(!caption.textContent.includes('undefined'));
      if (channel === 'LFE' || id === '2.0') assert.ok(!caption.textContent.includes('°'));
      if (node.tag === 'button') node.emit('click');
      else assert.ok(node.emit('keydown', {key: 'Enter'}));
      assert.equal(matrix.open, true);
      assert.equal(document.activeElement, name);
      assert.equal(row.location, 'center');
      assert.equal(rows.filter(r => r.attr('data-located') !== undefined).length, 1);
    }
  }
  for (const {id, channels} of outputLayouts) {
    for (const channel of channels) {
      const result = speakerDirection(id, channel);
      if (channel === 'LFE') { assert.equal(result, null); continue; }
      const height = channel[1] === 't';
      assert.equal(result.elevation, height ? 45 : 0);
      assert.ok(Math.abs(Math.hypot(...result.node) - (height ? 41 : 80)) < 1e-6);
      assert.equal(Math.sign(result.azimuth), channel === 'C' ? 0 : channel.startsWith('L') ? -1 : 1);
    }
    assert.equal(speakerDirection(id, 'Rs').azimuth, id.startsWith('5.') ? 110 : 90);
  }
  assert.equal(speakerDirection('2.0', 'L'), null);
  assert.equal(speakerDirection('9.1.6', 'Rw').azimuth, 60);
  assert.equal(speakerDirection('9.1.6', 'Ltr').azimuth, -150);
  assert.equal(speakerDirection('9.1.6', 'Rtm').azimuth, 90);
} finally {
  setLanguage(language);
  if (originalDocument === undefined) delete globalThis.document;
  else globalThis.document = originalDocument;
}
console.log('PASS speaker layout, LFE and stereo isolation, keyboard traversal and calibration destinations');
