// The File Explorer: browse the shares, the array's disks and the unassigned
// disks mounted to browse them; make folders, rename, copy, move, delete,
// download, and upload (with the buttons, the right-click menu, or by
// dropping files from the computer). Loaded after app.js, whose helpers
// ($, el, human, post, session, route, stored, store, showNotice, setMark)
// it uses. Everything from the server is inserted as text.
'use strict';

(() => {
  const VIEW_DEFAULT = { mode: 'list', sort: 'name', desc: false, ext: true, hidden: false };
  const view = Object.assign({}, VIEW_DEFAULT, stored('files.view', {}));
  const saveView = () => store('files.view', view);

  // Where the page is, and what it shows.
  let roots = [];
  let place = null;
  let path = '';
  let entries = [];
  let shown = [];
  let selected = new Set();
  let anchor = null;
  let cursor = 0;
  let listError = '';
  let loading = 0;
  let detailsOpen = false;
  // Entries are drawn a page at a time, more as the list is scrolled.
  const PAGE = 300;
  let drawn = PAGE;
  // Which disks hold an item of a share, once asked.
  const located = new Map();

  // Uploads (in this page, until it is closed) and the server's jobs.
  const uploads = [];
  let nextUpload = 1;
  let jobs = [];
  let jobsTimer = null;
  const MAX_PARALLEL = 2;

  // --- Paths and the address ---

  const join = (dir, name) => (dir ? `${dir}/${name}` : name);
  const parentOf = (p) => (p.includes('/') ? p.slice(0, p.lastIndexOf('/')) : '');
  const rootOf = (pl) => roots.find((r) => r.place === pl);

  function hashFor(pl, p) {
    const rest = p ? `/${p.split('/').map(encodeURIComponent).join('/')}` : '';
    return `#/files/${encodeURIComponent(pl)}${rest}`;
  }

  function go(pl, p) {
    location.hash = hashFor(pl, p || '');
  }

  function parseArg(arg) {
    if (!arg) return [null, ''];
    const parts = arg.split('/');
    let pl;
    try {
      pl = decodeURIComponent(parts.shift());
    } catch {
      return [null, ''];
    }
    const p = parts
      .filter(Boolean)
      .map((s) => {
        try {
          return decodeURIComponent(s);
        } catch {
          return s;
        }
      })
      .join('/');
    return [pl, p];
  }

  // --- Names, kinds and icons ---

  function extOf(name) {
    const i = name.lastIndexOf('.');
    return i > 0 ? name.slice(i + 1).toLowerCase() : '';
  }

  const TYPES = [
    ['image', ['png', 'jpg', 'jpeg', 'gif', 'webp', 'avif', 'bmp', 'tif', 'tiff', 'heic', 'svg', 'raw', 'cr2', 'nef', 'dng']],
    ['video', ['mkv', 'mp4', 'm4v', 'avi', 'mov', 'wmv', 'webm', 'mpg', 'mpeg', 'ts', 'm2ts', 'iso']],
    ['audio', ['mp3', 'flac', 'wav', 'aac', 'm4a', 'ogg', 'opus', 'wma', 'alac', 'aiff']],
    ['archive', ['zip', 'tar', 'gz', 'tgz', 'bz2', 'xz', 'zst', '7z', 'rar', 'img']],
    ['document', ['pdf', 'doc', 'docx', 'odt', 'rtf', 'txt', 'md', 'xls', 'xlsx', 'ods', 'csv', 'ppt', 'pptx', 'odp', 'epub']],
  ];

  function typeOf(e) {
    if (e.kind === 'dir') return 'folder';
    if (e.kind === 'link') return 'link';
    if (e.kind === 'other') return 'other';
    const x = extOf(e.name);
    for (const [t, exts] of TYPES) if (exts.includes(x)) return t;
    return 'file';
  }

  const TYPE_LABEL = {
    folder: 'Folder', link: 'Link', other: 'Special file', image: 'Image', video: 'Video',
    audio: 'Audio', archive: 'Archive', document: 'Document', file: 'File',
  };

  function typeLabel(e) {
    const t = typeOf(e);
    if (t === 'folder' || t === 'link' || t === 'other') return TYPE_LABEL[t];
    const x = extOf(e.name);
    return x ? `${TYPE_LABEL[t]} (${x.toUpperCase()})` : TYPE_LABEL[t];
  }

  const ICONS = {
    folder: '<path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z"/>',
    file: '<path d="M14 3H6a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V9zM14 3v6h6"/>',
    image: '<rect x="3" y="4" width="18" height="16" rx="2"/><circle cx="9" cy="10" r="2"/><path d="m21 16-5-5-9 9"/>',
    video: '<rect x="3" y="5" width="18" height="14" rx="2"/><path d="m10 9 5 3-5 3z"/>',
    audio: '<path d="M9 18V5l11-2v13"/><circle cx="6" cy="18" r="3"/><circle cx="17" cy="16" r="3"/>',
    archive: '<path d="M4 4h16v4H4zM5 8v12h14V8M10 12h4"/>',
    document: '<path d="M14 3H6a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V9zM14 3v6h6M8 13h8M8 17h5"/>',
    link: '<path d="M10 14a4 4 0 0 0 5.7 0l3-3a4 4 0 0 0-5.7-5.7l-1 1M14 10a4 4 0 0 0-5.7 0l-3 3a4 4 0 0 0 5.7 5.7l1-1"/>',
    other: '<circle cx="12" cy="12" r="9"/><path d="M12 8v5M12 16h.01"/>',
    share: '<path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z"/><path d="M12 11v5M9.5 13.5h5"/>',
    disk: '<path d="M4 5h16v5H4zM4 14h16v5H4zM8 7.5h.01M8 16.5h.01"/>',
    usb: '<rect x="3" y="6" width="18" height="12" rx="2"/><path d="M7 14h.01M11 14h6"/>',
  };

  function icon(kind, size) {
    const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
    svg.setAttribute('viewBox', '0 0 24 24');
    svg.setAttribute('width', size || 20);
    svg.setAttribute('height', size || 20);
    svg.setAttribute('aria-hidden', 'true');
    svg.setAttribute('class', `fb-icon fb-icon-${kind}`);
    svg.innerHTML = ICONS[kind] || ICONS.file;
    return svg;
  }

  function displayName(e) {
    if (inSnapshots() && !path) return snapshotTime(e.name) || e.name;
    if (view.ext || e.kind === 'dir') return e.name;
    const i = e.name.lastIndexOf('.');
    return i > 0 ? e.name.slice(0, i) : e.name;
  }

  function when(secs) {
    if (!secs) return '—';
    return new Date(secs * 1000).toLocaleString(undefined, { dateStyle: 'medium', timeStyle: 'short' });
  }

  function downloadUrl(p, inline) {
    const q = new URLSearchParams({ place, path: p });
    if (inline) q.set('inline', '1');
    return `/api/files/download?${q}`;
  }

  const isImage = (e) => e.kind === 'file' && ['png', 'jpg', 'jpeg', 'gif', 'webp', 'avif'].includes(extOf(e.name));

  // --- Loading ---

  async function getJson(url) {
    let response;
    try {
      response = await fetch(url, { cache: 'no-store' });
    } catch {
      return [false, { error: 'Lost contact with the web server.' }];
    }
    const body = await response.json().catch(() => ({ error: `The web server answered ${response.status}.` }));
    if (response.status === 401) endSession();
    return [response.ok, body];
  }

  async function loadRoots() {
    const [ok, body] = await getJson('/api/files/roots');
    if (!ok) {
      roots = [];
      listError = body.error || 'Cannot list the places.';
      return false;
    }
    roots = body.roots || [];
    return true;
  }

  async function loadList() {
    const ticket = ++loading;
    const [ok, body] = await getJson(`/api/files/list?${new URLSearchParams({ place, path })}`);
    if (ticket !== loading) return;
    if (!ok) {
      entries = [];
      listError = body.error || 'Cannot list the folder.';
    } else {
      entries = body.entries || [];
      listError = '';
    }
    const names = new Set(entries.map((e) => e.name));
    selected = new Set([...selected].filter((n) => names.has(n)));
    render();
  }

  // Shows #/files/<place>/<path>: the first place if none is given.
  async function show(arg) {
    const locked = !session.logged_in;
    $('fb').hidden = locked;
    if (locked) return;
    const [pl, p] = parseArg(arg);
    await loadRoots();
    if (!roots.length) {
      place = null;
      entries = [];
      if (!listError) listError = 'Nothing to browse: start the array to see the shares and disks.';
      render();
      return;
    }
    if (!pl || !rootOf(pl)) {
      if (pl) showNotice('warn', `${pl} is not mounted (any more).`);
      location.replace(hashFor(roots[0].place, ''));
      return;
    }
    if (pl !== place || p !== path) {
      selected = new Set();
      anchor = null;
      cursor = 0;
      drawn = PAGE;
      located.clear();
    }
    place = pl;
    path = p;
    render();
    await loadList();
    pollJobs();
  }

  const refresh = () => loadList();

  // --- Rendering ---

  function sortKey(e) {
    switch (view.sort) {
      case 'size':
        return e.bytes;
      case 'type':
        return `${typeLabel(e).toLowerCase()}\u0000${e.name.toLowerCase()}`;
      case 'date':
        return e.modified;
      default:
        return e.name.toLowerCase();
    }
  }

  function sorted() {
    const list = entries.filter((e) => view.hidden || !e.name.startsWith('.'));
    const dir = view.desc ? -1 : 1;
    list.sort((a, b) => {
      const fa = a.kind === 'dir' ? 0 : 1;
      const fb = b.kind === 'dir' ? 0 : 1;
      if (fa !== fb) return fa - fb;
      const ka = sortKey(a);
      const kb = sortKey(b);
      const c = typeof ka === 'number' ? ka - kb : ka.localeCompare(kb, undefined, { numeric: true });
      return c * dir || a.name.localeCompare(b.name);
    });
    return list;
  }

  function render() {
    renderPlaces();
    renderPath($('fb-path'), place, path, (pl, p) => go(pl, p), true);
    $('fb-error').textContent = listError;
    shown = place ? sorted() : [];
    cursor = Math.min(cursor, Math.max(0, shown.length - 1));
    const list = $('fb-list');
    list.className = `fb-list ${view.mode}`;
    for (const [k, w] of Object.entries(view.widths || {})) list.style.setProperty(`--fb-w-${k}`, `${w}px`);
    const r = rootOf(place);
    const diskTop = isDiskTop(place, path);
    $('fb-new-folder').disabled = !r || diskTop;
    $('fb-upload').disabled = !r || diskTop;
    $('fb-empty-bin').hidden = !(inBin() && can('/api/share/bin/empty'));
    $('fb-new-folder').hidden = inBin() || isLocked();
    $('fb-upload').hidden = inBin() || isLocked();
    renderNote(r);
    if (view.mode === 'list') renderRows(list);
    else renderTiles(list);
    renderSelection();
  }

  // The top of an array disk holds one folder per share: nothing goes
  // there but through the Shares page.
  const isDiskTop = (pl, p) => (pl || '').startsWith('disk/') && !p;

  // A share's recycle bin: what was deleted over SMB.
  const BIN = '.recycle';
  // Whether the login may send this request: what it may not is not offered.
  const can = (url, method = 'POST') => !window.paritasPeople || window.paritasPeople.mayAsk(url, method);
  const inBin = () => (place || '').startsWith('share/') && (path === BIN || path.startsWith(`${BIN}/`));

  // How a share was at earlier times: a folder for each, named by its time in
  // UTC. Nothing can be changed there.
  const inSnapshots = () => (place || '').startsWith('snapshots/');
  // Nor in what is mounted to read only.
  const isLocked = () => inSnapshots() || Boolean(rootOf(place) && rootOf(place).read_only);

  function snapshotTime(name) {
    const m = /^@GMT-(\d{4})\.(\d\d)\.(\d\d)-(\d\d)\.(\d\d)\.(\d\d)$/.exec(name);
    return m && when(Date.UTC(m[1], m[2] - 1, m[3], m[4], m[5], m[6]) / 1000);
  }

  // Copies what is chosen in a snapshot to where it was in the share, whose
  // folders are made again if they are gone.
  async function putBackOld(sel) {
    const share = `share/${place.slice('snapshots/'.length)}`;
    const items = sel.map((e) => join(path, e.name));
    const from = place;
    let folder = '';
    for (const name of path.split('/').slice(1)) {
      const next = join(folder, name);
      const [there] = await getJson(`/api/files/list?${new URLSearchParams({ place: share, path: next })}`);
      if (!there) {
        const [ok, body] = await post('/api/files/folder', { place: share, path: folder, name });
        if (!ok) {
          showNotice('crit', capitalise(body.error || 'That did not work.'));
          return;
        }
      }
      folder = next;
    }
    await runOp({ kind: 'copy', place: from, items, to_place: share, to_path: folder });
  }

  async function putBack(sel) {
    if (inSnapshots()) {
      putBackOld(sel);
      return;
    }
    const [ok, body] = await post('/api/share/bin/restore', { share: place.slice('share/'.length), items: sel.map((e) => join(path, e.name)) });
    showNotice(ok ? 'ok' : 'crit', capitalise(ok ? body.done : body.error || 'That did not work.'));
    refresh();
  }

  async function emptyBin() {
    const share = place.slice('share/'.length);
    if (!window.confirm(`Delete everything in the recycle bin of ${share} for good? It cannot be got back.`)) return;
    const [ok, body] = await post('/api/share/bin/empty', { share });
    showNotice(ok ? 'ok' : 'crit', capitalise(ok ? body.done : body.error || 'That did not work.'));
    go(place, BIN);
    refresh();
  }

  function renderNote(r) {
    const note = $('fb-note');
    let text = '';
    if (inBin()) {
      text = 'What was deleted over the network, in the folders it was in. Put Back returns it there. It goes for good after the days set for the share.';
    }
    if (inSnapshots()) {
      text = path
        ? 'The share as it was then. Nothing is changed here. Put Back copies what you choose to where it was in the share.'
        : 'The share as it was at these times. Open one, choose what you want back, and Put Back copies it to where it was.';
    }
    if (r && place.startsWith('disk/')) {
      text = path
        ? `This is ${r.label} itself, not the share: what is put here goes on this disk, whatever the share's choice of disks and minimum free space. A name another disk has in the same folder is refused, as the share would show only one of them.`
        : `Each folder here is a share's part on ${r.label}. Open one to add files; a new share is made on the Shares page.`;
    }
    note.textContent = text;
    note.hidden = !text;
  }

  // How many entries to draw: a page more than asked, and the one the
  // cursor is on.
  const drawCount = () => Math.min(shown.length, Math.max(drawn, cursor + 1));

  // The line at the end of a list drawn in part; drawing more when seen.
  let moreObserver = null;
  function moreLine(onSeen) {
    const line = el('div', { className: 'fb-more-entries muted' }, `${(shown.length - drawCount()).toLocaleString()} more…`);
    moreObserver?.disconnect();
    if ('IntersectionObserver' in window) {
      moreObserver = new IntersectionObserver((seen) => {
        if (!seen.some((x) => x.isIntersecting)) return;
        moreObserver.disconnect();
        onSeen();
      });
      moreObserver.observe(line);
    }
    line.addEventListener('click', onSeen);
    return line;
  }

  // Draws the next page of entries after the ones drawn, into `into`.
  function drawMore(into, make) {
    const from = drawCount();
    drawn = from + PAGE;
    const to = drawCount();
    into.querySelector('.fb-more-entries')?.remove();
    for (let i = from; i < to; i++) into.append(make(shown[i], i));
    if (to < shown.length) into.append(moreLine(() => drawMore(into, make)));
  }

  // Draws up to entry i, for the keyboard.
  function drawUpTo(i) {
    if ($('fb-list').querySelector(`[data-index="${i}"]`)) return;
    drawn = Math.max(drawn, i + 1);
    render();
  }

  function renderPlaces() {
    const groups = [
      ['own/', 'Yours', 'share'],
      ['share/', 'Shares', 'share'],
      ['snapshots/', 'Snapshots', 'share'],
      ['disk/', 'Array disks', 'disk'],
      ['unassigned/', 'Unassigned Disks', 'usb'],
      ['remote/', 'Remote Shares', 'share'],
    ];
    const items = [];
    for (const [prefix, title, kind] of groups) {
      const these = roots.filter((r) => r.place.startsWith(prefix));
      if (!these.length) continue;
      items.push(el('li', { className: 'fb-places-title' }, title));
      for (const r of these) {
        const a = el('a', { href: hashFor(r.place, ''), className: 'fb-place' }, icon(kind, 18), el('span', { className: 'fb-place-name' }, prefix === 'snapshots/' ? r.place.slice(prefix.length) : r.label));
        if (r.place === place) a.setAttribute('aria-current', 'page');
        a.title = r.bytes ? `${r.path} · ${human(r.free)} free of ${human(r.bytes)}` : r.path;
        const free = el('meter', { min: 0, max: r.bytes || 1, value: r.bytes - r.free, high: r.bytes * 0.9 });
        free.setAttribute('aria-label', `${r.label}: ${human(r.free)} free`);
        if (r.bytes) a.append(free);
        if (prefix !== 'snapshots/' && !r.read_only) dropTarget(a, r.place, '');
        items.push(el('li', {}, a));
      }
    }
    if (!items.length) items.push(el('li', { className: 'muted' }, 'Nothing mounted.'));
    $('fb-places').replaceChildren(...items);
  }

  // The location as pills: the place, then each folder; each a drop
  // target.
  function renderPath(list, pl, p, onPick, drops) {
    const r = rootOf(pl);
    if (!r) {
      list.replaceChildren();
      return;
    }
    const parts = p ? p.split('/') : [];
    const pills = [[r.label, '']];
    const old = pl.startsWith('snapshots/');
    parts.forEach((name, i) => pills.push([(old && !i && snapshotTime(name)) || name, parts.slice(0, i + 1).join('/')]));
    list.replaceChildren(
      ...pills.map(([label, at], i) => {
        const last = i === pills.length - 1;
        const b = el('button', { type: 'button', className: 'fb-pill' }, label);
        if (last) b.setAttribute('aria-current', 'location');
        b.addEventListener('click', () => onPick(pl, at));
        if (drops && !old) dropTarget(b, pl, at);
        return el('li', {}, b);
      }),
    );
  }

  // A column's width is changed by dragging its right edge (a double click
  // puts it back).
  function resizer(key) {
    const grip = el('span', { className: 'fb-resize', title: 'Drag to change the width; double-click to reset' });
    grip.setAttribute('aria-hidden', 'true');
    grip.addEventListener('click', (ev) => ev.stopPropagation());
    grip.addEventListener('dblclick', (ev) => {
      ev.stopPropagation();
      if (view.widths) delete view.widths[key];
      $('fb-list').style.removeProperty(`--fb-w-${key}`);
      saveView();
    });
    grip.addEventListener('pointerdown', (ev) => {
      ev.preventDefault();
      ev.stopPropagation();
      const cell = grip.parentElement;
      const start = cell.getBoundingClientRect().width;
      const x0 = ev.clientX;
      grip.setPointerCapture(ev.pointerId);
      const moveTo = (e) => {
        const w = Math.round(Math.max(56, Math.min(480, start + e.clientX - x0)));
        $('fb-list').style.setProperty(`--fb-w-${key}`, `${w}px`);
        view.widths = { ...(view.widths || {}), [key]: w };
      };
      grip.addEventListener('pointermove', moveTo);
      grip.addEventListener(
        'pointerup',
        () => {
          grip.removeEventListener('pointermove', moveTo);
          saveView();
        },
        { once: true },
      );
    });
    return grip;
  }

  function headCell(label, key, extra) {
    const b = el('button', { type: 'button', className: 'fb-sort' }, label);
    if (view.sort === key) {
      b.append(el('span', { className: 'fb-sort-mark', ariaHidden: 'true' }, view.desc ? ' ↓' : ' ↑'));
      b.setAttribute('aria-sort', view.desc ? 'descending' : 'ascending');
    }
    b.addEventListener('click', () => {
      if (view.sort === key) view.desc = !view.desc;
      else {
        view.sort = key;
        view.desc = key === 'date' || key === 'size';
      }
      saveView();
      render();
    });
    const cell = el('div', { className: `fb-cell ${extra || ''}`, role: 'columnheader' }, b);
    if (key !== 'name') cell.append(resizer(key));
    return cell;
  }

  function allBox() {
    const box = el('input', { type: 'checkbox', className: 'fb-check' });
    box.setAttribute('aria-label', 'Select all');
    box.checked = shown.length > 0 && shown.every((e) => selected.has(e.name));
    box.indeterminate = !box.checked && shown.some((e) => selected.has(e.name));
    box.addEventListener('change', () => {
      selected = box.checked ? new Set(shown.map((e) => e.name)) : new Set();
      marks();
    });
    return box;
  }

  function renderRows(list) {
    const head = el(
      'div',
      { className: 'fb-row fb-head', role: 'row' },
      el('div', { className: 'fb-cell fb-c-check', role: 'columnheader' }, allBox()),
      headCell('Name', 'name', 'fb-c-name'),
      headCell('Size', 'size', 'fb-c-size num'),
      headCell('Type', 'type', 'fb-c-type'),
      headCell('Modified', 'date', 'fb-c-date'),
      el('div', { className: 'fb-cell fb-c-more', role: 'columnheader' }, el('span', { className: 'visually-hidden' }, 'Actions')),
    );
    const rows = shown.slice(0, drawCount()).map(rowNode);
    if (rows.length < shown.length) rows.push(moreLine(() => drawMore(list, rowNode)));
    list.replaceChildren(head, ...(rows.length ? rows : [emptyNote()]));
  }

  function rowNode(e, i) {
    return item(
      e,
      i,
      'fb-row',
      el('div', { className: 'fb-cell fb-c-check', role: 'gridcell' }, rowBox(e)),
      el('div', { className: 'fb-cell fb-c-name', role: 'gridcell' }, icon(typeOf(e)), el('span', { className: 'fb-name', title: e.name }, displayName(e))),
      el('div', { className: 'fb-cell fb-c-size num', role: 'gridcell' }, e.kind === 'dir' ? '—' : human(e.bytes)),
      el('div', { className: 'fb-cell fb-c-type', role: 'gridcell' }, typeLabel(e)),
      el('div', { className: 'fb-cell fb-c-date', role: 'gridcell' }, when(e.modified)),
      el('div', { className: 'fb-cell fb-c-more', role: 'gridcell' }, moreButton(e)),
    );
  }

  function renderTiles(list) {
    const bar = el('div', { className: 'fb-tiles-head' }, el('label', { className: 'check-line' }, allBox(), ' Select all'));
    const box = el('div', { className: 'fb-tiles' });
    const tiles = shown.slice(0, drawCount()).map(tileNode);
    if (tiles.length < shown.length) tiles.push(moreLine(() => drawMore(box, tileNode)));
    box.append(...(tiles.length ? tiles : [emptyNote()]));
    list.replaceChildren(bar, box);
  }

  function tileNode(e, i) {
    let pic = icon(typeOf(e), 44);
    if (isImage(e)) {
      const fallback = pic;
      pic = el('img', { src: downloadUrl(join(path, e.name), true), alt: '', loading: 'lazy', className: 'fb-thumb' });
      // Not an image after all (or unreadable): its icon.
      pic.addEventListener('error', () => pic.replaceWith(fallback), { once: true });
    }
    return item(
      e,
      i,
      'fb-tile',
      rowBox(e),
      moreButton(e),
      el('div', { className: 'fb-tile-pic' }, pic),
      el('span', { className: 'fb-name', title: e.name }, displayName(e)),
      el('span', { className: 'fb-tile-meta' }, e.kind === 'dir' ? 'Folder' : human(e.bytes)),
    );
  }

  function emptyNote() {
    if (listError) return el('p', { className: 'fb-empty muted' }, '');
    const hidden = entries.length - shown.length;
    return el(
      'p',
      { className: 'fb-empty muted' },
      hidden > 0 ? `Only hidden files here (${hidden}): View › Show hidden files shows them.` : 'This folder is empty. Drop files here to upload them.',
    );
  }

  function rowBox(e) {
    const box = el('input', { type: 'checkbox', className: 'fb-check', checked: selected.has(e.name), tabIndex: -1 });
    box.setAttribute('aria-label', `Select ${e.name}`);
    box.addEventListener('click', (ev) => ev.stopPropagation());
    box.addEventListener('change', () => {
      if (box.checked) selected.add(e.name);
      else selected.delete(e.name);
      anchor = e.name;
      marks();
    });
    return box;
  }

  function moreButton(e) {
    const b = el('button', { type: 'button', className: 'icon-button fb-more', tabIndex: -1 }, '⋮');
    b.setAttribute('aria-label', `Actions for ${e.name}`);
    b.setAttribute('aria-haspopup', 'menu');
    b.addEventListener('click', (ev) => {
      ev.stopPropagation();
      if (!selected.has(e.name)) {
        selected = new Set([e.name]);
        anchor = e.name;
        marks();
      }
      const r = b.getBoundingClientRect();
      itemMenu(r.left, r.bottom);
    });
    return b;
  }

  // One entry, row or tile, with what a click, a drag and a long press do.
  function item(e, i, cls, ...children) {
    const node = el('div', { className: cls, role: 'row' }, ...children);
    node.dataset.index = i;
    node.setAttribute('aria-selected', String(selected.has(e.name)));
    if (i === cursor) node.classList.add('fb-cursor');
    node.draggable = true;
    node.addEventListener('click', (ev) => pick(e, i, ev));
    node.addEventListener('dblclick', () => open(e));
    node.addEventListener('contextmenu', (ev) => {
      ev.preventDefault();
      if (!selected.has(e.name)) {
        selected = new Set([e.name]);
        anchor = e.name;
      }
      cursor = i;
      marks();
      itemMenu(ev.clientX, ev.clientY);
    });
    node.addEventListener('dragstart', (ev) => {
      if (!selected.has(e.name)) {
        selected = new Set([e.name]);
        anchor = e.name;
        renderSelection();
        markSelected();
      }
      const items = [...selected].map((n) => join(path, n));
      dragging = { place, items };
      ev.dataTransfer.setData('application/x-paritas-files', JSON.stringify(dragging));
      ev.dataTransfer.setData('text/plain', [...selected].join('\n'));
      ev.dataTransfer.effectAllowed = 'copyMove';
    });
    node.addEventListener('dragend', () => (dragging = null));
    if (e.kind === 'dir') dropTarget(node, place, join(path, e.name));
    // A long press on a touch screen starts choosing, as a ctrl-click.
    let press = null;
    node.addEventListener('pointerdown', (ev) => {
      if (ev.pointerType !== 'touch') return;
      press = setTimeout(() => {
        press = 'done';
        if (selected.has(e.name)) selected.delete(e.name);
        else selected.add(e.name);
        anchor = e.name;
        marks();
      }, 500);
    });
    const cancelPress = () => {
      if (press && press !== 'done') clearTimeout(press);
    };
    node.addEventListener('pointerup', cancelPress);
    node.addEventListener('pointermove', cancelPress);
    node.addEventListener('click', (ev) => {
      if (press === 'done') {
        ev.stopImmediatePropagation();
        press = null;
      }
    }, true);
    return node;
  }

  function markSelected() {
    for (const node of $('fb-list').querySelectorAll('[data-index]')) {
      const i = Number(node.dataset.index);
      const e = shown[i];
      node.setAttribute('aria-selected', String(selected.has(e.name)));
      node.classList.toggle('fb-cursor', i === cursor);
      const box = node.querySelector('.fb-check');
      if (box) box.checked = selected.has(e.name);
    }
  }

  // The choice or the cursor changed: marked without drawing the list again.
  function marks() {
    markSelected();
    const all = $('fb-list').querySelector('.fb-head .fb-check, .fb-tiles-head .fb-check');
    if (all) {
      all.checked = shown.length > 0 && shown.every((e) => selected.has(e.name));
      all.indeterminate = !all.checked && shown.some((e) => selected.has(e.name));
    }
    renderSelection();
  }

  function pick(e, i, ev) {
    cursor = i;
    if (ev.shiftKey && anchor !== null) {
      const a = shown.findIndex((x) => x.name === anchor);
      const [lo, hi] = a < i ? [a, i] : [i, a];
      if (!(ev.ctrlKey || ev.metaKey)) selected = new Set();
      for (let k = lo; k <= hi; k++) selected.add(shown[k].name);
    } else if (ev.ctrlKey || ev.metaKey) {
      if (selected.has(e.name)) selected.delete(e.name);
      else selected.add(e.name);
      anchor = e.name;
    } else {
      selected = new Set([e.name]);
      anchor = e.name;
    }
    marks();
    $('fb-list').focus({ preventScroll: true });
  }

  function chosen() {
    return shown.filter((e) => selected.has(e.name));
  }

  function renderSelection() {
    const sel = chosen();
    $('fb-selbar').hidden = !sel.length;
    $('fb-selcount').textContent = sel.length === 1 ? sel[0].name : `${sel.length} selected`;
    const bar = $('fb-selbar');
    const old = inSnapshots();
    bar.querySelector('[data-fb-act="rename"]').hidden = sel.length !== 1 || inBin() || isLocked();
    bar.querySelector('[data-fb-act="putback"]').hidden = !((inBin() && can('/api/share/bin/restore')) || (old && path));
    for (const act of ['move', 'delete']) bar.querySelector(`[data-fb-act="${act}"]`).hidden = isLocked();
    bar.querySelector('[data-fb-act="download"]').hidden = !sel.some((e) => e.kind === 'file' || e.kind === 'dir');
    renderDetails();
  }

  // --- Details ---

  function renderDetails() {
    const panel = $('fb-details');
    panel.hidden = !detailsOpen;
    $('fb').classList.toggle('with-details', detailsOpen);
    if (!detailsOpen) return;
    const sel = chosen();
    const r = rootOf(place);
    const rows = [];
    const row = (k, v) => rows.push(el('dt', {}, k), el('dd', {}, v));
    const body = [];
    if (sel.length === 1) {
      const e = sel[0];
      const still = el('div', { className: 'fb-preview-icon' }, icon(typeOf(e), 56));
      if (isImage(e)) {
        const img = el('img', { src: downloadUrl(join(path, e.name), true), alt: '', className: 'fb-preview' });
        img.addEventListener('error', () => img.replaceWith(still), { once: true });
        body.push(img);
      } else body.push(still);
      body.push(el('p', { className: 'fb-details-name' }, e.name));
      row('Type', typeLabel(e));
      if (e.kind !== 'dir') row('Size', `${human(e.bytes)} (${e.bytes.toLocaleString()} bytes)`);
      row('Modified', when(e.modified));
      row('Location', `${r ? r.path : place}/${join(path, e.name)}`);
      if (place.startsWith('share/') && can('/api/files/where', 'GET')) row(e.kind === 'dir' ? 'On disks' : 'On disk', onDisks(join(path, e.name)));
    } else if (sel.length > 1) {
      const files = sel.filter((e) => e.kind !== 'dir');
      body.push(el('p', { className: 'fb-details-name' }, `${sel.length} items`));
      row('Folders', String(sel.length - files.length));
      row('Files', String(files.length));
      row('Size of the files', human(files.reduce((t, e) => t + e.bytes, 0)));
    } else if (r) {
      body.push(el('p', { className: 'fb-details-name' }, path ? path.split('/').pop() : r.label));
      row('Location', `${r.path}${path ? `/${path}` : ''}`);
      row('Items', String(entries.length));
      row('Filesystem', r.fs);
      row('Free', `${human(r.free)} of ${human(r.bytes)}`);
      if (r.device) row('Device', r.device);
    }
    body.push(el('dl', { className: 'fb-dl' }, ...rows));
    $('fb-details-body').replaceChildren(...body);
  }

  // The disks holding an item of a share, as text filled in once known.
  function onDisks(p) {
    const key = `${place}\u0000${p}`;
    const out = el('span', { className: 'muted' }, 'Looking…');
    const fill = (roots) => {
      out.className = '';
      out.textContent = roots.length ? roots.map((r) => r.label).join(', ') : 'None mounted';
    };
    if (located.has(key)) {
      fill(located.get(key));
      return out;
    }
    const at = place;
    getJson(`/api/files/where?${new URLSearchParams({ place: at, path: p })}`).then(([ok, body]) => {
      if (!ok) {
        out.textContent = body.error || 'Unknown';
        return;
      }
      located.set(`${at}\u0000${p}`, body.roots || []);
      fill(body.roots || []);
    });
    return out;
  }

  // --- Actions ---

  function open(e) {
    if (e.kind === 'dir') go(place, join(path, e.name));
    else if (e.kind === 'file') download([e]);
  }

  // One file downloads as it is; a folder, or several items, as one zip
  // made as it downloads (its size unknown until the end).
  function download(list) {
    const items = list.filter((e) => e.kind === 'file' || e.kind === 'dir');
    if (!items.length) return;
    let href;
    let name;
    if (items.length === 1 && items[0].kind === 'file') {
      href = downloadUrl(join(path, items[0].name));
      name = items[0].name;
    } else {
      const q = new URLSearchParams({ place });
      for (const e of items) q.append('item', join(path, e.name));
      href = `/api/files/zip?${q}`;
      if (href.length > 7000) {
        showNotice('warn', 'Too many items chosen to download at once: choose fewer, or their folder.');
        return;
      }
      name = '';
    }
    const a = el('a', { href, download: name, hidden: true });
    document.body.append(a);
    a.click();
    a.remove();
  }

  // The name dialog: a new folder, or a new name.
  let naming = null;

  function openName(kind, e) {
    naming = { kind, e, confirmExt: false };
    $('fb-name-title').textContent = kind === 'folder' ? 'New folder' : `Rename ${e.name}`;
    $('fb-name-submit').textContent = kind === 'folder' ? 'Make folder' : 'Rename';
    $('fb-name-error').textContent = '';
    $('fb-name-ext').hidden = true;
    const input = $('fb-name');
    input.value = kind === 'folder' ? 'New folder' : e.name;
    $('fb-name-dialog').showModal();
    // Only the name is chosen, not its extension.
    const dot = kind === 'rename' && e.kind !== 'dir' ? e.name.lastIndexOf('.') : -1;
    input.setSelectionRange(0, dot > 0 ? dot : input.value.length);
  }

  async function submitName(ev) {
    ev.preventDefault();
    if (!naming) return;
    const name = $('fb-name').value.trim();
    $('fb-name-error').textContent = '';
    if (!name) return;
    if (naming.kind === 'rename') {
      if (name === naming.e.name) {
        $('fb-name-dialog').close();
        return;
      }
      const was = extOf(naming.e.name);
      const now = extOf(name);
      if (naming.e.kind !== 'dir' && was !== now && !naming.confirmExt) {
        naming.confirmExt = true;
        $('fb-name-ext').textContent = was
          ? `The extension changes from .${was} to ${now ? `.${now}` : 'none'}: the file may not open the way it did.`
          : `The name gets the extension .${now}.`;
        $('fb-name-ext').hidden = false;
        $('fb-name-submit').textContent = 'Change it anyway';
        return;
      }
    }
    $('fb-name-submit').disabled = true;
    const [ok, body] =
      naming.kind === 'folder'
        ? await post('/api/files/folder', { place, path, name })
        : await post('/api/files/rename', { place, path: join(path, naming.e.name), name });
    $('fb-name-submit').disabled = false;
    if (!ok) {
      $('fb-name-error').textContent = body.error || 'Not done.';
      return;
    }
    $('fb-name-dialog').close();
    selected = new Set([name]);
    anchor = name;
    refresh();
    // A rename is listed to undo.
    if (naming.kind === 'rename') pollJobs(true);
  }

  // Asks what to do with names taken: 'keep-both', 'skip', or null.
  function askConflict(names) {
    return new Promise((resolve) => {
      const d = $('fb-conflict-dialog');
      const some = names.slice(0, 5).join(', ');
      $('fb-conflict-intro').textContent =
        `Already there: ${some}${names.length > 5 ? ` and ${names.length - 5} more` : ''}.`;
      d.returnValue = 'cancel';
      d.addEventListener(
        'close',
        () => resolve(d.returnValue === 'keep-both' || d.returnValue === 'skip' ? d.returnValue : null),
        { once: true },
      );
      d.showModal();
    });
  }

  const TAKEN = 'taken where they go: ';

  // Starts a copy, move or deletion; asks what to do with names taken.
  async function runOp(op) {
    let [ok, body] = await post('/api/files/op', { op });
    if (!ok && (body.error || '').startsWith(TAKEN)) {
      const conflict = await askConflict(body.error.slice(TAKEN.length).split(', '));
      if (!conflict) return false;
      [ok, body] = await post('/api/files/op', { op: { ...op, conflict } });
    }
    if (!ok) {
      showNotice('crit', body.error || 'Not started.');
      return false;
    }
    selected = new Set();
    awaiting = true;
    pollJobs(true);
    $('fb-transfers').hidden = false;
    return true;
  }

  function askDelete() {
    const sel = chosen();
    if (!sel.length || isLocked()) return;
    $('fb-delete-title').textContent = sel.length === 1 ? `Delete ${sel[0].name}?` : `Delete ${sel.length} items?`;
    const folders = sel.filter((e) => e.kind === 'dir').length;
    $('fb-delete-intro').textContent = folders
      ? `${plural(folders, 'folder is', 'folders are')} deleted with everything in ${folders === 1 ? 'it' : 'them'}.`
      : '';
    $('fb-delete-error').textContent = '';
    $('fb-delete-now').checked = false;
    $('fb-delete-final').hidden = true;
    $('fb-delete-undo').hidden = false;
    $('fb-delete-dialog').returnValue = '';
    $('fb-delete-dialog').showModal();
  }

  async function submitDelete(ev) {
    ev.preventDefault();
    const d = $('fb-delete-dialog');
    if (ev.submitter?.value !== 'delete') {
      d.close();
      return;
    }
    const items = chosen().map((e) => join(path, e.name));
    const permanent = $('fb-delete-now').checked;
    d.close();
    await runOp({ kind: 'delete', place, items, to_path: '', permanent });
  }

  // --- Undo ---

  // The server's clock less this one's, in seconds, to tell how long a job
  // can still be undone.
  let skew = 0;
  const serverNow = () => Date.now() / 1000 + skew;
  const undoable = (j) => j.state !== 'running' && j.undo_until && j.undo_until > serverNow();

  async function undo(j) {
    if (j.kind === 'copy' && !window.confirm(`Undo the copy: delete the ${j.items_done === 1 ? 'copy' : 'copies'} made (${j.what})?`)) return;
    const [ok, body] = await post('/api/files/undo', { id: j.id });
    if (!ok) showNotice('crit', body.error || 'Not undone.');
    else awaiting = true;
    $('fb-transfers').hidden = false;
    pollJobs(true);
  }

  // Ctrl+Z: the last thing that can still be undone.
  function undoLatest() {
    const j = jobs.find(undoable);
    if (j) undo(j);
    else showNotice('info', 'Nothing to undo: changes can be undone for 10 minutes.');
  }

  // --- Download from a URL ---

  let fetching = null;

  function openUrl() {
    if (!rootOf(place) || isDiskTop(place, path)) return;
    fetching = { place, path };
    const r = rootOf(place);
    $('fb-url-intro').textContent = `Into ${r.label}${path ? `/${path}` : ''}.`;
    $('fb-url-error').textContent = '';
    $('fb-url').value = '';
    $('fb-url-dialog').showModal();
  }

  async function submitUrl(ev) {
    ev.preventDefault();
    if (!fetching) return;
    $('fb-url-submit').disabled = true;
    const [ok, body] = await post('/api/files/fetch', { ...fetching, url: $('fb-url').value.trim(), conflict: 'keep-both' });
    $('fb-url-submit').disabled = false;
    if (!ok) {
      $('fb-url-error').textContent = body.error || 'Not started.';
      return;
    }
    $('fb-url-dialog').close();
    $('fb-transfers').hidden = false;
    pollJobs(true);
  }

  // --- Writing a disk image ---

  const isDiskImage = (e) => e.kind === 'file' && ['iso', 'img'].includes(extOf(e.name));
  let writing = null;

  async function openWrite(e) {
    writing = { place, path: join(path, e.name), disks: [] };
    $('fb-write-intro').textContent = `${e.name} (${human(e.bytes)}) is written onto the whole disk, as a USB installer is made.`;
    $('fb-write-error').textContent = '';
    $('fb-write-confirm').value = '';
    $('fb-write-name').textContent = 'the disk';
    const select = $('fb-write-disk');
    select.replaceChildren(el('option', { value: '' }, 'Looking for disks…'));
    $('fb-write-dialog').showModal();
    const [ok, body] = await getJson('/api/disks');
    if (!ok) {
      select.replaceChildren(el('option', { value: '' }, body.error || 'Cannot list the disks.'));
      return;
    }
    const usable = (body.disks || []).filter((d) => ['blank', 'data'].includes(d.contents?.kind) && d.bytes >= e.bytes);
    writing.disks = usable;
    select.replaceChildren(
      ...(usable.length
        ? [el('option', { value: '' }, 'Choose a disk'), ...usable.map((d) => el('option', { value: d.path }, `${diskWords(d)}${d.contents.kind === 'data' ? ' · has data' : ' · blank'}`))]
        : [el('option', { value: '' }, `No unassigned disk of ${human(e.bytes)} or more, not in use`)]),
    );
  }

  async function submitWrite(ev) {
    ev.preventDefault();
    if (!writing) return;
    const disk = $('fb-write-disk').value;
    const confirm = $('fb-write-confirm').value.trim();
    $('fb-write-error').textContent = '';
    if (!disk) {
      $('fb-write-error').textContent = 'Choose a disk.';
      return;
    }
    if (confirm !== disk) {
      $('fb-write-error').textContent = `Type ${disk} to confirm.`;
      return;
    }
    $('fb-write-submit').disabled = true;
    const [ok, body] = await post('/api/files/write', { place: writing.place, path: writing.path, disk, confirm });
    $('fb-write-submit').disabled = false;
    if (!ok) {
      $('fb-write-error').textContent = body.error || 'Not started.';
      return;
    }
    $('fb-write-dialog').close();
    $('fb-transfers').hidden = false;
    pollJobs(true);
  }

  // --- Choosing a folder (Copy to, Move to) ---

  let choosing = null;

  async function openChoose(kind) {
    const sel = chosen();
    if (!sel.length) return;
    choosing = { kind, items: sel.map((e) => join(path, e.name)), place: null, path: '' };
    $('fb-choose-title').textContent = `${kind === 'copy' ? 'Copy' : 'Move'} ${sel.length === 1 ? sel[0].name : `${sel.length} items`} to…`;
    $('fb-choose-submit').textContent = kind === 'copy' ? 'Copy here' : 'Move here';
    $('fb-choose-error').textContent = '';
    $('fb-choose-dialog').showModal();
    chooseAt(place, path);
  }

  async function chooseAt(pl, p) {
    choosing.place = pl;
    choosing.path = p;
    const list = $('fb-choose-list');
    $('fb-choose-submit').disabled = !pl;
    if (!pl) {
      $('fb-choose-path').replaceChildren(el('li', {}, el('span', { className: 'fb-pill' }, 'Places')));
      list.replaceChildren(
        ...roots.filter((r) => !r.place.startsWith('snapshots/') && !r.read_only).map((r) => chooseItem(r.label, () => chooseAt(r.place, ''), /^(share|own)\//.test(r.place) ? 'share' : r.place.startsWith('disk/') ? 'disk' : 'usb')),
      );
      return;
    }
    renderPath($('fb-choose-path'), pl, p, (a, b) => chooseAt(a, b), false);
    const places = el('button', { type: 'button', className: 'fb-pill' }, 'Places');
    places.addEventListener('click', () => chooseAt(null, ''));
    $('fb-choose-path').prepend(el('li', {}, places));
    list.replaceChildren(el('li', { className: 'muted' }, 'Loading…'));
    const [ok, body] = await getJson(`/api/files/list?${new URLSearchParams({ place: pl, path: p })}`);
    if (choosing.place !== pl || choosing.path !== p) return;
    if (!ok) {
      list.replaceChildren(el('li', { className: 'form-error' }, body.error || 'Cannot list the folder.'));
      return;
    }
    const moving = new Set(choosing.items.map((i) => `${place}\u0000${i}`));
    const folders = (body.entries || []).filter((e) => e.kind === 'dir' && (view.hidden || !e.name.startsWith('.')));
    list.replaceChildren(
      ...(folders.length
        ? folders.map((e) => {
            const at = join(p, e.name);
            const li = chooseItem(e.name, () => chooseAt(pl, at), 'folder');
            // A folder cannot go into itself.
            if (moving.has(`${pl}\u0000${at}`)) li.querySelector('button').disabled = true;
            return li;
          })
        : [el('li', { className: 'muted' }, 'No folders here.')]),
    );
  }

  function chooseItem(label, onClick, kind) {
    const b = el('button', { type: 'button', className: 'fb-choose-item' }, icon(kind, 18), el('span', {}, label));
    b.addEventListener('click', onClick);
    return el('li', {}, b);
  }

  async function submitChoose(ev) {
    ev.preventDefault();
    if (!choosing?.place) return;
    const c = choosing;
    $('fb-choose-dialog').close();
    await runOp({ kind: c.kind, place, items: c.items, to_place: c.place, to_path: c.path });
  }

  // --- Dragging within the page ---

  let dragging = null;

  // Items dropped on `node` (a folder, a path pill, a place) are moved or
  // copied there, as the menu then asks; files dropped from the computer
  // are uploaded there.
  function dropTarget(node, pl, p) {
    node.addEventListener('dragover', (ev) => {
      const ours = ev.dataTransfer.types.includes('application/x-paritas-files');
      const theirs = ev.dataTransfer.types.includes('Files');
      if (!ours && !theirs) return;
      if (ours && dragging && dragging.place === pl && dragging.items.includes(p)) return;
      ev.preventDefault();
      ev.stopPropagation();
      ev.dataTransfer.dropEffect = ours ? 'move' : 'copy';
      node.classList.add('fb-drop-on');
      $('fb-drop').hidden = true;
    });
    node.addEventListener('dragleave', () => node.classList.remove('fb-drop-on'));
    node.addEventListener('drop', (ev) => {
      node.classList.remove('fb-drop-on');
      $('fb-drop').hidden = true;
      const raw = ev.dataTransfer.getData('application/x-paritas-files');
      ev.preventDefault();
      ev.stopPropagation();
      if (raw) {
        let d;
        try {
          d = JSON.parse(raw);
        } catch {
          return;
        }
        // Dropped where it is: nothing to do.
        if (d.place === pl && d.items.every((i) => parentOf(i) === p)) return;
        dropMenu(ev.clientX, ev.clientY, d, pl, p);
      } else if (ev.dataTransfer.types.includes('Files')) {
        if (isDiskTop(pl, p)) {
          showNotice('warn', 'Open a share\'s folder on the disk to upload into it.');
          return;
        }
        dropped(ev.dataTransfer, pl, p);
      }
    });
  }

  function dropMenu(x, y, d, pl, p) {
    const r = rootOf(pl);
    const where = p ? p.split('/').pop() : r ? r.label : pl;
    showMenu(x, y, [
      ...(d.place.startsWith('snapshots/')
        ? []
        : [[`Move here (${where})`, () => runOp({ kind: 'move', place: d.place, items: d.items, to_place: pl, to_path: p })]]),
      [`Copy here (${where})`, () => runOp({ kind: 'copy', place: d.place, items: d.items, to_place: pl, to_path: p })],
      null,
      ['Cancel', () => {}, true],
    ]);
  }

  // --- Uploading ---

  // Files (and folders) dropped from the computer.
  async function dropped(dt, pl, p) {
    const items = [...(dt.items || [])].map((i) => (i.webkitGetAsEntry ? i.webkitGetAsEntry() : null));
    if (items.length && items.every(Boolean)) {
      const files = [];
      for (const entry of items) await walk(entry, '', files);
      queue(files, pl, p);
    } else {
      queue([...dt.files].map((f) => [f, f.name]), pl, p);
    }
  }

  // Every file under a dropped folder, with its path.
  async function walk(entry, prefix, out) {
    const at = prefix ? `${prefix}/${entry.name}` : entry.name;
    if (entry.isFile) {
      const file = await new Promise((resolve) => entry.file(resolve, () => resolve(null)));
      if (file) out.push([file, at]);
    } else if (entry.isDirectory) {
      const reader = entry.createReader();
      for (;;) {
        const batch = await new Promise((resolve) => reader.readEntries(resolve, () => resolve([])));
        if (!batch.length) break;
        for (const e of batch) await walk(e, at, out);
      }
    }
  }

  // Uploads go in parts; a part cut off is sent again from where the
  // server's copy ends, after a pause. An upload not finished is noted in
  // this browser, to resume when the same file is chosen again (the server
  // keeps it a day).
  const PART = 16 << 20;
  const RETRIES = 8;
  const keyOf = (file, name, pl, p) => [pl, p, name, file.size, file.lastModified].join('\u0000');

  function pending() {
    return stored('files.uploads', []);
  }

  function notePending(u) {
    const list = pending().filter((x) => x.key !== u.key);
    if (u.upId && !['done', 'cancelled'].includes(u.state)) {
      list.push({ key: u.key, place: u.place, path: u.path, name: u.name, size: u.file.size, conflict: u.conflict, id: u.upId, sent: u.sent });
    }
    store('files.uploads', list.slice(-50));
  }

  // Adds [file, relative name] pairs to the upload queue, into folder p of
  // place pl; asks first if names are taken in the folder shown. One cut
  // off before (the same file, to the same folder) goes on where it ended.
  async function queue(files, pl, p) {
    if (!files.length) return;
    const before = new Map(pending().map((x) => [x.key, x]));
    let conflict = 'refuse';
    if (pl === place && p === path) {
      const here = new Set(entries.map((e) => e.name));
      const fresh = files.filter(([f, n]) => !before.has(keyOf(f, n, pl, p)));
      const taken = [...new Set(fresh.map(([, n]) => n.split('/')[0]))].filter((n) => here.has(n));
      if (taken.length) {
        conflict = await askConflict(taken);
        if (!conflict) return;
      }
    }
    for (const [file, name] of files) {
      const key = keyOf(file, name, pl, p);
      const old = before.get(key);
      const busy = uploads.find((u) => u.key === key && ['waiting', 'sending', 'paused'].includes(u.state));
      if (busy) {
        busy.file = file;
        if (busy.state === 'paused') {
          busy.state = 'waiting';
          busy.tries = 0;
        }
        continue;
      }
      uploads.push({
        id: nextUpload++, key, file, name, place: pl, path: p, conflict: old?.conflict || conflict,
        state: 'waiting', sent: 0, part: 0, upId: old?.id || null, tries: 0, error: '', xhr: null,
        resumed: Boolean(old),
      });
    }
    $('fb-transfers').hidden = false;
    pump();
    renderTransfers();
  }

  function pump() {
    const running = uploads.filter((u) => u.state === 'sending').length;
    for (const u of uploads.filter((x) => x.state === 'waiting').slice(0, Math.max(0, MAX_PARALLEL - running))) start(u);
  }

  // Starts (or goes on with) an upload: first asks how much of it the
  // server has, if it began before.
  async function start(u) {
    u.state = 'sending';
    renderTransfers();
    if (u.upId) {
      const [ok, body] = await getJson(`/api/files/upload?${new URLSearchParams({ place: u.place, id: u.upId })}`);
      if (ok) u.sent = body.received;
      else if (u.resumed) {
        // Gone on the server (a day old, or removed): from the start.
        u.upId = null;
        u.sent = 0;
      }
    }
    sendPart(u);
  }

  function sendPart(u) {
    if (u.state !== 'sending') return;
    const size = u.file.size;
    // The first request sends nothing, to get the upload's name on the
    // server: a first part cut off can then be resumed too.
    const end = u.upId || !size ? Math.min(size, u.sent + PART) : 0;
    const q = new URLSearchParams({ place: u.place, path: u.path, name: u.name, conflict: u.conflict, size, offset: u.sent });
    if (u.upId) q.set('id', u.upId);
    const xhr = new XMLHttpRequest();
    u.xhr = xhr;
    u.part = 0;
    xhr.open('POST', `/api/files/upload?${q}`);
    xhr.setRequestHeader('X-Paritas-CSRF', session.csrf || '');
    xhr.setRequestHeader('Content-Type', 'application/octet-stream');
    xhr.upload.onprogress = (ev) => {
      u.part = ev.loaded;
      renderTransfersSoon();
    };
    xhr.onload = () => {
      u.xhr = null;
      u.part = 0;
      let body = {};
      try {
        body = JSON.parse(xhr.responseText);
      } catch {
        body = { error: `The web server answered ${xhr.status}.` };
      }
      if (xhr.status === 401) endSession();
      if (body.id) u.upId = body.id;
      if (typeof body.received === 'number') u.sent = body.received;
      if (xhr.status === 200 && body.name) {
        u.state = 'done';
        u.sent = size;
        u.got = body.name;
        notePending(u);
        finished(u);
        return;
      }
      if (xhr.status === 200 || (xhr.status === 409 && typeof body.received === 'number')) {
        u.tries = 0;
        notePending(u);
        sendPart(u);
        return;
      }
      if (xhr.status === 400 && body.id) {
        // Cut off on the way: the rest, after a pause.
        retry(u, body.error);
        return;
      }
      u.state = 'failed';
      u.error = capitalise(body.error || 'not uploaded.');
      if (u.upId) discard(u);
      finished(u);
    };
    xhr.onerror = () => {
      u.xhr = null;
      u.part = 0;
      retry(u, 'Lost contact with the web server.');
    };
    xhr.onabort = () => {
      u.xhr = null;
    };
    xhr.send(u.file.slice(u.sent, end));
    renderTransfers();
  }

  // Tries a part again after a pause that grows; after a few, waits for
  // Resume.
  function retry(u, why) {
    if (u.state !== 'sending') return;
    u.tries += 1;
    notePending(u);
    if (u.tries > RETRIES) {
      u.state = 'paused';
      u.error = `${why} Paused: Resume goes on where it stopped.`;
      finished(u);
      return;
    }
    u.error = `${why} Trying again…`;
    renderTransfers();
    setTimeout(() => {
      if (u.state === 'sending') start(u);
    }, Math.min(30_000, 1000 * 2 ** (u.tries - 1)));
  }

  // Removes an upload's part on the server, and forgets it here.
  function discard(u) {
    if (u.upId) post('/api/files/upload/abort', { place: u.place, id: u.upId });
    u.upId = null;
    notePending(u);
  }

  function cancel(u) {
    const was = u.state;
    u.state = 'cancelled';
    if (u.xhr) u.xhr.abort();
    if (was !== 'waiting' || u.upId) discard(u);
    finished(u);
  }

  function finished(u) {
    pump();
    renderTransfers();
    // The folder shown got a file, or a folder of them.
    if (u.state === 'done' && route === 'files' && u.place === place && u.path === path) refreshSoon();
  }

  let refreshTimer = null;
  function refreshSoon() {
    clearTimeout(refreshTimer);
    refreshTimer = setTimeout(refresh, 300);
  }

  let transfersTimer = null;
  function renderTransfersSoon() {
    if (transfersTimer) return;
    transfersTimer = setTimeout(() => {
      transfersTimer = null;
      renderTransfers();
    }, 250);
  }

  function progressRow(title, detail, value, max, tone, action) {
    const bar = el('progress', { max: max || 1, value: value || 0 });
    bar.setAttribute('aria-label', title);
    return el(
      'li',
      { className: `fb-transfer ${tone || ''}` },
      el('div', { className: 'fb-transfer-text' }, el('strong', {}, title), el('span', { className: 'muted' }, detail)),
      tone === 'busy' ? bar : null,
      action,
    );
  }

  function renderTransfers() {
    const rows = [];
    for (const j of [...jobs].reverse()) {
      const busy = j.state === 'running';
      const detail = busy
        ? j.bytes_total
          ? `${human(j.bytes_done)} of ${human(j.bytes_total)}`
          : j.items_total
            ? `${j.items_done} of ${j.items_total} items`
            : j.kind === 'fetch'
              ? `${human(j.bytes_done)} so far`
              : 'Counting…'
        : `${j.message || capitalise(j.state)}${j.skipped?.length ? ` · left out: ${j.skipped.join(', ')}` : ''}`;
      let action = null;
      if (busy) {
        action = el('button', { type: 'button', className: 'button small secondary' }, 'Cancel');
        action.addEventListener('click', async () => {
          action.disabled = true;
          await post('/api/files/cancel', { id: j.id });
          pollJobs(true);
        });
      } else if (undoable(j)) {
        const left = Math.max(1, Math.round((j.undo_until - serverNow()) / 60));
        action = el('button', { type: 'button', className: 'button small secondary', title: `For ${left} more minute${left === 1 ? '' : 's'}` }, 'Undo');
        action.addEventListener('click', () => {
          action.disabled = true;
          undo(j);
        });
      }
      const tone = busy ? 'busy' : j.state === 'done' ? 'ok' : j.state === 'cancelled' ? '' : 'crit';
      rows.push(progressRow(j.what, detail, j.bytes_total ? j.bytes_done : j.items_done, j.bytes_total || j.items_total, tone, action));
    }
    for (const u of [...uploads].reverse()) {
      const where = `${rootOf(u.place)?.label || u.place}${u.path ? `/${u.path}` : ''}`;
      const sent = u.sent + (u.part || 0);
      let detail;
      let tone = '';
      let action = null;
      if (u.state === 'sending' || u.state === 'waiting') {
        tone = 'busy';
        detail =
          u.state === 'waiting'
            ? `Waiting · to ${where}`
            : `${human(sent)} of ${human(u.file.size)} · to ${where}${u.error ? ` · ${u.error}` : ''}`;
        action = el('button', { type: 'button', className: 'button small secondary' }, 'Cancel');
        action.addEventListener('click', () => cancel(u));
      } else if (u.state === 'paused') {
        tone = 'crit';
        detail = `${human(u.sent)} of ${human(u.file.size)} · ${u.error}`;
        action = el('span', { className: 'fb-actions' });
        const go = el('button', { type: 'button', className: 'button small secondary' }, 'Resume');
        go.addEventListener('click', () => {
          u.state = 'waiting';
          u.tries = 0;
          u.error = '';
          pump();
          renderTransfers();
        });
        const stop = el('button', { type: 'button', className: 'button small secondary' }, 'Cancel');
        stop.addEventListener('click', () => cancel(u));
        action.append(go, stop);
      } else if (u.state === 'done') {
        tone = 'ok';
        detail = `Uploaded to ${where}${u.got && u.got !== u.name.split('/').pop() ? ` as ${u.got}` : ''}`;
      } else if (u.state === 'failed') {
        tone = 'crit';
        detail = u.error;
      } else detail = 'Cancelled';
      rows.push(progressRow(`Upload ${u.name}`, detail, sent, u.file.size, tone, action));
    }
    // Cut off in an earlier visit: resumed by choosing the same file.
    const here = new Set(uploads.map((u) => u.key));
    for (const x of pending().filter((x) => !here.has(x.key))) {
      const where = `${rootOf(x.place)?.label || x.place}${x.path ? `/${x.path}` : ''}`;
      const action = el('span', { className: 'fb-actions' });
      const go = el('button', { type: 'button', className: 'button small secondary' }, 'Resume…');
      go.addEventListener('click', () => {
        resuming = x;
        $('fb-resume-input').click();
      });
      const drop = el('button', { type: 'button', className: 'button small secondary' }, 'Discard');
      drop.addEventListener('click', () => {
        post('/api/files/upload/abort', { place: x.place, id: x.id });
        store('files.uploads', pending().filter((y) => y.key !== x.key));
        renderTransfers();
      });
      action.append(go, drop);
      rows.push(
        progressRow(
          `Upload ${x.name}`,
          `Cut off at ${human(x.sent || 0)} of ${human(x.size)} · to ${where} · choose the same file to go on`,
          x.sent || 0,
          x.size,
          'crit',
          action,
        ),
      );
    }
    $('fb-queue').replaceChildren(...rows);
    $('fb-transfers').hidden = !rows.length;
    const active = uploads.filter((u) => u.state === 'sending' || u.state === 'waiting').length + jobs.filter((j) => j.state === 'running').length;
    setMark('files', active ? String(active) : '', active ? 'busy' : '');
  }

  // The upload of an earlier visit to resume, once its file is chosen.
  let resuming = null;

  function clearFinished() {
    for (let i = uploads.length - 1; i >= 0; i--) {
      if (!['sending', 'waiting', 'paused'].includes(uploads[i].state)) uploads.splice(i, 1);
    }
    cleared = new Set(jobs.filter((j) => j.state !== 'running').map((j) => j.id));
    jobs = jobs.filter((j) => j.state === 'running');
    renderTransfers();
  }

  let cleared = new Set();
  // A job started here: the folder is read again once none is going.
  let awaiting = false;

  // The server's jobs: read every second while one runs, else on the page.
  async function pollJobs(now) {
    clearTimeout(jobsTimer);
    if (!session.logged_in) return;
    if (!now && route !== 'files' && !jobs.some((j) => j.state === 'running')) return;
    const [ok, body] = await getJson('/api/files/jobs');
    if (ok) {
      if (body.now) skew = body.now - Date.now() / 1000;
      const before = new Map(jobs.map((j) => [j.id, j.state]));
      jobs = (body.jobs || []).filter((j) => !cleared.has(j.id));
      const going = jobs.some((j) => j.state === 'running');
      const ended = jobs.some((j) => before.get(j.id) === 'running' && j.state !== 'running') || (awaiting && !going);
      if (!going) awaiting = false;
      if (ended && route === 'files') refresh();
      renderTransfers();
    }
    const running = jobs.some((j) => j.state === 'running');
    if (running || route === 'files') jobsTimer = setTimeout(() => pollJobs(false), running ? 1000 : 5000);
  }

  window.addEventListener('beforeunload', (ev) => {
    // Closing pauses them: each can be resumed by choosing its file again.
    if (uploads.some((u) => u.state === 'sending' || u.state === 'waiting')) {
      ev.preventDefault();
      ev.returnValue = '';
    }
  });

  // --- Menus ---

  // A menu at (x, y) of [label, action, focus first] items (null: a line).
  let menuReturn = null;

  function showMenu(x, y, items) {
    const menu = $('fb-menu');
    menuReturn = document.activeElement;
    menu.replaceChildren(
      ...items.map((it) => {
        if (!it) return el('li', { role: 'separator', className: 'fb-menu-line' });
        const [label, action, , checked] = it;
        const b = el('button', { type: 'button', role: checked === undefined ? 'menuitem' : 'menuitemcheckbox', tabIndex: -1 }, label);
        if (checked !== undefined) b.setAttribute('aria-checked', String(checked));
        b.addEventListener('click', () => {
          closeMenu();
          action();
        });
        return el('li', { role: 'none' }, b);
      }),
    );
    menu.hidden = false;
    const w = menu.offsetWidth;
    const h = menu.offsetHeight;
    menu.style.left = `${Math.max(4, Math.min(x, window.innerWidth - w - 4))}px`;
    menu.style.top = `${Math.max(4, Math.min(y, window.innerHeight - h - 4))}px`;
    const first = items.findIndex((it) => it && it[2]);
    const buttons = menu.querySelectorAll('button');
    (buttons[first >= 0 ? items.slice(0, first).filter(Boolean).length : 0] || buttons[0])?.focus();
  }

  function closeMenu() {
    const menu = $('fb-menu');
    if (menu.hidden) return;
    menu.hidden = true;
    if (menuReturn && document.contains(menuReturn)) menuReturn.focus({ preventScroll: true });
    menuReturn = null;
  }

  $('fb-menu').addEventListener('keydown', (ev) => {
    const buttons = [...$('fb-menu').querySelectorAll('button')];
    const i = buttons.indexOf(document.activeElement);
    if (ev.key === 'ArrowDown' || ev.key === 'ArrowUp') {
      ev.preventDefault();
      const n = buttons.length;
      buttons[(i + (ev.key === 'ArrowDown' ? 1 : n - 1)) % n].focus();
    } else if (ev.key === 'Home' || ev.key === 'End') {
      ev.preventDefault();
      buttons[ev.key === 'Home' ? 0 : buttons.length - 1].focus();
    } else if (ev.key === 'Escape' || ev.key === 'Tab') {
      ev.preventDefault();
      closeMenu();
    }
  });
  document.addEventListener('mousedown', (ev) => {
    if (!ev.target.closest?.('#fb-menu')) closeMenu();
  });
  window.addEventListener('blur', closeMenu);
  window.addEventListener('resize', closeMenu);
  window.addEventListener('hashchange', closeMenu);

  function itemMenu(x, y) {
    const sel = chosen();
    if (!sel.length) return;
    const one = sel.length === 1 ? sel[0] : null;
    const items = [];
    if (one && one.kind === 'dir') items.push(['Open', () => open(one), true]);
    if (one && one.kind === 'file') items.push(['Download', () => download(sel), true]);
    if (sel.some((e) => e.kind === 'file' || e.kind === 'dir') && !(one && one.kind === 'file')) {
      items.push([one ? 'Download as a zip' : 'Download as one zip', () => download(sel), !one]);
    }
    const old = inSnapshots();
    if ((inBin() && can('/api/share/bin/restore')) || (old && path)) items.push(['Put Back', () => putBack(sel)]);
    if (one && !isLocked()) items.push(['Rename…', () => openName('rename', one)]);
    items.push(['Copy to…', () => openChoose('copy')]);
    if (!isLocked()) items.push(['Move to…', () => openChoose('move')]);
    items.push(null);
    if (one && isDiskImage(one) && can('/api/files/write')) items.push(['Write to a disk…', () => openWrite(one)], null);
    if (!isLocked()) items.push(['Delete…', askDelete], null);
    items.push(['Details', () => setDetails(true)]);
    showMenu(x, y, items);
  }

  function folderMenu(x, y) {
    const writable = rootOf(place) && !isDiskTop(place, path) && !isLocked();
    showMenu(x, y, [
      ...(writable
        ? [
            ['New folder…', () => openName('folder'), true],
            ['Upload files…', () => $('fb-file-input').click()],
            ['Upload a folder…', () => $('fb-folder-input').click()],
            ...(can('/api/files/fetch') ? [['Download from a URL…', openUrl]] : []),
            null,
          ]
        : []),
      ['Select all', () => {
        selected = new Set(shown.map((e) => e.name));
        render();
      }],
      ['Refresh', refresh],
      ['Details', () => setDetails(true)],
    ]);
  }

  function viewMenu(x, y) {
    const set = (k, v) => () => {
      view[k] = v;
      saveView();
      render();
    };
    showMenu(x, y, [
      ['List', set('mode', 'list'), view.mode === 'list', view.mode === 'list'],
      ['Icons', set('mode', 'icons'), view.mode === 'icons', view.mode === 'icons'],
      null,
      ['Sort by name', set('sort', 'name'), false, view.sort === 'name'],
      ['Sort by size', set('sort', 'size'), false, view.sort === 'size'],
      ['Sort by type', set('sort', 'type'), false, view.sort === 'type'],
      ['Sort by date modified', set('sort', 'date'), false, view.sort === 'date'],
      null,
      ['Ascending', set('desc', false), false, !view.desc],
      ['Descending', set('desc', true), false, view.desc],
      null,
      ['Show file extensions', set('ext', !view.ext), false, view.ext],
      ['Show hidden files', set('hidden', !view.hidden), false, view.hidden],
    ]);
  }

  function setDetails(on) {
    detailsOpen = on;
    renderDetails();
  }

  // --- Keyboard ---

  $('fb-list').addEventListener('keydown', (ev) => {
    if ((ev.ctrlKey || ev.metaKey) && !ev.shiftKey && ev.key.toLowerCase() === 'z') {
      ev.preventDefault();
      undoLatest();
      return;
    }
    if (!shown.length && !['Backspace'].includes(ev.key)) return;
    const cols = view.mode === 'icons' ? tilesPerRow() : 1;
    const move = (to) => {
      ev.preventDefault();
      to = Math.max(0, Math.min(shown.length - 1, to));
      if (ev.shiftKey) {
        if (anchor === null) anchor = shown[cursor].name;
        const a = shown.findIndex((x) => x.name === anchor);
        const [lo, hi] = a < to ? [a, to] : [to, a];
        selected = new Set(shown.slice(lo, hi + 1).map((e) => e.name));
      } else if (!(ev.ctrlKey || ev.metaKey)) {
        selected = new Set([shown[to].name]);
        anchor = shown[to].name;
      }
      cursor = to;
      drawUpTo(to);
      marks();
      $('fb-list').querySelector('.fb-cursor')?.scrollIntoView({ block: 'nearest' });
    };
    const e = shown[cursor];
    switch (ev.key) {
      case 'ArrowDown':
        return move(cursor + cols);
      case 'ArrowUp':
        return move(cursor - cols);
      case 'ArrowRight':
        if (cols > 1) return move(cursor + 1);
        return;
      case 'ArrowLeft':
        if (cols > 1) return move(cursor - 1);
        return;
      case 'Home':
        return move(0);
      case 'End':
        return move(shown.length - 1);
      case ' ':
        ev.preventDefault();
        if (selected.has(e.name)) selected.delete(e.name);
        else selected.add(e.name);
        anchor = e.name;
        marks();
        return;
      case 'Enter':
        ev.preventDefault();
        if (e) open(e);
        return;
      case 'Backspace':
        ev.preventDefault();
        if (path) go(place, parentOf(path));
        return;
      case 'Delete':
        ev.preventDefault();
        askDelete();
        return;
      case 'F2':
        ev.preventDefault();
        if (chosen().length === 1 && !isLocked()) openName('rename', chosen()[0]);
        return;
      case 'Escape':
        selected = new Set();
        marks();
        return;
      case 'ContextMenu':
      case 'F10':
        if (ev.key === 'F10' && !ev.shiftKey) return;
        ev.preventDefault();
        if (!selected.size && e) selected = new Set([e.name]);
        render();
        {
          const node = $('fb-list').querySelector('.fb-cursor') || $('fb-list');
          const r = node.getBoundingClientRect();
          itemMenu(r.left + 24, r.top + r.height / 2);
        }
        return;
      default:
        if ((ev.ctrlKey || ev.metaKey) && ev.key.toLowerCase() === 'a') {
          ev.preventDefault();
          selected = new Set(shown.map((x) => x.name));
          marks();
        }
    }
  });

  function tilesPerRow() {
    const tiles = $('fb-list').querySelectorAll('.fb-tile');
    if (tiles.length < 2) return 1;
    const top = tiles[0].offsetTop;
    let n = 0;
    for (const t of tiles) {
      if (t.offsetTop !== top) break;
      n += 1;
    }
    return Math.max(1, n);
  }

  // --- Wiring ---

  $('fb-list').addEventListener('click', (ev) => {
    // A click on nothing clears the choice.
    if (ev.target === $('fb-list') || ev.target.classList.contains('fb-tiles') || ev.target.classList.contains('fb-empty')) {
      selected = new Set();
      marks();
    }
  });
  $('fb-list').addEventListener('contextmenu', (ev) => {
    if (ev.target.closest('[data-index]')) return;
    ev.preventDefault();
    folderMenu(ev.clientX, ev.clientY);
  });

  // Files dragged in from the computer: the whole folder shows where they
  // go.
  const main = $('fb-main');
  let dragDepth = 0;
  main.addEventListener('dragenter', (ev) => {
    if (!ev.dataTransfer.types.includes('Files') || !rootOf(place)) return;
    dragDepth += 1;
    $('fb-drop').hidden = false;
  });
  main.addEventListener('dragleave', () => {
    dragDepth = Math.max(0, dragDepth - 1);
    if (!dragDepth) $('fb-drop').hidden = true;
  });
  main.addEventListener('dragover', (ev) => {
    if (!ev.dataTransfer.types.includes('Files') || !rootOf(place)) return;
    ev.preventDefault();
    ev.dataTransfer.dropEffect = 'copy';
  });
  main.addEventListener('drop', (ev) => {
    dragDepth = 0;
    $('fb-drop').hidden = true;
    if (!ev.dataTransfer.types.includes('Files') || !rootOf(place)) return;
    ev.preventDefault();
    if (isDiskTop(place, path)) {
      showNotice('warn', 'Open a share\'s folder on the disk to upload into it.');
      return;
    }
    dropped(ev.dataTransfer, place, path);
  });
  // Dropped anywhere else on the page, a file is not opened in its place.
  window.addEventListener('dragover', (ev) => {
    if (ev.dataTransfer?.types.includes('Files')) ev.preventDefault();
  });
  window.addEventListener('drop', (ev) => {
    if (ev.dataTransfer?.types.includes('Files')) ev.preventDefault();
  });

  $('fb-file-input').addEventListener('change', (ev) => {
    const files = [...ev.target.files].map((f) => [f, f.name]);
    ev.target.value = '';
    queue(files, place, path);
  });
  $('fb-resume-input').addEventListener('change', (ev) => {
    const file = ev.target.files[0];
    ev.target.value = '';
    const x = resuming;
    resuming = null;
    if (!file || !x) return;
    const name = x.name.split('/').pop();
    if (file.name !== name || file.size !== x.size) {
      showNotice('crit', `That is not ${name} (${human(x.size)}): choose the same file.`);
      return;
    }
    // The browser may give another date: the note is moved to this one.
    const key = keyOf(file, x.name, x.place, x.path);
    store('files.uploads', [...pending().filter((y) => y.key !== x.key), { ...x, key }]);
    queue([[file, x.name]], x.place, x.path);
  });
  $('fb-folder-input').addEventListener('change', (ev) => {
    const files = [...ev.target.files].map((f) => [f, f.webkitRelativePath || f.name]);
    ev.target.value = '';
    queue(files, place, path);
  });

  const below = (b) => {
    const r = b.getBoundingClientRect();
    return [r.left, r.bottom + 4];
  };
  $('fb-new-folder').addEventListener('click', () => openName('folder'));
  $('fb-upload').addEventListener('click', (ev) => {
    const [x, y] = below(ev.currentTarget);
    showMenu(x, y, [
      ['Upload files…', () => $('fb-file-input').click(), true],
      ['Upload a folder…', () => $('fb-folder-input').click()],
      ...(can('/api/files/fetch') ? [['Download from a URL…', openUrl]] : []),
    ]);
  });
  $('fb-view').addEventListener('click', (ev) => viewMenu(...below(ev.currentTarget)));
  $('fb-clear').addEventListener('click', () => {
    selected = new Set();
    marks();
  });
  $('fb-empty-bin').addEventListener('click', emptyBin);
  $('fb-details-close').addEventListener('click', () => setDetails(false));
  $('fb-transfers-clear').addEventListener('click', clearFinished);
  $('fb-selbar').addEventListener('click', (ev) => {
    const act = ev.target.closest('[data-fb-act]')?.dataset.fbAct;
    const sel = chosen();
    if (act === 'download') download(sel);
    else if (act === 'putback') putBack(sel);
    else if (act === 'rename' && sel.length === 1) openName('rename', sel[0]);
    else if (act === 'copy' || act === 'move') openChoose(act);
    else if (act === 'delete') askDelete();
    else if (act === 'details') setDetails(!detailsOpen);
  });
  $('fb-name-form').addEventListener('submit', submitName);
  $('fb-name').addEventListener('input', () => {
    if (naming?.confirmExt) {
      naming.confirmExt = false;
      $('fb-name-ext').hidden = true;
      $('fb-name-submit').textContent = 'Rename';
    }
  });
  $('fb-delete-form').addEventListener('submit', submitDelete);
  $('fb-delete-now').addEventListener('change', () => {
    $('fb-delete-final').hidden = !$('fb-delete-now').checked;
    $('fb-delete-undo').hidden = $('fb-delete-now').checked;
  });
  $('fb-url-form').addEventListener('submit', submitUrl);
  $('fb-url-cancel').addEventListener('click', () => $('fb-url-dialog').close());
  $('fb-write-form').addEventListener('submit', submitWrite);
  $('fb-write-cancel').addEventListener('click', () => $('fb-write-dialog').close());
  $('fb-write-disk').addEventListener('change', () => {
    $('fb-write-name').textContent = $('fb-write-disk').value || 'the disk';
  });
  $('fb-choose-form').addEventListener('submit', submitChoose);

  // For app.js: show the page, forget it at logout, and keep jobs read.
  window.paritasFiles = {
    show,
    clear() {
      roots = [];
      entries = [];
      selected = new Set();
      place = null;
      $('fb').hidden = true;
      clearTimeout(jobsTimer);
    },
    roots: async () => {
      await loadRoots();
      return roots;
    },
    hashFor,
  };
  if (route === 'files') show(location.hash.replace(/^#\/?files\/?/, ''));
})();
