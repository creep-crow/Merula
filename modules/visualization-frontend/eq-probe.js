// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
import {t} from './i18n.js';

// Read the actual response, not an interpolation between SVG path vertices.
// This is a ruler only. It never mutates bands, the edit revision or focus.
export function attachResponseProbe(svg, makeSvg, toPlot) {
  const guide = makeSvg('g', {class: 'eq-probe', 'pointer-events': 'none', 'aria-hidden': 'true'});
  const line = makeSvg('path', {fill: 'none'});
  const dot = makeSvg('circle', {r: 4});
  const text = makeSvg('text', {});
  guide.append(line, dot, text);
  const number = new Intl.NumberFormat('en-US', {maximumFractionDigits: 1});
  let scale, frequency = 1000;
  svg.setAttribute('aria-description', t('config.eq.probe'));

  function clear() {
    guide.setAttribute('visibility', 'hidden');
    svg.setAttribute('aria-description', t('config.eq.probe'));
  }
  function show(hz) {
    frequency = Math.min(20000, Math.max(20, hz));
    const db = scale.response(frequency);
    if (!Number.isFinite(db)) { clear(); return; }
    const x = scale.x(frequency), y = scale.y(db);
    const side = x > (scale.left + scale.right) / 2 ? -1 : 1;
    const magnitude = Math.abs(db).toFixed(2);
    const gain = (magnitude === '0.00' ? '' : db < 0 ? '−' : '+') + magnitude;
    const value = number.format(frequency).replaceAll(',', ' ');
    line.setAttribute('d', 'M' + x + ' ' + scale.top + 'V' + scale.bottom);
    dot.setAttribute('cx', x);
    dot.setAttribute('cy', y);
    text.setAttribute('x', x + side * 10);
    text.setAttribute('y', y < scale.top + 38 ? y + 26 : y - 16);
    text.setAttribute('text-anchor', side > 0 ? 'start' : 'end');
    text.textContent = value + ' Hz  ' + gain + ' dB';
    // A redraw appends the band handles after the guide. Raise it while
    // inspecting a frequency so a neighbouring handle cannot cover the label.
    if (svg.lastElementChild !== guide) svg.append(guide);
    guide.setAttribute('visibility', 'visible');
    if (document.activeElement === svg) {
      svg.setAttribute('aria-description', t('config.eq.responseAt', {frequency: value, gain}));
    }
  }

  svg.addEventListener('pointermove', event => {
    if (!scale || event.pointerType !== 'mouse' || event.buttons ||
        event.target.closest?.('.eq-band-handle') || scale.editing()) {
      clear();
      return;
    }
    const point = toPlot(event.clientX, event.clientY);
    if (!point || point.x < scale.left || point.x > scale.right ||
        point.y < scale.top || point.y > scale.bottom) {
      clear();
      return;
    }
    show(scale.hz(point.x));
  });
  svg.addEventListener('pointerleave', clear);
  svg.addEventListener('pointerdown', clear);
  svg.addEventListener('blur', clear);
  svg.addEventListener('keydown', event => {
    if (!scale || event.target !== svg || event.ctrlKey || event.altKey || event.metaKey || scale.editing()) return;
    if (event.key === 'Escape') { clear(); return; }
    const direction = {ArrowLeft: -1, ArrowRight: 1}[event.key];
    if (!direction && !['Home', 'End'].includes(event.key)) return;
    event.preventDefault();
    if (event.key === 'Home') show(20);
    else if (event.key === 'End') show(20000);
    else show(frequency * 2 ** (direction / (event.shiftKey ? 48 : 12)));
  });
  return geometry => {
    scale = geometry;
    clear();
    if (svg.lastElementChild !== guide) {
      if (guide.parentElement === svg) guide.remove?.();
      svg.append(guide);
    }
  };
}
