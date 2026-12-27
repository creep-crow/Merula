// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.

// S and M are brushable. Polarity and speaker tests deliberately remain
// ordinary clicks, even if the pointer leaves the captured column.
export function bindCalibrationBrush(table, apply) {
  let active = false;
  let suppressClick = false;

  table.addEventListener('click', event => {
    // A browser synthesizes a click after a successful pointer gesture.
    // Keyboard and assistive-technology clicks have no pointer click count.
    if (!suppressClick || event.detail === 0) return;
    suppressClick = false;
    event.preventDefault();
    event.stopImmediatePropagation();
  }, true);

  table.addEventListener('pointerdown', event => {
    if (active || event.isPrimary === false || event.button !== 0) return;
    suppressClick = false;
    const first = event.target.closest('button[data-cal-toggle]');
    const kind = first?.dataset.calToggle;
    if ((kind !== 'solo' && kind !== 'mute') || first.disabled) return;

    const column = [...table.querySelectorAll(`[data-cal-toggle="${kind}"]`)];
    let last = column.indexOf(first);
    let lastY = event.clientY;
    const target = first.getAttribute('aria-pressed') !== 'true';
    const visited = new Set([first]);
    const pointer = event.pointerId;
    const doc = table.ownerDocument;
    const view = doc.defaultView;
    const controller = new AbortController();
    const options = {signal: controller.signal, capture: true};
    active = true;
    suppressClick = true;

    function end() {
      active = false;
      controller.abort();
      if (first.hasPointerCapture?.(pointer)) first.releasePointerCapture(pointer);
    }

    function sweep(move) {
      if (!table.isConnected) return end();
      // A newly audible/silenced test-channel hint can move the table under a
      // stationary pointer. Do not brush the row that slides into its place.
      if (Math.abs(move.clientY - lastY) < 3) return;
      // Pointer capture keeps event.target on the original button. Hit-test
      // the actual row and only traverse buttons in the original column.
      const hit = doc.elementFromPoint(move.clientX, move.clientY);
      const next = column.indexOf(hit?.closest('button[data-cal-toggle]'));
      if (next < 0 || next === last) return;
      lastY = move.clientY;
      const changes = [];
      const step = next > last ? 1 : -1;
      while (last !== next) {
        last += step;
        const button = column[last];
        if (visited.has(button) || button.disabled) continue;
        visited.add(button);
        if ((button.getAttribute('aria-pressed') === 'true') !== target) changes.push(button);
      }
      if (changes.length) apply(changes, target);
    }

    view.addEventListener('pointermove', move => {
      if (move.pointerId !== pointer) return;
      if (!(move.buttons & 1)) return end();
      sweep(move);
    }, options);
    view.addEventListener('pointerup', up => {
      if (up.pointerId !== pointer) return;
      sweep(up);
      end();
    }, options);
    for (const type of ['pointercancel', 'lostpointercapture']) {
      view.addEventListener(type, ev => { if (ev.pointerId === pointer) end(); }, options);
    }
    view.addEventListener('blur', ev => { if (ev.target === view) end(); }, options);
    view.addEventListener('keydown', ev => {
      if (ev.key !== 'Escape') return;
      ev.preventDefault();
      end();
    }, options);
    first.setPointerCapture?.(pointer);
    apply([first], target);
  });
}
