// Tools › Deleted Files (/api/undelete): deleted files are looked for on a data
// disk, and brought back to a share on another one. Loaded after app.js, whose
// helpers ($, el, post, human, capitalise, plural, session, route, lastStatus,
// arraysOf, showNotice, confirm) it uses. Everything from the server is
// inserted as text.
'use strict';

(() => {
  let page = null;
  let shares = [];
  let chosen = new Set();
  let timer = null;
  let turn = 0;
  let drawnRows = '';

  const filter = () => $('un-filter').value.trim();

  // What an older answer, or a copy of the page without a server, has too much.
  function matching() {
    const words = filter().toLowerCase().split(/\s+/).filter(Boolean);
    return page.files.filter((f) => words.every((w) => shown(f).toLowerCase().includes(w)));
  }

  function shown(f) {
    return f.path || `Without a Name/${f.inode}${f.kind ? `.${f.kind}` : ''}`;
  }

  function condition(f) {
    if (f.overwritten) return ['warn', `${human(f.overwritten)} Written Over`];
    if (f.cut) return ['warn', 'Perhaps Not All'];
    return ['ok', 'Whole'];
  }

  function row(f) {
    const box = el('input', { type: 'checkbox', checked: chosen.has(f.inode) });
    box.setAttribute('aria-label', `Choose ${shown(f)}`);
    box.dataset.inode = f.inode;
    const [tone, words] = condition(f);
    return el(
      'tr',
      {},
      el('td', {}, box),
      el('td', { className: 'wrap' }, shown(f)),
      el('td', { className: 'num' }, human(f.size === null ? f.bytes : f.size)),
      el('td', {}, el('span', { className: `badge ${tone}` }, words)),
    );
  }

  function fill(select, options) {
    const key = JSON.stringify(options);
    if (select.dataset.key === key) return;
    const was = select.value;
    select.dataset.key = key;
    select.replaceChildren(...options.map(([value, text]) => el('option', { value }, text)));
    if (options.some(([value]) => value === was)) select.value = was;
  }

  function draw() {
    if (!page) return;
    const { info } = page;
    const running = lastStatus && lastStatus.running ? lastStatus.status : null;
    const disks = running ? arraysOf(running).flatMap((a) => a.devices).map((d) => d.name) : [];
    fill($('un-disk'), disks.map((d) => [d, capitalise(d)]));
    fill($('un-share'), shares.map((s) => [s, s]));
    const busy = Boolean(info.running);
    $('un-find').disabled = busy || !disks.length;
    $('un-stopped').hidden = Boolean(running);
    $('un-progress').hidden = !busy;
    $('un-bar').value = info.percent;
    const what = info.running === 'restore' ? 'Bringing files back' : `Looking at ${info.disk}`;
    $('un-progress-text').textContent = info.running === 'search' && !info.percent ? `${what}: waiting for what was deleted last to be written to the disk` : `${what}: ${info.percent} %`;
    $('un-error').hidden = !info.error;
    $('un-error').textContent = info.error ? `${capitalise(info.error)}.` : '';
    const done = !busy && info.restored > 0;
    $('un-done').hidden = !done && !info.failed.length;
    $('un-done').textContent = [
      done ? `${plural(info.restored, 'file', 'files')} brought back, to ${info.to}.` : '',
      info.failed.length ? `Not brought back: ${info.failed.join('; ')}.` : '',
    ].filter(Boolean).join(' ');
    const searched = Boolean(info.disk) && info.running !== 'search' && !(info.error && !info.found);
    $('un-found').hidden = !searched;
    if (!searched) return;
    $('un-summary').textContent = info.found
      ? `${plural(info.found, 'deleted file', 'deleted files')} on ${info.disk}, ${human(info.bytes)}; ${info.whole} of them whole.`
      : `No deleted file was found on ${info.disk}.${info.thorough ? '' : ' A thorough search may find more.'}`;
    $('un-list').hidden = !info.found;
    const rows = matching();
    const key = JSON.stringify([rows, [...chosen]]);
    if (key !== drawnRows) {
      drawnRows = key;
      $('un-rows').replaceChildren(...rows.map(row));
    }
    const total = Math.max(page.matching, rows.length);
    $('un-count').textContent = rows.length < total && page.files.length === rows.length ? `The first ${rows.length} of ${total}` : plural(rows.length, 'file', 'files');
    const wanted = chosen.size ? plural(chosen.size, 'File', 'Files') : filter() ? 'All That Match' : 'All';
    $('un-restore').textContent = `Bring Back ${wanted}…`;
    $('un-restore').disabled = busy || !shares.length || !rows.length;
  }

  async function read() {
    const words = filter();
    try {
      const response = await fetch(`/api/undelete${words ? `?filter=${encodeURIComponent(words)}` : ''}`, { cache: 'no-store' });
      const body = await response.json();
      if (response.ok) page = body.undelete;
      else if (!page || !words) page = { info: { percent: 0, found: 0, whole: 0, bytes: 0, restored: 0, failed: [], error: body.error }, matching: 0, files: [] };
      const list = await (await fetch('/api/shares', { cache: 'no-store' })).json();
      shares = (list.shares || []).map((s) => s.config.name);
    } catch {
      // The status poll reports a lost connection.
    }
    draw();
  }

  async function again() {
    clearTimeout(timer);
    const mine = (turn += 1);
    await read();
    if (mine === turn && route === 'undelete' && session.logged_in) timer = setTimeout(again, page && page.info.running ? 1000 : 5000);
  }

  async function act(what) {
    const [ok, body] = await post('/api/undelete', { act: what });
    if (!ok) showNotice('crit', `${capitalise(body.error || 'That did not work')}.`);
    await again();
    return ok;
  }

  async function find(event) {
    event.preventDefault();
    chosen = new Set();
    await act({ what: 'find', disk: $('un-disk').value, thorough: $('un-thorough').checked });
  }

  async function restore() {
    const share = $('un-share').value;
    const damaged = $('un-damaged').checked;
    const count = chosen.size || Math.max(page.matching, matching().length);
    const text = `Bring ${plural(count, 'file', 'files')} back to the share ${share}?\n\nThey are written to its folder “Recovered Files”, on another disk than ${page.info.disk}.${damaged ? '' : ' Those that were written over in part are left out.'}`;
    if (!window.confirm(text)) return;
    await act({ what: 'restore', inodes: [...chosen], filter: chosen.size ? '' : filter(), share, damaged });
  }

  // Called by app.js on every page change and log in or out.
  function show() {
    clearTimeout(timer);
    turn += 1;
    $('un-page').hidden = !session.logged_in;
    if (!session.logged_in) {
      page = null;
      chosen = new Set();
      drawnRows = '';
      $('un-rows').replaceChildren();
      return;
    }
    if (route === 'undelete') again();
  }

  $('un-form').addEventListener('submit', find);
  $('un-stop').addEventListener('click', () => act({ what: 'stop' }));
  $('un-restore').addEventListener('click', restore);
  $('un-filter').addEventListener('input', again);
  $('un-rows').addEventListener('change', (e) => {
    const inode = Number(e.target.dataset.inode);
    if (e.target.checked) chosen.add(inode);
    else chosen.delete(inode);
    draw();
  });

  window.paritasUndelete = { show };
})();
