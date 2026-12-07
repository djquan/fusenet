// fusenet's page script. It writes text with textContent and numbers into <progress>, and never
// builds markup: markup comes from the server, escaped by askama, and htmx swaps it in.
(() => {
  'use strict';

  const body = document.body;
  const base = body.dataset.base || '';
  const notice = document.getElementById('notice');
  let hideNotice = 0;

  const say = (text) => {
    if (!notice) return;
    notice.textContent = text;
    notice.hidden = false;
    clearTimeout(hideNotice);
    hideNotice = setTimeout(() => { notice.hidden = true; }, 8000);
  };

  // A request that fails says why, in the words the server gave.
  body.addEventListener('htmx:responseError', (event) => {
    const { xhr } = event.detail;
    say(xhr.responseText.trim().slice(0, 600) || `The server answered ${xhr.status}.`);
  });
  body.addEventListener('htmx:sendError', () => {
    say('The server did not answer. Check that fusenet is running.');
  });

  // The link form is empty again once its link was taken.
  body.addEventListener('htmx:afterRequest', (event) => {
    const { elt, successful } = event.detail;
    if (successful && elt.id === 'add-form') elt.reset();
  });

  // The buttons of a row post from here, and not from an hx-post each: a queue has hundreds of
  // rows, and htmx sets up every attribute again each time a list is swapped in. The answer
  // replaces the row (and is empty for a row that is gone).
  const act = (url, confirmation, row) => {
    if (confirmation && !window.confirm(confirmation)) return;
    htmx.ajax('POST', url, { source: row, target: row, swap: 'outerHTML' });
  };

  // One menu serves every row: the More button of a row puts it beside itself, and its items
  // post for that row.
  const menu = document.getElementById('row-menu');
  let menuRow = null;
  const closeMenu = () => {
    if (!menu) return;
    menu.hidden = true;
    if (menuRow) menuRow.querySelector('[data-menu]')?.setAttribute('aria-expanded', 'false');
    menuRow = null;
  };
  const openMenu = (button) => {
    menuRow = button.closest('li');
    button.setAttribute('aria-expanded', 'true');
    for (const part of menu.querySelectorAll('[data-move]')) part.hidden = button.dataset.move !== 'true';
    menu.hidden = false;
    const at = button.getBoundingClientRect();
    const left = Math.max(8, Math.min(at.right - menu.offsetWidth, window.innerWidth - menu.offsetWidth - 8));
    const room = window.innerHeight - at.bottom;
    menu.style.left = `${left}px`;
    menu.style.top = `${room > menu.offsetHeight + 8 ? at.bottom + 4 : Math.max(8, at.top - menu.offsetHeight - 4)}px`;
  };

  body.addEventListener('click', (event) => {
    const target = event.target;
    const more = target.closest('button[data-menu]');
    if (more) {
      const wasOpen = menuRow === more.closest('li') && !menu.hidden;
      closeMenu();
      if (!wasOpen) openMenu(more);
      return;
    }
    const item = menu && target.closest('#row-menu button[data-act]');
    if (item && menuRow) {
      const row = document.getElementById(menuRow.id) || menuRow;
      closeMenu();
      act(`${base}/${menu.dataset.area}/${row.id.slice(4)}/${item.dataset.act}`, item.dataset.confirm, row);
      return;
    }
    const button = target.closest('button[data-post]');
    if (button) {
      act(button.dataset.post, button.dataset.confirm, button.closest('li'));
      return;
    }
    if (menu && !menu.hidden) closeMenu();
  });
  document.addEventListener('keydown', (event) => {
    if (event.key === 'Escape') closeMenu();
  });

  // The menu of the pause button closes when you press anywhere else.
  document.addEventListener('click', (event) => {
    for (const details of document.querySelectorAll('details.menu[open]')) {
      if (!details.contains(event.target)) details.open = false;
    }
  });

  // A time is written in UTC by the server, and in the visitor's own time here, for each <time>
  // the page has and each one that is swapped in.
  const localize = (root) => {
    for (const time of root.querySelectorAll?.('time[data-ts]') ?? []) {
      const at = new Date(Number(time.dataset.ts) * 1000);
      const text = at.toLocaleString(undefined, { dateStyle: 'medium', timeStyle: 'short' });
      if (time.textContent !== text) time.textContent = text;
      time.title = at.toISOString();
    }
  };
  localize(document);
  body.addEventListener('htmx:load', (event) => localize(event.target));

  // The numbers of the live stream: a message a second at most, naming only what moved.
  const write = (root, field, text) => {
    const element = root.querySelector(`[data-f="${field}"]`);
    if (element && element.textContent !== text) element.textContent = text;
  };

  const readouts = document.getElementById('queue-readouts');
  const apply = (numbers) => {
    if (readouts) {
      for (const field of ['speed', 'left', 'size_left', 'free']) write(readouts, field, numbers[field]);
    }
    for (const [id, permille, percent, done, speed, eta] of numbers.rows) {
      const row = document.getElementById(`job-${id}`);
      if (!row) continue;
      const bar = row.querySelector('[data-f="bar"]');
      if (bar) bar.value = permille;
      write(row, 'pct', percent);
      write(row, 'done', done);
      write(row, 'speed', speed);
      write(row, 'eta', eta);
    }
  };

  // Rows that changed place: each goes after the row the server names (first when there is none).
  // The row itself is moved, not made again, so a priority change in a queue of 300 costs one
  // move. A row the page does not have, because its own Delete took it away, is skipped; a row to
  // follow that it does not have means the page's order is not the server's, and the list is
  // fetched again, once at a time.
  let fetching = false;
  const fetchList = async () => {
    if (fetching) return;
    fetching = true;
    try {
      await htmx.ajax('GET', location.href, { target: '#queue', select: '#queue', swap: 'outerHTML' });
    } finally {
      fetching = false;
    }
  };
  const place = (steps) => {
    const list = document.getElementById('queue');
    if (!list) return;
    for (const [id, after] of steps) {
      const row = document.getElementById(`job-${id}`);
      if (!row) continue;
      const anchor = after === null ? null : document.getElementById(`job-${after}`);
      if (after !== null && !anchor) {
        fetchList();
        return;
      }
      list.insertBefore(row, anchor ? anchor.nextSibling : list.firstChild);
    }
  };

  // The numbers, the ids of the jobs that left and the rows that changed place are applied here,
  // before htmx sees the message, and htmx is told not to swap it: a message that is not markup
  // has nothing to swap, and the swap costs more than the write. A row that is already gone is
  // nothing to remove.
  body.addEventListener('htmx:sseBeforeMessage', (event) => {
    const { type, data } = event.detail;
    if (type !== 'numbers' && type !== 'gone' && type !== 'place') return;
    event.preventDefault();
    try {
      const message = JSON.parse(data);
      if (type === 'numbers') apply(message);
      else if (type === 'place') place(message);
      else for (const id of message) document.getElementById(`job-${id}`)?.remove();
    } catch (error) {
      console.error(`a ${type} message that does not parse`, error);
    }
  });

  // The stream closes for good on an answer that is not 200, and the browser does not say why.
  // htmx reconnects on its own, and when it cannot, one authenticated request tells a session
  // that ended from a server that is down: only the first sends you to the login.
  let asking = false;
  body.addEventListener('htmx:sseError', async () => {
    if (asking) return;
    asking = true;
    try {
      const answer = await fetch(`${base}/native/v1/status`, { credentials: 'same-origin', cache: 'no-store' });
      if (answer.status === 401) location.assign(`${base}/login`);
    } catch {
      // The server is not there; htmx tries again, backing off.
    } finally {
      setTimeout(() => { asking = false; }, 5000);
    }
  });
})();
