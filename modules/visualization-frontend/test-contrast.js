// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';

const stylesheet = name => readFileSync(new URL(name, import.meta.url), 'utf8').replace(/\/\*[\s\S]*?\*\//g, '');
const tokensCss = stylesheet('./tokens.css');
const styleCss = stylesheet('./style.css');
const configCss = stylesheet('./configuration.css');
const wizardCss = stylesheet('./sofa-wizard.css');

function extractTokens(block) {
  const tokens = {};
  for (const match of block.matchAll(/(--[a-z0-9-]+)\s*:\s*([^;}]+)/gi)) {
    tokens[match[1]] = match[2].trim();
  }
  return tokens;
}

function parseHex(hex) {
  const clean = hex.trim().replace(/^#/, '');
  assert.match(clean, /^[0-9a-f]{6}$/i, `Expected 6-digit hex color, got ${hex}`);
  return [
    parseInt(clean.slice(0, 2), 16),
    parseInt(clean.slice(2, 4), 16),
    parseInt(clean.slice(4, 6), 16),
  ];
}

function parseRgba(value) {
  const match = value.match(/rgba?\(\s*(\d+)\s*,\s*(\d+)\s*,\s*(\d+)\s*(?:,\s*([0-9.]+)\s*)?\)/i);
  assert.ok(match, `Expected rgba() color, got ${value}`);
  return [Number(match[1]), Number(match[2]), Number(match[3]), match[4] === undefined ? 1 : Number(match[4])];
}

function compositeRgba(fgRgba, [br, bg, bb]) {
  const [fr, fg, fb, a] = parseRgba(fgRgba);
  return [
    Math.round(fr * a + br * (1 - a)),
    Math.round(fg * a + bg * (1 - a)),
    Math.round(fb * a + bb * (1 - a)),
  ];
}

function relativeLuminance([r, g, b]) {
  const linear = [r, g, b].map((channel) => {
    const s = channel / 255;
    return s <= 0.04045 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * linear[0] + 0.7152 * linear[1] + 0.0722 * linear[2];
}

function contrastRatio(rgbA, rgbB) {
  const l1 = relativeLuminance(rgbA);
  const l2 = relativeLuminance(rgbB);
  return (Math.max(l1, l2) + 0.05) / (Math.min(l1, l2) + 0.05);
}

// Read the colors that the pages actually use. Resolve aliases only after
// applying the theme and preference overrides, just as CSS variables do.
const sheets = tokensCss.split(/@media\s*\(\s*prefers-contrast\s*:\s*more\s*\)/);
assert.equal(sheets.length, 2, 'Expected one prefers-contrast palette');

function declarations(css, selector) {
  const tokens = {};
  for (const [, heading, body] of css.matchAll(/([^{}]+)\{([^{}]*)\}/g)) {
    if (heading.split(',').some(part => part.trim() === selector)) {
      Object.assign(tokens, extractTokens(body));
    }
  }
  assert.ok(Object.keys(tokens).length, `Missing token block for ${selector}`);
  return tokens;
}

function palette(theme, more) {
  const selector = `:root[data-theme="${theme}"]`;
  const activeSheets = more ? sheets : [sheets[0]];
  // A theme-specific declaration wins over a bare :root, even in a later block.
  const vars = Object.assign({}, ...[':root', selector].flatMap(key =>
    activeSheets.map(css => declarations(css, key))));
  return name => {
    const seen = new Set();
    for (;;) {
      assert.ok(Object.hasOwn(vars, name), `Missing token ${name}`);
      assert.ok(!seen.has(name), `Cyclic token ${name}`);
      seen.add(name);
      const alias = vars[name].match(/^var\(\s*(--[\w-]+)\s*\)$/);
      if (!alias) return vars[name];
      name = alias[1];
    }
  };
}

const plates = ['--bg-canvas', '--bg-surface', '--bg-raised', '--bg-well'];
const stages = ['--stage-ground', '--stage-surface'];
const surfaces = [...plates, ...stages, '--accent-surface', '--clip-surface', '--clip-badge-bg'];
const inks = ['--ink-secondary', '--text-muted', '--ink-accent', '--ink-warning',
  '--ink-live', '--text-on-active', '--clip-text'];
const indicators = ['--border-control', '--border-control-active', '--clip-border', '--accent',
  '--status-live', '--status-warn', '--proto-asio', '--proto-aoip', '--proto-wasapi', '--proto-lsac'];
const markers = ['--meter-peak', '--meter-peak-lfe', '--meter-peak-clip', '--meter-zero-line'];
let pairs = 0;

for (const theme of ['dark', 'light']) {
  for (const more of [false, true]) {
    const value = palette(theme, more);
    const rgb = key => parseHex(value(key));
    const mode = theme + (more ? ' high contrast' : '');
    function check(foreground, background, minimum, scrim = false) {
      const target = more ? 7 : minimum;
      const sample = Array.isArray(background) ? background : rgb(background);
      const bg = scrim ? compositeRgba(value('--surface-scrim'), sample) : sample;
      const ratio = contrastRatio(rgb(foreground), bg);
      const surface = scrim ? `scrim over ${background}` : background;
      assert.ok(ratio >= target,
        `${mode}: ${foreground} (${value(foreground)}) on ${surface} = ${ratio.toFixed(2)}:1 < ${target}:1`);
      pairs++;
    }

    for (const surface of surfaces) {
      check('--ink-primary', surface, 7);
      for (const ink of inks) check(ink, surface, 4.5);
      for (const indicator of indicators) check(indicator, surface, 3);
    }
    for (const stage of stages) {
      assert.equal(new Set(rgb(stage)).size, 1, `${mode} ${stage} must be achromatic`);
      check('--ink-primary', stage, 7, true);
      for (const ink of inks) check(ink, stage, 4.5, true);
      for (const marker of markers) check(marker, stage, 3);
    }
    // HUD text and interactive rims can land directly over a bright point
    // in dark mode, or a completely unlit pixel on the daylight stage.
    const extreme = theme === 'dark' ? [255, 255, 255] : [0, 0, 0];
    check('--ink-primary', extreme, 7, true);
    check('--ink-secondary', extreme, 4.5, true);
    check('--border-control-active', extreme, 3, true);
    for (const background of ['--accent', '--accent-hover']) check('--accent-ink', background, 4.5);
    for (const background of ['--fault-action-bg', '--fault-action-hover']) {
      check('--fault-action-ink', background, 4.5);
    }
    for (const state of ['solo', 'mute', 'polarity']) {
      check(`--state-${state}-ink`, `--state-${state}-bg`, 4.5);
    }

    // A stronger signal must remain distinguishable in both polarities.
    const ramp = ['--stage-ground', '--meter-low', '--meter-mid', '--meter-high', '--meter-peak'];
    const light = ramp.map(key => relativeLuminance(rgb(key)));
    for (let i = 1; i < ramp.length; i++) {
      assert.ok(theme === 'dark' ? light[i] > light[i-1] : light[i] < light[i-1],
        `${mode} meter luminance is reversed at ${ramp[i]}`);
    }
    for (const token of [...ramp.slice(1), '--clip-border', '--clip-text']) {
      assert.notEqual(value(token), value('--accent'), `${mode} must separate ${token} from commands`);
    }
  }
}

// Verify that these measured tokens and the system-color fallbacks are wired in.
assert.match(styleCss, /@import\s+["']\.\/tokens\.css["']/);
assert.match(styleCss, /\.segmented\s*>\s*:is\(\.active[^{}]*\{[^{}]*color:\s*var\(--text-on-active\)/);
assert.doesNotMatch(styleCss, /nav\s+small\s*\{[^}]*opacity\s*:/);
assert.match(configCss, /border(?:-color)?:\s*(?:1px\s+solid\s+)?var\(--border-control\)/);
assert.doesNotMatch(configCss, /#39545c/i);
const faultRecoverRule = configCss.match(/\.btn-fault-recover\s*\{([^}]*)\}/);
assert.ok(faultRecoverRule, 'Expected .btn-fault-recover rule in configuration.css');
assert.match(faultRecoverRule[1], /background(?:-color)?:\s*var\(--fault-action-bg\)/);
assert.match(faultRecoverRule[1], /border-color:\s*var\(--fault-action-bg\)/);
assert.match(faultRecoverRule[1], /color:\s*var\(--fault-action-ink\)/);
assert.doesNotMatch(faultRecoverRule[1], /#fff(?:fff)?\b/i, '.btn-fault-recover must not hardcode white text');
const faultRecoverHoverRule = configCss.match(/\.btn-fault-recover:hover:not\(:disabled\)\s*\{([^}]*)\}/);
assert.ok(faultRecoverHoverRule, 'Expected .btn-fault-recover:hover:not(:disabled) rule in configuration.css');
assert.match(faultRecoverHoverRule[1], /background(?:-color)?:\s*var\(--fault-action-hover\)/);
assert.match(faultRecoverHoverRule[1], /border-color:\s*var\(--fault-action-hover\)/);
assert.doesNotMatch(faultRecoverHoverRule[1], /filter\s*:/i, '.btn-fault-recover hover must use token colors instead of filter');
assert.doesNotMatch(wizardCss, /#[0-9a-f]{3,8}/i, 'SOFA wizard CSS uses shared tokens only');
assert.match(wizardCss, /:focus-visible[^{}]*\{[^}]*outline:\s*2px solid var\(--accent\)/, 'SOFA wizard controls expose focus rings');

function forcedColors(css) {
  const media = css.match(/@media\s*\(\s*forced-colors\s*:\s*active\s*\)\s*\{((?:[^{}]|\{[^{}]*\})*)\}/);
  assert.ok(media, 'Expected @media (forced-colors: active)');
  return media[1];
}

const forced = forcedColors(styleCss);
assert.match(forced, /button[^{}]*\{[^}]*border-color:\s*ButtonBorder/i);
assert.match(forced, /\.channel\.clipped[^{}]*\{[^}]*border-color:\s*Highlight/i);
assert.match(forced, /:focus-visible[^{}]*\{[^}]*outline:[^}]*Highlight/i);
const meterForced = forcedColors(stylesheet('./meters.css'));
for (const marker of ['.meter-peak', '.meter-zero-line']) {
  const rule = Array.from(meterForced.matchAll(/([^{}]+)\{([^{}]*)\}/g))
    .find(([, selector]) => selector.split(',').some(part => part.trim() === marker));
  assert.ok(rule, `Missing forced-colors ${marker}`);
  assert.match(rule[2], /forced-color-adjust:\s*none/);
  assert.match(rule[2], /background(?:-color)?:\s*Highlight/i);
}

console.log(`PASS ${pairs} WCAG contrast pairs in dark, light and both high-contrast modes, plus forced-colors rules`);
