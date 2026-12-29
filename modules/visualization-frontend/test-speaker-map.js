// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
import assert from 'node:assert/strict';
import {getLanguage, setLanguage} from './i18n.js';
import {deviceLayouts, outputLayouts} from './layout-presets.js';
import {mountSpeakerMap, speakerDirection, speakerLabel} from './speaker-map.js';
import {createConfigNavigator} from './configuration-nav.js';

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

  // Verify compact-viewport section jump bar behavior (<1260px).
  const originalWindow = globalThis.window;
  const originalMatchMedia = globalThis.matchMedia;
  const originalRaf = globalThis.requestAnimationFrame;
  const originalInnerHeight = globalThis.innerHeight;
  try {
    const windowListeners = new Map();
    globalThis.window = {
      addEventListener(key, fn) { windowListeners.set(key, fn); },
    };
    const mqlListeners = [];
    const desktopMql = {
      matches: false,
      addEventListener(key, fn) { if (key === 'change') mqlListeners.push(fn); },
    };
    globalThis.matchMedia = () => desktopMql;
    globalThis.requestAnimationFrame = fn => fn();
    globalThis.innerHeight = 844;

    const rail = element('aside');
    const figure = element('figure');
    const nav = element('nav');
    nav.scrollWidth = 600;
    nav.clientWidth = 540;
    nav.scrollLeft = 0;
    rail.offsetHeight = 43;
    rail.querySelector = sel => (sel === 'figure' ? figure : sel === 'nav' ? nav : null);

    const form = element('form');
    const fields = element('div');
    fields.parentElement = form;
    const eqSection = element('fieldset');
    eqSection.tagName = 'FIELDSET';
    eqSection.dataset.section = 'eq';
    const eqHeading = element('h2');
    eqHeading.tagName = 'H2';
    eqHeading.focus = opts => { document.activeElement = eqHeading; eqHeading.focusOpts = opts; };
    eqSection.querySelector = () => eqHeading;
    eqSection.getBoundingClientRect = () => ({top: 120, bottom: 520});
    eqSection.contains = node => node === eqHeading;

    const routingSection = element('details');
    routingSection.tagName = 'DETAILS';
    routingSection.open = false;
    routingSection.dataset.section = 'routing';
    const routingSummary = element('summary');
    routingSummary.tagName = 'SUMMARY';
    routingSummary.focus = opts => { document.activeElement = routingSummary; routingSummary.focusOpts = opts; };
    routingSection.querySelector = () => routingSummary;
    routingSection.getBoundingClientRect = () => ({top: 640, bottom: 920});
    routingSection.contains = node => node === routingSummary;

    const jsonSection = element('details');
    jsonSection.tagName = 'DETAILS';
    jsonSection.open = false;
    jsonSection.dataset.section = 'json';
    const jsonSummary = element('summary');
    jsonSummary.tagName = 'SUMMARY';
    jsonSection.querySelector = () => jsonSummary;
    jsonSection.getBoundingClientRect = () => ({top: 960, bottom: 1100});
    jsonSection.contains = () => false;

    fields.append(eqSection, routingSection);
    const calStub = element('details');
    calStub.querySelectorAll = () => [];
    fields.querySelector = sel => (sel === '[data-section="calibration"]' ? calStub : null);
    const topbar = {getBoundingClientRect: () => ({bottom: 44})};
    const pillOffsets = [0, 360, 490];
    let createdButtons = 0;
    globalThis.document = {
      createElement: tag => {
        const el = element(tag);
        el.tagName = tag.toUpperCase();
        if (tag === 'button') {
          el.offsetLeft = pillOffsets[createdButtons] ?? (createdButtons * 120);
          el.offsetWidth = createdButtons === 2 ? 110 : 120;
          createdButtons++;
        } else {
          el.offsetLeft = 0;
          el.offsetWidth = 120;
        }
        return el;
      },
      createElementNS: (_, tag) => element(tag),
      getElementById: id => (id === 'fullJsonDetails' ? jsonSection : null),
      querySelector: sel => (sel === '.merula-topbar' ? topbar : null),
    };

    const updateNav = createConfigNavigator(rail, fields);
    updateNav('7.1.4', ['L', 'R', 'C', 'LFE', 'Ls', 'Rs', 'Lrs', 'Rrs', 'Ltf', 'Rtf', 'Ltr', 'Rtr']);
    assert.equal(rail.hidden, false);
    assert.deepEqual(nav.children.map(btn => btn.dataset.jump), ['eq', 'routing', 'json']);
    assert.equal(nav.children[0].attr('aria-current'), 'location', 'Initial scroll-spy marks first section on compact viewport');

    // Tapping a collapsed <details> jump pill opens it, focuses summary with preventScroll, and marks active.
    nav.children[1].emit('click');
    assert.equal(routingSection.open, true);
    assert.equal(document.activeElement, routingSummary);
    assert.deepEqual(routingSummary.focusOpts, {preventScroll: true});
    assert.equal(routingSection.location, 'start');
    assert.equal(nav.children[1].attr('aria-current'), 'location');
    assert.equal(nav.children[0].attr('aria-current'), undefined);
    // At 540 px wide, routing pill (360..480) already fits without scrolling.
    assert.equal(nav.scrollLeft, 0);

    // Scrolling updates aria-current on compact viewports without desktop media match.
    eqSection.getBoundingClientRect = () => ({top: -400, bottom: -20});
    routingSection.getBoundingClientRect = () => ({top: 90, bottom: 420});
    windowListeners.get('scroll')?.();
    assert.equal(nav.children[1].attr('aria-current'), 'location');

    // Shrinking the rail from 540 px to 310 px re-runs revealPill even though the same pill stays active.
    nav.clientWidth = 310;
    windowListeners.get('resize')?.();
    assert.equal(nav.children[1].attr('aria-current'), 'location');
    assert.ok(nav.scrollLeft > 0, 'Shrinking viewport scrolls active pill into view');
    const activeLeft = nav.children[1].offsetLeft;
    const activeRight = activeLeft + nav.children[1].offsetWidth;
    assert.ok(
      activeLeft >= nav.scrollLeft && activeRight <= nav.scrollLeft + nav.clientWidth,
      `Expected active pill [${activeLeft}, ${activeRight}] within [${nav.scrollLeft}, ${nav.scrollLeft + nav.clientWidth}]`,
    );

    // Crossing the breakpoint from desktop (>=1260px) to compact (310px) also reveals the active pill.
    desktopMql.matches = true;
    nav.scrollLeft = 0;
    desktopMql.matches = false;
    for (const fn of mqlListeners) fn({matches: false});
    assert.ok(
      activeLeft >= nav.scrollLeft && activeRight <= nav.scrollLeft + nav.clientWidth,
      `Expected active pill [${activeLeft}, ${activeRight}] visible after breakpoint change, got [${nav.scrollLeft}, ${nav.scrollLeft + nav.clientWidth}]`,
    );

    // Clearing layout hides the jump bar.
    updateNav(null);
    assert.equal(rail.hidden, true);
    assert.equal(nav.children.length, 0);
  } finally {
    if (originalWindow === undefined) delete globalThis.window;
    else globalThis.window = originalWindow;
    if (originalMatchMedia === undefined) delete globalThis.matchMedia;
    else globalThis.matchMedia = originalMatchMedia;
    if (originalRaf === undefined) delete globalThis.requestAnimationFrame;
    else globalThis.requestAnimationFrame = originalRaf;
    if (originalInnerHeight === undefined) delete globalThis.innerHeight;
    else globalThis.innerHeight = originalInnerHeight;
  }
} finally {
  setLanguage(language);
  if (originalDocument === undefined) delete globalThis.document;
  else globalThis.document = originalDocument;
}
console.log('PASS speaker layout, LFE and stereo isolation, keyboard traversal and calibration destinations');
