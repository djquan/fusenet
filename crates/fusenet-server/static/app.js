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
    say(xhr.responseText.trim().slice(0, 300) || `The server answered ${xhr.status}.`);
  });
  body.addEventListener('htmx:sendError', () => {
    say('The server did not answer. Check that fusenet is running.');
  });

  // The link form is empty again once its link was taken.
  body.addEventListener('htmx:afterRequest', (event) => {
    const { elt, successful } = event.detail;
    if (successful && elt.id === 'add-form') elt.reset();
  });

  // A menu closes when you press anywhere else.
  document.addEventListener('click', (event) => {
    for (const menu of document.querySelectorAll('details.menu[open]')) {
      if (!menu.contains(event.target)) menu.open = false;
    }
  });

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

  body.addEventListener('htmx:sseMessage', (event) => {
    if (event.detail.type !== 'numbers') return;
    try {
      apply(JSON.parse(event.detail.data));
    } catch (error) {
      console.error('a numbers message that does not parse', error);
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
