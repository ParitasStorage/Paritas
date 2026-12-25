// Tools › Hardware › SAS Cards: what they are, and updating their firmware with
// Broadcom's own program. Loaded after app.js, whose helpers ($, el, human,
// capitalise, post, session, route, showNotice) it uses. Everything from the
// server is inserted as text.
'use strict';

(() => {
  let info = null;
  let timer = null;
  let drawn = '';

  async function load() {
    try {
      const response = await fetch('/api/sas', { cache: 'no-store', headers: { 'X-Paritas-Background': '1' } });
      const body = await response.json().catch(() => ({}));
      if (response.ok) info = body.sas;
    } catch {
      // The status poll reports a lost connection.
    }
  }

  async function refresh() {
    if (!session.logged_in || route !== 'hardware/sas') return;
    await load();
    if (!info || !session.logged_in || route !== 'hardware/sas') return;
    $('sas-page').hidden = false;
    draw();
  }

  const mono = (t) => el('span', { className: 'mono' }, t);

  function card(c) {
    const facts = [
      ['Firmware', c.firmware],
      ['Boot BIOS', c.bios || 'None'],
      ['Chip', c.chip],
      ['PCI address', mono(c.slot)],
      ['SAS address', c.address && mono(c.address)],
      ['Assembly', c.assembly && mono(c.assembly)],
      ['Disks', c.disks.length ? mono(c.disks.join(', ')) : 'None found'],
    ];
    return el(
      'section',
      { className: 'panel' },
      el('h2', {}, c.model),
      el('dl', { className: 'fb-dl docker-facts' }, ...facts.filter(([, v]) => v).flatMap(([k, v]) => [el('dt', {}, k), el('dd', {}, v)])),
      c.generation ? null : el('p', { className: 'note' }, 'This chip is newer than the two programs know: its firmware is not updated from here.'),
    );
  }

  const what = (f) =>
    f.kind === 'program' ? `The program for SAS${f.generation} cards` : f.kind === 'bios' ? 'A boot BIOS' : `${f.mode} firmware ${f.version}, for ${f.chips}`;

  // Fills a drop-down, keeping what is chosen if it is still there.
  function choices(id, list) {
    const was = $(id).value;
    $(id).replaceChildren(...list.map(([value, text]) => el('option', { value }, text)));
    if (list.some(([value]) => value === was)) $(id).value = was;
  }

  function draw() {
    const key = JSON.stringify(info);
    if (key === drawn) return;
    drawn = key;
    const { cards, files, update } = info;
    const known = cards.filter((c) => c.generation);
    $('sas-none').hidden = cards.length > 0;
    $('sas-cards').replaceChildren(...cards.map(card));
    $('sas-update').hidden = !known.length;
    $('sas-unavailable').hidden = !info.unavailable;
    $('sas-unavailable').textContent = info.unavailable ? capitalise(info.unavailable) : '';
    $('sas-can').hidden = Boolean(info.unavailable);
    $('sas-files-wrap').hidden = !files.length;
    $('sas-files').replaceChildren(
      ...files.map((f) => {
        const remove = el('button', { type: 'button', className: 'button small ghost' }, 'Remove');
        remove.setAttribute('aria-label', `Remove ${f.name}`);
        remove.addEventListener('click', () => act(remove, '/api/sas/remove', { name: f.name }));
        return el('tr', {}, el('th', { scope: 'row', className: 'mono' }, f.name), el('td', {}, what(f)), el('td', {}, human(f.bytes)), el('td', {}, remove));
      }),
    );
    const firmware = files.filter((f) => f.kind === 'firmware');
    $('sas-form').hidden = !firmware.length;
    choices('sas-card', known.map((c) => [c.slot, `${c.model} (${c.slot}), firmware ${c.firmware}`]));
    choices('sas-firmware', firmware.map((f) => [f.name, `${f.name}: ${f.mode} ${f.version}`]));
    choices('sas-bios', [['', 'Leave it as it is'], ...files.filter((f) => f.kind === 'bios').map((f) => [f.name, f.name])]);
    $('sas-stop-first').hidden = !info.array_started;
    $('sas-submit').disabled = info.array_started || Boolean(update && update.running);
    $('sas-job').hidden = !update;
    if (update) {
      const [tone, words] = update.running ? ['busy', 'Updating'] : update.error ? ['crit', 'Failed'] : ['ok', 'Done'];
      $('sas-job-badge').replaceChildren(el('span', { className: `badge ${tone}` }, words));
      $('sas-job-text').textContent = `${capitalise(update.error || update.done || update.step)}.`;
      $('sas-log-row').hidden = !update.log;
      $('sas-log').textContent = update.log;
    }
  }

  async function act(button, url, body, error) {
    button.disabled = true;
    if (error) $(error).textContent = '';
    const [ok, res] = await post(url, body);
    button.disabled = false;
    const said = capitalise(ok ? res.done : res.error || 'That did not work.');
    if (!ok && error) $(error).textContent = said;
    else showNotice(ok ? 'ok' : 'crit', said);
    drawn = '';
    await refresh();
    return ok;
  }

  $('sas-take-form').addEventListener('submit', (event) => {
    event.preventDefault();
    act($('sas-take'), '/api/sas/take', { folder: $('sas-folder').value.trim() }, 'sas-take-error');
  });
  $('sas-form').addEventListener('submit', (event) => {
    event.preventDefault();
    const c = info.cards.find((x) => x.slot === $('sas-card').value);
    const f = info.files.find((x) => x.name === $('sas-firmware').value);
    if (!c || !f) return;
    if (!window.confirm(`Update ${c.model} from firmware ${c.firmware} to ${f.version} (${f.mode})? It takes a few minutes. The server must not be turned off or lose power meanwhile.`)) return;
    act($('sas-submit'), '/api/sas/update', { slot: c.slot, firmware: f.name, bios: $('sas-bios').value }, 'sas-error');
  });

  function show() {
    clearInterval(timer);
    timer = null;
    if (route !== 'hardware/sas' || !session.logged_in) return;
    refresh();
    timer = setInterval(() => {
      if (route === 'hardware/sas' && session.logged_in) refresh();
      else {
        clearInterval(timer);
        timer = null;
      }
    }, 2000);
  }

  function clear() {
    info = null;
    drawn = '';
    $('sas-page').hidden = true;
    $('sas-cards').replaceChildren();
    $('sas-files').replaceChildren();
  }

  window.paritasSas = { show, clear };
})();
