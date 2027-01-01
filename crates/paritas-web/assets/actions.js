// Storage › Actions: guides through what is done to an array, step by step:
// replacing a disk, adding one, moving to a larger one, taking one out, a
// second parity disk, a cache. Each step looks at how things are, so a
// guide goes on where it was after a restart, or when something was done
// elsewhere. What was chosen in it is kept in the browser. Loaded after
// app.js, whose helpers ($, el, human, capitalise, post,
// stored, store, session, route, pageArg, lastStatus, connection,
// contentsText, healthCell, badge, opTime, timeLeft, diskWords, usable,
// cliName, diskHref, openFormat, refresh) it uses. Everything from the
// server is inserted as text.
'use strict';

(() => {
  let disks = [];
  let readAt = 0;
  let reading = false;
  let loadError = '';
  let shares = null;
  // What is being done right now, in words, and why the last thing failed.
  let busy = '';
  let problem = '';
  let lastKey = '';

  // ----- How things are -----

  const running = () => (lastStatus && lastStatus.running ? shownArray() : null);
  const stopped = () => (lastStatus && !lastStatus.running ? lastStatus.stopped : null);
  const hasArray = () => Boolean(running() || (stopped() && stopped().array_uuid));
  const members = () => (running() || stopped() || { members: [] }).members;
  const member = (name) => members().find((m) => m.name === name);
  const device = (name) => running() && running().devices.find((d) => d.name === name);
  const isParity = (m) => m.name.startsWith('parity');
  const noParity = () => !members().some(isParity);
  // Any size, without parity.
  const smallestParity = () => Math.min(...members().filter(isParity).map((m) => m.bytes));
  const largestData = () => Math.max(0, ...members().filter((m) => !isParity(m)).map((m) => m.bytes));
  const holds = (d) => d.data_bytes || d.bytes;
  const dirty = (d) => d.contents.kind !== 'blank';
  const byPath = (path) => disks.find((d) => d.path === path);
  // The disk chosen in a guide, by its serial number: names change at a
  // restart.
  const isOn = (m, g) => Boolean(m && g.disk && (g.serial ? m.about && m.about.serial === g.serial : m.disk === g.disk));
  const whose = (m) => (m.about && [m.about.model, m.about.serial].filter(Boolean).join(', ')) || '';

  // ----- What was chosen, by guide -----

  const chosen = (id) => stored(`guide.${id}`, {});
  function keep(id, change) {
    store(`guide.${id}`, { ...chosen(id), ...change });
    problem = '';
    show();
  }
  function forget(id) {
    store(`guide.${id}`, {});
    problem = '';
    show();
  }

  // Does `work`, saying so; what it throws is shown.
  async function doing(words, work) {
    busy = words;
    problem = '';
    show();
    try {
      await work((next) => {
        busy = next;
        show();
      });
    } catch (e) {
      problem = capitalise(e.message);
    }
    busy = '';
    await load(true);
    await refresh();
    show();
  }

  async function ask(path, body, otherwise) {
    const [ok, said] = await post(path, body || {});
    if (!ok) throw new Error(said.error || otherwise || 'That did not work.');
    return said.done;
  }

  // Until the array is as wanted, or a minute and a half has passed.
  async function until(holdsNow, otherwise) {
    for (let i = 0; i < 90; i += 1) {
      await refresh();
      if (holdsNow()) return;
      await new Promise((r) => setTimeout(r, 1000));
    }
    throw new Error(otherwise);
  }

  const stopArray = async () => {
    if (!running()) return;
    await ask('/api/stop', {}, 'The array could not be stopped.');
    await until(() => stopped() && stopped().array_uuid, 'The array did not stop.');
  };

  // ----- Pieces of a step -----

  const p = (...what) => el('p', {}, ...what);
  const note = (...what) => el('p', { className: 'note' }, ...what);
  const callout = (tone, ...what) => el('div', { className: `callout ${tone}` }, ...what.filter(Boolean).map((w) => (w instanceof Node ? w : el('p', {}, w))));
  const link = (href, words) => el('a', { href }, words);

  function button(words, act, kind) {
    const b = el('button', { type: 'button', className: `button ${kind || 'primary'}`, disabled: Boolean(busy) }, words);
    b.addEventListener('click', act);
    return b;
  }
  const buttons = (...all) => el('div', { className: 'panel-actions' }, ...all);

  function progress(words, done, total, time) {
    const pct = total ? Math.min(100, (100 * done) / total) : 0;
    const bar = el('progress', { max: 100, value: pct });
    bar.setAttribute('aria-label', words);
    return el('div', {}, el('div', { className: 'bar' }, bar, el('span', {}, `${pct.toFixed(1)}%`)), time ? note(time) : null);
  }

  // The members, one to be chosen; `hint(m)` says more of one, `not(m)` why
  // it cannot be.
  function chooseMember(id, list, hint, not) {
    const g = chosen(id);
    return el(
      'div',
      { className: 'guide-choices', role: 'radiogroup', ariaLabel: 'Which disk' },
      ...list.map((m) => {
        const why = not && not(m);
        const input = el('input', { type: 'radio', name: `guide-${id}`, value: m.name, checked: g.member === m.name, disabled: Boolean(why) });
        input.addEventListener('change', () => keep(id, { member: m.name, old: whose(m), size: m.bytes, disk: '', serial: '', erase: false }));
        const words = [human(m.bytes), whose(m), hint && hint(m)].filter(Boolean).join(' · ');
        return el(
          'label',
          { className: 'guide-choice' },
          input,
          el('span', {}, el('strong', {}, capitalise(m.name)), ' ', badge(m.state), ' ', ...(m.health && running() ? healthCell(m).childNodes : []), el('small', {}, words), why ? el('small', { className: 'warn-text' }, why) : null),
        );
      }),
    );
  }

  // A choice of the unassigned disks that hold at least `least`, and the
  // tick to erase one that is not blank. `also(d)` says more of the chosen.
  function chooseDisk(id, least, also, key = 'disk', without = '') {
    const g = chosen(id);
    const list = disks.filter(usable).filter((d) => d.path !== without);
    const serial = key === 'disk' ? 'serial' : `${key}Serial`;
    const erase = key === 'disk' ? 'erase' : `${key}Erase`;
    const select = el('select', { id: `guide-${key}`, ariaLabel: 'New disk', disabled: !list.length || Boolean(busy) }, el('option', { value: '' }, list.length ? 'Choose a disk…' : 'No unassigned disk'));
    for (const d of list) {
      const small = holds(d) < least;
      const o = el('option', { value: d.path, disabled: small }, `${diskWords(d)}${small ? ' · too small' : dirty(d) ? ' · not blank' : ''}`);
      o.selected = d.path === g[key];
      select.append(o);
    }
    select.addEventListener('change', () => {
      const d = byPath(select.value);
      keep(id, { [key]: select.value, [serial]: (d && d.serial) || '', [erase]: false });
    });
    const again = button('Look Again', () =>
      doing('Looking for new disks…', async () => {
        await ask('/api/rescan');
      }), 'secondary small');
    const d = byPath(g[key]);
    const parts = [el('div', { className: 'inline-form guide-disk' }, select, again)];
    if (loadError) parts.push(el('p', { className: 'form-error' }, loadError));
    if (d) {
      const more = also && also(d);
      if (more) parts.push(note(more));
      const slow = connection(d)[1];
      if (slow) parts.push(callout('warn', slow));
      if (dirty(d)) {
        const box = el('input', { type: 'checkbox', id: `guide-${erase}`, checked: Boolean(g[erase]) });
        box.addEventListener('change', () => keep(id, { [erase]: box.checked }));
        parts.push(el('label', { className: 'confirm' }, box, el('span', {}, `Erase ${d.path}${d.serial ? ` (${d.serial})` : ''}: it is not blank (${contentsText(d.contents)[0].toLowerCase()}), and everything on it is lost.`)));
      }
    } else {
      parts.push(note('Plug it in, then choose Look Again. Compare its serial number with its label.'));
    }
    return el('div', {}, ...parts);
  }

  // Whether the disk chosen can be used now.
  function ready(id, key = 'disk') {
    const g = chosen(id);
    const d = byPath(g[key]);
    return Boolean(d && (!dirty(d) || g[key === 'disk' ? 'erase' : `${key}Erase`]));
  }

  // The disk of a member goes to another that is there too: started, how
  // far, done. Also used for a missing one, which is rebuilt.
  function moved(id) {
    const g = chosen(id);
    const m = member(g.member);
    const s = running();
    const changing = s && s.changing && s.changing.member === g.member ? s.changing : null;
    const rebuilding = m && m.state === 'rebuilding';
    const done = Boolean(g.started && m && m.state === 'active' && !changing && isOn(m, g));
    return { m, changing, rebuilding, under: Boolean(changing || rebuilding), done };
  }

  const cancelChange = (id) =>
    button('Cancel', () => {
      if (!window.confirm('Stop this? The old disk stays in use, and what was copied is discarded.')) return;
      doing('Stopping…', async () => {
        await ask('/api/change/cancel', toArray());
        keep(id, { started: false });
      });
    }, 'danger-outline small');

  function copyStep(id, words) {
    const x = moved(id);
    if (x.changing) {
      return [progress(words, x.changing.done, x.changing.total, x.changing.seconds_left ? timeLeft(x.changing.seconds_left) : 'Estimating the time left…'), p(`The shares can be used${noParity() ? '' : ', and the array stays protected'}. It goes on by itself after a restart: this page can be closed.`), buttons(cancelChange(id))];
    }
    if (x.rebuilding) {
      return [progress(words, x.m.checkpoint || 0, x.m.bytes, opTime(x.m)), p('The shares can be used meanwhile. It goes on by itself after a restart: this page can be closed.'), note('Until it is done, another disk failing can cost files, so do not take any disk out.')];
    }
    return [p('Waiting for it to begin…')];
  }

  // ----- The guides -----

  function replaceSteps() {
    const id = 'replace';
    const g = chosen(id);
    const x = moved(id);
    const missing = x.m && x.m.state === 'missing';
    // Nothing makes the files of a missing one then: the new one is empty.
    const alone = noParity();
    const bare = Boolean(x.done && device(x.m.name) && !device(x.m.name).filesystem);
    const list = members();
    return [
      {
        title: 'Which Disk?',
        done: Boolean(x.m),
        said: x.m && `${capitalise(x.m.name)}${g.old ? ` (${g.old})` : ''}`,
        body: () => [
          p('One that is missing, or that Paritas warns of. A disk that still works but is getting worse can be replaced too: that is the safest time.'),
          chooseMember(id, list, (m) => (m.state !== 'missing' ? '' : alone ? 'its files are away with it' : 'its files are made from the other disks meanwhile'), (m) => (['active', 'missing'].includes(m.state) ? '' : 'Something is being done with it already.')),
        ],
      },
      {
        title: 'Put the New Disk In',
        done: x.under || x.done,
        said: g.disk,
        body: () => [
          missing && alone ? callout('warn', `There is no parity disk to make the files of ${x.m.name} from, so the new disk begins empty. If the old one still works, put it back instead: it is used again as it is.`) : null,
          p(`It has to hold at least ${human(x.m.bytes)}.`, missing ? '' : ` ${capitalise(x.m.name)} stays in use until everything is copied${alone ? '' : ', so nothing is unprotected'}.`),
          chooseDisk(id, x.m.bytes, (d) => (!isParity(x.m) && holds(d) > smallestParity() ? `Of its ${human(holds(d))}, ${human(smallestParity())} are used: no more than the smallest parity disk.` : '')),
          missing || alone
            ? null
            : note('No free place for a second disk? Shut the server down, take the old disk out and put the new one in. The array then starts without the old one, and this guide goes on from there: until the new one is filled, another failure can cost files.'),
          buttons(
            Object.assign(button(!missing ? 'Copy to It' : alone ? 'Put It in Its Place' : 'Rebuild onto It', () =>
              doing(!missing ? 'Starting the copy…' : alone ? 'Putting it in…' : 'Starting the rebuild…', async () => {
                await ask(missing ? '/api/replace' : '/api/change', { member: missing ? cliName(x.m.name) : x.m.name, disk: g.disk, erase: Boolean(g.erase) });
                keep(id, { started: true, copied: !missing });
              })), { disabled: Boolean(busy) || !ready(id) }),
            button('Back', () => forget(id), 'secondary'),
          ),
        ],
      },
      { title: !(missing || x.rebuilding || (g.started && !g.copied)) ? 'It Is Copied' : alone ? 'It Is in Use' : 'It Is Rebuilt', done: x.done, body: () => copyStep(id, x.rebuilding ? 'Rebuilding' : 'Copying') },
      {
        title: 'Take the Old Disk Out',
        done: false,
        body: () => [
          p(`${capitalise(g.member)} is on its new disk${alone ? '' : ', and the array is protected'}.`),
          bare ? p('It is empty, and needs a filesystem before files can go on it.') : null,
          bare ? buttons(button('Format…', () => openFormat(x.m.name))) : null,
          p(g.old ? ['The old one is ', el('strong', {}, g.old), ': compare that with its label, and take it out with the server off, or from a hot-swap bay.'].reduce((s, w) => (s.append(w), s), el('span')) : 'The old one can be taken out.'),
          note(`Keep it as it is for a few weeks: most of it can often still be read.${alone ? '' : ' A parity check tells that all is well: Storage › Settings.'}`),
        ],
        last: true,
      },
    ];
  }

  // The array is used meanwhile. One that is stopped starts with the disk.
  const add = (id, parity) =>
    doing('Adding the disk…', async () => {
      const g = chosen(id);
      await ask('/api/add', { disk: g.disk, erase: Boolean(g.erase), parity, ...toArray() });
      keep(id, { started: true });
      await until(() => running(), 'The array did not start: see Storage › Array.');
    });

  function addSteps(parity) {
    const id = parity ? 'parity' : 'add';
    const g = chosen(id);
    const m = g.started ? members().find((x) => isOn(x, g)) : null;
    const d = m && device(m.name);
    const active = Boolean(m && m.state === 'active');
    const whole = members().every((x) => x.state === 'active');
    const steps = [
      {
        title: 'Put the New Disk In',
        done: Boolean(m),
        said: m && `${capitalise(m.name)}: ${m.disk}`,
        body: () => [
          whole || g.started ? null : callout('warn', 'A disk is missing, or something is being done with one. That has to end first: every disk in use, then add another.'),
          p(parity ? `${noParity() ? 'A parity disk lets any one disk fail without losing a file.' : 'A second parity disk lets any two disks fail at once.'} It has to hold at least ${human(largestData())}, as the largest data disk does.${noParity() ? ' No data disk can be larger than it later, so take the largest you have.' : ''}` : noParity() ? 'It gives the array more room. There is no parity disk, so its files are not protected.' : 'It gives the array more room. Its size does not matter, but no more of it is used than the smallest parity disk holds.'),
          chooseDisk(id, parity ? largestData() : 0, (x) => {
            const used = noParity() ? Infinity : parity ? Math.max(...members().filter(isParity).map((q) => q.bytes)) : smallestParity();
            return holds(x) > used ? `Of its ${human(holds(x))}, ${human(used)} are used.${parity ? '' : ' To use all of it, move parity to a larger disk first (Move to a Larger Disk).'}` : '';
          }),
          p('The shares stay in use: nobody has to stop what they are doing.'),
          buttons(Object.assign(button(parity ? 'Add as Parity' : 'Add It', () => add(id, parity)), { disabled: Boolean(busy) || !ready(id) || !whole })),
        ],
      },
    ];
    if (!parity) {
      steps.push({
        title: 'Format It',
        done: Boolean(d && d.filesystem && !d.unknown_data),
        said: d && d.filesystem && `${d.filesystem.toUpperCase()}, ready for files`,
        body: () => [p(`${capitalise(m.name)} needs a filesystem before files can go on it.`), buttons(button('Format…', () => openFormat(m.name)))],
      });
    }
    steps.push(
      {
        title: !parity && noParity() ? 'It Is in Use' : 'It Is Protected',
        done: active,
        body: () => [progress(parity ? 'Computing parity' : 'Folding in', m.checkpoint || 0, m.bytes, opTime(m)), p(parity ? 'It is worked out from the data disks. Until that is done, the array survives no more failures than before.' : 'It is brought into parity in the background. It can be used at once, but its own files are protected only when this is done.'), note('It goes on by itself after a restart: this page can be closed.')],
      },
      {
        title: 'All Done',
        body: () => [p(parity ? (members().filter(isParity).length > 1 ? 'Any two disks can fail now without losing a file.' : 'Any one disk can fail now without losing a file.') : `${capitalise(m.name)} is in the array. Shares that may use all disks put files on it from now on.`)],
        last: true,
      },
    );
    return steps;
  }

  // Data disks that are larger than what is used of them, as parity was
  // smaller when they were put in, or as they took a smaller one's place: no
  // new disk is needed for that room.
  function rest() {
    const s = running();
    const room = (s && s.room) || [];
    const growing = (s && s.growing) || [];
    if (!room.length && !growing.length) return null;
    const rows = [
      ...room.map((r) => {
        const m = member(r.member);
        return el('li', {}, link(diskHref(r.member), capitalise(r.member)), `: ${m ? `${human(m.bytes)} are used, and ` : ''}${human(r.bytes)} can be. `, button('Grow', () => doing('Starting…', () => ask('/api/grow', { member: r.member })), 'small'));
      }),
      ...growing.map((g) => el('li', {}, link(diskHref(g.member), capitalise(g.member)), g.ready ? `: ${human(g.bytes)} once the array was stopped and started.` : `: the rest is being made ready, ${Math.floor((100 * g.done) / Math.max(1, g.total))}%.`)),
    ];
    return callout('info', 'There is room on disks you have already that is not used yet:', el('ul', { className: 'plain-list' }, ...rows));
  }

  function largerSteps() {
    const id = 'larger';
    const g = chosen(id);
    const x = moved(id);
    const parity = x.m && isParity(x.m);
    const d = x.m && device(x.m.name);
    const grown = parity || g.same || Boolean(d && g.size && d.bytes > g.size && g.restarted);
    return [
      {
        title: 'Which Disk?',
        done: Boolean(x.m),
        said: x.m && `${capitalise(x.m.name)}, ${human(g.size || x.m.bytes)}`,
        body: () => [
          noParity() ? null : p('No data disk can be larger than the smallest parity disk. So to use larger disks, begin with parity: every parity disk first, then the data disks.'),
          rest(),
          chooseMember(id, members(), (m) => (isParity(m) && m.bytes === smallestParity() ? 'begin here for larger data disks' : ''), (m) => (m.state === 'active' ? '' : m.state === 'missing' ? 'It is missing: use Replace a Failing Disk.' : 'Something is being done with it already.')),
        ],
      },
      {
        title: 'Put the Larger Disk In',
        done: x.under || x.done,
        said: g.disk,
        body: () => {
          const n = byPath(g.disk);
          const capped = n && !parity && holds(n) > smallestParity();
          return [
            p(`Both disks have to be in the server at once, as one is copied to the other. The shares can be used meanwhile${noParity() ? '' : ', and nothing is unprotected'}.`),
            chooseDisk(id, x.m.bytes, (y) => (holds(y) === x.m.bytes ? 'It is as large as the old one: there is no more room afterwards.' : '')),
            capped
              ? callout('warn', p(`Only ${human(smallestParity())} of its ${human(holds(n))} would be used, as parity is no larger.`, smallestParity() <= x.m.bytes ? ' So it would give no more room.' : '', ' Give parity a larger disk first to use all of it.'))
              : null,
            buttons(
              Object.assign(button('Copy to It', () =>
                doing('Starting the copy…', async () => {
                  await ask('/api/change', { member: x.m.name, disk: g.disk, erase: Boolean(g.erase) });
                  keep(id, { started: true, size: x.m.bytes, same: Math.min(holds(n), parity ? Infinity : smallestParity()) <= x.m.bytes });
                })), { disabled: Boolean(busy) || !ready(id) }),
              button('Back', () => forget(id), 'secondary'),
            ),
          ];
        },
      },
      { title: 'It Is Copied', done: x.done, body: () => copyStep(id, 'Copying') },
      ...(parity || g.same
        ? []
        : [
            {
              title: 'Use the New Room',
              done: grown,
              body: () => [
                p('The new room is there after the array has stopped and started once. ', el('strong', {}, 'The shares are away for about a minute.')),
                buttons(
                  button('Stop and Start the Array', () =>
                    doing('Stopping the array…', async (say) => {
                      await stopArray();
                      say('Starting the array…');
                      await ask('/api/start', {}, 'The array could not be started.');
                      await until(() => running(), 'The array did not start: see Storage › Array.');
                      keep(id, { restarted: true });
                    })),
                ),
              ],
            },
          ]),
      {
        title: 'Take the Old Disk Out',
        body: () => [
          p(parity ? `Parity is on the larger disk. Data disks of up to ${human(smallestParity())} can be used now${members().filter(isParity).length > 1 ? ', once every parity disk is as large' : ''}.` : `${capitalise(g.member)} has ${d && d.space ? human(d.space.bytes) : 'its new room'} now.`),
          parity ? rest() : null,
          p(`The old disk${g.old ? ` (${g.old})` : ''} can be taken out. ${parity ? 'It is blank.' : 'It still has its files, as they were.'}`),
        ],
        last: true,
      },
    ];
  }

  function shrinkSteps() {
    const id = 'shrink';
    const g = chosen(id);
    const m = member(g.member);
    const s = running();
    const e = s && s.emptying && s.emptying.disk === g.member ? s.emptying : null;
    const leaving = Boolean(m && /foldingout/.test(m.state));
    const gone = Boolean(g.leaving && !m);
    // Without parity, a missing disk has its files with it.
    const away = Boolean(m && m.state === 'missing' && noParity());
    const bare = away || Boolean(m && device(m.name) && !device(m.name).filesystem);
    const data = members().filter((x) => !isParity(x));
    const count = (n) => `${n.toLocaleString()} ${n === 1 ? 'file' : 'files'}`;
    const act = (words, action) =>
      doing(words, async () => {
        await ask('/api/empty', action);
      });
    return [
      {
        title: 'Which Disk?',
        done: Boolean(m) || gone,
        said: g.member && `${capitalise(g.member)}${g.old ? ` (${g.old})` : ''}`,
        body: () => [
          p(`Its files are moved to the other data disks first, so they need the room. The array stays ${noParity() ? '' : 'protected and '}in use all the while.`),
          data.length < 2
            ? callout('info', 'The array has one data disk only, which has to stay.')
            : chooseMember(id, data, (x) => {
                const v = device(x.name);
                return v && v.space ? `${human(v.space.used)} used` : '';
              }, (x) => (['active', 'missing'].includes(x.state) ? '' : 'Something is being done with it already.')),
        ],
      },
      {
        title: 'Move Its Files Away',
        done: leaving || gone || bare || Boolean(e && e.phase === 'empty'),
        said: away ? 'It is missing, and its files are away with it' : bare ? 'It has no filesystem, so no files' : 'It holds no files of any share',
        body: () => {
          const other = s && s.emptying && s.emptying.disk !== g.member && !['planning', 'planned'].includes(s.emptying.phase) ? s.emptying : null;
          if (other) return [callout('warn', p(link(diskHref(other.disk), capitalise(other.disk)), ' is being emptied, or was, and gets no new files. Finish with that one first, or use it again.'))];
          if (!e || (e.phase === 'planned' && !e.plan)) {
            return [
              p('First you see what would go where. Nothing moves yet.'),
              buttons(button('See the Plan', () => act('Looking at the files…', { action: 'plan', disk: cliName(g.member), to: [] })), button('Back', () => forget(id), 'secondary')),
            ];
          }
          if (e.phase === 'planning') return [p('Counting the files…')];
          if (e.phase === 'planned') {
            const to = {};
            for (const share of e.plan.shares) for (const [disk, bytes] of Object.entries(share.to)) to[disk] = (to[disk] || 0) + bytes;
            const where = Object.entries(to).map(([disk, bytes]) => `${capitalise(disk)} (${human(bytes)})`).join(', ');
            const cannot = e.plan.problems.length > 0;
            return [
              cannot ? callout('warn', `${capitalise(g.member)} cannot be emptied yet:`, el('ul', { className: 'plain-list' }, ...e.plan.problems.map((w) => el('li', {}, capitalise(w))))) : p(e.plan.files ? `${count(e.plan.files)}, ${human(e.plan.bytes)}, go to ${where}.` : 'No share has files on it: there is nothing to move.'),
              e.plan.stays.length ? note(`Outside the shares, and left on the disk: ${e.plan.stays.join(', ')}.`) : null,
              buttons(Object.assign(button(e.plan.files ? 'Move Them' : 'Go On', () => act('Starting…', { action: 'start' })), { disabled: Boolean(busy) || cannot }), button('Back', () => act('Stopping…', { action: 'stop' }).then(() => forget(id)), 'secondary')),
            ];
          }
          if (e.phase === 'left') {
            return [
              callout('warn', `${count(e.left_count)} could not be moved. Close what uses them, then try again:`, el('ul', { className: 'plain-list' }, ...e.left.slice(0, 8).map((w) => el('li', {}, w)))),
              buttons(button('Try Again', () => act('Starting…', { action: 'start' })), button('Keep This Disk After All', () => act('Stopping…', { action: 'stop' }).then(() => forget(id)), 'secondary')),
            ];
          }
          return [progress('Files moved', e.bytes, Math.max(e.plan.bytes, e.bytes), e.waiting ? `Waiting: ${e.waiting}` : `${human(e.bytes)} of ${human(Math.max(e.plan.bytes, e.bytes))}`), note('Each copy is compared with the original before that is deleted. It goes on by itself after a restart.'), buttons(button('Stop', () => act('Stopping…', { action: 'stop' }), 'secondary'))];
        },
      },
      {
        title: 'Take It Out of the Array',
        done: gone,
        body: () =>
          leaving
            ? [progress('Taking it out', m.checkpoint || 0, m.bytes, opTime(m)), p('Parity is changed to do without it. ', el('strong', {}, 'Leave the disk plugged in until this is done.')), note('It goes on by itself after a restart: this page can be closed.')]
            : [
                away ? callout('warn', 'Its files leave the shares for good. They stay on it, where another Linux computer can read them, but not this server. If it still works, put it back instead: it is used again as it is.') : null,
                p(`${capitalise(g.member)} leaves the array, and the room it gave with it.${noParity() ? '' : ' That takes about as long as a parity check, and the array stays protected.'}`),
                buttons(
                  button('Take It Out', () =>
                    doing('Starting…', async () => {
                      await ask('/api/take-out', { disk: cliName(g.member) });
                      keep(id, { leaving: true });
                    }), 'danger-outline'),
                  button('Keep It After All', () => act('Stopping…', { action: 'stop' }).then(() => forget(id)), 'secondary'),
                ),
              ],
      },
      {
        title: 'Pull It Out',
        body: () => [p(`${capitalise(g.member)}${g.old ? ` (${g.old})` : ''} is no longer in the array. It can be pulled out, or used for something else.`)],
        last: true,
      },
    ];
  }

  function cacheSteps() {
    const id = 'cache';
    const g = chosen(id);
    const s = running();
    const cache = s && s.cache && s.cache.config ? s.cache : null;
    const second = byPath(g.second);
    const first = byPath(g.disk);
    return [
      {
        title: 'Choose Its Disk',
        done: Boolean(cache),
        said: cache && `${cache.disk || cache.device || 'The cache'}${cache.space ? `, ${human(cache.space.bytes)}` : ''}`,
        body: () => [
          p('A cache is a fast disk, such as an SSD, that shares write to first. The mover takes the files to the array at night.'),
          chooseDisk(id, 0),
          el('h3', { className: 'subhead' }, 'A Second One, That Mirrors It'),
          p('Parity does not protect the cache. On two disks, every file on it has a copy when one fails. It is as large as the smaller of them.'),
          chooseDisk(id, 0, null, 'second', g.disk),
          first && !second ? callout('warn', 'With one disk, new files have no second copy until the mover has run, and are lost if the cache fails.') : null,
          buttons(
            Object.assign(button(second ? 'Make the Mirrored Cache' : 'Make the Cache', () =>
              doing('Making the cache…', async () => {
                await ask('/api/cache', { disk: g.disk, filesystem: second ? 'btrfs' : 'xfs', erase: Boolean(g.erase || g.secondErase), ...(second ? { mirror: g.second } : {}) });
              })), { disabled: Boolean(busy) || !ready(id) || (Boolean(g.second) && !ready(id, 'second')) }),
          ),
        ],
      },
      {
        title: 'Which Shares Use It?',
        done: Boolean(g.shared),
        said: 'Set',
        body: () => {
          if (!shares) return [p('Reading the shares…')];
          if (!shares.length) return [p('There are no shares yet. Each has a choice for the cache when it is made.'), buttons(button('Go On', () => keep(id, { shared: true })))];
          const picked = new Set(g.shares || shares.filter((x) => x.config.cache === 'yes').map((x) => x.config.name));
          const boxes = shares.map((x) => {
            const box = el('input', { type: 'checkbox', checked: picked.has(x.config.name), id: `guide-share-${x.config.name}` });
            box.addEventListener('change', () => {
              if (box.checked) picked.add(x.config.name);
              else picked.delete(x.config.name);
              store(`guide.${id}`, { ...chosen(id), shares: [...picked] });
            });
            return el('label', { className: 'confirm' }, box, el('span', {}, x.config.name));
          });
          return [
            p('Their new files are written to the cache first, then moved to the array.'),
            ...boxes,
            buttons(
              button('Save', () =>
                doing('Saving…', async () => {
                  for (const x of shares) {
                    const mode = picked.has(x.config.name) ? 'yes' : x.config.cache === 'yes' ? 'no' : x.config.cache;
                    if (mode !== x.config.cache) await ask('/api/share', { ...x.config, cache: mode });
                  }
                  keep(id, { shared: true });
                })),
            ),
          ];
        },
      },
      {
        title: 'All Done',
        body: () => [p('When the mover runs, and how much stays free, is set in ', link('#/storage/cache', 'Storage › Array › Cache'), '.')],
        last: true,
      },
    ];
  }

  const firstParity = () => hasArray() && (noParity() || (chosen('parity').started && members().filter(isParity).length === 1));

  const GUIDES = [
    { id: 'array', title: 'Create a New Array', get text() { return hasArray() ? 'Another set of disks with parity of its own, beside the one there is: for SSDs, or files that are kept apart.' : 'Choose the disks that hold your files, and those whose parity protects them.'; }, go: () => (hasArray() ? paritasAssign.make() : (location.hash = '#/storage/assign')), not: () => (hasArray() && !running() ? 'Start the array first.' : ''), instead: ['Another is made beside it while it runs: ', link('#/storage', 'start it'), ' first.'] },
    { id: 'replace', title: 'Replace a Failing Disk', get text() { return `A disk is missing, or getting worse. ${noParity() ? 'A new one takes its place, with its files if it still works.' : 'Its files stay available while a new one takes its place.'}`; }, steps: replaceSteps },
    { id: 'add', title: 'Add a Disk', text: 'More room for files: a new data disk beside the others.', steps: () => addSteps(false) },
    { id: 'larger', title: 'Move to a Larger Disk', get text() { return `A small disk makes way for a larger one, with its files.${noParity() ? '' : ' Parity goes first.'}`; }, steps: largerSteps },
    { id: 'shrink', title: 'Take a Disk Out', text: 'Fewer disks: one is emptied onto the others, and leaves the array.', steps: shrinkSteps },
    { id: 'parity', get title() { return firstParity() ? 'Add a Parity Disk' : 'Add a Second Parity Disk'; }, get text() { return firstParity() ? 'So that a disk can fail without losing a file. Nothing protects them now.' : 'So that any two disks can fail at once. Wise from about five data disks on.'; }, steps: () => addSteps(true), not: () => (members().filter(isParity).length > 1 && !chosen('parity').started ? 'There are two parity disks already.' : ''), instead: ['Any two disks may fail at once. To use larger ones, follow ', link('#/storage/actions/larger', 'Move to a Larger Disk'), '. More than two are rarely worth it; ', link('#/storage/assign', 'Assignment'), ' takes up to six.'] },
    { id: 'cache', title: 'Add a Cache', text: 'An SSD that takes new files quickly, or two that mirror each other.', steps: cacheSteps, not: () => (running() && running().cache && running().cache.config && !chosen('cache').disk ? 'There is a cache already.' : ''), instead: ['It is on ', link('#/storage/cache', 'Storage › Array › Cache'), ', where it can also be mirrored on a second disk, or given up to make another.'] },
  ];

  // Whether a guide was begun: something in it was started.
  const begun = (id) => {
    const g = chosen(id);
    return Boolean(g.started || g.leaving || (id === 'cache' && g.disk) || (id === 'shrink' && g.member));
  };

  // ----- Drawing -----

  function overview() {
    $('actions-title').textContent = 'Actions';
    $('actions-crumbs').replaceChildren(link('#/storage', 'Storage'), ' ', el('span', { ariaHidden: 'true' }, '›'));
    return [
      note(!hasArray() ? 'There is no array yet: with the first one, more of these are here, for what comes later.' : 'Each leads you step by step, tells you what it does before it does it, and goes on where it was if you come back later.'),
      el(
        'nav',
        { className: 'cards', ariaLabel: 'Actions' },
        ...GUIDES.filter((g) => hasArray() || g.id === 'array').map((g) => {
          const not = g.not && g.not();
          const tag = begun(g.id) ? el('span', { className: 'badge busy' }, 'Begun') : not ? el('span', { className: 'badge off' }, not) : null;
          const card = el('a', { className: 'card', href: `#/storage/actions/${g.id}` }, el('span', { className: 'card-title' }, g.title, tag ? ' ' : null, tag), el('span', { className: 'card-text' }, g.text));
          // Straight to the disks, with nothing between that the browser's Back
          // would have to pass.
          if (g.go && !not) {
            card.addEventListener('click', (event) => {
              event.preventDefault();
              g.go();
            });
          }
          return card;
        }),
      ),
    ];
  }

  function guide(g) {
    $('actions-title').textContent = g.title;
    $('actions-crumbs').replaceChildren(link('#/storage', 'Storage'), ' › ', link('#/storage/actions', 'Actions'), ' ', el('span', { ariaHidden: 'true' }, '›'));
    document.title = `${g.title} · Storage › Actions · Paritas`;
    const not = g.not && g.not();
    if (g.go && !not) {
      setTimeout(g.go, 0);
      return [];
    }
    if (!hasArray()) return overview();
    if (not) return [callout('info', p(not, ' ', ...(g.instead || [])), problem || null), buttons(button('Back to Actions', () => (location.hash = '#/storage/actions'), 'secondary'))];
    // Stopped, and not by what is being done here.
    if (!running() && !busy) return [callout('warn', p('The array is stopped. ', link('#/storage', 'Start it'), ' to go on.')), problem ? el('p', { className: 'form-error', role: 'alert' }, problem) : null];
    const steps = g.steps();
    const now = Math.max(0, steps.findIndex((s) => !s.done));
    return [
      el('p', { className: 'muted' }, g.text),
      el(
        'ol',
        { className: 'guide' },
        ...steps.map((s, i) => {
          const state = i < now ? 'done' : i === now ? 'now' : 'later';
          const li = el('li', { className: state }, el('h2', {}, s.title, state === 'done' ? el('span', { className: 'visually-hidden' }, ' (done)') : null));
          if (state === 'now') li.setAttribute('aria-current', 'step');
          if (state === 'done' && s.said) li.append(el('p', { className: 'muted' }, s.said));
          if (state === 'now') {
            const body = el('div', { className: 'guide-body' }, ...s.body().filter(Boolean));
            if (busy) body.append(el('p', { className: 'step-result', role: 'status' }, busy));
            if (problem) body.append(el('p', { className: 'form-error', role: 'alert' }, problem));
            if (s.last) {
              body.append(
                buttons(
                  button('Finish', () => {
                    forget(g.id);
                    location.hash = '#/storage';
                  }),
                ),
              );
            }
            li.append(body);
          }
          return li;
        }),
      ),
      now > 0 && !steps[now].last && !busy
        ? el('p', { className: 'note' }, 'Something else after all? ', Object.assign(button('Start This Guide Over', () => forget(g.id), 'ghost small'), { title: 'Forgets what was chosen here. What is being done goes on.' }))
        : null,
    ];
  }

  async function load(force) {
    if (reading || (!force && Date.now() - readAt < 15000)) return;
    reading = true;
    try {
      const response = await fetch('/api/disks', { cache: 'no-store' });
      const body = await response.json().catch(() => ({}));
      loadError = response.ok ? '' : capitalise(body.error || 'Cannot list the disks.');
      disks = response.ok ? body.disks : [];
      if (pageArg === 'cache') {
        const said = await fetch('/api/shares', { cache: 'no-store' });
        if (said.ok) shares = (await said.json()).shares || [];
      }
      readAt = Date.now();
    } catch {
      // The status poll reports a lost connection.
    } finally {
      reading = false;
    }
    show();
  }

  // What the steps look at, so that nothing is drawn again under the
  // pointer while it is the same.
  function picture() {
    const s = running() || stopped();
    if (!s) return null;
    return [
      Boolean(running()),
      members().map((m) => [m.name, m.state, m.disk, m.bytes, m.checkpoint, m.seconds_left, m.health && m.health.verdict]),
      (s.devices || []).map((d) => [d.name, d.bytes, d.filesystem, d.unknown_data]),
      s.changing,
      s.room,
      s.growing,
      s.emptying,
      s.cache && [s.cache.config, s.cache.disk],
    ];
  }

  // Called on every page change and status poll.
  function show() {
    if (route !== 'storage/actions') return;
    const body = $('actions-body');
    if (!session.logged_in) {
      body.replaceChildren();
      disks = [];
      shares = null;
      lastKey = '';
      return;
    }
    if (!busy && Date.now() - readAt > 15000) load(false);
    const g = GUIDES.find((x) => x.id === pageArg);
    const key = JSON.stringify([pageArg, g && chosen(g.id), busy, problem, loadError, disks, shares && shares.map((x) => x.config), picture(), GUIDES.map((x) => begun(x.id))]);
    if (key === lastKey) return;
    lastKey = key;
    // What had the focus has it again.
    const focus = document.activeElement && body.contains(document.activeElement) ? document.activeElement.id || document.activeElement.value : '';
    body.replaceChildren(...(g ? guide(g) : overview()).filter(Boolean));
    if (focus) [...body.querySelectorAll('input, select')].find((n) => n.id === focus || n.value === focus)?.focus({ preventScroll: true });
  }

  window.addEventListener('hashchange', () => {
    problem = '';
  });

  window.paritasActions = { show, names: () => GUIDES.filter((g) => !g.go).map((g) => [`storage/actions/${g.id}`, g.title]) };
})();
