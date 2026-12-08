// fusenet's page script. It writes text with textContent and numbers into <progress>, and never
// builds markup: markup comes from the server, escaped by askama, and htmx swaps it in. The one
// thing it makes itself is a line of text for each file it sends (<li>, text only).
//
// The first part is the frame every page shares, and a page applies it with attributes:
//
//   hx-confirm="Delete Alpha?"      htmx asks in the page's own dialog before it sends
//   data-confirm="Delete Alpha?"    a plain form or a row's button asks the same way (the label
//                                   of the button is the dialog's yes, or data-confirm-yes)
//   data-busy="Testing…"            the button says so, and is off, while its request runs
//   HX-Trigger: {"notice": ...}     what the server answers with to have a notice shown
(() => {
  'use strict';

  const body = document.body;
  const base = body.dataset.base || '';

  // Notices. An error is red and stays until it is closed; an ok notice is teal and goes by itself.
  const notice = document.getElementById('notice');
  const noticeText = document.getElementById('notice-text');
  let hideNotice = 0;

  const say = (text, kind = 'error') => {
    if (!notice) return;
    noticeText.textContent = text;
    notice.dataset.kind = kind;
    notice.setAttribute('aria-live', kind === 'error' ? 'assertive' : 'polite');
    notice.hidden = false;
    clearTimeout(hideNotice);
    if (kind !== 'error') hideNotice = setTimeout(() => { notice.hidden = true; }, 5000);
  };
  document.getElementById('notice-close')?.addEventListener('click', () => {
    clearTimeout(hideNotice);
    notice.hidden = true;
  });

  // A request that fails says why, in the words the server gave.
  body.addEventListener('htmx:responseError', (event) => {
    const { xhr } = event.detail;
    say(xhr.responseText.trim().slice(0, 600) || `The server answered ${xhr.status}.`);
  });
  body.addEventListener('htmx:sendError', () => {
    say('The server did not answer. Check that fusenet is running.');
    lostContact();
  });
  // An answer that went well and has words to say sends them in HX-Trigger.
  body.addEventListener('notice', (event) => {
    const { kind, text } = event.detail ?? {};
    if (text) say(text, kind === 'ok' ? 'ok' : 'error');
  });

  // The link form is empty again, and its disclosure closed, once its link was taken.
  body.addEventListener('htmx:afterRequest', (event) => {
    const { elt, successful } = event.detail;
    if (!successful || elt.id !== 'add-form') return;
    elt.reset();
    elt.closest('details')?.removeAttribute('open');
  });

  // Asking before a button does what cannot be undone. One <dialog> serves every page: the
  // question is its text, and its yes button wears the verb of the button that asked.
  const dialog = document.getElementById('confirm');
  const yes = document.getElementById('confirm-yes');
  const verbOf = (trigger) => trigger?.dataset.confirmYes
    || trigger?.textContent.trim().replace(/[….]+$/, '')
    || 'Yes';
  const ask = (question, trigger) => new Promise((resolve) => {
    if (!dialog?.showModal) {
      resolve(false);
      return;
    }
    if (dialog.open) dialog.close('no');
    document.getElementById('confirm-text').textContent = question;
    yes.textContent = verbOf(trigger);
    dialog.returnValue = '';
    dialog.addEventListener('close', () => resolve(dialog.returnValue === 'yes'), { once: true });
    dialog.showModal();
  });
  dialog?.addEventListener('click', (event) => {
    const answer = event.target.closest('button[value]');
    if (answer) dialog.close(answer.value);
    else if (event.target === dialog) dialog.close('no');
  });

  // htmx asks (hx-confirm) before it sends: the request goes out when the answer is yes.
  body.addEventListener('htmx:confirm', (event) => {
    const { question, issueRequest, elt, triggeringEvent } = event.detail;
    if (!question) return;
    event.preventDefault();
    const trigger = elt.tagName === 'FORM' ? (triggeringEvent?.submitter ?? elt) : elt;
    ask(question, trigger).then((answer) => { if (answer) issueRequest(true); });
  });

  // A plain form asks (data-confirm on the form or on its button) before it posts, and posts for
  // real once the answer is yes.
  const confirmed = new WeakSet();
  document.addEventListener('submit', (event) => {
    const form = event.target;
    if (event.defaultPrevented) return;
    if (confirmed.delete(form)) return;
    const submitter = event.submitter ?? form.querySelector('[type="submit"]');
    const question = submitter?.dataset.confirm ?? form.dataset.confirm;
    if (!question) return;
    event.preventDefault();
    ask(question, submitter ?? form).then((answer) => {
      if (!answer) return;
      confirmed.add(form);
      form.requestSubmit(submitter?.form === form ? submitter : undefined);
    });
  });

  // Busy buttons: a button with data-busy says so and is off while its request runs, whether htmx
  // sends the request or the form posts for real. The page comes back from the cache (the back
  // button) with them all idle again.
  const busy = new Map();
  const setBusy = (button) => {
    if (!button?.dataset.busy || busy.has(button)) return;
    busy.set(button, button.textContent);
    button.textContent = button.dataset.busy;
    button.disabled = true;
    (button.closest('form') ?? button).setAttribute('aria-busy', 'true');
  };
  const clearBusy = (button) => {
    if (!busy.has(button)) return;
    button.textContent = busy.get(button);
    button.disabled = false;
    (button.closest('form') ?? button).removeAttribute('aria-busy');
    busy.delete(button);
  };
  const buttonOf = (event) => {
    const { elt, requestConfig } = event.detail;
    return elt.tagName === 'FORM' ? requestConfig?.triggeringEvent?.submitter : elt;
  };
  body.addEventListener('htmx:beforeRequest', (event) => setBusy(buttonOf(event)));
  body.addEventListener('htmx:afterRequest', (event) => clearBusy(buttonOf(event)));
  document.addEventListener('submit', (event) => {
    if (event.defaultPrevented) return;
    const submitter = event.submitter ?? event.target.querySelector('[type="submit"][data-busy]');
    // After the browser has read the form: a button that is off sends no value.
    setTimeout(() => setBusy(submitter), 0);
  });
  window.addEventListener('pageshow', () => {
    for (const button of [...busy.keys()]) clearBusy(button);
  });

  // The action of a row: its buttons post from here, and not from an hx-post each: a queue has
  // hundreds of rows, and htmx sets up every attribute again each time a list is swapped in. The
  // answer replaces the row (and is empty for a row that is gone).
  const act = async (url, confirmation, row, trigger) => {
    if (confirmation && !(await ask(confirmation, trigger))) return;
    const target = document.getElementById(row.id) || row;
    htmx.ajax('POST', url, { source: target, target, swap: 'outerHTML' });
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
      act(`${base}/${menu.dataset.area}/${row.id.slice(4)}/${item.dataset.act}`, item.dataset.confirm, row, item);
      return;
    }
    const button = target.closest('button[data-post]');
    if (button) {
      act(button.dataset.post, button.dataset.confirm, button.closest('li'), button);
      return;
    }
    if (menu && !menu.hidden) closeMenu();
  });

  // The menus of a page that open with a click (Pause for, Add by link, Account) close when you
  // press anywhere else, and with Escape, which puts the focus back on what opened them.
  document.addEventListener('keydown', (event) => {
    if (event.key === 'Escape') closeMenu();
  });
  document.addEventListener('click', (event) => {
    for (const details of document.querySelectorAll('details.menu[open]')) {
      if (!details.contains(event.target)) details.open = false;
    }
  });

  // The server does not answer: the live numbers say so instead of standing still as if they
  // were true, and a banner tells the visitor, until the server is heard again.
  const offline = document.getElementById('offline');
  const live = '#queue-readouts [data-f], #queue [data-f="pct"], #queue [data-f="done"], #queue [data-f="speed"], #queue [data-f="eta"]';
  let leaving = false;
  let probe = 0;
  window.addEventListener('pagehide', () => { leaving = true; });
  window.addEventListener('pageshow', () => { leaving = false; });
  const heardAgain = () => {
    if (!offline || offline.hidden) return;
    offline.hidden = true;
    clearInterval(probe);
    for (const readout of document.querySelectorAll('.stale')) {
      readout.textContent = readout.dataset.live;
      delete readout.dataset.live;
      readout.classList.remove('stale');
    }
    say('Back online.', 'ok');
  };
  const lostContact = () => {
    if (!offline || !offline.hidden || leaving) return;
    offline.hidden = false;
    for (const readout of document.querySelectorAll(live)) {
      readout.dataset.live = readout.textContent;
      readout.textContent = '–';
      readout.classList.add('stale');
    }
    // A page with no stream has nothing else to tell it the server is back.
    probe = setInterval(async () => {
      try {
        await fetch(`${base}/ping`, { cache: 'no-store' });
        heardAgain();
      } catch {
        // Still gone.
      }
    }, 4000);
  };
  body.addEventListener('htmx:sseOpen', heardAgain);
  body.addEventListener('htmx:afterRequest', (event) => {
    if (event.detail.xhr?.status > 0) heardAgain();
  });

  // Add NZB: the files of the picker, and the files dropped anywhere on the page, go to the server
  // one request each, in order. The body of a request is the file, and the server answers one
  // sentence, which is shown beside the file's name as text. The job's row arrives by the stream.
  const upload = document.getElementById('upload');
  if (upload) {
    const picker = document.getElementById('add-file');
    const results = document.getElementById('upload-answers');
    const hint = document.getElementById('drop-hint');
    const category = document.getElementById('add-cat');
    const size = (bytes) => (bytes >= 1048576 ? `${Math.round(bytes / 1048576)} MiB` : `${Math.round(bytes / 1024)} KiB`);

    const line = (file) => {
      const item = document.createElement('li');
      item.className = 'upload-answer';
      item.setAttribute('aria-busy', 'true');
      item.textContent = `${file.name}: Waiting`;
      results.append(item);
      return item;
    };
    const finish = (item, file, ok, text) => {
      item.textContent = `${file.name}: ${text}`;
      item.className = ok ? 'upload-answer upload-answer--ok' : 'upload-answer upload-answer--bad';
      item.removeAttribute('aria-busy');
    };

    const send = async (file, item) => {
      const limit = Number(upload.dataset.max);
      if (file.size > limit) {
        finish(item, file, false, `That file is larger than ${size(limit)}.`);
        return;
      }
      item.textContent = `${file.name}: Adding`;
      try {
        const query = new URLSearchParams({ name: file.name });
        if (category?.value) query.set('cat', category.value);
        const answer = await fetch(`${upload.dataset.action}?${query}`, {
          method: 'POST',
          body: file,
          credentials: 'same-origin',
          redirect: 'manual',
          headers: { 'X-CSRF-Token': upload.dataset.csrf, 'Content-Type': 'application/octet-stream' },
        });
        if (answer.type === 'opaqueredirect' || answer.status === 401) {
          location.assign(`${base}/login`);
          return;
        }
        const text = (await answer.text()).trim().slice(0, 300);
        finish(item, file, answer.ok, text || `The server answered ${answer.status}.`);
      } catch {
        finish(item, file, false, 'The server did not answer. Check that fusenet is running.');
      }
    };

    // Batches wait for each other, so that a second drop does not clear lines still at work.
    let batch = Promise.resolve();
    const addFiles = (files) => {
      const chosen = Array.from(files);
      if (!chosen.length) return;
      batch = batch.then(async () => {
        results.replaceChildren();
        const items = chosen.map(line);
        for (const [at, file] of chosen.entries()) await send(file, items[at]);
      });
    };

    document.getElementById('add-pick').addEventListener('click', () => picker.click());
    picker.addEventListener('change', () => {
      const chosen = Array.from(picker.files);
      picker.value = '';
      addFiles(chosen);
    });
    document.querySelector('.add-link')?.addEventListener('toggle', (event) => {
      if (event.target.open) document.getElementById('add-url').focus();
    });

    // Files dragged over the page raise the drop state, and a drop anywhere adds them. A drag of
    // anything else (text, a link) is the browser's own.
    const carriesFiles = (event) => Array.from(event.dataTransfer?.types ?? []).includes('Files');
    let over = 0;
    document.addEventListener('dragenter', (event) => {
      if (!carriesFiles(event)) return;
      event.preventDefault();
      over += 1;
      hint.hidden = false;
    });
    document.addEventListener('dragover', (event) => {
      if (!carriesFiles(event)) return;
      event.preventDefault();
      event.dataTransfer.dropEffect = 'copy';
    });
    document.addEventListener('dragleave', () => {
      if (over === 0) return;
      over -= 1;
      if (over === 0) hint.hidden = true;
    });
    document.addEventListener('drop', (event) => {
      if (!carriesFiles(event)) return;
      event.preventDefault();
      over = 0;
      hint.hidden = true;
      addFiles(event.dataTransfer.files);
    });
  }

  // A time is written in UTC by the server, and in the visitor's own time here, for each <time>
  // the page has and each one that is swapped in. A time under a day old is said as how long ago
  // it was, and the full time is its title.
  const ago = (seconds) => {
    if (seconds < 60) return 'just now';
    if (seconds < 3600) return `${Math.floor(seconds / 60)} min ago`;
    return `${Math.floor(seconds / 3600)} h ago`;
  };
  const localize = (root) => {
    const now = Date.now();
    for (const time of root.querySelectorAll?.('time[data-ts]') ?? []) {
      const at = new Date(Number(time.dataset.ts) * 1000);
      const age = (now - at.getTime()) / 1000;
      const text = age >= 0 && age < 86400
        ? ago(age)
        : at.toLocaleString(undefined, { dateStyle: 'medium', timeStyle: 'short' });
      if (time.textContent !== text) time.textContent = text;
      time.title = at.toLocaleString(undefined, { dateStyle: 'medium', timeStyle: 'medium' });
    }
  };
  localize(document);
  body.addEventListener('htmx:load', (event) => localize(event.target));
  setInterval(() => localize(document), 30000);

  // An indexer was added: the list is made again with the forms shut, and the focus goes back to
  // the button that opened them, where the notice says what was added.
  body.addEventListener('htmx:load', (event) => {
    if (event.target.id !== 'indexers-panel') return;
    document.querySelector('#indexer-new > summary')?.focus();
    document.querySelector('#indexers [data-fresh]')?.scrollIntoView({ block: 'nearest' });
  });

  // A form of the Indexers page that is refused answers with the form itself and a 422, with the
  // sentence on its field: that answer is swapped in, and is no error for the notice.
  body.addEventListener('htmx:beforeSwap', (event) => {
    const { xhr } = event.detail;
    if (xhr.status === 422 && xhr.getResponseHeader('X-Fragment') === '1') {
      event.detail.shouldSwap = true;
      event.detail.isError = false;
    }
  });

  // Cancel closes the edit form again.
  body.addEventListener('click', (event) => {
    const cancel = event.target.closest('button[data-act="cancel"]');
    if (cancel) document.querySelector(`button[data-act="edit"][aria-controls="${cancel.getAttribute('aria-controls')}"]`)?.click();
  });

  // The Edit button of an indexer's row opens its form below the row and reads Close while it is
  // open.
  body.addEventListener('click', (event) => {
    const edit = event.target.closest('button[data-act="edit"]');
    if (!edit) return;
    const form = document.getElementById(edit.getAttribute('aria-controls'));
    const opening = form.hidden;
    form.hidden = !opening;
    edit.setAttribute('aria-expanded', String(opening));
    edit.textContent = opening ? 'Close' : 'Edit';
    edit.setAttribute('aria-label', `${edit.textContent} ${edit.dataset.name}`);
    if (opening) form.querySelector('input')?.focus();
  });

  // The list of indexers asks for itself every 30 seconds, so that a hold counts down and ends,
  // unless a form is open or a request is at work.
  if (document.getElementById('indexers')) {
    setInterval(() => {
      const busy = document.querySelector('#indexers-panel .htmx-request, #indexer-new[open], .indexer-edit-box:not([hidden])');
      if (document.hidden || busy || !document.getElementById('indexers')) return;
      htmx.ajax('GET', location.pathname, { target: '#indexers', select: '#indexers', swap: 'outerHTML' });
    }, 30000);
  }

  // The Search form. The type picks what the form offers: Season and Episode are for a TV search,
  // and the categories are those of the type. A search that waits for its indexers says so.
  const searchForm = document.getElementById('search-form');
  if (searchForm) {
    const type = document.getElementById('search-type');
    const category = document.getElementById('search-cat');
    const indexer = document.getElementById('search-indexer');
    const status = document.getElementById('search-status');
    const followType = (changed) => {
      const kind = type.value;
      const kept = changed ? null : category.selectedOptions[0];
      for (const field of searchForm.querySelectorAll('[data-tv-only]')) {
        field.hidden = kind !== 'tv';
        for (const input of field.querySelectorAll('input')) input.disabled = kind !== 'tv';
      }
      for (const option of category.options) {
        const fits = kind === 'search' || option.value === '' || option === kept || option.dataset.types.split(' ').includes(kind);
        option.hidden = !fits;
        option.disabled = !fits;
      }
      if (category.selectedOptions[0]?.disabled) category.value = '';
    };
    type.addEventListener('change', () => followType(true));
    followType(false);
    // On a phone the filters are behind a disclosure; on a desktop they are all there.
    const filters = searchForm.querySelector('details.search-filters');
    const phone = matchMedia('(max-width: 47.5rem)');
    const fit = () => { filters.open = !phone.matches; };
    phone.addEventListener('change', fit);
    fit();
    searchForm.addEventListener('submit', () => {
      const one = indexer.value ? indexer.selectedOptions[0].textContent.replace(/ \([^)]*\)$/, '') : '';
      const count = Number(searchForm.dataset.indexers);
      status.textContent = `Searching ${one || `${count} ${count === 1 ? 'indexer' : 'indexers'}`}…`;
      status.hidden = false;
      document.getElementById('search-results')?.setAttribute('aria-busy', 'true');
    });
  }

  // Filter these results: the rows whose titles do not have every word typed are put away.
  const filterBox = document.getElementById('results-filter');
  if (filterBox) {
    const counted = document.getElementById('results-filter-count');
    filterBox.addEventListener('input', () => {
      const words = filterBox.value.toLowerCase().split(/\s+/).filter(Boolean);
      const rows = document.querySelectorAll('#results tr.release');
      let shown = 0;
      for (const row of rows) {
        const title = row.querySelector('.result-title')?.textContent.toLowerCase() ?? '';
        row.hidden = !words.every((word) => title.includes(word));
        if (!row.hidden) shown += 1;
      }
      counted.textContent = words.length ? `${shown} of ${rows.length} shown` : '';
    });
  }

  // The category a grab goes in: when one is picked, every row's Goes in says it, and Automatic
  // puts back what each release's own category says.
  const grabInto = document.getElementById('grab-into');
  if (grabInto) {
    grabInto.addEventListener('change', () => {
      const picked = grabInto.value;
      for (const cell of document.querySelectorAll('#results [data-f="lands"]')) {
        cell.dataset.own ??= cell.textContent;
        cell.textContent = picked === '' ? cell.dataset.own : (picked === '*' ? 'Default' : picked);
      }
    });
  }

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
      else heardAgain();
    } catch {
      lostContact();
    } finally {
      setTimeout(() => { asking = false; }, 5000);
    }
  });
})();
