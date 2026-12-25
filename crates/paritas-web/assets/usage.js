// What each container and virtual machine takes of the processor and the
// memory, on the pages that list them. Asked for only while such a page is
// looked at. Loaded after app.js, whose helpers (el, human, session) it uses;
// docker.js and vms.js place the values and ask for them. Everything from the
// server is inserted as text.
'use strict';

(() => {
  let info = null;
  let asking = false;

  // Where a value goes: filled in place, so that a table is not drawn anew
  // for each. `kind` is containers (by ID) or machines (by name).
  function value(kind, id, of) {
    const span = el('span', { className: 'usage' }, '–');
    Object.assign(span.dataset, { use: kind, useId: kind === 'containers' ? id.slice(0, 12) : id, useOf: of });
    put(span);
    return span;
  }

  function put(span) {
    const { use, useId, useOf } = span.dataset;
    const v = info?.[use][useId]?.[useOf];
    const words = v === undefined ? '–' : useOf === 'cpu' ? `${(v / 10).toFixed(1)}%` : human(v);
    if (span.textContent !== words) span.textContent = words;
  }

  async function refresh() {
    if (asking || document.hidden || !session.logged_in) return;
    if (!document.querySelector('.page:not([hidden]) [data-use]')) return;
    asking = true;
    try {
      const response = await fetch('/api/usage', { cache: 'no-store', headers: { 'X-Paritas-Background': '1' } });
      const body = await response.json().catch(() => ({}));
      info = response.ok ? body.usage : null;
    } catch {
      info = null;
    }
    asking = false;
    for (const span of document.querySelectorAll('.page:not([hidden]) [data-use]')) put(span);
  }

  window.paritasUsage = { value, refresh };
})();
