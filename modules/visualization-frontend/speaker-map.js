// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
import {t} from './i18n.js';

// Same listener-space convention as telemetry.Engine.layout(). This is the
// proposed output bus. It need not be the layout of the running session.
const bearings = Object.freeze({
  L: -30, R: 30, C: 0, Lw: -60, Rw: 60, Ls: -90, Rs: 90,
  Lrs: -150, Rrs: 150, Ltf: -30, Rtf: 30, Ltm: -90, Rtm: 90, Ltr: -150, Rtr: 150,
});

export function speakerDirection(layout, channel) {
  if (layout === '2.0' || !Object.hasOwn(bearings, channel)) return null;
  const surround = channel === 'Ls' || channel === 'Rs';
  const azimuth = surround && layout.startsWith('5.') ? Math.sign(bearings[channel]) * 110 : bearings[channel];
  const elevation = channel[1] === 't' ? 45 : 0;
  const radians = azimuth * Math.PI / 180;
  const point = r => [r * Math.sin(radians), -r * Math.cos(radians)];
  // The two middle-height labels leave the horizontal axis clear for Ls/Rs.
  const label = elevation && Math.abs(azimuth) === 90 ? [Math.sign(azimuth) * 52, -15] :
    point(elevation ? 60 : 101);
  return {azimuth, elevation, node: point(elevation ? 41 : 80), label};
}

export function speakerLabel(layout, channel) {
  const key = layout === '2.0' ? 'stereo' + channel : channel;
  return t(`channels.${key}`);
}

function angle(degrees) {
  return (degrees > 0 ? '+' : degrees < 0 ? '−' : '') + Math.abs(degrees) + '°';
}

function svg(tag, attributes = {}) {
  const node = document.createElementNS('http://www.w3.org/2000/svg', tag);
  for (const [key, value] of Object.entries(attributes)) node.setAttribute(key, value);
  return node;
}

// The two radii separate bed and height speakers with the same bearing.
function drawScale(plot, stereo) {
  const lines = svg('g', {class: 'speaker-scale', 'aria-hidden': true});
  if (stereo) {
    lines.append(svg('path', {d: 'M-66 6v-7a66 66 0 0 1 132 0v7 M-59 -12a60 60 0 0 1 118 0'}));
    for (const x of [-73, 57]) {
      lines.append(svg('rect', {x, y: -12, width: 16, height: 44, rx: 7}));
    }
  } else {
    for (const r of [41, 80]) lines.append(svg('circle', {r}));
    lines.append(svg('path', {d: 'M-80 0H80 M0 -80V80', class: 'speaker-axes'}));
    let ticks = '';
    for (let i = 0; i < 72; i++) {
      const rad = i * Math.PI / 36;
      const point = r => (r * Math.sin(rad)).toFixed(2) + ' ' + (r * Math.cos(rad)).toFixed(2);
      ticks += 'M' + point(84) + 'L' + point(i % 6 ? 86 : 90);
    }
    lines.append(svg('path', {d: ticks}));
  }
  lines.append(svg('circle', {r: 17, class: 'speaker-origin'}),
    svg('path', {d: 'M-22 0h6M16 0h6M0 -9L6 6L0 4L-6 6Z', class: 'listener-heading'}));
  plot.append(lines);
}

function speaker(channel, point) {
  const node = svg('g', {class: 'speaker-point', role: 'button', tabindex: -1});
  const [x, y] = point.node, [tx, ty] = point.label;
  const mark = point.elevation ? 'M0 -5L5 4H-5Z' : 'M-4 -4H4V4H-4Z';
  const label = svg('text', {x: tx, y: ty, dy: '0.34em', 'text-anchor': 'middle'});
  label.textContent = channel;
  node.append(svg('path', {class: 'speaker-mark', d: mark, transform: 'translate(' + x + ' ' + y + ')'}),
    svg('path', {class: 'speaker-hit', d: 'M' + x + ' ' + y + 'L' + tx + ' ' + ty}),
    label);
  return node;
}

// Selection only navigates the form. It never solos a channel, changes a
// parameter, moves an EQ handle or sends a signal to an output device.
export function mountSpeakerMap(container, matrix, layout, labels) {
  const stereo = layout === '2.0';
  const heading = document.createElement('div');
  heading.className = 'map-heading';
  const value = document.createElement('strong');
  value.textContent = layout;
  const title = document.createElement('span');
  title.textContent = t(stereo ? 'config.nav.stereo' : 'config.nav.ideal');
  heading.append(value, title);
  const plot = svg('svg', {
    viewBox: stereo ? '-118 -85 236 145' : '-118 -114 236 228',
    class: 'speaker-plot', role: 'group', 'aria-label': t('config.nav.bank'),
  });
  // The single ray stays outside the buttons so their focus and hit boxes
  // never extend into the neighbouring ring.
  const ray = svg('path', {class: 'speaker-ray', 'aria-hidden': true});
  plot.append(ray);
  drawScale(plot, stereo);
  const caption = document.createElement('figcaption');
  caption.className = 'map-caption';
  caption.textContent = t('config.nav.pick');
  container.replaceChildren(heading, plot, caption);

  const rows = new Map(Array.from(matrix.querySelectorAll('tr[data-channel]'), row => [row.dataset.channel, row]));
  const nodes = new Map();
  const points = [];
  let selected;
  function show(channel) {
    const next = nodes.get(channel);
    if (next === selected) return;
    if (selected) {
      selected.node.removeAttribute('data-lit');
      selected.row.removeAttribute('data-located');
    }
    selected = next;
    ray.setAttribute('d', next?.ray ?? '');
    if (next) {
      next.node.setAttribute('data-lit', '');
      next.row.setAttribute('data-located', '');
    }
    caption.textContent = next?.caption ?? t('config.nav.pick');
    caption.toggleAttribute('data-reading', Boolean(next));
  }
  const rowFor = target => target?.closest?.('tr[data-channel]')?.dataset.channel;
  const restore = () => show(document.activeElement?.dataset?.speaker ?? rowFor(document.activeElement));
  for (const channel of labels) {
    const row = rows.get(channel);
    if (!row) continue;
    const point = speakerDirection(layout, channel);
    let node, description;
    if (point) {
      node = speaker(channel, point);
      description = t('config.nav.direction', {channel, azimuth: angle(point.azimuth), elevation: angle(point.elevation)});
      plot.append(node);
    } else if (stereo) {
      const side = channel === 'L' ? -1 : 1;
      node = speaker(channel, {node: [65 * side, 10], label: [94 * side, 10]});
      plot.append(node);
      description = speakerLabel(layout, channel);
    } else {
      // LFE gets its own target outside the plot, without an invented bearing.
      node = document.createElement('button');
      node.type = 'button';
      node.className = 'map-lfe';
      node.textContent = channel;
      heading.append(node);
      description = t('config.nav.lfe');
    }
    const name = row.querySelector('th');
    name.tabIndex = -1;
    node.dataset.speaker = channel;
    node.setAttribute('aria-controls', name.id);
    node.setAttribute('aria-label', t('config.nav.jump', {channel}) + '. ' + description);
    const bearing = point ? 'M0 0L' + point.node.join(' ') : '';
    nodes.set(channel, {node, row, caption: description, ray: bearing});
    const jump = () => {
      matrix.open = true;
      name.focus({preventScroll: true});
      row.scrollIntoView({block: 'center', inline: 'nearest'});
      show(channel);
    };
    node.addEventListener('click', jump);
    node.addEventListener('pointerenter', () => show(channel));
    node.addEventListener('pointerleave', restore);
    node.addEventListener('focus', () => show(channel));
    node.addEventListener('blur', restore);
    if (node.parentNode !== plot) continue;
    points.push(node);
    node.addEventListener('keydown', event => {
      if (event.ctrlKey || event.metaKey || event.altKey) return;
      if (event.key === 'Enter' || event.key === ' ') {
        event.preventDefault();
        jump();
        return;
      }
      const step = {ArrowLeft: -1, ArrowUp: -1, ArrowRight: 1, ArrowDown: 1}[event.key];
      if (!step) return;
      event.preventDefault();
      const next = (points.indexOf(node) + step + points.length) % points.length;
      points[next].focus({preventScroll: true});
    });
    node.addEventListener('focus', () => {
      for (const mark of points) mark.setAttribute('tabindex', mark === node ? '0' : '-1');
    });
  }
  points[0]?.setAttribute('tabindex', '0');
  for (const event of ['pointerover', 'focusin']) {
    matrix.addEventListener(event, e => show(rowFor(e.target)));
  }
  matrix.addEventListener('pointerleave', restore);
  matrix.addEventListener('focusout', e => show(rowFor(e.relatedTarget)));
}
