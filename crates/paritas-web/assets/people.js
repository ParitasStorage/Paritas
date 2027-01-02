// People with a login of their own: what the page shows each of them, and
// giving them one on the Users page. The server decides what a login may do
// (session.may); this only leaves out what it would refuse.
'use strict';

(() => {
  // The pages for someone who does not have all of them.
  const SHOWN = {
    viewer: [
      'dashboard', 'storage', 'storage/settings', 'storage/cache', 'storage/pools', 'storage/encryption', 'storage/unassigned', 'disk', 'shares',
      'docker', 'docker/stacks', 'docker/containers', 'docker/images', 'docker/networks', 'docker/volumes',
      'vms', 'notifications', 'packages', 'hardware', 'hardware/pci', 'hardware/usb', 'hardware/sas',
      'settings/update', 'my-login',
    ],
    user: ['files', 'my-login'],
  };
  const ROLES = {
    administrator: 'Administrator',
    viewer: 'Viewer',
    user: 'User',
  };
  const MEANS = {
    administrator: 'Does everything here, as with the web password.',
    viewer: 'Sees how the server is and changes nothing: no Console, no logs, no files, and nothing with passwords or keys in it.',
    user: 'Has the File Explorer only, with the shares they may use over SMB and the same rights there.',
    off: 'Cannot log in to this page.',
  };

  const limited = () => session.logged_in && session.role && session.role !== 'administrator';

  // Whether the login may open a page.
  const mayOpen = (page) => !limited() || (SHOWN[session.role] || []).includes(page);

  // Where the login starts, and is brought back to.
  const home = () => (limited() ? (SHOWN[session.role] || ['my-login'])[0] : 'dashboard');

  // Whether the server would answer a request, as it said itself.
  function mayAsk(url, method) {
    if (!limited() || !session.may) return true;
    const path = String(url).replace(/^https?:\/\/[^/]*/, '').split(/[?#]/)[0];
    if (!path.startsWith('/api/')) return true;
    const change = method && method !== 'GET' && method !== 'HEAD';
    if (['/api/session', '/api/login', '/api/setup'].includes(path)) return true;
    if (!change && session.role === 'viewer' && path.startsWith('/api/disk/')) return true;
    return (change ? session.may.change : session.may.see).includes(path);
  }

  // The menu, and what is on every page.
  function apply() {
    const some = limited();
    document.body.dataset.role = session.role || '';
    for (const a of document.querySelectorAll('#menu a')) a.closest('li').classList.toggle('not-theirs', !mayOpen(a.dataset.route));
    for (const group of document.querySelectorAll('#menu .group')) {
      group.classList.toggle('not-theirs', !group.querySelector('.sub-menu li:not(.not-theirs)'));
    }
    $('status-pill').hidden = !mayAsk('/api/status');
    $('role-note').hidden = !(some && session.role === 'viewer');
    if (some && session.role === 'viewer') watch();
    $('my-login-name').textContent = session.user || '';
    $('my-login-role').textContent = session.user ? `${ROLES[session.role]}. ${MEANS[session.role]}` : '';
    $('my-two-step').textContent = session.two_step ? 'Turn two-step login off…' : 'Turn two-step login on…';
  }

  // For a viewer: what would change something is left out, a setting is shown
  // and cannot be edited, and a link to a page they do not have is plain
  // text. The pages are drawn again and again, so this watches them.
  const READS = 'input[type="search"], #docker-images-unused, #docker-volumes-unused, .reads';
  function lock(root) {
    const all = (what) => [...(root.matches?.(what) ? [root] : []), ...root.querySelectorAll(what)];
    for (const field of all('input, select, textarea')) {
      if (!field.matches(READS) && !field.disabled) field.disabled = true;
    }
    for (const a of all('a[href^="#/"]')) {
      if (mayOpen(OLD_ROUTES[routeOf(a.getAttribute('href'))[0]] || routeOf(a.getAttribute('href'))[0])) continue;
      a.classList.add('not-theirs');
      a.removeAttribute('href');
    }
  }
  let watching = null;
  function watch() {
    if (watching) return;
    watching = new MutationObserver((changes) => {
      for (const c of changes) {
        if (c.type === 'attributes') lock(c.target);
        else for (const n of c.addedNodes) if (n.nodeType === 1) lock(n);
      }
    });
    const page = document.querySelector('main');
    lock(page);
    watching.observe(page, { subtree: true, childList: true, attributes: true, attributeFilter: ['disabled', 'href'] });
  }

  for (const [mine, other] of [['my-password', 'web-password-open'], ['my-two-step', 'two-step-open']]) {
    $(mine).addEventListener('click', () => $(other).click());
  }

  // ----- Users: who may log in here -----

  let whose = '';
  let had = null;

  const roleOf = (logins, name) => (logins || []).find((w) => w.name === name) || null;

  // The cell on the Users page.
  function cell(logins, name) {
    const login = roleOf(logins, name);
    const button = el('button', { type: 'button', className: 'button small' }, 'Web Login…');
    button.addEventListener('click', () => open(name, login));
    const words = login ? `${ROLES[login.role]}${login.two_step ? ', with two-step login' : ''}` : 'None';
    return [el('td', { className: login ? '' : 'muted' }, words), button];
  }

  function open(name, login) {
    whose = name;
    had = login;
    $('person-title').textContent = `Web Login of ${name}`;
    $('person-role').value = login ? login.role : 'off';
    $('person-password').value = '';
    $('person-again').value = '';
    $('person-error').textContent = '';
    sync();
    $('person-dialog').showModal();
    $('person-role').focus();
  }

  function sync() {
    const role = $('person-role').value;
    $('person-means').textContent = MEANS[role];
    $('person-passwords').hidden = role === 'off';
    $('person-password-note').textContent = had
      ? `Leave both empty to keep the password.${had.two_step ? ' A new one ends two-step login, for someone who lost their phone.' : ''}`
      : 'At least 8 characters. It is for this page only: the one for SMB stays as it is.';
  }
  $('person-role').addEventListener('change', sync);
  $('person-cancel').addEventListener('click', () => $('person-dialog').close());

  $('person-form').addEventListener('submit', async (event) => {
    event.preventDefault();
    const role = $('person-role').value;
    const password = role === 'off' ? '' : $('person-password').value;
    let problem = '';
    if (role !== 'off') {
      if (password !== $('person-again').value) problem = 'The passwords differ.';
      else if (!password && !had) problem = 'Give a password.';
      else if (password && password.length < 8) problem = 'The password must have at least 8 characters.';
    }
    $('person-error').textContent = problem;
    if (problem) return;
    $('person-save').disabled = true;
    const [ok, body] = await post('/api/user/web', { name: whose, role, ...(password ? { password } : {}) });
    $('person-save').disabled = false;
    if (!ok) {
      $('person-error').textContent = `${capitalise(body.error || 'Not changed')}.`;
      return;
    }
    $('person-dialog').close();
    showNotice('ok', `${capitalise(body.done)}.`);
    lastUsersKey = '';
    refreshUsers();
  });

  window.paritasPeople = { limited, mayOpen, mayAsk, home, apply, cell };
})();
