// A data disk's page › Use All of This Disk: one that is larger than what the
// array uses of it, as parity was smaller when it was put in, or as it took a
// smaller disk's place. Its rest is made ready in
// the background, and used once the array was stopped and started. Drawn from
// the status (`room` and `growing`), so it follows as the status is polled.
// Loaded after app.js, whose helpers ($, el, human, capitalise, post, session,
// route, routeArg, lastStatus, showNotice, timeLeft, cliName, refresh) it uses.
// Everything from the server is inserted as text.
'use strict';

(() => {
  let lastKey = '';

  const isPage = (name) => route === 'disk' && routeArg && cliName(name).toLowerCase() === cliName(decodeURIComponent(routeArg)).toLowerCase();

  function button(words, kind, body, question) {
    const b = el('button', { type: 'button', className: `button small ${kind}` }, words);
    b.addEventListener('click', async () => {
      if (question && !window.confirm(question)) return;
      b.disabled = true;
      const [ok, said] = await post('/api/grow', body);
      b.disabled = false;
      showNotice(ok ? 'ok' : 'crit', capitalise(ok ? said.done : said.error || 'That did not work.'));
      await refresh();
    });
    return b;
  }

  function render(shown) {
    const s = shown && session.logged_in && lastStatus && lastStatus.running ? lastStatus.status : null;
    const growing = s && (s.growing || []).find((g) => isPage(g.member));
    const room = s && (s.room || []).find((r) => isPage(r.member));
    const at = growing || room;
    const m = at && s.members.find((x) => x.name === at.member);
    $('grow-panel').hidden = !m;
    if (!m) {
      lastKey = '';
      return;
    }
    const key = JSON.stringify([m.name, m.bytes, growing, room]);
    if (key === lastKey) return;
    lastKey = key;
    const name = capitalise(m.name);
    const parts = [];
    if (room) {
      parts.push(
        el('p', {}, `The array uses ${human(m.bytes)} of this disk. It can use ${human(room.bytes)} now: parity was smaller when it was put in, or it took the place of a smaller disk.`),
        el('p', { className: 'muted' }, 'The rest is written full of zeros first, which takes hours on a large disk. The files stay as they are, the shares can be used, and the array stays protected. The disk is larger once the array was stopped and started after that.'),
        el('div', { className: 'panel-actions' }, button('Grow', 'primary', { member: m.name })),
      );
    } else if (growing.ready) {
      parts.push(
        el('p', {}, el('span', { className: 'badge ok' }, 'Ready'), ` ${name} has ${human(growing.bytes)} instead of ${human(m.bytes)} once the array was stopped and started: `, el('a', { href: '#/storage' }, 'Storage › Array'), '. The shares are away for about a minute then.'),
        el('div', { className: 'panel-actions' }, button('Keep It As It Is', 'secondary', { member: m.name, cancel: true })),
      );
    } else {
      const pct = growing.total ? Math.min(100, (100 * growing.done) / growing.total) : 0;
      const bar = el('progress', { max: 100, value: pct });
      bar.setAttribute('aria-label', 'Making the rest of the disk ready');
      parts.push(
        el('p', {}, el('span', { className: 'badge busy' }, 'Being made ready'), ` The rest of this disk, ${human(growing.total)}, is written full of zeros. Its files are not touched.`),
        el('div', { className: 'bar' }, bar, el('span', {}, `${pct.toFixed(1)}%`)),
        el('p', { className: 'note' }, `${growing.seconds_left ? timeLeft(growing.seconds_left) : 'Estimating the time left…'} It goes on by itself after a restart.`),
        el('div', { className: 'panel-actions' }, button('Stop', 'danger-outline', { member: m.name, cancel: true }, `Stop this? ${name} stays as large as it is. Nothing on it is lost.`)),
      );
    }
    $('grow-body').replaceChildren(...parts);
  }

  window.paritasGrow = { render };
})();
