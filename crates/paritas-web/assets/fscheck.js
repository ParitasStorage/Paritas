// A data disk's page › Filesystem: whether it is in order, checking and
// repairing it, what the tool said, and erasing it (erase.js). Drawn from the status (each device's
// `fs_check`), so it follows as the status is polled. Loaded after app.js,
// whose helpers ($, el, human, capitalise, post, session, route, routeArg,
// lastStatus, showNotice, cliName, refresh) it uses. Everything from the
// server is inserted as text.
'use strict';

(() => {
  let lastKey = '';

  const isPage = (name) => route === 'disk' && routeArg && cliName(name).toLowerCase() === cliName(decodeURIComponent(routeArg)).toLowerCase();

  async function ask(body, question, button) {
    if (!window.confirm(question)) return;
    button.disabled = true;
    const [ok, said] = await post('/api/disk/fscheck', body);
    button.disabled = false;
    showNotice(ok ? 'ok' : 'crit', capitalise(ok ? said.done : said.error || 'That did not work.'));
    await refresh();
  }

  const AWAY = 'Its files are not in the shares until that is done, which can take from minutes to hours on a large disk. The other disks go on as usual.';

  function actions(d) {
    const c = d.fs_check;
    const type = d.filesystem || (c && c.filesystem) || '';
    const out = [];
    const button = (text, kind, body, question) => {
      const b = el('button', { type: 'button', className: `button small ${kind}`.trim() }, text);
      b.addEventListener('click', () => ask({ member: d.name, ...body }, question, b));
      out.push(b);
    };
    const name = capitalise(d.name);
    button('Check', 'secondary', {}, `Check the filesystem on ${name}? Nothing is changed. ${AWAY}`);
    const wrong = d.mount_error || (c && c.ended && ['damaged', 'failed', 'log_left'].includes(c.outcome));
    if (type !== 'btrfs' && wrong) {
      button('Repair…', 'primary', { repair: true }, `Repair the filesystem on ${name}? What is damaged may be removed or moved to a folder named lost+found: if the disk can still be read, copy what matters first. ${AWAY}`);
    }
    if (type === 'xfs' && c && c.outcome === 'log_left') {
      button('Repair Without the Log…', 'danger', { repair: true, drop_log: true }, `Repair ${name} without the last changes in its log? The last files written before it failed may be lost or incomplete. This cannot be undone. ${AWAY}`);
    }
    if (d.filesystem && !d.emulated) {
      const b = el('button', { type: 'button', className: 'button small danger-outline' }, 'Erase…');
      b.addEventListener('click', () => window.paritasErase.filesystem(d));
      out.push(b);
    }
    return out;
  }

  function render(shown) {
    const s = lastStatus && lastStatus.running ? lastStatus.status : null;
    const d = shown && session.logged_in && s ? s.devices.find((x) => isPage(x.name)) : null;
    // A disk without a filesystem is formatted on the Array page.
    const c = d && d.fs_check;
    const show = Boolean(d && !d.pending && (d.filesystem || d.mount_error || c));
    $('fscheck-panel').hidden = !show;
    if (!show) {
      lastKey = '';
      $('fscheck-body').replaceChildren();
      return;
    }
    const key = JSON.stringify([d.name, d.filesystem, d.mount_point, d.mount_error, d.emulated, d.space && human(d.space.used), c]);
    if (key === lastKey) return;
    // What was opened stays open.
    const open = Boolean($('fscheck-body').querySelector('details[open]'));
    lastKey = key;
    const running = c && !c.ended;
    const parts = [];
    if (running) {
      const minutes = Math.floor((Date.now() / 1000 - c.started) / 60);
      parts.push(el('p', {}, el('span', { className: 'badge busy' }, c.repair ? 'Being repaired' : 'Being checked'), ` ${c.filesystem}, for ${minutes < 1 ? 'less than a minute' : `${minutes} min`}. Its files are not in the shares meanwhile.`));
    } else {
      parts.push(el('p', {}, d.mount_point ? `${d.filesystem || ''}, mounted on ` : 'Not mounted: its files are not in the shares.', d.mount_point ? el('code', {}, d.mount_point) : null));
      if (d.mount_error) parts.push(el('p', { className: 'callout crit' }, capitalise(d.mount_error)));
      if (c) {
        const tone = { clean: 'info', repaired: 'info', damaged: 'warn', log_left: 'warn' }[c.outcome] || 'crit';
        parts.push(el('p', { className: `callout ${tone}` }, c.message, ' ', el('span', { className: 'muted' }, new Date(c.ended * 1000).toLocaleString())));
      }
      parts.push(el('div', { className: 'panel-actions' }, ...actions(d)));
    }
    if (c && c.said.length) {
      parts.push(el('details', { open }, el('summary', {}, 'What the tool said'), el('pre', { className: 'log' }, c.said.join('\n'))));
    }
    $('fscheck-body').replaceChildren(...parts);
  }

  window.paritasFsCheck = { render };
})();
