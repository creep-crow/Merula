// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
import {t} from './i18n.js';
import {mountSpeakerMap} from './speaker-map.js';

const sections = {
  eq: 'config.group.eq',
  calibration: 'config.nav.calibration',
  master: 'config.nav.master',
  convolution: 'config.nav.convolution',
  device: 'config.nav.device',
  binaural: 'config.binaural.title',
  profiles: 'config.nav.profiles',
  layout: 'config.group.speakerLayout',
  routing: 'config.group.routing',
  'advanced-audio': 'config.nav.advanced',
  'auto-switch': 'config.nav.autoSwitch',
  developer: 'config.nav.developer',
  json: 'config.nav.json',
};

// Use the editor's rendered order, including conditional WASAPI, ASIO,
// convolution and headphone controls. Nothing here reads the host or writes DSP.
export function createConfigNavigator(rail, fields) {
  if (!rail) return () => {};
  const map = rail.querySelector('figure');
  const nav = rail.querySelector('nav');
  let links = [], active, pending = false;
  const desktop = matchMedia('(min-width: 1260px)');
  const topbar = document.querySelector('.merula-topbar');

  function mark(link) {
    if (link === active) return;
    active?.removeAttribute('aria-current');
    link?.setAttribute('aria-current', 'location');
    active = link;
  }

  function follow() {
    pending = false;
    if (!links.length || !desktop.matches) return;
    const top = topbar.getBoundingClientRect().bottom + 72;
    let current = links[0];
    for (const section of links) {
      if (section.target.getBoundingClientRect().top > top) break;
      current = section;
    }
    // Small sections near the end of the form can never reach the top edge.
    // In that case retain the explicitly focused location while it is visible.
    const focus = links.find(({target}) => target.contains(document.activeElement));
    if (focus && focus.target.getBoundingClientRect().bottom > top &&
        focus.target.getBoundingClientRect().top < innerHeight - 65) current = focus;
    mark(current.button);
  }

  function schedule() {
    if (!pending && desktop.matches && links.length) {
      pending = true;
      requestAnimationFrame(follow);
    }
  }
  window.addEventListener('scroll', schedule, {passive: true});
  window.addEventListener('resize', schedule);
  fields.parentElement.addEventListener('toggle', schedule, true);
  fields.parentElement.addEventListener('focusin', schedule);
  const observer = new ResizeObserver(schedule);
  observer.observe(fields);

  return function update(layout, labels) {
    links = [];
    active = null;
    rail.hidden = !layout;
    nav.replaceChildren();
    map.replaceChildren();
    if (!layout) return;
    const targets = [...fields.children, document.getElementById('fullJsonDetails')];
    for (const target of targets) {
      const key = target.dataset.section;
      if (!Object.hasOwn(sections, key)) continue;
      target.id ||= 'config-' + key;
      const button = document.createElement('button');
      button.type = 'button';
      button.dataset.jump = key;
      button.setAttribute('aria-controls', target.id);
      const icon = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
      icon.setAttribute('class', 'icon');
      icon.setAttribute('aria-hidden', 'true');
      const use = document.createElementNS(icon.namespaceURI, 'use');
      use.setAttribute('href', 'assets/controls.svg#nav-' + key);
      icon.append(use);
      button.append(icon, t(sections[key]));
      nav.append(button);
      links.push({target, button});
      button.addEventListener('click', () => {
        if (target.tagName === 'DETAILS') target.open = true;
        const heading = target.querySelector('summary, h2, legend:not(.sr-only)');
        if (heading) {
          if (heading.tagName !== 'SUMMARY') heading.tabIndex = -1;
          heading.focus({preventScroll: true});
        }
        target.scrollIntoView({block: 'start', inline: 'nearest'});
        mark(button);
      });
    }
    mountSpeakerMap(map, fields.querySelector('[data-section="calibration"]'), layout, labels);
    schedule();
  };
}
