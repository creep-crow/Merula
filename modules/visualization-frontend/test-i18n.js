// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
import assert from 'node:assert/strict';
import {existsSync, readFileSync, readdirSync} from 'node:fs';
import {fileURLToPath} from 'node:url';
import {join} from 'node:path';
import {messages} from './i18n-messages.js';
import {deviceRateRows} from './diagnostics.js';
import {t, hasMessage, localize, normalizeLanguage, setLanguage, getLanguage} from './i18n.js';
import {renderBinaspectView} from './binaspect-view.js';
import {SofaLibraryPanel} from './sofa-library-panel.js';
import {EarSelectionWizard} from './ear-selection-wizard.js';
import {formatBinauralError, formatFrCompilerError, formatSofaCatalogError} from './i18n-mappers.js';

// 1. Language normalization
assert.equal(normalizeLanguage('zh'), 'zh');
assert.equal(normalizeLanguage('zh-CN'), 'zh');
for (const value of ['en', 'en-US', 'fr', '', null, undefined]) {
  assert.equal(normalizeLanguage(value), 'en');
}

// 2. Catalog parity (keys and placeholders) between en and zh
const enKeys = Object.keys(messages.en).sort();
const zhKeys = Object.keys(messages.zh).sort();
assert.deepEqual(enKeys, zhKeys, 'en and zh catalogs must have identical keys');
assert.ok(enKeys.length >= 200, `Expected comprehensive message catalog, got ${enKeys.length}`);

function extractPlaceholders(template) {
  const names = new Set();
  for (const match of template.matchAll(/\{([a-zA-Z0-9_]+)(?:,\s*plural,[^}]+(?:\{[^}]*\}[^}]*)+)?\}/g)) {
    names.add(match[1]);
  }
  return [...names].sort();
}

for (const key of enKeys) {
  const enVal = messages.en[key];
  const zhVal = messages.zh[key];
  assert.equal(typeof enVal, 'string', `${key} (en) must be string`);
  assert.equal(typeof zhVal, 'string', `${key} (zh) must be string`);
  assert.ok(enVal.length > 0, `${key} (en) must be non-empty`);
  assert.ok(zhVal.length > 0, `${key} (zh) must be non-empty`);
  assert.deepEqual(
    extractPlaceholders(enVal),
    extractPlaceholders(zhVal),
    `Placeholder mismatch for key ${key}`,
  );
  assert.equal(hasMessage(key), true);
}
assert.equal(hasMessage('nonexistent.key'), false);

// 3. Plural formatting and parameterized templates
assert.equal(t('app.channel.caption', {count: 1}, 'en'), '1 channel');
assert.equal(t('app.channel.caption', {count: 12}, 'en'), '12 channels');
assert.equal(t('app.channel.caption', {count: 12}, 'zh'), '12 声道');
assert.ok(t('app.channel.historyCoverage', {percent: '100.00', seconds: 1}, 'en').includes('1 second'));
assert.ok(t('app.channel.historyCoverage', {percent: '100.00', seconds: 2}, 'en').includes('2 seconds'));
assert.equal(t('config.runtime.layoutValue', {layout: '7.1.4', count: 1}, 'en'), '7.1.4 · 1 channel');
assert.equal(t('config.runtime.layoutValue', {layout: '7.1.4', count: 12}, 'en'), '7.1.4 · 12 channels');

// 4. Keyed template rendering across EN and ZH
assert.equal(t('config.pageTitle', {}, 'en'), 'Merula · Configuration');
assert.equal(t('config.pageTitle', {}, 'zh'), 'Merula · 配置');
assert.equal(t('config.field.slotDeviceChannel', {slot: 3}, 'en'), 'Output slot 3 device output channel');
assert.equal(t('config.route.outputItem', {channel: 'C', number: 2}, 'en'), 'C → Channel 2');
assert.equal(t('config.route.outputItem', {channel: 'C', number: 2}, 'zh'), 'C → 第 2 路');
assert.equal(t('config.note.wasapiPeriod', {}, 'en'), 'Range: 128–1920 frames. Default: 480.');
assert.equal(t('config.binaural.geometryDisclosure', {}, 'en'), 'Acoustic geometry (head radius, near field, direct objects, ambisonic order)');
assert.equal(t('config.binaural.geometryDisclosure', {}, 'zh'), '声学几何参数（头部半径、近场补偿、直达对象数、Ambisonics 阶数）');
for (const locale of ['en', 'zh']) {
  assert.match(t('config.binaural.sofaNote', {}, locale), /8–192 kHz/);
  assert.match(t('config.err.binauralDecoder', {}, locale), /BiMagLS.*MagLS-PC/);
  assert.match(t('config.err.binauralDvf', {}, locale), /DVF/);
}
assert.equal(t('config.meta.schemaVersion', {version: 1}, 'en'), 'Schema v1 · Read-only');
assert.equal(t('config.meta.schemaVersion', {version: 1}, 'zh'), '架构 v1 · 只读');

// Device buffers and source timing share a panel, but use different clocks.
{
  const previous = getLanguage();
  const report = {
    sourceSampleRate: 48000, deviceSampleRate: 96000, deviceBufferFrames: 192,
    rendererDelayFrames: 512, resamplerLookaheadSourceFrames: 144,
  };
  try {
    setLanguage('zh');
    const rows = overrides => new Map(deviceRateRows({...report, ...overrides}));
    assert.equal(rows().get('渲染器参考延迟'), '512 源帧 · 10.67 毫秒');
    assert.equal(rows().get('输出重采样前瞻'), '144 源帧 · 3.00 毫秒');
    assert.equal(rows().get('设备缓冲'), '192 帧 · 2.00 毫秒');
    assert.equal(rows({rendererDelayFrames: 0}).get('渲染器参考延迟'), '0 源帧 · 0.00 毫秒');
    for (const bad of [undefined, null, false, '48', -1, 0.25, 2 ** 32, NaN, Infinity]) {
      const invalid = rows({rendererDelayFrames: bad, resamplerLookaheadSourceFrames: bad,
        resamplerLookaheadMs: 3, deviceBufferFrames: bad});
      for (const label of ['渲染器参考延迟', '输出重采样前瞻', '设备缓冲']) {
        assert.equal(invalid.has(label), false);
      }
    }
    for (const deviceSampleRate of [null, 0, 7999, 384001, '48000']) {
      const waiting = rows({deviceSampleRate});
      assert.equal(waiting.has('渲染器参考延迟'), true);
      assert.equal(waiting.has('输出重采样前瞻'), false);
      assert.equal(waiting.has('设备缓冲'), false);
    }
    for (const sourceSampleRate of [undefined, 44100, '48000']) {
      const legacy = rows({sourceSampleRate});
      assert.equal(legacy.has('渲染器参考延迟'), false);
      assert.equal(legacy.has('输出重采样前瞻'), false);
      assert.equal(legacy.has('设备缓冲'), true);
    }
  } finally {
    setLanguage(previous);
  }
}
assert.equal(t('app.channel.tooltip', {channel: 'FL'}, 'en'), 'Select FL channel');
assert.equal(t('app.channel.tooltip', {channel: 'FL'}, 'zh'), '选择 FL 声道');
assert.equal(
  t('config.result.liveApplied', {}, 'en'),
  'Applied live to the active session.',
);
assert.equal(t('config.actions.applyLive', {}, 'en'), 'Apply Live');
assert.equal(t('config.actions.applyLive', {}, 'zh'), '实时应用');
assert.equal(t('config.actions.saveNextRestart', {}, 'en'), 'Save for Next Restart');
assert.equal(t('config.actions.saveNextRestart', {}, 'zh'), '保存供下次重启');
assert.equal(t('config.dirty.structural', {}, 'en'), 'Structural changes apply on next session restart');
assert.equal(t('config.dirty.structural', {}, 'zh'), '结构性变更将在下次重启会话后生效');
assert.equal(t('config.dirty.savedManual', {}, 'en'), 'Saved. Restart the session to apply.');
assert.equal(t('config.dirty.savedManual', {}, 'zh'), '已保存，请重启会话以应用更改。');
assert.equal(
  t('config.preset.confirmOverwrite', {name: 'Studio Reference'}, 'en'),
  'Overwrite preset "Studio Reference" with the current settings?',
);
assert.equal(
  t('config.preset.confirmOverwrite', {name: 'Studio Reference'}, 'zh'),
  '是否使用当前配置覆盖预设“Studio Reference”？',
);

// Route preview separator and whitespace check
const enPreview = t('config.route.preview', {
  order: 'L → R',
  output: [
    t('config.route.outputItem', {channel: 'L', number: 1}, 'en'),
    t('config.route.outputItem', {channel: 'R', number: 2}, 'en'),
  ].join(t('config.route.separator', {}, 'en')),
}, 'en');
assert.equal(enPreview, 'Channel order: L → R\nDevice output: L → Channel 1 | R → Channel 2');

const zhPreview = t('config.route.preview', {
  order: 'L → R',
  output: [
    t('config.route.outputItem', {channel: 'L', number: 1}, 'zh'),
    t('config.route.outputItem', {channel: 'R', number: 2}, 'zh'),
  ].join(t('config.route.separator', {}, 'zh')),
}, 'zh');
assert.equal(zhPreview, '声道排列：L → R\n设备输出：L → 第 1 路 ｜ R → 第 2 路');

// Chinese unknown-session revision status must not have duplicate middle dot
assert.equal(t('config.sync.runningUnknown', {}, 'zh'), '会话运行中 · 当前会话修订未知');
assert.ok(!t('config.sync.runningUnknown', {}, 'zh').includes('· ·'));

// Per-channel peak/clip latch labels (#58)
assert.equal(t('app.channel.clipSummary', {count: 1}, 'en'), '1 ≥ 0 dBFS');
assert.equal(t('app.channel.clipSummary', {count: 1}, 'zh'), '1 路 ≥ 0 dBFS');
assert.equal(t('app.channel.resetClip', {}, 'en'), 'Reset pre-DSP peaks');
assert.equal(t('app.channel.resetClip', {}, 'zh'), '清除前级峰值');
assert.equal(t('app.inspector.peakHold', {}, 'en'), 'Peak hold');
assert.equal(t('app.inspector.peakHold', {}, 'zh'), '峰值保持');
assert.equal(t('app.inspector.clippingStatus', {}, 'en'), 'Pre-DSP level');
assert.equal(t('app.inspector.clippingStatus', {}, 'zh'), 'DSP 前电平');
assert.equal(t('app.inspector.clippingOver', {}, 'en'), '0 dBFS or above');
assert.equal(t('app.inspector.clippingOver', {}, 'zh'), '达到或超过 0 dBFS');
assert.equal(t('app.inspector.clippingOk', {}, 'en'), 'OK');
assert.equal(t('app.inspector.clippingOk', {}, 'zh'), '正常');
assert.equal(t('app.inspector.clipSnapshots', {}, 'en'), 'Snapshots ≥ 0 dBFS');
assert.equal(t('app.inspector.clipSnapshots', {}, 'zh'), '满刻度及以上快照');
assert.equal(t('common.unavailable', {}, 'en'), 'Unavailable');
assert.equal(t('common.unavailable', {}, 'zh'), '不可用');

// Parameterized DSP preset switcher templates across EN and ZH
assert.equal(t('config.preset.optionLive', {name: 'Daytime 7.1.4'}, 'en'), 'Daytime 7.1.4 (Live DSP)');
assert.equal(t('config.preset.optionLive', {name: 'Daytime 7.1.4'}, 'zh'), 'Daytime 7.1.4（实时 DSP）');
assert.equal(t('config.preset.optionRestart', {name: 'Studio Headphone'}, 'en'), 'Studio Headphone (Requires session restart)');
assert.equal(t('config.preset.optionRestart', {name: 'Studio Headphone'}, 'zh'), 'Studio Headphone（需重启会话）');
assert.equal(t('config.preset.abToggleTarget', {name: 'Late-Night Limiter'}, 'en'), 'A/B Toggle (Late-Night Limiter)');
assert.equal(t('config.preset.abToggleTarget', {name: 'Late-Night Limiter'}, 'zh'), 'A/B 切换 (Late-Night Limiter)');
assert.equal(t('config.preset.loadFailed', {error: 'HTTP 500'}, 'en'), 'Failed to load presets: HTTP 500');
assert.equal(t('config.preset.loadFailed', {error: 'HTTP 500'}, 'zh'), '预设列表读取失败：HTTP 500');
assert.equal(
  t('config.preset.liveFailed', {error: 'NoDspPipelineAvailable'}, 'en'),
  'Preset saved to playback.json, but live DSP reload failed: NoDspPipelineAvailable.',
);
assert.equal(
  t('config.preset.liveFailed', {error: 'NoDspPipelineAvailable'}, 'zh'),
  '预设已保存至 playback.json，但实时 DSP 应用失败：NoDspPipelineAvailable。',
);

// Bounded backoff, paused state, manual retry, and offline guidance labels (#59)
assert.equal(t('app.liveBar.retryNow', {}, 'en'), 'Retry now');
assert.equal(t('app.liveBar.retryNow', {}, 'zh'), '立即重试');
assert.equal(t('app.liveBar.stopRetrying', {}, 'en'), 'Stop retrying');
assert.equal(t('app.liveBar.stopRetrying', {}, 'zh'), '停止重连');
assert.equal(
  t('app.liveBar.retryingDetail', {error: 'Service disconnected', attempt: 2, max: 5}, 'en'),
  'Service disconnected · Retrying (2 / 5)',
);
assert.equal(
  t('app.liveBar.retryingDetail', {error: '服务已断开', attempt: 2, max: 5}, 'zh'),
  '服务已断开 · 正在重试 (2 / 5)',
);
assert.equal(
  t('app.liveBar.countdownDetail', {error: 'Service disconnected', seconds: 4, attempt: 3, max: 5}, 'en'),
  'Service disconnected · Retrying in 4s (3 / 5)',
);
assert.equal(
  t('app.liveBar.countdownDetail', {error: '服务已断开', seconds: 4, attempt: 3, max: 5}, 'zh'),
  '服务已断开 · 重试倒计时 4s (3 / 5)',
);
assert.equal(
  t('app.liveBar.pausedDetail', {error: 'Service disconnected', max: 5}, 'en'),
  'Service disconnected · Auto-retry paused (tried 5)',
);
assert.equal(
  t('app.liveBar.pausedDetail', {error: '服务已断开', max: 5}, 'zh'),
  '服务已断开 · 已暂停自动重试 (已尝试 5 次)',
);
assert.equal(t('app.offline.title', {}, 'en'), 'Waiting for live telemetry');
assert.equal(t('app.offline.title', {}, 'zh'), '等待实时遥测');
assert.equal(t('config.runtime.hostOffline', {}, 'en'), 'Local Merula service offline');
assert.equal(t('config.runtime.hostOffline', {}, 'zh'), '本地 Merula 服务离线');
assert.equal(t('config.offline.retryConnection', {}, 'en'), 'Retry connection');
assert.equal(t('config.offline.retryConnection', {}, 'zh'), '重试连接');
assert.ok(
  t('config.err.WriteAuthorizationRequired', {}, 'en').includes('Merula')
    && !t('config.err.WriteAuthorizationRequired', {}, 'en').includes('WriteAuthorizationRequired'),
  'EN WriteAuthorizationRequired guidance must be plain-language and reference Merula',
);
assert.ok(
  t('config.err.WriteAuthorizationRequired', {}, 'zh').includes('Merula')
    && !t('config.err.WriteAuthorizationRequired', {}, 'zh').includes('WriteAuthorizationRequired'),
  'ZH WriteAuthorizationRequired guidance must be plain-language and reference Merula',
);

// Calibration dB / ms unit controls and live readouts across EN and ZH
assert.equal(t('config.field.masterDb', {}, 'en'), 'Master volume (dB, 0 = unity, −∞ = mute)');
assert.equal(t('config.field.masterDb', {}, 'zh'), '主音量（dB，0 为原值，−∞ 为静音）');
assert.equal(t('config.table.trimDb', {}, 'en'), 'Trim (dB)');
assert.equal(t('config.table.trimDb', {}, 'zh'), '增益（dB）');
assert.equal(t('config.table.delayMs', {}, 'en'), 'Delay (ms)');
assert.equal(t('config.table.delayMs', {}, 'zh'), '延迟（ms）');
assert.equal(t('config.unit.readoutLinear', {value: '0.5'}, 'en'), '≈ 0.5× linear');
assert.equal(t('config.unit.readoutLinear', {value: '0.5'}, 'zh'), '≈ 0.5× 线性');
assert.equal(t('config.unit.readoutFrames', {frames: 1}, 'en'), '1 frame');
assert.equal(t('config.unit.readoutFrames', {frames: 48}, 'en'), '48 frames');
assert.equal(t('config.unit.readoutFrames', {frames: 48}, 'zh'), '48 帧');
assert.equal(t('config.unit.readoutMs', {value: '1'}, 'en'), '1 ms');
assert.equal(t('config.unit.readoutMs', {value: '1'}, 'zh'), '1 ms');

// Plain localized EQ filter type names and plain user-facing configuration copy
for (const [code, enLabel, zhLabel] of [
  ['PK', 'Peaking (PK)', '峰值滤波 (PK)'],
  ['LS', 'Low Shelf (LS)', '低频搁架 (LS)'],
  ['HS', 'High Shelf (HS)', '高频搁架 (HS)'],
  ['LP', 'Low Pass (LP)', '低通滤波 (LP)'],
  ['HP', 'High Pass (HP)', '高通滤波 (HP)'],
  ['NO', 'Notch (NO)', '陷波滤波 (NO)'],
  ['AP', 'All Pass (AP)', '全通滤波 (AP)'],
]) {
  assert.equal(t(`config.eq.filterType.${code}`, {}, 'en'), enLabel);
  assert.equal(t(`config.eq.filterType.${code}`, {}, 'zh'), zhLabel);
}
for (const locale of ['en', 'zh']) {
  for (const [key, val] of Object.entries(messages[locale])) {
    assert.ok(!val.includes('PcmInputEqualsOutput'), `${locale}:${key} must not expose internal PcmInputEqualsOutput code`);
    assert.ok(!val.includes('MMDevice ID'), `${locale}:${key} must not expose unexplained MMDevice ID jargon`);
    assert.ok(!val.includes('Web API Host'), `${locale}:${key} must not expose Web API Host jargon`);
    assert.ok(!val.includes('Inferno AoIP'), `${locale}:${key} must not expose Inferno AoIP codename`);
  }
  assert.ok(!messages[locale]['config.intro'].includes('HT Support'), `${locale}:config.intro must not expose unexplained HT Support`);
  assert.ok(!messages[locale]['config.intro'].includes('FSA'), `${locale}:config.intro must not expose unexplained FSA`);
  const applyFirstSentence = messages[locale]['config.applyInfo.playback'].split(/[。.]/)[0].trim();
  assert.ok(applyFirstSentence.length > 0 && !messages[locale]['config.intro'].includes(applyFirstSentence), `${locale}:config.intro must not repeat live-edit sentence from config.applyInfo.playback`);
  assert.ok(!messages[locale]['config.note.renderer'].includes('OLR'), `${locale}:config.note.renderer must not expose unexplained OLR`);
  assert.ok(!messages[locale]['config.note.outputLayoutWasapi'].includes('LSAC'), `${locale}:config.note.outputLayoutWasapi must not expose unexplained LSAC`);
}
for (const [key, val] of Object.entries(messages.zh)) {
  assert.ok(!/\blimiter\b/i.test(val), `zh:${key} must not contain untranslated limiter`);
  assert.ok(!val.includes('限幅器'), `zh:${key} must use 限制器 instead of 限幅器`);
  assert.ok(!val.includes('参数均衡器'), `zh:${key} must use 参量均衡器 instead of 参数均衡器`);
}
assert.equal(t('config.option.formatDolbyAtmosHomeTheater', {}, 'en'), 'Dolby Atmos for Home Theater');
assert.equal(t('config.option.formatDolbyAtmosHomeTheater', {}, 'zh'), 'Dolby Atmos（家庭影院）');
assert.equal(t('config.option.rendererRoar', {}, 'en'), 'ROAR spatial renderer');
assert.equal(t('config.option.rendererRoar', {}, 'zh'), 'ROAR 空间渲染器');
assert.equal(t('config.option.rendererLira', {}, 'en'), 'LIRA spatial renderer');
assert.equal(t('config.option.rendererLira', {}, 'zh'), 'LIRA 空间渲染器');
assert.equal(t('config.option.posModeScaled', {}, 'en'), 'Scaled radius');
assert.equal(t('config.option.posModeScaled', {}, 'zh'), '按参考值缩放半径');
assert.equal(t('config.option.posModeDirection', {}, 'en'), 'Unit direction only');
assert.equal(t('config.option.posModeDirection', {}, 'zh'), '仅保留单位方向');
assert.equal(t('config.unit.framesCompact', {}, 'en'), 'f');
assert.equal(t('config.unit.framesCompact', {}, 'zh'), '帧');
assert.equal(t('config.input.mediaFoundation', {}, 'en'), 'Media Foundation');
assert.equal(t('config.input.mediaFoundation', {}, 'zh'), 'Media Foundation');
const configJsSource = readFileSync(new URL('./configuration.js', import.meta.url), 'utf8');
assert.ok(!configJsSource.includes('Inferno AoIP'), 'configuration.js must not hardcode Inferno AoIP');
assert.ok(!configJsSource.includes("add('Media Foundation'"), 'configuration.js must localize Media Foundation via config.input.mediaFoundation');
const calibrationCssSource = readFileSync(new URL('./calibration.css', import.meta.url), 'utf8');
assert.ok(!calibrationCssSource.includes('[data-display-unit="Frames"]'), 'calibration.css must use locale-neutral data-unit-key instead of [data-display-unit="Frames"]');

// 5. Active language switching via setLanguage/getLanguage
const previousLanguage = getLanguage();
setLanguage('zh');
assert.equal(getLanguage(), 'zh');
assert.equal(t('config.pageTitle'), 'Merula · 配置');
setLanguage('en');
assert.equal(getLanguage(), 'en');
assert.equal(t('config.pageTitle'), 'Merula · Configuration');
setLanguage(previousLanguage);

// 6. DOM localize() binding check
const makeNode = (attrs = {}) => ({
  attrs: {...attrs},
  textContent: '',
  getAttribute(name) { return this.attrs[name] ?? null; },
  setAttribute(name, value) { this.attrs[name] = String(value); },
  hasAttribute(name) { return Object.hasOwn(this.attrs, name); },
  closest(selector) {
    if (selector.includes('[data-i18n-preserve]') && this.hasAttribute('data-i18n-preserve')) return this;
    return null;
  },
  querySelectorAll() { return []; },
});

const textNode = makeNode({'data-i18n': 'app.channel.caption', 'data-i18n-params': '{"count":12}'});
const attrNode = makeNode({'data-i18n-attr': 'title:app.action.resetTitle;aria-label:app.navModesAria'});
const preservedNode = makeNode({'data-i18n': 'config.pageTitle', 'data-i18n-preserve': ''});
preservedNode.textContent = 'asio:{1234} 48000 7.1.4';
const root = {
  querySelectorAll(selector) {
    if (selector === '[data-i18n]') return [textNode, preservedNode];
    if (selector === '[data-i18n-attr]') return [attrNode];
    return [];
  },
};
localize(root, 'en');
assert.equal(textNode.textContent, '12 channels');
assert.equal(attrNode.attrs.title, 'Press R or 0 while the canvas is focused to reset the view');
assert.equal(attrNode.attrs['aria-label'], 'Visualization mode');
assert.equal(preservedNode.textContent, 'asio:{1234} 48000 7.1.4');

// 7. Single language authority and removal of MutationObserver / regex fallback
for (const name of ['index.html', 'configuration.html']) {
  const html = readFileSync(new URL(name, import.meta.url), 'utf8');
  assert.ok(html.indexOf('/ui-language.js') < html.indexOf('<body'), `${name} must load /ui-language.js before <body>`);
  assert.ok(html.includes('data-ui-language="pending"'), `${name} must declare data-ui-language="pending"`);
}

const i18nSource = readFileSync(new URL('./i18n.js', import.meta.url), 'utf8');
assert.ok(!i18nSource.includes("fetch('/api/web/bootstrap'"), 'Language is supplied before the body, not fetched after rendering');
assert.ok(!i18nSource.includes('MutationObserver'), 'i18n.js must not use MutationObserver DOM rewriting');
assert.ok(!i18nSource.includes('\\u3400-\\u9fff'), 'i18n.js must not use CJK regex chunk replacement');
assert.equal(existsSync(new URL('./i18n-en.js', import.meta.url)), false, 'Legacy i18n-en.js must be removed');

// 8. Static audit: every t('key'), data-i18n, and data-i18n-attr key exists in both catalogs,
//    every catalog key has at least one production caller (or matches a dynamic prefix),
//    and no hardcoded CJK remains in runtime JS modules outside i18n-messages.js.
const directory = fileURLToPath(new URL('.', import.meta.url));
const missingKeys = new Set();
const usedKeys = new Set();
const dynamicKeyPrefixes = [
  'app.quality.',
  'app.replay.status.',
  'app.binaspect.tap.',
  'app.binaspect.pose.',
  'app.binaspect.state.',
  'app.binaspect.histogram.',
  'channels.',
  'config.err.',
  'config.fault.category.',
  'config.fault.reason.',
  'config.earWizard.direction.',
  'config.sofaLibrary.pack.',
  'config.sofaLibrary.role.',
  'config.sofaLibrary.status.',
];
const strayCjk = [];
let keyRefs = 0;

for (const name of readdirSync(directory)) {
  if (name.startsWith('test-') || name === 'i18n-messages.js') continue;
  if (!name.endsWith('.js') && !name.endsWith('.html')) continue;
  const source = readFileSync(join(directory, name), 'utf8');
  if (name.endsWith('.js')) {
    for (const match of source.matchAll(/\bt\(\s*['"]([a-zA-Z0-9._-]+)['"]/g)) {
      keyRefs++;
      const key = match[1];
      if (!Object.hasOwn(messages.en, key) || !Object.hasOwn(messages.zh, key)) {
        missingKeys.add(`${name}:${key}`);
      }
    }
    for (const match of source.matchAll(/(['"`])([a-zA-Z0-9._-]+)\1/g)) {
      usedKeys.add(match[2]);
    }
    if (/[\u3400-\u9fff]/.test(source)) {
      strayCjk.push(name);
    }
  } else if (name.endsWith('.html')) {
    for (const match of source.matchAll(/data-i18n="([^"]+)"/g)) {
      keyRefs++;
      const key = match[1];
      usedKeys.add(key);
      if (!Object.hasOwn(messages.en, key) || !Object.hasOwn(messages.zh, key)) {
        missingKeys.add(`${name}:${key}`);
      }
    }
    for (const match of source.matchAll(/data-i18n-attr="([^"]+)"/g)) {
      for (const pair of match[1].split(';')) {
        const idx = pair.indexOf(':');
        if (idx <= 0) continue;
        keyRefs++;
        const key = pair.slice(idx + 1).trim();
        usedKeys.add(key);
        if (!Object.hasOwn(messages.en, key) || !Object.hasOwn(messages.zh, key)) {
          missingKeys.add(`${name}:${key}`);
        }
      }
    }
  }
}

const unusedKeys = enKeys.filter(
  (key) => !usedKeys.has(key) && !dynamicKeyPrefixes.some((prefix) => key.startsWith(prefix)),
);

assert.deepEqual([...missingKeys], [], 'Found undefined i18n keys in frontend sources');
assert.deepEqual(unusedKeys, [], 'Found unused i18n keys in i18n-messages.js');
assert.deepEqual(strayCjk, [], 'Found hardcoded CJK characters in runtime JS files');
assert.ok(keyRefs >= 200, `Expected >=200 keyed references, scanned ${keyRefs}`);

const bannedJargon = [
  'invertAxes',
  'WinMM interface ID',
  'WinMM 设备接口 ID',
  'SysEx (40/01)',
  'SysEx 输出（40/01）',
  'SimpleFreeFieldHRIR',
  'SingleRoomMIMOSRIR',
  'Mode 2',
  'Mode 3',
  'T7 verification',
  'T7 校验',
];
for (const lang of ['en', 'zh']) {
  for (const [key, text] of Object.entries(messages[lang])) {
    for (const term of bannedJargon) {
      assert.ok(!text.includes(term), `${lang}:${key} must not expose raw jargon "${term}"`);
    }
  }
}

// 9. Phase 3 binaural copy lint: dictionary copy, shelf units, and rendered EN/ZH DOM checks
for (const [key, val] of Object.entries(messages.zh)) {
  assert.ok(!val.includes('耳机选择'), `zh:${key} must use 耳廓/HRTF 盲测 terminology instead of 耳机选择`);
}
assert.ok(messages.zh['config.sofaLibrary.startWizard'].includes('耳廓/HRTF 盲测'));
assert.ok(messages.zh['config.earWizard.title'].includes('耳廓/HRTF 盲测'));
assert.ok(!/\bflat\b/i.test(messages.zh['config.fr.note']), 'zh:config.fr.note must translate flat');
for (const lang of ['en', 'zh']) {
  assert.ok(messages[lang]['config.fr.bassShelfDb'].includes('(dB)'), `${lang}:config.fr.bassShelfDb must include (dB)`);
  assert.ok(messages[lang]['config.fr.trebleShelfDb'].includes('(dB)'), `${lang}:config.fr.trebleShelfDb must include (dB)`);
  assert.ok(messages[lang]['config.fr.bassShelfHz'].includes('(Hz)'), `${lang}:config.fr.bassShelfHz must include (Hz)`);
  assert.ok(messages[lang]['config.fr.trebleShelfHz'].includes('(Hz)'), `${lang}:config.fr.trebleShelfHz must include (Hz)`);
}
assert.ok(!configJsSource.includes("??'n/a'") && !configJsSource.includes(":'n/a'"), 'configuration.js must not hardcode n/a fallbacks');

function createMockDom() {
  const createElement = (tag) => {
    const node = {
      tagName: tag.toUpperCase(),
      className: '',
      textContent: '',
      children: [],
      attrs: {},
      dataset: {},
      style: {setProperty(k, v) { this[k] = v; }},
      ownerDocument: null,
      append(...items) {
        for (const item of items) {
          if (item && typeof item === 'object') {
            item.parentElement = this;
            this.children.push(item);
          }
        }
      },
      replaceChildren(...items) {
        this.children = [];
        this.append(...items);
      },
      classList: {
        add(...names) {
          const existing = new Set(node.className.split(/\s+/).filter(Boolean));
          for (const n of names) existing.add(n);
          node.className = [...existing].join(' ');
        },
      },
      setAttribute(name, value) { this.attrs[name] = String(value); },
      getAttribute(name) { return this.attrs[name] ?? null; },
      addEventListener() {},
      matches(selector) {
        if (selector.startsWith('.')) return this.className.split(/\s+/).includes(selector.slice(1));
        return this.tagName.toLowerCase() === selector.toLowerCase();
      },
      querySelectorAll(selector) {
        const parts = selector.trim().split(/\s+/);
        const matchesChain = (el, chain) => {
          if (!el.matches(chain[chain.length - 1])) return false;
          if (chain.length === 1) return true;
          let cur = el.parentElement;
          let idx = chain.length - 2;
          while (cur && idx >= 0) {
            if (cur.matches(chain[idx])) idx -= 1;
            cur = cur.parentElement;
          }
          return idx < 0;
        };
        const out = [];
        const walk = (el) => {
          for (const child of el.children) {
            if (matchesChain(child, parts)) out.push(child);
            walk(child);
          }
        };
        walk(this);
        return out;
      },
      querySelector(selector) { return this.querySelectorAll(selector)[0] ?? null; },
    };
    node.ownerDocument = doc;
    return node;
  };
  const doc = {createElement};
  const collectText = (node) => [node.textContent, ...node.children.map(collectText)].filter(Boolean).join(' ');
  return {doc, collectText};
}

const forbiddenBinaspectTokens = [
  'binaural-output', 'post-binaural-pre-hptf', 'post-hptf', 'pre-binaural',
  'post-binaural', 'pre-hptf', 'post-output-processing', 'render-ready',
  'device-output', 'analysis-output', 'ITD_hist', 'ILR_hist', 'ITD_spect_diff',
  'not-implemented',
];
const catalogErrorCodes = [
  'PowerShellUnavailable', 'DownloadSpawnFailed', 'CatalogDownloadFailed',
  'ScanRequestBuildFailed', 'BinauralInspectTimeout', 'LibrarySaveFailed',
  'BinauralInspectFailed',
];
const frErrorCodes = [
  'CalibrationCompilerUnavailable', 'CalibrationCompilerTimeout',
  'CalibrationCompileFailed', 'CalibrationCompilerProtocolError',
  'InvalidRequest', 'MethodNotAllowed', 'WriteAuthorizationRequired',
];
const rawDirectionSlugs = [
  'front-left', 'front-right', 'back-left', 'back-right', 'elevated-front', 'elevated-back',
];

// 10. Zig-to-JS backend error code parity for modules/zig-scheduler/sofa_library_web.zig
const sofaLibraryWebSource = readFileSync(new URL('../zig-scheduler/sofa_library_web.zig', import.meta.url), 'utf8');
const sofaLibraryWebProdSource = sofaLibraryWebSource.split(/\r?\ntest\s+"/)[0];
const zigSofaErrorCodes = new Set();
for (const match of sofaLibraryWebProdSource.matchAll(/\.@"error"\s*=\s*"([A-Z][A-Za-z0-9]+)"/g)) {
  zigSofaErrorCodes.add(match[1]);
}
for (const match of sofaLibraryWebProdSource.matchAll(/writeStatus\("failed"[^)]*"([A-Z][A-Za-z0-9]+)"\)/g)) {
  zigSofaErrorCodes.add(match[1]);
}
for (const match of sofaLibraryWebProdSource.matchAll(/error_code\s*=\s*"([A-Z][A-Za-z0-9]+)"/g)) {
  zigSofaErrorCodes.add(match[1]);
}
for (const catchBlock of sofaLibraryWebProdSource.matchAll(/catch\s*\|err\|\s*\{[^}]*@errorName\(err\)/g)) {
  for (const match of catchBlock[0].matchAll(/err\s*==\s*error\.([A-Z][A-Za-z0-9]+)/g)) {
    zigSofaErrorCodes.add(match[1]);
  }
}
assert.ok(zigSofaErrorCodes.size >= 25, `Expected comprehensive Zig error code extraction, got ${zigSofaErrorCodes.size}`);
const camelCodeRe = /^[A-Z][A-Za-z0-9]+$/;
for (const code of [...zigSofaErrorCodes].sort()) {
  const key = `config.err.${code}`;
  assert.ok(Object.hasOwn(messages.en, key), `Missing EN message for Zig error code ${code} (${key})`);
  assert.ok(Object.hasOwn(messages.zh, key), `Missing ZH message for Zig error code ${code} (${key})`);
  for (const locale of ['en', 'zh']) {
    const formatted = formatBinauralError({code, message: code}, {fallbackKey: 'config.err.LibraryOperationFailed', locale});
    assert.ok(formatted.length > 0, `formatBinauralError (${locale}) returned empty string for ${code}`);
    assert.ok(!formatted.includes(code), `formatBinauralError (${locale}) leaked raw Zig code "${code}"`);
    assert.ok(!camelCodeRe.test(formatted), `formatBinauralError (${locale}) returned raw CamelCase token "${formatted}" for ${code}`);
  }
}
for (const locale of ['en', 'zh']) {
  const fallback = formatBinauralError({code: 'UnknownCamelToken', message: 'UnknownCamelToken'}, {fallbackKey: 'config.err.LibraryOperationFailed', locale});
  assert.equal(fallback, t('config.err.LibraryOperationFailed', {}, locale), `formatBinauralError (${locale}) must strip unknown CamelCase tokens and use fallbackKey`);
}

const savedLang = getLanguage();
const savedDoc = globalThis.document;
try {
  for (const locale of ['en', 'zh']) {
    setLanguage(locale);
    const {doc, collectText} = createMockDom();
    globalThis.document = doc;

    // Binaspect rendered lint
    for (let tapPoint = 0; tapPoint <= 8; tapPoint++) {
      const container = doc.createElement('div');
      renderBinaspectView(container, {
        tapPoint,
        headphoneCalibration: {source: 'model-5128', compensationPolicy: 'bypass-on-brir', active: false},
        flags: tapPoint % 3 === 0 ? 2 : tapPoint % 3 === 1 ? 1 : 0,
        validRatioQ16: 65535,
      }, {document: doc});
      const rendered = collectText(container);
      for (const token of forbiddenBinaspectTokens) {
        assert.ok(!rendered.includes(token), `Binaspect (${locale}, tap=${tapPoint}) leaked raw token "${token}"`);
      }
      if (locale === 'zh') {
        for (const raw of ['inactive', 'stale', 'measured', 'synthetic', 'model-5128', 'bypass-on-brir']) {
          assert.ok(!rendered.includes(raw), `Binaspect (zh) leaked untranslated token "${raw}"`);
        }
      }
      const figures = container.querySelectorAll('.binaspect-histogram');
      assert.deepEqual(figures.map(f => f.dataset.metric), ['ITD_hist', 'ILR_hist', 'ITD_spect_diff']);
    }

    // SOFA library download errors & FR compiler errors lint
    for (const code of catalogErrorCodes) {
      const msg = formatSofaCatalogError({code}, locale);
      assert.ok(msg.length > 0 && !msg.includes(code), `Catalog error (${locale}) leaked raw code "${code}"`);
    }
    for (const code of frErrorCodes) {
      const msg = formatFrCompilerError({code}, null, locale);
      assert.ok(msg.length > 0 && !msg.includes(code), `FR error (${locale}) leaked raw code "${code}"`);
      assert.ok(!/Personal L1|个人\s*L1/i.test(msg), `Shared compiler error ${code} (${locale}) must not mention Personal L1: ${msg}`);
    }

    // SOFA library panel rendered lint
    const sofaContainer = doc.createElement('div');
    const panel = new SofaLibraryPanel({container: sofaContainer, client: {}});
    panel.catalogPacks = [
      {id: 'sonicom-chinese-east-asian-48k', name: 'Extended SONICOM (Chinese & East Asian 48 kHz)', region: 'Chinese / East Asian', subjectCount: 51, sampleRateHz: 48000, approxSizeMb: 137, license: 'Research / mixed', commercialSafe: false, recommendedForChinese: true},
      {id: 'sadie2-v2-2-human-48k', name: 'SADIE II v2-2 (18 Human 48 kHz)', region: 'UK / High-Density Reference', subjectCount: 18, sampleRateHz: 48000, approxSizeMb: 170, license: 'Apache-2.0', commercialSafe: true, recommendedForChinese: false},
      {id: 'riec-east-asian-human-48k', name: 'RIEC (103 Japanese Human 48 kHz)', region: 'East Asian', subjectCount: 103, sampleRateHz: 48000, approxSizeMb: 472, license: 'Non-profit academic', commercialSafe: false, recommendedForChinese: true},
      {id: 'hutubs-measured-44k', name: 'HUTUBS (96 Subjects Measured 44.1 kHz)', region: 'Germany', subjectCount: 96, sampleRateHz: 44100, approxSizeMb: 180, license: 'CC BY 4.0', commercialSafe: true, recommendedForChinese: false},
    ];
    panel.libraries = [{
      id: 'lib-1',
      name: 'Personal HRTFs',
      revision: 'rev-998877',
      results: [
        {path: 'p01.sofa', role: 'human_hrtf', duplicate: false},
        {path: 'p02.sofa', role: 'room_brir', duplicate: true},
        {path: 'p03.sofa', role: 'rejected', reason: 'bad'},
      ],
    }];
    panel.render();
    const h4 = sofaContainer.querySelector('h4');
    assert.equal(h4.textContent, 'Personal HRTFs', `SOFA heading (${locale}) must not expose library.revision`);
    assert.ok(!collectText(sofaContainer).includes('rev-998877'), `SOFA panel (${locale}) must not render revision counter`);
    const entryText = sofaContainer.querySelectorAll('li').map(li => li.textContent).join('\n');
    for (const raw of [' · head · ', ' · room · ', ' · accepted', ' · duplicate', ' · rejected']) {
      assert.ok(!entryText.includes(raw), `SOFA entry (${locale}) leaked raw token "${raw}"`);
    }
    if (locale === 'zh') {
      const panelText = collectText(sofaContainer);
      assert.ok(panelText.includes('扩展 SONICOM'), 'SOFA panel (zh) must localize catalog pack names');
      assert.ok(panelText.includes('耳廓/HRTF 盲测'), 'SOFA panel (zh) must use 耳廓/HRTF 盲测');
      assert.ok(!panelText.includes('耳机选择'), 'SOFA panel (zh) must not contain 耳机选择');
    }

    // EarSelectionWizard reveal table rendered lint
    const wizardContainer = doc.createElement('div');
    const wizard = new EarSelectionWizard({
      container: wizardContainer,
      candidates: [{clusterId: 'c0', sofaPath: 'a.sofa'}, {clusterId: 'c1', sofaPath: 'b.sofa'}],
    });
    wizard.renderReveal({
      decision: 'keep-current',
      localizationScores: {c0: 1},
      timbreScores: {c0: 1},
      holdoutConsistent: true,
      rounds: [
        {index: 0, phase: 'localization', options: [{clusterId: 'c0', slot: 'A'}], target: {region: 'front-left'}, answer: {selectedClusterId: 'c0', perceivedDirection: {region: 'elevated-back'}}},
        {index: 1, phase: 'localization', options: [{clusterId: 'c0', slot: 'A'}], target: {region: 'elevated-front'}, answer: {selectedClusterId: 'c0', perceivedDirection: {region: 'back-right'}}},
      ],
    });
    const revealText = collectText(wizardContainer);
    for (const slug of rawDirectionSlugs) {
      assert.ok(!revealText.includes(slug), `EarSelectionWizard reveal (${locale}) leaked raw direction slug "${slug}"`);
    }

    // SOFA library panel local error vs catalog error fallback and role="alert" semantics
    const errSofaContainer = doc.createElement('div');
    const errPanel = new SofaLibraryPanel({container: errSofaContainer, client: {catalog: async () => ({packs: []})}});
    errPanel.error = {code: 'UnknownLocalErrorToken', message: 'UnknownLocalErrorToken'};
    errPanel.catalogError = {code: 'UnknownCatalogErrorToken', message: 'UnknownCatalogErrorToken'};
    errPanel.render();
    const errorNodes = errSofaContainer.querySelectorAll('.sofa-library-error');
    assert.equal(errorNodes.length, 2, `SOFA panel (${locale}) must render both local and catalog error paragraphs`);
    for (const node of errorNodes) {
      assert.equal(node.getAttribute('role'), 'alert', `SOFA panel (${locale}) error paragraph must have role="alert"`);
    }
    const localErrText = errorNodes[0].textContent;
    assert.ok(!localErrText.includes(t('config.err.CatalogDownloadFailed', {}, locale)), `SOFA local error (${locale}) must not display CatalogDownloadFailed copy`);
    assert.ok(localErrText.includes(t('config.err.LibraryOperationFailed', {}, locale)), `SOFA local error (${locale}) must fall back to LibraryOperationFailed`);
    assert.ok(!localErrText.includes('UnknownLocalErrorToken'), `SOFA local error (${locale}) must strip raw CamelCase token`);
    const catalogErrText = errorNodes[1].textContent;
    assert.ok(catalogErrText.includes(t('config.err.CatalogDownloadFailed', {}, locale)), `SOFA catalog error (${locale}) must fall back to CatalogDownloadFailed`);

    // EarSelectionWizard error localization (AuditionBusy / BinauralInspectTimeout)
    for (const code of ['AuditionBusy', 'BinauralInspectTimeout']) {
      const errWizContainer = doc.createElement('div');
      const errWiz = new EarSelectionWizard({
        container: errWizContainer,
        client: {
          candidates: async () => { throw Object.assign(new Error(code), {code}); },
          selectionSummary: async () => {},
        },
        candidates: [{clusterId: 'c0', sofaPath: 'a.sofa'}, {clusterId: 'c1', sofaPath: 'b.sofa'}],
      }).mount();
      await errWiz.start(6, 'wav');
      assert.equal(errWiz.previewNotice, t(`config.err.${code}`, {}, locale), `EarSelectionWizard (${locale}) must localize ${code}`);
      assert.ok(!errWiz.previewNotice.includes(code), `EarSelectionWizard (${locale}) must not leak raw ${code}`);
    }
  }
} finally {
  setLanguage(savedLang);
  globalThis.document = savedDoc;
}

console.log(`PASS keyed i18n: ${enKeys.length} paired keys, ${keyRefs} references, 0 missing, 0 unused, plural & placeholder parity + Phase 3 copy lint verified`);
