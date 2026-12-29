import {test} from 'node:test';
import assert from 'node:assert/strict';
import vm from 'node:vm';
import {
  DEFAULT_MAX_IDLE_COMPONENTS,
  DIAGNOSTIC_BINDING_NAME,
  buildDiagnosticHookScript,
  buildDiagnosticPollScript,
  selectAudioRenderers,
  selectLogicalOwners,
  selectPhysicalStreams,
} from './media-internals-cache.mjs';

function hex32(n) {
  return n.toString(16).toUpperCase().padStart(32, '0');
}

function createDiagnosticPage(maxIdle = DEFAULT_MAX_IDLE_COMPONENTS) {
  const forwarded = [];
  const sent = [];
  const ctx = vm.createContext({
    window: null,
    media: {
      updateAudioComponent(component) {
        forwarded.push(component);
        return 'forwarded';
      },
    },
    chrome: {
      send(command) {
        sent.push(command);
      },
    },
  });
  ctx.window = ctx;
  const installed = vm.runInContext(buildDiagnosticHookScript(maxIdle), ctx);
  assert.equal(installed, true);
  return {
    ctx,
    forwarded,
    sent,
    update(component) {
      return ctx.media.updateAudioComponent(component);
    },
    poll(lastVersion) {
      const value = vm.runInContext(buildDiagnosticPollScript(lastVersion), ctx);
      return value === null ? null : JSON.parse(JSON.stringify(value));
    },
  };
}

test('filters non-1/2 component types and discards raw audio_log after token extraction', () => {
  const page = createDiagnosticPage();
  const ctrl = hex32(1);
  const waosA = hex32(2);
  const waosB = hex32(3);

  assert.equal(page.sent.length, 1);
  assert.equal(page.sent[0], 'getEverything');

  // Component types 0 and 3 must still forward to original handler but never enter the cache.
  assert.equal(
    page.update({
      component_type: 0,
      owner_id: 1,
      component_id: 1,
      status: 'started',
      audio_log: {'0': `controller_id=${hex32(99)}`},
    }),
    'forwarded',
  );
  page.update({
    component_type: 3,
    owner_id: 1,
    component_id: 2,
    status: 'started',
    audio_log: {'0': `WAOS[id=${hex32(100)}]`},
  });
  assert.equal(page.ctx.__nspIdentityCache.started.size, 0);
  assert.equal(page.ctx.__nspIdentityCache.idle.size, 0);
  assert.equal(page.ctx.__nspIdentityCache.version, 0);
  assert.equal(page.forwarded.length, 2);

  // Type 1 and type 2 started components extract tokens and discard audio_log.
  page.update({
    component_type: 1,
    owner_id: 10,
    component_id: 1,
    render_process_id: 4242,
    status: 'started',
    audio_log: {'0': `created controller_id=${ctrl} extra=payload`},
  });
  page.update({
    component_type: 2,
    owner_id: 10,
    component_id: 2,
    status: 'started',
    audio_log: {
      '0': `WAOS[id=${waosA}] format=48000`,
      '1': `WAOS[id=${waosA}] WAOS[id=${waosB}]`,
    },
  });

  for (const entry of page.ctx.__nspIdentityCache.started.values()) {
    assert.equal('audio_log' in entry, false, 'raw audio_log must not be retained in cache');
  }

  const snap = page.poll(-1);
  assert.equal(snap.unchanged, false);
  assert.equal(snap.version, 2);
  assert.deepEqual(snap.components, [
    {component_type: 1, render_process_id: 4242, controllerId: ctrl},
    {component_type: 2, waos: [waosA, waosB]},
  ]);
  for (const item of snap.components) {
    assert.equal('audio_log' in item, false, 'raw audio_log must not appear in CDP projection');
  }
});

test('retains tokens across created, paused, and started transitions and evicts on closed', () => {
  const page = createDiagnosticPage();
  const ctrl = hex32(0xabc);
  const waos = hex32(0xdef);

  // Tokens logged during created before status === 'started'
  page.update({
    component_type: 1,
    owner_id: 7,
    component_id: 1,
    render_process_id: 3001,
    status: 'created',
    audio_log: {'0': `controller_id=${ctrl}`},
  });
  page.update({
    component_type: 2,
    owner_id: 7,
    component_id: 2,
    status: 'created',
    audio_log: {'0': `WAOS[id=${waos}]`},
  });
  assert.equal(page.ctx.__nspIdentityCache.started.size, 0);
  assert.equal(page.ctx.__nspIdentityCache.idle.size, 2);

  let snap = page.poll(-1);
  assert.equal(snap.unchanged, false);
  assert.equal(snap.version, 0);
  assert.deepEqual(snap.components, []);

  // Transition to started without repeating render_process_id or audio_log
  page.update({component_type: 1, owner_id: 7, component_id: 1, status: 'started'});
  page.update({component_type: 2, owner_id: 7, component_id: 2, status: 'started'});
  assert.equal(page.ctx.__nspIdentityCache.started.size, 2);
  assert.equal(page.ctx.__nspIdentityCache.idle.size, 0);

  snap = page.poll(snap.version);
  assert.equal(snap.unchanged, false);
  assert.deepEqual(snap.components, [
    {component_type: 1, render_process_id: 3001, controllerId: ctrl},
    {component_type: 2, waos: [waos]},
  ]);

  // Polling again with no changes skips full serialization
  const unchanged = page.poll(snap.version);
  assert.deepEqual(unchanged, {unchanged: true, version: snap.version});

  // Noisy audio_log update on started component with no new tokens does not bump version
  page.update({
    component_type: 1,
    owner_id: 7,
    component_id: 1,
    audio_log: {'5': 'volume=0.85 buffer_ms=10'},
  });
  assert.deepEqual(page.poll(snap.version), {unchanged: true, version: snap.version});

  // Pause moves entries to idle while preserving tokens and bumping version
  page.update({component_type: 1, owner_id: 7, component_id: 1, status: 'paused'});
  page.update({component_type: 2, owner_id: 7, component_id: 2, status: 'paused'});
  assert.equal(page.ctx.__nspIdentityCache.started.size, 0);
  assert.equal(page.ctx.__nspIdentityCache.idle.size, 2);

  snap = page.poll(snap.version);
  assert.equal(snap.unchanged, false);
  assert.deepEqual(snap.components, []);

  // Resume restores started components immediately with pre-extracted tokens intact
  page.update({component_type: 1, owner_id: 7, component_id: 1, status: 'started'});
  page.update({component_type: 2, owner_id: 7, component_id: 2, status: 'started'});
  snap = page.poll(snap.version);
  assert.equal(snap.unchanged, false);
  assert.deepEqual(snap.components, [
    {component_type: 1, render_process_id: 3001, controllerId: ctrl},
    {component_type: 2, waos: [waos]},
  ]);

  // Close evicts immediately from started and never leaves entries in idle
  page.update({component_type: 1, owner_id: 7, component_id: 1, status: 'closed'});
  page.update({component_type: 2, owner_id: 7, component_id: 2, status: 'closed'});
  assert.equal(page.ctx.__nspIdentityCache.started.size, 0);
  assert.equal(page.ctx.__nspIdentityCache.idle.size, 0);

  snap = page.poll(snap.version);
  assert.equal(snap.unchanged, false);
  assert.deepEqual(snap.components, []);
});

test('enforces bounded LRU cap on orphaned non-started entries without evicting started streams', () => {
  const page = createDiagnosticPage(3);
  const activeCtrl = hex32(0x1000);

  // One active started stream must survive arbitrary idle churn
  page.update({
    component_type: 1,
    owner_id: 1,
    component_id: 1,
    render_process_id: 9000,
    status: 'started',
    audio_log: {'0': `controller_id=${activeCtrl}`},
  });

  // Insert 3 idle components (id 10, 11, 12)
  for (const id of [10, 11, 12]) {
    page.update({
      component_type: 1,
      owner_id: 2,
      component_id: id,
      render_process_id: 9000 + id,
      status: 'created',
      audio_log: {'0': `controller_id=${hex32(id)}`},
    });
  }
  assert.equal(page.ctx.__nspIdentityCache.idle.size, 3);

  // Touch id 10 so id 11 becomes least-recently-used
  page.update({
    component_type: 1,
    owner_id: 2,
    component_id: 10,
    status: 'paused',
  });

  // Insert id 13 -> must evict id 11, retaining 12, 10, 13
  page.update({
    component_type: 1,
    owner_id: 2,
    component_id: 13,
    render_process_id: 9013,
    status: 'created',
    audio_log: {'0': `controller_id=${hex32(13)}`},
  });
  assert.equal(page.ctx.__nspIdentityCache.idle.size, 3);
  assert.deepEqual([...page.ctx.__nspIdentityCache.idle.keys()], ['1:2:12', '1:2:10', '1:2:13']);
  assert.equal(page.ctx.__nspIdentityCache.started.size, 1);

  // Flood 500 orphaned created entries -> idle stays capped at 3 and active stream intact
  for (let i = 100; i < 600; i++) {
    page.update({
      component_type: 2,
      owner_id: 9,
      component_id: i,
      status: 'created',
      audio_log: {'0': `WAOS[id=${hex32(i)}]`},
    });
  }
  assert.equal(page.ctx.__nspIdentityCache.idle.size, 3);
  assert.equal(page.ctx.__nspIdentityCache.started.size, 1);

  const snap = page.poll(-1);
  assert.deepEqual(snap.components, [
    {component_type: 1, render_process_id: 9000, controllerId: activeCtrl},
  ]);
});

test('diagnostic page reload returns null and re-running hook rehydrates via getEverything', () => {
  const page = createDiagnosticPage();
  vm.runInContext('delete window.__nspIdentityCache;', page.ctx);
  assert.equal(page.poll(0), null);

  // Re-install hook after reload
  const installed = vm.runInContext(buildDiagnosticHookScript(), page.ctx);
  assert.equal(installed, true);
  assert.equal(page.sent.length, 2);
  assert.equal(page.sent[1], 'getEverything');
});

test('selectors read pre-extracted tokens, enforce unambiguous ownership, and honor retired controllers', () => {
  const ctrlA = hex32(1);
  const ctrlB = hex32(2);
  const ctrlRetired = hex32(3);
  const waos1 = hex32(10);
  const waos2 = hex32(20);

  const components = [
    {component_type: 1, render_process_id: 100, controllerId: ctrlA},
    {component_type: 1, render_process_id: 200, controllerId: ctrlB},
    {component_type: 1, render_process_id: 300, controllerId: ctrlRetired},
    {component_type: 2, waos: [waos2, waos1]},
    {component_type: 2, waos: [waos1]},
  ];

  const ownerA = {instance: 'ext1', tabId: 1, windowId: 1, documentId: 'doc-a'};
  const ownerB1 = {instance: 'ext1', tabId: 2, windowId: 1, documentId: 'doc-b1'};
  const ownerB2 = {instance: 'ext1', tabId: 3, windowId: 1, documentId: 'doc-b2'};
  const ownerCNew = {instance: 'ext1', tabId: 4, windowId: 1, documentId: 'doc-c-new'};

  const byProcess = new Map([
    [100, new Map([['ext1:1', ownerA]])],
    // Two tabs sharing renderer 200 -> ambiguous, must fail closed
    [200, new Map([['ext1:2', ownerB1], ['ext1:3', ownerB2]])],
    [300, new Map([['ext1:4', ownerCNew]])],
  ]);
  const retired = new Map([[ctrlRetired, 'doc-c-old']]);

  const owned = selectLogicalOwners(components, byProcess, retired);
  assert.equal(owned.size, 1);
  assert.deepEqual(owned.get(ctrlA), ownerA);
  assert.equal(owned.has(ctrlB), false);
  assert.equal(owned.has(ctrlRetired), false);

  assert.deepEqual(selectPhysicalStreams(components), [waos1, waos2]);
  assert.deepEqual(selectAudioRenderers(components), [100, 200, 300]);
});

test('invokes CDP runtime binding on getEverything and cache.version increments only', () => {
  const pushed = [];
  const sent = [];
  const ctx = vm.createContext({
    window: null,
    [DIAGNOSTIC_BINDING_NAME](payload) {
      pushed.push(JSON.parse(payload));
    },
    media: {
      updateAudioComponent() {
        return 'forwarded';
      },
    },
    chrome: {
      send(command) {
        sent.push(command);
      },
    },
  });
  ctx.window = ctx;

  assert.equal(vm.runInContext(buildDiagnosticHookScript(), ctx), true);
  assert.deepEqual(sent, ['getEverything']);
  assert.equal(pushed.length, 1);
  assert.deepEqual(pushed[0], {unchanged: false, version: 0, components: []});

  const ctrl = hex32(0x11);
  const waos = hex32(0x22);
  ctx.media.updateAudioComponent({
    component_type: 1,
    owner_id: 1,
    component_id: 1,
    render_process_id: 500,
    status: 'started',
    audio_log: {'0': `controller_id=${ctrl}`},
  });
  assert.equal(pushed.length, 2);
  assert.deepEqual(pushed[1], {
    unchanged: false,
    version: 1,
    components: [{component_type: 1, render_process_id: 500, controllerId: ctrl}],
  });

  // Noisy audio_log without new tokens must not trigger binding push
  ctx.media.updateAudioComponent({
    component_type: 1,
    owner_id: 1,
    component_id: 1,
    audio_log: {'1': 'volume=0.5'},
  });
  assert.equal(pushed.length, 2);

  // Physical stream started triggers push
  ctx.media.updateAudioComponent({
    component_type: 2,
    owner_id: 1,
    component_id: 2,
    status: 'started',
    audio_log: {'0': `WAOS[id=${waos}]`},
  });
  assert.equal(pushed.length, 3);
  assert.equal(pushed[2].version, 2);
  assert.equal(pushed[2].components.length, 2);

  // Closing started component triggers push
  ctx.media.updateAudioComponent({
    component_type: 1,
    owner_id: 1,
    component_id: 1,
    status: 'closed',
  });
  assert.equal(pushed.length, 4);
  assert.equal(pushed[3].version, 3);
  assert.deepEqual(pushed[3].components, [{component_type: 2, waos: [waos]}]);

  // Re-running hook re-triggers getEverything and forces a snapshot push
  assert.equal(vm.runInContext(buildDiagnosticHookScript(), ctx), true);
  assert.deepEqual(sent, ['getEverything', 'getEverything']);
  assert.equal(pushed.length, 5);
  assert.equal(pushed[4].version, 3);
});
