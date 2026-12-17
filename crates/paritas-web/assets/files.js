// The Files page: browse the shares, the array's disks and the unassigned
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
    const r = rootOf(place);
    $('fb-new-folder').disabled = !r;
    $('fb-upload').disabled = !r;
    if (view.mode === 'list') renderRows(list);
    else renderTiles(list);
    renderSelection();
  }

  function renderPlaces() {
    const groups = [
      ['share/', 'Shares', 'share'],
      ['disk/', 'Array disks', 'disk'],
      ['unassigned/', 'Unassigned disks', 'usb'],
    ];
    const items = [];
    for (const [prefix, title, kind] of groups) {
      const these = roots.filter((r) => r.place.startsWith(prefix));
      if (!these.length) continue;
      items.push(el('li', { className: 'fb-places-title' }, title));
      for (const r of these) {
        const a = el('a', { href: hashFor(r.place, ''), className: 'fb-place' }, icon(kind, 18), el('span', { className: 'fb-place-name' }, r.label));
        if (r.place === place) a.setAttribute('aria-current', 'page');
        a.title = `${r.path} · ${human(r.free)} free of ${human(r.bytes)}`;
        const free = el('meter', { min: 0, max: r.bytes || 1, value: r.bytes - r.free, high: r.bytes * 0.9 });
        free.setAttribute('aria-label', `${r.label}: ${human(r.free)} free`);
        a.append(free);
        dropTarget(a, r.place, '');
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
    parts.forEach((name, i) => pills.push([name, parts.slice(0, i + 1).join('/')]));
    list.replaceChildren(
      ...pills.map(([label, at], i) => {
        const last = i === pills.length - 1;
        const b = el('button', { type: 'button', className: 'fb-pill' }, label);
        if (last) b.setAttribute('aria-current', 'location');
        b.addEventListener('click', () => onPick(pl, at));
        if (drops) dropTarget(b, pl, at);
        return el('li', {}, b);
      }),
    );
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
    return el('div', { className: `fb-cell ${extra || ''}`, role: 'columnheader' }, b);
  }

  function allBox() {
    const box = el('input', { type: 'checkbox', className: 'fb-check' });
    box.setAttribute('aria-label', 'Select all');
    box.checked = shown.length > 0 && shown.every((e) => selected.has(e.name));
    box.indeterminate = !box.checked && shown.some((e) => selected.has(e.name));
    box.addEventListener('change', () => {
      selected = box.checked ? new Set(shown.map((e) => e.name)) : new Set();
      render();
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
    const rows = shown.map((e, i) =>
      item(
        e,
        i,
        'fb-row',
        el('div', { className: 'fb-cell fb-c-check', role: 'gridcell' }, rowBox(e)),
        el('div', { className: 'fb-cell fb-c-name', role: 'gridcell' }, icon(typeOf(e)), el('span', { className: 'fb-name', title: e.name }, displayName(e))),
        el('div', { className: 'fb-cell fb-c-size num', role: 'gridcell' }, e.kind === 'dir' ? '—' : human(e.bytes)),
        el('div', { className: 'fb-cell fb-c-type', role: 'gridcell' }, typeLabel(e)),
        el('div', { className: 'fb-cell fb-c-date', role: 'gridcell' }, when(e.modified)),
        el('div', { className: 'fb-cell fb-c-more', role: 'gridcell' }, moreButton(e)),
      ),
    );
    list.replaceChildren(head, ...(rows.length ? rows : [emptyNote()]));
  }

  function renderTiles(list) {
    const bar = el('div', { className: 'fb-tiles-head' }, el('label', { className: 'check-line' }, allBox(), ' Select all'));
    const tiles = shown.map((e, i) => {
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
    });
    list.replaceChildren(bar, el('div', { className: 'fb-tiles' }, ...(tiles.length ? tiles : [emptyNote()])));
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
      render();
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
        render();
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
      render();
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
        render();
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
      const e = shown[Number(node.dataset.index)];
      node.setAttribute('aria-selected', String(selected.has(e.name)));
      const box = node.querySelector('.fb-check');
      if (box) box.checked = selected.has(e.name);
    }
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
    render();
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
    bar.querySelector('[data-fb-act="rename"]').hidden = sel.length !== 1;
    bar.querySelector('[data-fb-act="download"]').hidden = !sel.some((e) => e.kind === 'file');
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

  // --- Actions ---

  function open(e) {
    if (e.kind === 'dir') go(place, join(path, e.name));
    else if (e.kind === 'file') download([e]);
  }

  function download(list) {
    const files = list.filter((e) => e.kind === 'file');
    if (files.length < list.length) {
      showNotice('warn', 'Folders are not downloaded: open one and download its files, or reach it over the network (SMB).');
    }
    files.forEach((e, i) => {
      setTimeout(() => {
        const a = el('a', { href: downloadUrl(join(path, e.name)), download: e.name, hidden: true });
        document.body.append(a);
        a.click();
        a.remove();
      }, i * 400);
    });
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
    pollJobs(true);
    $('fb-transfers').hidden = false;
    return true;
  }

  function askDelete() {
    const sel = chosen();
    if (!sel.length) return;
    $('fb-delete-title').textContent = sel.length === 1 ? `Delete ${sel[0].name}?` : `Delete ${sel.length} items?`;
    const folders = sel.filter((e) => e.kind === 'dir').length;
    $('fb-delete-intro').textContent = folders
      ? `${plural(folders, 'folder is', 'folders are')} deleted with everything in ${folders === 1 ? 'it' : 'them'}.`
      : '';
    $('fb-delete-error').textContent = '';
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
    d.close();
    await runOp({ kind: 'delete', place, items, to_path: '' });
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
        ...roots.map((r) => chooseItem(r.label, () => chooseAt(r.place, ''), r.place.startsWith('share/') ? 'share' : r.place.startsWith('disk/') ? 'disk' : 'usb')),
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
        dropped(ev.dataTransfer, pl, p);
      }
    });
  }

  function dropMenu(x, y, d, pl, p) {
    const r = rootOf(pl);
    const where = p ? p.split('/').pop() : r ? r.label : pl;
    showMenu(x, y, [
      [`Move here (${where})`, () => runOp({ kind: 'move', place: d.place, items: d.items, to_place: pl, to_path: p })],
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

  // Adds [file, relative name] pairs to the upload queue, into folder p of
  // place pl; asks first if names are taken in the folder shown.
  async function queue(files, pl, p) {
    if (!files.length) return;
    let conflict = 'refuse';
    if (pl === place && p === path) {
      const here = new Set(entries.map((e) => e.name));
      const taken = [...new Set(files.map(([, n]) => n.split('/')[0]))].filter((n) => here.has(n));
      if (taken.length) {
        conflict = await askConflict(taken);
        if (!conflict) return;
      }
    }
    for (const [file, name] of files) {
      uploads.push({ id: nextUpload++, file, name, place: pl, path: p, conflict, state: 'waiting', sent: 0, error: '', xhr: null });
    }
    $('fb-transfers').hidden = false;
    pump();
    renderTransfers();
  }

  function pump() {
    const running = uploads.filter((u) => u.state === 'sending').length;
    for (const u of uploads.filter((x) => x.state === 'waiting').slice(0, Math.max(0, MAX_PARALLEL - running))) send(u);
  }

  function send(u) {
    u.state = 'sending';
    const q = new URLSearchParams({ place: u.place, path: u.path, name: u.name, conflict: u.conflict });
    const xhr = new XMLHttpRequest();
    u.xhr = xhr;
    xhr.open('POST', `/api/files/upload?${q}`);
    xhr.setRequestHeader('X-Paritas-CSRF', session.csrf || '');
    xhr.setRequestHeader('Content-Type', 'application/octet-stream');
    xhr.upload.onprogress = (ev) => {
      u.sent = ev.loaded;
      renderTransfersSoon();
    };
    xhr.onload = () => {
      let body = {};
      try {
        body = JSON.parse(xhr.responseText);
      } catch {
        body = { error: `The web server answered ${xhr.status}.` };
      }
      if (xhr.status === 401) endSession();
      if (xhr.status === 200) {
        u.state = 'done';
        u.sent = u.file.size;
        u.got = body.name;
      } else {
        u.state = 'failed';
        u.error = capitalise(body.error || 'not uploaded.');
      }
      finished(u);
    };
    xhr.onerror = () => {
      u.state = 'failed';
      u.error = 'Lost contact with the web server.';
      finished(u);
    };
    xhr.onabort = () => {
      u.state = 'cancelled';
      finished(u);
    };
    xhr.send(u.file);
    renderTransfers();
  }

  function finished(u) {
    u.xhr = null;
    pump();
    renderTransfers();
    // The folder shown got a file, or a folder of them.
    if (route === 'files' && u.place === place && u.path === path) refreshSoon();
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
      }
      const tone = busy ? 'busy' : j.state === 'done' ? 'ok' : j.state === 'cancelled' ? '' : 'crit';
      rows.push(progressRow(j.what, detail, j.bytes_total ? j.bytes_done : j.items_done, j.bytes_total || j.items_total, tone, action));
    }
    for (const u of [...uploads].reverse()) {
      const where = `${rootOf(u.place)?.label || u.place}${u.path ? `/${u.path}` : ''}`;
      let detail;
      let tone = '';
      let action = null;
      if (u.state === 'sending' || u.state === 'waiting') {
        tone = 'busy';
        detail = u.state === 'waiting' ? `Waiting · to ${where}` : `${human(u.sent)} of ${human(u.file.size)} · to ${where}`;
        action = el('button', { type: 'button', className: 'button small secondary' }, 'Cancel');
        action.addEventListener('click', () => {
          if (u.xhr) u.xhr.abort();
          else {
            u.state = 'cancelled';
            renderTransfers();
          }
        });
      } else if (u.state === 'done') {
        tone = 'ok';
        detail = `Uploaded to ${where}${u.got && u.got !== u.name.split('/').pop() ? ` as ${u.got}` : ''}`;
      } else if (u.state === 'failed') {
        tone = 'crit';
        detail = u.error;
      } else detail = 'Cancelled';
      rows.push(progressRow(`Upload ${u.name}`, detail, u.sent, u.file.size, tone, action));
    }
    $('fb-queue').replaceChildren(...rows);
    $('fb-transfers').hidden = !rows.length;
    const active = uploads.filter((u) => u.state === 'sending' || u.state === 'waiting').length + jobs.filter((j) => j.state === 'running').length;
    setMark('files', active ? String(active) : '', active ? 'busy' : '');
  }

  function clearFinished() {
    for (let i = uploads.length - 1; i >= 0; i--) {
      if (!['sending', 'waiting'].includes(uploads[i].state)) uploads.splice(i, 1);
    }
    cleared = new Set(jobs.filter((j) => j.state !== 'running').map((j) => j.id));
    jobs = jobs.filter((j) => j.state === 'running');
    renderTransfers();
  }

  let cleared = new Set();

  // The server's jobs: read every second while one runs, else on the page.
  async function pollJobs(now) {
    clearTimeout(jobsTimer);
    if (!session.logged_in) return;
    if (!now && route !== 'files' && !jobs.some((j) => j.state === 'running')) return;
    const [ok, body] = await getJson('/api/files/jobs');
    if (ok) {
      const before = new Map(jobs.map((j) => [j.id, j.state]));
      jobs = (body.jobs || []).filter((j) => !cleared.has(j.id));
      const ended = jobs.some((j) => before.get(j.id) === 'running' && j.state !== 'running');
      if (ended && route === 'files') refresh();
      renderTransfers();
    }
    const running = jobs.some((j) => j.state === 'running');
    if (running || route === 'files') jobsTimer = setTimeout(() => pollJobs(false), running ? 1000 : 5000);
  }

  window.addEventListener('beforeunload', (ev) => {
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
    if (sel.some((e) => e.kind === 'file')) items.push(['Download', () => download(sel), !one || one.kind !== 'dir']);
    if (one) items.push(['Rename…', () => openName('rename', one)]);
    items.push(['Copy to…', () => openChoose('copy')], ['Move to…', () => openChoose('move')], null);
    items.push(['Delete…', askDelete], null, ['Details', () => setDetails(true)]);
    showMenu(x, y, items);
  }

  function folderMenu(x, y) {
    showMenu(x, y, [
      ['New folder…', () => openName('folder'), true],
      ['Upload files…', () => $('fb-file-input').click()],
      ['Upload a folder…', () => $('fb-folder-input').click()],
      null,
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
      render();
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
        render();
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
        if (chosen().length === 1) openName('rename', chosen()[0]);
        return;
      case 'Escape':
        selected = new Set();
        render();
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
          render();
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
      render();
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
    ]);
  });
  $('fb-view').addEventListener('click', (ev) => viewMenu(...below(ev.currentTarget)));
  $('fb-clear').addEventListener('click', () => {
    selected = new Set();
    render();
  });
  $('fb-details-close').addEventListener('click', () => setDetails(false));
  $('fb-transfers-clear').addEventListener('click', clearFinished);
  $('fb-selbar').addEventListener('click', (ev) => {
    const act = ev.target.closest('[data-fb-act]')?.dataset.fbAct;
    const sel = chosen();
    if (act === 'download') download(sel);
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
