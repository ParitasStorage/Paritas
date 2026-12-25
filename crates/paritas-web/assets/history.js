// The Dashboard's charts: the processor, the memory, the network and the
// array's disks over the last hour or day. Loaded after app.js and charts.js,
// whose helpers ($, el, human, stored, store, session, route) it uses.
// Everything from the server is inserted as text.
'use strict';

(() => {
  const EVERY_MS = 5000;
  let range = stored('history.range', 'hour') === 'day' ? 'day' : 'hour';
  // What was answered last, for which range, and when (in seconds).
  let info = null;
  let infoOf = null;
  let at = 0;
  let timer = null;

  async function load() {
    const asked = range;
    try {
      const response = await fetch(`/api/history?range=${asked}`, { cache: 'no-store', headers: { 'X-Paritas-Background': '1' } });
      const body = await response.json().catch(() => ({}));
      if (!response.ok || asked !== range) return;
      info = body.history;
      infoOf = asked;
      at = Date.now() / 1000;
    } catch {
      // The status poll reports a lost connection.
    }
  }

  const percent = (tenths) => `${(tenths / 10).toFixed(tenths % 10 ? 1 : 0)}%`;
  const rate = (bytes) => `${human(Math.round(bytes)).replace(/\.0 /, ' ')}/s`;
  const amount = (bytes) => human(Math.round(bytes)).replace(/\.0 /, ' ');
  const now = (v, words) => (v === null || v === undefined ? '–' : words(v));

  // The top of an axis that holds `most` bytes a second, and is a round
  // number whose half is one too.
  function top(most) {
    let unit = 1024;
    while (most >= unit * 1000) unit *= 1024;
    // Not below 20 KiB: what goes on all the time would look like a lot.
    const least = unit === 1024 ? 20 : 1;
    return unit * [1, 2, 4, 10, 20, 40, 100, 200, 400, 1000].find((n) => n >= least && most <= n * unit);
  }

  function draw() {
    const { step, slots, age, values, now: is } = info;
    const count = values.cpu.length;
    // The browser's own clock: the server's may be wrong.
    const last = at - age;
    const times = values.cpu.map((_, i) => last - (count - 1 - i) * step);
    const day = infoOf === 'day';
    const clock = (t) => new Date(t * 1000).toLocaleTimeString([], { hour: 'numeric', minute: '2-digit' });
    const common = {
      times,
      from: last - (slots - 1) * step,
      to: last,
      label: (t) => (day ? new Date(t * 1000).toLocaleString([], { weekday: 'short', hour: 'numeric', minute: '2-digit' }) : clock(t)),
      when: (t) => new Date(t * 1000).toLocaleString([], { ...(day ? { weekday: 'short' } : { second: '2-digit' }), hour: 'numeric', minute: '2-digit' }),
      wash: true,
      empty: day ? 'It fills over the day: the server keeps this in memory, from its start on.' : 'It begins in a moment: the server keeps this in memory, from its start on.',
    };
    const axis = (hi) => ({ lo: 0, hi, ticks: [0, hi / 2, hi] });
    const pair = (figure, title, a, b) => {
      const series = [a, b].map(([name, of]) => ({ name, now: now(is[of], rate), values: values[of] }));
      const most = Math.max(0, ...series.flatMap((s) => s.values).filter((v) => v !== null));
      window.paritasCharts.draw($(figure), { ...common, title, format: rate, series, ...axis(top(most)) });
    };
    window.paritasCharts.draw($('history-cpu'), { ...common, title: 'Processor', head: now(is.cpu, percent), format: percent, series: [{ values: values.cpu }], ...axis(1000) });
    const total = info.memory_total || Math.max(1, ...values.memory);
    window.paritasCharts.draw($('history-memory'), { ...common, title: 'Memory', head: `${now(is.memory, amount)} of ${amount(total)}`, format: amount, series: [{ values: values.memory }], ...axis(total) });
    pair('history-network', 'Network', ['In', 'received'], ['Out', 'sent']);
    pair('history-disks', 'Array and cache disks', ['Read', 'read'], ['Written', 'written']);
    drawTable(times);
    $('dash-history').hidden = false;
    $('dash-history').classList.remove('loading');
  }

  // The same in numbers: averages of a twelfth of the hour, or of an hour.
  function drawTable(times) {
    if (!$('history-table').open) return;
    const { values, step } = info;
    const each = (infoOf === 'day' ? 3600 : 300) / step;
    const rows = [];
    for (let end = times.length; end > 0; end -= each) {
      const start = Math.max(0, end - each);
      const mean = (of, words) => {
        const known = values[of].slice(start, end).filter((v) => v !== null);
        return el('td', { className: 'num' }, known.length ? words(Math.round(known.reduce((a, b) => a + b, 0) / known.length)) : '–');
      };
      const until = new Date(times[end - 1] * 1000).toLocaleTimeString([], { hour: 'numeric', minute: '2-digit' });
      rows.push(el('tr', {}, el('td', {}, until), mean('cpu', percent), mean('memory', amount), mean('received', rate), mean('sent', rate), mean('read', rate), mean('written', rate)));
    }
    $('history-rows').replaceChildren(...rows);
    $('history-table-note').textContent = infoOf === 'day' ? 'Averages of an hour each, by when it ended.' : 'Averages of five minutes each, by when they ended.';
  }

  function mark() {
    for (const b of document.querySelectorAll('[data-history]')) b.setAttribute('aria-pressed', String(b.dataset.history === range));
  }

  async function refresh() {
    if (!session.logged_in || route !== 'dashboard' || document.hidden) return;
    await load();
    if (info && infoOf === range && session.logged_in && route === 'dashboard') draw();
  }

  function show() {
    clearInterval(timer);
    timer = null;
    if (route !== 'dashboard' || !session.logged_in) return;
    mark();
    refresh();
    timer = setInterval(refresh, EVERY_MS);
  }

  function clear() {
    clearInterval(timer);
    timer = null;
    info = null;
    $('dash-history').hidden = true;
    $('history-rows').replaceChildren();
  }

  for (const b of document.querySelectorAll('[data-history]')) {
    b.addEventListener('click', () => {
      range = b.dataset.history;
      store('history.range', range);
      mark();
      // What is drawn stays until the other range is there.
      $('dash-history').classList.add('loading');
      refresh().then(() => $('dash-history').classList.remove('loading'));
    });
  }
  $('history-table').addEventListener('toggle', () => {
    if (info && $('history-table').open) draw();
  });
  document.addEventListener('visibilitychange', refresh);

  window.paritasHistory = { show, clear };
})();
