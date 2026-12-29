// Tools › Open Files (/api/open-files): which files are in use, by whom and by
// what. Read every few seconds while the page is open. Loaded after app.js,
// whose helpers ($, el, human, capitalise, plural, session, route) it uses.
// Everything from the server is inserted as text.
'use strict';

(() => {
  const EVERY_MS = 5000;
  let open = null;
  let timer = null;
  let drawn = '';

  function who(user) {
    const from = user.from ? ` from ${user.from}` : '';
    switch (user.kind) {
      case 'smb': return `${user.name || 'Somebody'} over SMB${from}`;
      case 'nfs': return `NFS${from}`;
      case 'container': return `Container ${user.name}`;
      case 'machine': return `Virtual machine ${user.name}`;
      case 'paritas': return 'Paritas itself';
      default: return user.from ? `${user.name}, run by ${user.from}` : user.name;
    }
  }

  function where(user) {
    if (user.kind === 'container') return `#/docker/containers/${encodeURIComponent(user.name)}`;
    if (user.kind === 'machine') return `#/vms/machines/${encodeURIComponent(user.name)}`;
    return null;
  }

  function row(f) {
    const name = el('td', { className: 'wrap' }, f.share ? el('span', { className: 'muted' }, `${f.share}/`) : null, f.folder && !f.name ? '' : `${f.name}${f.folder ? '/' : ''}`);
    name.title = f.path;
    if (f.writing) name.append(' ', el('span', { className: 'badge' }, 'Open to Write'));
    if (f.deleted) name.append(' ', el('span', { className: 'badge warn', title: 'Its room is free once it is closed' }, 'Deleted'));
    const users = f.users.map((u) => {
      const href = where(u);
      const line = el('div', {}, href ? el('a', { href }, who(u)) : who(u));
      if (u.pids.length) line.title = `Process ${u.pids.join(', ')}`;
      return line;
    });
    return el('tr', {}, name, el('td', {}, f.places.map(capitalise).join(', ') || '—'), el('td', { className: 'num' }, f.bytes === null ? '—' : human(f.bytes)), el('td', { className: 'wrap' }, ...users));
  }

  function draw() {
    if (!open) return;
    const folders = $('of-folders').checked;
    const words = $('of-filter').value.trim().toLowerCase().split(/\s+/).filter(Boolean);
    const all = open.files.filter((f) => folders || !f.folder);
    const rows = all.filter((f) => {
      const text = [f.path, ...f.places, ...f.users.map(who)].join(' ').toLowerCase();
      return words.every((w) => text.includes(w));
    });
    const key = JSON.stringify([rows, all.length, open.left_out]);
    if (key === drawn) return;
    drawn = key;
    const total = plural(all.length + open.left_out, 'file', 'files');
    $('of-count').textContent = rows.length === all.length && !open.left_out ? total : `${rows.length} of ${total}`;
    $('of-none').hidden = rows.length > 0;
    $('of-none').textContent = all.length ? 'No file in use matches.' : 'No file is in use.';
    $('of-table').hidden = !rows.length;
    $('of-rows').replaceChildren(...rows.map(row));
  }

  async function refresh() {
    try {
      const response = await fetch('/api/open-files', { cache: 'no-store' });
      const body = await response.json();
      $('of-error').hidden = response.ok;
      $('of-error').textContent = response.ok ? '' : capitalise(body.error || 'The files in use could not be read.');
      if (response.ok) open = body.open;
    } catch {
      // The status poll reports a lost connection.
    }
    draw();
  }

  // Called by app.js on every page change and log in or out.
  function show() {
    clearTimeout(timer);
    timer = null;
    $('of-page').hidden = !session.logged_in;
    if (!session.logged_in) {
      open = null;
      drawn = '';
      $('of-rows').replaceChildren();
      return;
    }
    if (route !== 'open-files') return;
    // One after the other, however long an answer takes.
    const mine = {};
    current = mine;
    const again = async () => {
      if (!document.hidden) await refresh();
      if (current === mine && route === 'open-files' && session.logged_in) timer = setTimeout(again, EVERY_MS);
    };
    again();
  }
  let current = null;

  $('of-filter').addEventListener('input', draw);
  $('of-folders').addEventListener('change', draw);

  window.paritasOpenFiles = { show };
})();
