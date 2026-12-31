// Shares › Files on Two Disks (/api/share/doubles): looks for files of the
// shares that several disks have, and removes the second one where both are
// the same. Loaded after app.js, whose helpers ($, el, human, capitalise,
// plural, post, session, route) it uses. Everything from the server is inserted
// as text.
'use strict';

(() => {
  let info = null;
  let timer = null;

  function said() {
    if (info.running) return info.cleaning ? 'Comparing them, and removing the second ones…' : 'Looking through every share…';
    const parts = [];
    if (info.removed) parts.push(`${plural(info.removed, 'file', 'files')} removed, ${human(info.freed)} free again.`);
    if (!info.whole) return parts.join(' ');
    const { same, different } = info;
    if (!same && !different) parts.push('No file is on two disks.');
    if (same) parts.push(`${plural(same, 'file looks', 'files look')} the same on both disks: the second one only takes up room, and can be removed.`);
    if (different) parts.push(`${plural(different, 'file differs', 'files differ')}: the share shows the first one. Look at both in the File Explorer, on their disks, and delete the one you do not want.`);
    return parts.join(' ');
  }

  function draw() {
    const looked = info.running || info.whole || info.removed > 0;
    $('doubles-said').textContent = said();
    $('doubles-said').hidden = !looked;
    $('doubles-bar').hidden = !info.running;
    $('doubles-find').disabled = info.running;
    $('doubles-clean').hidden = info.running || !info.same;
    const left = info.same + info.different - info.files.length;
    $('doubles-files').replaceChildren(...info.files.map((f) => el('li', {}, f)), ...(left > 0 && !info.running ? [el('li', { className: 'muted' }, `And ${left.toLocaleString()} more.`)] : []));
    $('doubles-files').hidden = !info.files.length;
  }

  // Once, and while it looks, every second.
  async function show() {
    clearTimeout(timer);
    $('doubles-panel').hidden = !session.logged_in;
    if (!session.logged_in || route !== 'shares') return;
    try {
      const response = await fetch('/api/share/doubles', { cache: 'no-store' });
      const body = await response.json();
      if (!response.ok) {
        $('doubles-panel').hidden = true;
        return;
      }
      info = body.doubles;
    } catch {
      // The status poll reports a lost connection.
      return;
    }
    draw();
    if (info.running) timer = setTimeout(show, 1000);
  }

  async function act(action) {
    const [ok, body] = await post('/api/share/doubles', { action });
    if (!ok) showNotice('crit', `${capitalise(body.error || 'That did not work')}.`);
    show();
  }

  $('doubles-find').addEventListener('click', () => act('find'));
  $('doubles-clean').addEventListener('click', () => {
    if (window.confirm('Remove the second one of each file that is on two disks? Both are read first, and only what is the same to the last byte is removed. Do not do this if you keep files on two disks on purpose.')) act('clean');
  });

  window.paritasDoubles = { show };
})();
