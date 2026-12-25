// Settings › Boot Disk › A New Boot Drive: another USB drive becomes a copy of
// the one the system starts from. Loaded after erase.js, whose dialog asks for
// the disk's name, and app.js, whose helpers ($, el, human, capitalise,
// diskWords, showNotice) it uses. Everything from the server is inserted as
// text.
'use strict';

(() => {
  let disks = null;
  let chosen = '';
  let timer = null;
  let drawn = '';

  // As the server has it: one sold as 8 GB.
  const LEAST = 7 * 2 ** 30;
  const fits = (d) => d.contents.kind !== 'in_use' && d.contents.kind !== 'unreadable' && d.contents.kind !== 'this_array' && d.bytes >= LEAST;

  async function look() {
    const response = await fetch('/api/disks', { cache: 'no-store' }).catch(() => null);
    const body = response && response.ok ? await response.json().catch(() => ({})) : {};
    disks = (body.disks || []).filter(fits);
    // USB drives first: they are what is looked for.
    disks.sort((a, b) => Number(b.transport === 'usb') - Number(a.transport === 'usb'));
    if (!disks.some((d) => d.path === chosen)) chosen = '';
    drawn = '';
    refreshStick();
  }

  function progress(c) {
    const pct = c.total ? Math.min(100, (100 * c.done) / c.total) : 0;
    const bar = el('progress', { max: 100, value: pct });
    bar.setAttribute('aria-label', 'The copy of the boot drive');
    return [el('p', {}, `${c.disk}: ${c.doing.toLowerCase()}, ${Math.floor(pct)}%.`), bar, el('p', { className: 'muted' }, 'It goes on when this page is closed. Do not take either drive out.')];
  }

  function draw(s) {
    const c = s.copy;
    const going = Boolean(c && !c.finished);
    clearTimeout(timer);
    if (going) timer = setTimeout(() => route === 'settings/boot' && refreshStick(), 1500);
    if (!going && disks === null) {
      disks = [];
      look();
      return;
    }
    const key = JSON.stringify([c, disks, chosen]);
    if (key === drawn) return;
    drawn = key;
    const parts = [];
    if (c && c.finished) {
      parts.push(
        c.problem
          ? el('div', { className: 'callout crit' }, el('p', {}, `${c.disk} is no boot drive: ${c.problem}. The one in use is as it was.`))
          : el(
              'div',
              { className: 'callout ok' },
              el('p', {}, el('strong', {}, `${c.disk} is ready.`), ' Shut the server down, take the old one out, and start from the new one. Only one of the two may be in when it starts. Keep the old one: it starts too.'),
              el('p', {}, `What was changed since ${new Date(c.finished * 1000).toLocaleString()} is not on it.`),
            ),
      );
    }
    if (going) {
      parts.push(...progress(c));
    } else {
      const select = el('select', { id: 'stick-copy-disk', ariaLabel: 'The new drive' }, el('option', { value: '' }, disks.length ? 'Choose a drive…' : 'No other drive of 8 GB or more is there'));
      for (const d of disks) {
        const option = el('option', { value: d.path }, `${diskWords(d)}${d.contents.kind === 'blank' ? '' : ' — not blank'}`);
        option.selected = d.path === chosen;
        select.append(option);
      }
      select.disabled = !disks.length;
      select.addEventListener('change', () => {
        chosen = select.value;
        drawn = '';
        draw(s);
      });
      const copy = el('button', { type: 'button', className: 'button primary', id: 'stick-copy-start' }, 'Make a Copy…');
      copy.disabled = !chosen;
      copy.addEventListener('click', () => window.paritasErase.bootDrive(disks.find((d) => d.path === chosen)));
      const again = el('button', { type: 'button', className: 'button secondary' }, 'Look Again');
      again.addEventListener('click', look);
      parts.push(el('div', { className: 'panel-actions' }, select, copy, again));
    }
    $('stick-copy').replaceChildren(...parts);
  }

  window.paritasStick = { draw, look };
})();
