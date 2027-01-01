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
  'headphone-calibration': 'config.binaural.calibrationGroup',
  layout: 'config.group.speakerLayout',
  loudness: 'config.loudness.title',
  routing: 'config.group.routing',
  'advanced-audio': 'config.nav.advanced',
  developer: 'config.nav.developer',
  json: 'config.nav.json',
};

// Use the editor's rendered order, including conditional WASAPI, ASIO,
// convolution and headphone controls. Nothing here reads the host or writes DSP.
export function createConfigNavigator(rail, fields) {
  if (!rail) return () => {};
  const map = rail.querySelector('figure');
  const nav = rail.querySelector('nav');
  let links = [], active, pending = false, needsReveal = false, lastNavWidth = 0;
  const desktop = typeof matchMedia === 'function' ? matchMedia('(min-width: 1260px)') : {matches: false};
  const topbar = document.querySelector?.('.merula-topbar');

  function syncOverflow() {
    if (desktop.matches || rail.hidden || !nav ||
        typeof nav.scrollWidth !== 'number' || typeof nav.clientWidth !== 'number') {
      rail.removeAttribute?.('data-overflow-start');
      rail.removeAttribute?.('data-overflow-end');
      return;
    }
    const maxScroll = Math.max(0, nav.scrollWidth - nav.clientWidth);
    const scrollLeft = typeof nav.scrollLeft === 'number' ? nav.scrollLeft : 0;
    if (maxScroll > 1 && scrollLeft > 1) rail.setAttribute?.('data-overflow-start', 'true');
    else rail.removeAttribute?.('data-overflow-start');
    if (maxScroll > 1 && scrollLeft < maxScroll - 1) rail.setAttribute?.('data-overflow-end', 'true');
    else rail.removeAttribute?.('data-overflow-end');
  }

  function revealPill(link) {
    if (!link || desktop.matches || !nav || typeof nav.scrollWidth !== 'number') {
      syncOverflow();
      return;
    }
    if (nav.scrollWidth <= nav.clientWidth) {
      if (typeof nav.scrollLeft === 'number' && nav.scrollLeft !== 0) nav.scrollLeft = 0;
      syncOverflow();
      return;
    }
    const left = link.offsetLeft;
    const right = left + link.offsetWidth;
    const viewLeft = nav.scrollLeft;
    const viewRight = viewLeft + nav.clientWidth;
    if (left < viewLeft + 12) {
      nav.scrollLeft = Math.max(0, left - 12);
    } else if (right > viewRight - 12) {
      nav.scrollLeft = Math.min(nav.scrollWidth - nav.clientWidth, right - nav.clientWidth + 12);
    }
    syncOverflow();
  }

  function mark(link, forceReveal = false) {
    if (link === active) {
      if (forceReveal) revealPill(link);
      return;
    }
    active?.removeAttribute('aria-current');
    link?.setAttribute('aria-current', 'location');
    active = link;
    revealPill(link);
  }

  function follow() {
    pending = false;
    if (!links.length || rail.hidden) {
      syncOverflow();
      return;
    }
    const navWidth = nav?.clientWidth ?? 0;
    const shouldReveal = needsReveal || navWidth !== lastNavWidth;
    needsReveal = false;
    lastNavWidth = navWidth;
    const topbarBottom = topbar?.getBoundingClientRect?.().bottom ?? 0;
    const top = desktop.matches
      ? topbarBottom + 72
      : topbarBottom + (rail.offsetHeight || 52) + 28;
    let current = links[0];
    for (const section of links) {
      if (section.target.getBoundingClientRect().top > top) break;
      current = section;
    }
    // Small sections near the end of the form can never reach the top edge.
    // In that case retain the explicitly focused location while it is visible.
    const focus = links.find(({target}) => target.contains?.(document.activeElement));
    if (focus && focus.target.getBoundingClientRect().bottom > top &&
        focus.target.getBoundingClientRect().top < innerHeight - 65) current = focus;
    mark(current.button, shouldReveal);
    syncOverflow();
  }

  function schedule() {
    if (!pending && !rail.hidden && links.length) {
      pending = true;
      requestAnimationFrame(follow);
    }
  }
  function scheduleReveal() {
    needsReveal = true;
    schedule();
  }
  nav?.addEventListener?.('scroll', syncOverflow, {passive: true});
  window.addEventListener('scroll', schedule, {passive: true});
  window.addEventListener('resize', scheduleReveal);
  if (typeof desktop.addEventListener === 'function') {
    desktop.addEventListener('change', scheduleReveal);
  } else if (typeof desktop.addListener === 'function') {
    desktop.addListener(scheduleReveal);
  }
  fields.parentElement?.addEventListener('toggle', schedule, true);
  fields.parentElement?.addEventListener('focusin', schedule);
  if (typeof ResizeObserver === 'function') {
    const observer = new ResizeObserver(entries => {
      if (!entries?.length || entries.some(entry => entry.target === rail || entry.target === nav)) {
        needsReveal = true;
      }
      schedule();
    });
    observer.observe(fields);
    observer.observe(rail);
    if (nav) observer.observe(nav);
  }

  return function update(layout, labels) {
    links = [];
    active = null;
    needsReveal = false;
    lastNavWidth = nav?.clientWidth ?? 0;
    rail.hidden = !layout;
    nav.replaceChildren();
    map.replaceChildren();
    if (!layout) {
      syncOverflow();
      return;
    }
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
        mark(button, true);
      });
    }
    mountSpeakerMap(map, fields.querySelector('[data-section="calibration"]'), layout, labels);
    syncOverflow();
    schedule();
  };
}
