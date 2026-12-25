// Charts of one or two lines over time, on one axis: a disk's health and the
// Dashboard's history. A crosshair gives the values under the pointer; with
// the keyboard the arrow keys move it. Loaded after app.js, whose helpers
// ($, el, svg) it uses. Everything from the server is inserted as text.
'use strict';

(() => {
  // Each figure's chart: its elements stay as it is drawn again, so that
  // neither the pointer's place nor the keyboard's is lost.
  const charts = new WeakMap();
  const H = 150, R = 14, T = 10, B = 24;

  // What a line is drawn like, beside its name.
  function key(i) {
    return svg('svg', { class: 'chart-key', viewBox: '0 0 22 10', width: 22, height: 10, 'aria-hidden': 'true' }, svg('line', { x1: 1, x2: 21, y1: 5, y2: 5, class: `series series-${i + 1}` }));
  }

  function make(figure) {
    const plot = svg('svg', { tabindex: '0', role: 'slider', 'aria-orientation': 'horizontal' });
    const chart = {
      figure,
      caption: el('figcaption'),
      legend: el('ul', { className: 'chart-legend', hidden: true }),
      plot,
      tip: el('div', { className: 'chart-tip', hidden: true }),
      spec: null,
      // Where the crosshair is: under the pointer (px), or at a time.
      px: null,
      time: null,
    };
    const box = el('div', { className: 'chart-plot' }, plot, chart.tip);
    figure.replaceChildren(chart.caption, chart.legend, box);
    const follow = (event) => {
      chart.px = event.clientX - plot.getBoundingClientRect().left;
      chart.time = null;
      cross(chart);
    };
    const leave = () => {
      chart.px = chart.time = null;
      cross(chart);
    };
    plot.addEventListener('pointermove', follow);
    plot.addEventListener('pointerdown', follow);
    // A finger lifted leaves the values to be read, until something else is
    // touched.
    plot.addEventListener('pointerleave', (event) => {
      if (event.pointerType !== 'touch') leave();
    });
    plot.addEventListener('blur', leave);
    plot.addEventListener('focus', () => {
      if (chart.px !== null || !chart.spec || !plot.matches(':focus-visible')) return;
      chart.time = chart.spec.times.at(-1);
      cross(chart);
    });
    plot.addEventListener('keydown', (event) => {
      if (!chart.spec) return;
      const { times } = chart.spec;
      const last = times.length - 1;
      const at = nearest(chart) ?? last;
      const far = Math.max(1, Math.round(times.length / 12));
      const to = { ArrowLeft: at - 1, ArrowDown: at - 1, ArrowRight: at + 1, ArrowUp: at + 1, PageDown: at - far, PageUp: at + far, Home: 0, End: last }[event.key];
      if (event.key === 'Escape') leave();
      if (to === undefined) return;
      event.preventDefault();
      chart.px = null;
      chart.time = times[Math.min(last, Math.max(0, to))];
      cross(chart);
    });
    // As wide as its place, so that its words keep their size on a phone.
    new ResizeObserver(() => {
      if (chart.spec && plot.clientWidth && plot.clientWidth !== chart.width) paint(chart);
    }).observe(box);
    charts.set(figure, chart);
    return chart;
  }

  // Which of the times the crosshair is at; null if it is not shown.
  function nearest(chart) {
    const { times } = chart.spec;
    if (chart.px === null && chart.time === null) return null;
    const x = chart.time === null ? (i) => Math.abs(chart.x(times[i]) - chart.px) : (i) => Math.abs(times[i] - chart.time);
    let best = 0;
    for (let i = 1; i < times.length; i += 1) if (x(i) < x(best)) best = i;
    return best;
  }

  const said = (spec, v) => (v === null ? '–' : spec.format(v));

  function cross(chart) {
    if (!chart.spec) return;
    const { spec, plot, tip } = chart;
    const at = nearest(chart);
    chart.cross.replaceChildren();
    tip.hidden = at === null;
    const spoken = at ?? spec.times.length - 1;
    const words = spec.series.map((s) => `${s.name ? `${s.name} ` : ''}${s.values[spoken] === null ? 'not known' : spec.format(s.values[spoken])}`);
    plot.setAttribute('aria-valuenow', spoken);
    plot.setAttribute('aria-valuetext', `${words.join(', ')}, ${spec.when(spec.times[spoken])}`);
    if (at === null) return;
    const x = chart.x(spec.times[at]);
    chart.cross.append(svg('line', { x1: x, x2: x, y1: T, y2: H - B, class: 'cross' }));
    let top = H - B;
    spec.series.forEach((s, i) => {
      if (s.values[at] === null) return;
      const y = chart.y(s.values[at]);
      top = Math.min(top, y);
      chart.cross.append(svg('circle', { cx: x, cy: y, r: 4.5, class: `dot dot-${i + 1}` }));
    });
    tip.replaceChildren(
      ...spec.series.map((s, i) => el('div', {}, s.name ? key(i) : null, el('strong', {}, said(spec, s.values[at])), s.name ? el('span', {}, s.name) : null)),
      el('span', {}, spec.when(spec.times[at])),
    );
    const half = tip.offsetWidth / 2;
    tip.style.left = `${Math.max(half, Math.min(x, chart.width - half))}px`;
    tip.style.top = `${top}px`;
  }

  function paint(chart) {
    const { spec, plot } = chart;
    const W = (chart.width = plot.clientWidth || 560);
    const { times, from, to, lo, hi } = spec;
    // Room for the longest of the axis' words.
    const L = 12 + 6.2 * Math.max(...spec.ticks.map((v) => spec.format(v).length));
    const x = (chart.x = (t) => L + ((t - from) / Math.max(1, to - from)) * (W - L - R));
    const y = (chart.y = (v) => T + (1 - (v - lo) / (hi - lo)) * (H - T - B));
    const p = (n) => n.toFixed(1);
    const parts = [];
    for (const v of spec.ticks) {
      parts.push(
        svg('line', { x1: L, x2: W - R, y1: y(v), y2: y(v), class: 'grid' }),
        svg('text', { x: L - 6, y: y(v) + 4, 'text-anchor': 'end', class: 'tick' }, spec.format(v)),
      );
    }
    parts.push(
      svg('text', { x: L, y: H - 6, class: 'tick' }, spec.label(from)),
      svg('text', { x: W - R, y: H - 6, 'text-anchor': 'end', class: 'tick' }, spec.label(to)),
    );
    // Its first line has a wash under it, its second is dashed: they are told
    // apart without their colours.
    const lines = spec.series.map((s, i) => {
      const runs = [];
      let run = null;
      s.values.forEach((v, n) => {
        // Where nothing is known the line breaks off.
        if (v === null) run = null;
        else if (run) run.push([x(times[n]), y(v)]);
        else runs.push((run = [[x(times[n]), y(v)]]));
      });
      // A count holds until the next reading: drawn in steps.
      const path = (r) => r.map(([a, b], n) => (!n ? `M${p(a)},${p(b)}` : spec.stepped ? `H${p(a)}V${p(b)}` : `L${p(a)},${p(b)}`)).join('');
      const floor = p(y(lo));
      const wash = i === 0 && spec.wash ? [svg('path', { d: runs.map((r) => `${path(r)}V${floor}H${p(r[0][0])}Z`).join(''), class: 'wash' })] : [];
      const end = run ? [svg('circle', { cx: run.at(-1)[0], cy: run.at(-1)[1], r: 4, class: `dot dot-${i + 1}` })] : [];
      return [...wash, svg('path', { d: runs.map(path).join(''), class: `series series-${i + 1}` }), ...end];
    });
    chart.cross = svg('g');
    plot.setAttribute('viewBox', `0 0 ${W} ${H}`);
    plot.setAttribute('aria-label', spec.title);
    plot.setAttribute('aria-valuemin', 0);
    plot.setAttribute('aria-valuemax', times.length - 1);
    // The last named lies lowest: the first is over it.
    plot.replaceChildren(...parts, ...lines.reverse().flat(), chart.cross, svg('rect', { x: 0, y: 0, width: W, height: H, class: 'hit' }));
    cross(chart);
  }

  // Draws in `figure`, or draws it again: `title`; `times`, in seconds since
  // 1970; `series`, each with its `values` (one for each time, null if not
  // known), and its `name` and what it is `now` if there are two; the axis
  // from `lo` to `hi` with its `ticks`, in words by `format`; `label` and
  // `when`, a time in words, short and in full. `from` and `to` are the time
  // shown, `head` what follows the title.
  function draw(figure, spec) {
    const chart = charts.get(figure) || make(figure);
    const known = spec.times.filter((_, i) => spec.series.some((s) => s.values[i] !== null)).length;
    chart.spec = known > 1 ? { from: spec.times[0], to: spec.times.at(-1), ...spec } : null;
    chart.caption.replaceChildren(spec.title, ...(spec.head ? [el('strong', { className: 'chart-now' }, spec.head)] : []));
    chart.legend.hidden = spec.series.length < 2;
    chart.legend.replaceChildren(...(spec.series.length < 2 ? [] : spec.series.map((s, i) => el('li', {}, key(i), s.name, ' ', el('strong', {}, s.now)))));
    chart.plot.parentNode.hidden = !chart.spec;
    let empty = figure.querySelector('.chart-empty');
    if (!chart.spec && !empty) figure.append((empty = el('p', { className: 'muted chart-empty' })));
    if (empty) {
      empty.hidden = Boolean(chart.spec);
      empty.textContent = spec.empty || 'Not read often enough to draw.';
    }
    if (chart.spec) paint(chart);
  }

  window.paritasCharts = { draw };
})();
