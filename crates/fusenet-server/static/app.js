// fusenet's page script. It updates plain text and <progress> values. Markup comes from the
// server, escaped by askama. The live queue applies its own edits, htmx the rest. The one
// thing it makes itself is a line of text for each file it sends (<li>, text only).
//
// The first part is the frame every page shares, and a page applies it with attributes:
//
//   hx-confirm="Delete Alpha?"      htmx asks in the page's own dialog before it sends
//   data-confirm="Delete Alpha?"    a plain form or a row's button asks the same way (the label
//                                   of the button is the dialog's yes, or data-confirm-yes, and
//                                   is red unless data-confirm-safe says nothing is lost)
//   data-busy="Testing…"            the button says so, and is off, while its request runs
//   HX-Trigger: {"notice": ...}     what the server answers with to have a notice shown
(() => {
  'use strict';

  const body = document.body;
  const base = body.dataset.base || '';

  // An episode can belong to only one file. Keep the assignments visible
  // for correction instead of sending a duplicate to a conflict page.
  const pack = document.getElementById('season-pack');
  if (pack) {
    const choices = [...pack.querySelectorAll('select')];
    const update = () => {
      const counts = new Map();
      for (const { value } of choices) {
        if (value) counts.set(value, (counts.get(value) || 0) + 1);
      }
      let matched = 0;
      for (const choice of choices) {
        const count = counts.get(choice.value) || 0;
        if (count === 1) matched++;
        if (count > 1) choice.setAttribute('aria-invalid', 'true');
        else choice.removeAttribute('aria-invalid');
        choice.closest('label').querySelector('small').hidden = count <= 1;
      }
      pack.querySelector('.count').textContent = `${matched} of ${choices.length} matched`;
      pack.querySelector('button').disabled = !matched || matched !== counts.size;
    };
    pack.addEventListener('change', update);
    window.addEventListener('pageshow', update);
    update();
  }

  // Only translate the navigation and the direct text of known controls. Names in
  // menu choices, content, form values and details for screen readers stay intact.
  const preference = `fusenet.language:${base}`;
  const picker = document.getElementById('interface-language');
  let spanish = false;
  try {
    spanish = localStorage.getItem(preference) === 'es';
  } catch { /* Storage is optional. The page starts in English. */ }
  const labels = new Map(Object.entries({
    Home: 'Inicio', Queue: 'Cola', History: 'Historial', Search: 'Buscar',
    Series: 'Series', Movies: 'Películas', Settings: 'Ajustes', System: 'Sistema', More: 'Más',
    Servers: 'Servidores', Indexers: 'Indexadores', Categories: 'Categorías',
    Downloads: 'Descargas', Security: 'Seguridad', Apps: 'Aplicaciones', Import: 'Importar',
    Notifications: 'Notificaciones', Status: 'Estado', Log: 'Registro', Orphans: 'Huérfanos',
    Wanted: 'Pendientes', Upcoming: 'Próximos', Library: 'Biblioteca', Calendar: 'Calendario',
    Save: 'Guardar', Cancel: 'Cancelar', Add: 'Añadir', Remove: 'Quitar', Edit: 'Editar',
    Newer: 'Reciente', Older: 'Anterior',
    Delete: 'Eliminar', Close: 'Cerrar', Yes: 'Sí', No: 'No', Back: 'Volver',
    Pause: 'Pausar', Resume: 'Reanudar', Retry: 'Reintentar', Refresh: 'Actualizar',
    Details: 'Detalles', Keep: 'Conservar', Replace: 'Reemplazar', Grab: 'Descargar',
    Copy: 'Copiar', Clear: 'Borrar', Test: 'Probar', Restart: 'Reiniciar', Filters: 'Filtros',
    'Use device time zone': 'Usar zona horaria del dispositivo',
    'Media info': 'Información multimedia', 'Log out': 'Cerrar sesión',
    'Same cause': 'Misma causa', 'Show in Needs attention': 'Mostrar en avisos',
    'All statuses': 'Todos los estados', 'Clear filters': 'Quitar filtros',
    Active: 'Activos', Waiting: 'En espera', Paused: 'En pausa',
    Held: 'Retenidos', 'Post-processing': 'Posprocesado',
    'Search similar': 'Buscar similares', 'Check availability': 'Comprobar disponibilidad',
    Activity: 'Actividad', 'Undo upgrade': 'Deshacer mejora', Restore: 'Restaurar',
    'Library health': 'Estado de la biblioteca', Storage: 'Almacenamiento',
    'Manage folders': 'Gestionar carpetas', 'Check files': 'Comprobar archivos',
    'Check again': 'Volver a comprobar', 'All issues': 'Todos los problemas',
    'Open title': 'Abrir título', 'Preview folder': 'Vista previa de la carpeta',
    'Review leftovers': 'Revisar restos', 'Measure folders': 'Medir carpetas',
    'News servers': 'Servidores de noticias', Previous: 'Anterior', Next: 'Siguiente',
    Backups: 'Copias de seguridad', 'Browse backups': 'Ver copias de seguridad',
    'All backups': 'Todas las copias', 'Verify and preview': 'Verificar y previsualizar',
    'Restore and restart': 'Restaurar y reiniciar',
    'Schedules, quotas and backups': 'Horarios, cuotas y copias de seguridad',
    'Back up now': 'Crear copia ahora', 'Run script again': 'Repetir script', Dismiss: 'Descartar',
    'Add server': 'Añadir servidor', 'Add indexer': 'Añadir indexador',
    'Add category': 'Añadir categoría', 'Add movie': 'Añadir película', 'Add series': 'Añadir serie',
    'Test connection': 'Probar conexión', 'Reload config': 'Recargar configuración',
    'Pause all': 'Pausar todo', 'Resume all': 'Reanudar todo', 'Skip to content': 'Ir al contenido',
    'Navigation and common actions only': 'Solo navegación y acciones frecuentes',
  }));
  const controls = '.nav a, .places a, .tabs a, .skip, .btn:not([data-value],[data-grab-into],[translate=no]), #language-scope';
  const originals = new WeakMap();
  const translate = (element) => {
    for (const node of element.childNodes) {
      if (node.nodeType !== Node.TEXT_NODE) continue;
      const original = originals.get(node) ?? node.data;
      const text = original.trim();
      if (!labels.has(text)) continue;
      originals.set(node, original);
      const value = spanish ? original.replace(text, labels.get(text)) : original;
      if (node.data !== value) node.data = value;
      if (spanish) element.lang = 'es';
      else element.removeAttribute('lang');
    }
    if (element.matches('.nav a, .places a') && element.querySelector('.nav-badge')) {
      const count = element.querySelector('.nav-badge').textContent;
      const name = element.firstChild.textContent;
      element.setAttribute('aria-label', spanish ? `${name}, ${count} avisos` : `${name}, ${count} need attention`);
    }
  };
  const translateWithin = (root) => {
    if (root.matches?.(controls)) translate(root);
    for (const element of root.querySelectorAll(controls)) translate(element);
    const nav = document.getElementById('nav');
    if (nav) nav.setAttribute('aria-label', spanish ? 'Principal' : 'Main');
  };
  if (spanish) translateWithin(document);
  body.addEventListener('htmx:load', (event) => {
    if (spanish && event.target !== body) translateWithin(event.target);
  });
  if (picker) {
    picker.value = spanish ? 'es' : 'en';
    const languages = document.getElementById('language-choice');
    document.getElementById('content').append(languages);
    languages.hidden = false;
    picker.addEventListener('change', () => {
      spanish = picker.value === 'es';
      try {
        localStorage.setItem(preference, spanish ? 'es' : 'en');
      } catch { /* A private browser can still switch the current page. */ }
      translateWithin(document);
    });
  }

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
  // An answer speaks through the element that asked. When the stream has put another in its place
  // meanwhile, nobody would hear it, so the page says it.
  const relay = (event) => {
    if (!event.target.isConnected) body.dispatchEvent(new CustomEvent(event.type, { detail: event.detail }));
  };
  body.addEventListener('htmx:beforeRequest', ({ detail: { elt } }) => {
    for (const said of ['notice', 'htmx:responseError', 'htmx:sendError']) elt.addEventListener(said, relay);
  });
  // An answer that went well and has words to say sends them in HX-Trigger.
  body.addEventListener('notice', (event) => {
    const { kind, text } = event.detail ?? {};
    if (text) say(text, kind === 'ok' ? 'ok' : 'error');
  });

  // A swap the person did not ask for (the stream, a poll, what a page fetches as it opens) keeps
  // what the person has open, typed and focused in what it replaces, and the place of the row they
  // look at. Each is found again in the new markup by the id of its nearest ancestor that has one,
  // and its place among that ancestor's elements of its kind. The focus leaves before the swap:
  // Chrome otherwise scrolls the page to keep the focused element where it was, which inserting the
  // new markup above it moves down.
  const keyOf = (element) => {
    const owner = element.closest('[id]');
    if (!owner) return null;
    const at = owner === element ? -1 : [...owner.getElementsByTagName(element.tagName)].indexOf(element);
    return [owner.id, element.tagName, at];
  };
  const findKey = (key) => {
    if (!key) return null;
    const [id, tag, at] = key;
    const owner = document.getElementById(id);
    return at < 0 ? owner : owner?.getElementsByTagName(tag)[at];
  };
  // Reading scrollY between a streamed replacement and a move forces the browser
  // to lay out the intermediate list, even at the top where there is no anchor.
  let seenAt = scrollY;
  window.addEventListener('scroll', () => { seenAt = scrollY; }, { passive: true });
  // A list the page scrolled into keeps its place: of the rows on the screen, the first that is
  // still there after a change goes back to the height it had. `moved` are ids of rows that the
  // change itself moves. At the very top nothing is held, so what is new comes into view.
  // The browser scrolls by whole pixels, so a row comes back up to half a pixel off: the next change
  // makes up for it (`off`), or a list that grows by a job at a time creeps away.
  let off = 0;
  const hiddenJobs = new Set();
  let flushQueue = () => {};
  const hold = (moved = new Set()) => {
    if (seenAt <= 0) return () => {};
    const long = document.querySelector('#queue, #history');
    let rows;
    if (!long) rows = document.querySelectorAll('.home-list > li[id], [data-list] ~ * tr[id]');
    else if (long.id === 'queue' && !hiddenJobs.size) rows = long.children;
    else rows = [...long.children].filter((row) => !row.hidden);
    // A list of hundreds is one column: the first row on the screen is found by halves.
    let at = 0;
    for (let end = long ? rows.length : 0; at < end;) {
      const half = (at + end) >> 1;
      if (rows[half].getBoundingClientRect().bottom > 0) end = half;
      else at = half + 1;
    }
    const seen = [];
    for (; at < rows.length; at++) {
      const row = rows[at];
      const { top, bottom } = row.getBoundingClientRect();
      if (top >= window.innerHeight) break;
      if (bottom > 0 && !row.hidden && !moved.has(row.id)) seen.push([row.id, top - off]);
    }
    return () => {
      // A replacement may leave the filter. Measure its neighbours only
      // after applying the filter, even before the observer normally runs.
      if (long?.id === 'queue') flushQueue();
      for (const [id, top] of seen) {
        const row = document.getElementById(id);
        if (!row || row.hidden) continue;
        const from = () => row.getBoundingClientRect().top - top;
        window.scrollBy({ top: from(), behavior: 'instant' });
        // More than that is the end of the page, which is no place to come back from.
        off = Math.abs(from()) < 1 ? from() : 0;
        return;
      }
    };
  };
  // Whether a person changed a field: a file chosen does not count.
  const altered = (field) => {
    if (field.type === 'file') return false;
    if (field.type === 'checkbox' || field.type === 'radio') return field.checked !== field.defaultChecked;
    if (field.tagName === 'SELECT') {
      const options = [...field.options];
      if (field.multiple) return options.some((option) => option.selected !== option.defaultSelected);
      // With no selected attribute, the browser selects the first enabled option in a dropdown.
      let original = options.findLastIndex((option) => option.defaultSelected);
      if (original < 0 && field.size <= 1) original = options.findIndex((option) => !option.matches(':disabled'));
      return field.selectedIndex !== original;
    }
    return field.defaultValue !== undefined && field.value !== field.defaultValue;
  };
  const keep = (root) => {
    if (!(root instanceof Element)) return;
    const open = [...root.querySelectorAll('details[open]')].map(keyOf);
    const deadline = root.querySelector('#pause-at')?.form.elements.until.value;
    const typed = [...root.querySelectorAll('input, textarea, select')]
      .filter(altered)
      .map((field) => [keyOf(field), field.value, field.checked]);
    const focused = root.contains(document.activeElement) ? keyOf(document.activeElement) : null;
    if (focused) document.activeElement.blur();
    const settle = hold();
    queueMicrotask(() => {
      localize(document);
      for (const key of open) {
        const details = findKey(key);
        if (details) details.open = true;
      }
      settle();
      for (const [key, value, checked] of typed) {
        const field = findKey(key);
        if (!field) continue;
        field.value = value;
        if (field.id === 'pause-at') previewPause(field, deadline);
        if (checked !== undefined) field.checked = checked;
      }
      const again = findKey(focused);
      if (again) again.focus({ preventScroll: true });
      else if (focused?.[0] === 'history-acts') focusListHead();
    });
  };
  // A message of the stream is swapped while it is handled, and a background request's out of
  // band parts while its answer is.
  let background = false;
  const quietly = () => {
    background = true;
    queueMicrotask(() => { background = false; });
  };
  body.addEventListener('htmx:sseBeforeMessage', quietly);
  body.addEventListener('htmx:beforeSwap', (event) => {
    const asker = event.detail.requestConfig?.elt;
    if (!event.detail.shouldSwap) return;
    // A row that leaves, or adds a line over the list, moves no other.
    if (asker?.matches('#history > li, #queue > li')) queueMicrotask(hold(new Set([asker.id])));
    if (asker !== body && !asker?.matches('[hx-trigger*="sse:"], [hx-trigger*="every "], [hx-trigger="load"]')) return;
    quietly();
    keep(event.detail.target);
  });
  body.addEventListener('htmx:oobBeforeSwap', (event) => {
    if (background) keep(event.detail.target);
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
  // The question on screen is the one that waits for an answer. A question that another replaces
  // is answered no. The close event of an answered question can still be queued when the next one
  // opens: the dialog is open again by then, and that event answers nothing.
  // When it closes, the focus goes back to what asked (`back`), so a keyboard is where it was.
  let waiting = null;
  let back = null;
  const answer = (said) => {
    const resolve = waiting;
    waiting = null;
    resolve?.(said);
  };
  dialog?.addEventListener('close', () => {
    if (dialog.open) return;
    answer(dialog.returnValue === 'yes');
    if (back?.isConnected) back.focus();
    back = null;
  });
  const ask = (question, trigger, from = trigger) => new Promise((resolve) => {
    if (!dialog?.showModal) {
      resolve(false);
      return;
    }
    if (dialog.open) dialog.close('no');
    answer(dialog.returnValue === 'yes');
    document.getElementById('confirm-text').textContent = question;
    yes.textContent = verbOf(trigger);
    yes.classList.toggle('btn--confirm', !('confirmSafe' in (trigger?.dataset ?? {})));
    yes.classList.toggle('btn--primary', 'confirmSafe' in (trigger?.dataset ?? {}));
    dialog.returnValue = '';
    waiting = resolve;
    back = from;
    dialog.showModal();
  });
  dialog?.addEventListener('click', (event) => {
    const button = event.target.closest('button[value]');
    if (button) dialog.close(button.value);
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

  // The jobs of the Queue that were paused on this page, which keep their place in the list, each
  // with the frame that has the pause in it: `Infinity` until the server has answered.
  const pinned = new Map();

  // The action of a row: its buttons post from here, and not from an hx-post each: a queue has
  // hundreds of rows, and htmx sets up every attribute again each time a list is swapped in. The
  // answer replaces the row (and is empty for a row that is gone).
  // The question of a button names the job it is about: {name} is the row's name and {path}
  // its folder.
  const worded = (question, row) => question
    .replaceAll('{name}', row?.querySelector('[data-f="name"]')?.textContent ?? '')
    .replaceAll('{path}', row?.dataset.path ?? '');
  // A bulk act of History takes its own button away. The focus goes to the More it was behind, or to
  // the count where there is none.
  const focusListHead = () => {
    const more = document.querySelector('#history-acts summary');
    (more?.checkVisibility() ? more : document.getElementById('history-count'))?.focus();
  };
  // A button that belongs to no row posts and swaps nothing: the stream brings what changed. It
  // posts what it was when it asked, though the list may have replaced it since.
  // An item of the row menu is hidden by the time it asks, so the dialog gives the focus to the
  // row's More. A row that the answer replaces or takes away gives it to its new self, or to the
  // row that took its place.
  const act = async (url, confirmation, row, trigger, values) => {
    const from = trigger?.closest('#row-menu') ? row.querySelector('[data-menu]') : trigger;
    if (confirmation && !(await ask(worded(confirmation, row), trigger, from))) return;
    if (!row) {
      await htmx.ajax('POST', url, { source: trigger.isConnected ? trigger : body, swap: 'none', values });
      if (document.activeElement === body) focusListHead();
      return;
    }
    const id = row.id.slice(4);
    if (url.endsWith('/pause')) pin([id]);
    else if (/\/(move|priority)\//.test(url)) unpinAll();
    const target = document.getElementById(row.id) || row;
    const next = target.nextElementSibling ?? target.previousElementSibling;
    // The row is as new as the answer by now, by the answer or by the stream.
    await htmx.ajax('POST', url, { source: target, target, swap: 'outerHTML', values }).finally(() => answered([id], 0));
    if (!target.isConnected && document.activeElement === body) {
      (document.getElementById(row.id) ?? next)?.querySelector('[data-menu]')?.focus();
    }
  };

  // One menu serves every row: the More button of a row puts it beside itself, and its items
  // post for that row. A keyboard opens it on its first item, walks it with the arrows, Home and
  // End, and leaves it with Escape or Tab, back on More.
  const menu = document.getElementById('row-menu');
  let menuRow = null;
  // An item is any kind of menu item that shows: not one of a part hidden for this row, nor one
  // inside a closed submenu.
  const items = () => (menu ? [...menu.querySelectorAll('[role^="menuitem"]')].filter((item) => {
    if (item.getClientRects().length === 0) return false;
    const shut = item.parentElement.closest('details:not([open])');
    return !shut || (item.tagName === 'SUMMARY' && item.parentElement === shut);
  }) : []);
  const closeMenu = (refocus = false) => {
    if (!menu || menu.hidden) return;
    menu.hidden = true;
    const more = (document.getElementById(menuRow?.id) ?? menuRow)?.querySelector('[data-menu]');
    more?.setAttribute('aria-expanded', 'false');
    if (refocus) more?.focus();
    menuRow = null;
  };
  // The same document can move between a cover and a much wider inner screen.
  const placeMenu = () => {
    if (menu.hidden) return;
    const more = document.getElementById(menuRow.id)?.querySelector('[data-menu]');
    if (!more) return closeMenu();
    const at = more.getBoundingClientRect();
    const right = Math.min(at.right, window.innerWidth - 8);
    const below = at.bottom + 4;
    const last = window.innerHeight - menu.offsetHeight - 8;
    const top = below <= last ? below : Math.min(last, at.top - menu.offsetHeight - 4);
    menu.style.left = `${Math.max(8, right - menu.offsetWidth)}px`;
    menu.style.top = `${Math.max(8, top)}px`;
  };
  if (menu) {
    window.addEventListener('resize', placeMenu);
    new ResizeObserver(placeMenu).observe(menu);
  }
  const openMenu = (button) => {
    menuRow = button.closest('li');
    button.setAttribute('aria-expanded', 'true');
    const similar = menu.querySelector('a[data-similar]');
    if (similar) {
      similar.hidden = !button.dataset.similar;
      if (similar.hidden) similar.removeAttribute('href');
      else similar.href = `${base}/search?${button.dataset.similar}`;
    }
    for (const part of menu.querySelectorAll('[data-move]')) part.hidden = button.dataset.move !== 'true';
    for (const part of menu.querySelectorAll('[data-for]')) part.hidden = part.dataset.for !== button.dataset.kind;
    for (const item of menu.querySelectorAll('[data-group]')) {
      item.setAttribute('aria-checked', String(button.dataset[item.dataset.group] === item.dataset.value));
    }
    for (const submenu of menu.querySelectorAll('details.submenu')) submenu.open = false;
    menu.hidden = false;
    placeMenu();
    items()[0]?.focus();
  };
  menu?.addEventListener('keydown', (event) => {
    const all = items();
    const at = all.indexOf(document.activeElement);
    const to = {
      ArrowDown: all[(at + 1) % all.length],
      ArrowUp: all[(at - 1 + all.length) % all.length],
      Home: all[0],
      End: all[all.length - 1],
    }[event.key];
    if (to) {
      event.preventDefault();
      to.focus();
    } else if (event.key === 'Tab') {
      closeMenu(true);
    }
  });

  // Only an explicit dialog request reads a saved password. A later click or
  // navigation supersedes one still waiting for the server.
  let pendingPassword;
  document.addEventListener('click', () => pendingPassword?.abort(), true);
  document.addEventListener('keydown', (event) => {
    if (event.key === 'Escape') pendingPassword?.abort();
  });
  const loadPassword = async (area, row) => {
    pendingPassword?.abort();
    const request = new AbortController();
    pendingPassword = request;
    try {
      const answer = await fetch(`${base}/${area}/${row.id.slice(4)}/password`, {
        method: 'POST', cache: 'no-store', mode: 'same-origin', redirect: 'error',
        headers: { ...JSON.parse(body.getAttribute('hx-headers')), 'HX-Request': 'true' },
        signal: request.signal,
      });
      if (!answer.ok) {
        if (answer.status === 401) location.reload();
        else say(`The server answered ${answer.status}.`);
        return;
      }
      const { password } = await answer.json();
      if (!request.signal.aborted && document.getElementById(row.id)) return password;
    } catch {
      if (!request.signal.aborted) say('The server did not answer. Check that fusenet is running.');
    } finally {
      if (pendingPassword === request) pendingPassword = null;
    }
  };

  // The dialog that renames a job and sets its password: its form posts for the row it was opened
  // from, and the answer replaces the row. The password goes only when it was changed, so a job
  // keeps every password it has, not only the first the dialog shows.
  const editJob = document.getElementById('edit-job');
  let originalPassword = '';
  const openEdit = async (row) => {
    const password = row.querySelector('[data-has-password]') ? await loadPassword('queue', row) : '';
    if (password === undefined) return;
    editJob.dataset.row = row.id;
    originalPassword = password;
    document.getElementById('edit-name').value = document.getElementById(row.id).querySelector('[data-f="name"]')?.textContent ?? '';
    document.getElementById('edit-password').value = password;
    editJob.showModal();
    document.getElementById('edit-name').select();
  };
  editJob?.addEventListener('click', (event) => {
    if (event.target.closest('button[value="no"]') || event.target === editJob) editJob.close();
  });
  document.getElementById('edit-form')?.addEventListener('submit', (event) => {
    event.preventDefault();
    const row = document.getElementById(editJob.dataset.row);
    if (row) {
      const values = { name: document.getElementById('edit-name').value };
      const password = document.getElementById('edit-password').value;
      if (password !== originalPassword) values.password = password;
      act(`${base}/queue/${row.id.slice(4)}/rename`, null, row, null, values);
    }
    editJob.close();
  });

  // The same for a failed job of History that is retried with a password.
  const retryJob = document.getElementById('retry-job');
  const openRetry = async (button) => {
    const row = button.closest('li');
    const tried = button.hasAttribute('data-has-password') ? await loadPassword('history', row) : '';
    if (tried === undefined) return;
    retryJob.dataset.row = row.id;
    document.getElementById('retry-title').textContent = button.getAttribute('aria-label');
    const password = document.getElementById('retry-password');
    password.value = tried;
    retryJob.showModal();
    password.select();
  };
  retryJob?.addEventListener('click', (event) => {
    if (event.target.closest('button[value="no"]') || event.target === retryJob) retryJob.close();
  });
  document.getElementById('retry-form')?.addEventListener('submit', (event) => {
    event.preventDefault();
    const row = document.getElementById(retryJob.dataset.row);
    if (row) {
      act(`${base}/history/${row.id.slice(4)}/retry`, null, row, null, { password: document.getElementById('retry-password').value });
    }
    retryJob.close();
  });

  const forgetPassword = (dialog) => {
    if (!dialog) return;
    dialog.querySelector('[name=password]').value = '';
    originalPassword = '';
  };
  for (const dialog of [editJob, retryJob]) {
    dialog?.addEventListener('close', () => forgetPassword(dialog));
  }
  window.addEventListener('pagehide', () => {
    pendingPassword?.abort();
    for (const dialog of [editJob, retryJob]) {
      if (dialog?.open) dialog.close();
      forgetPassword(dialog);
    }
  });

  body.addEventListener('click', async (event) => {
    const button = event.target.closest('button[data-check-availability]');
    if (!button || button.disabled) return;
    const row = button.closest('li.entry');
    const result = row.querySelector('[data-sample]');
    button.disabled = true;
    result.textContent = 'Checking sample…';
    try {
      const response = await fetch(`${base}/history/${row.id.slice(4)}/availability`, {
        method: 'POST', cache: 'no-store', mode: 'same-origin', redirect: 'error',
        headers: { ...JSON.parse(body.getAttribute('hx-headers')), 'HX-Request': 'true' },
      });
      if (!response.ok) {
        if (response.status === 401) location.reload();
        const reason = {
          404: 'NZB unavailable',
          409: 'Check when downloads are idle',
          422: 'No articles to check',
          429: 'Another check is running',
          503: 'No news servers available',
        };
        result.textContent = reason[response.status] ?? 'Check unavailable';
        return;
      }
      const { sampled, available, missing, unknown } = await response.json();
      const parts = [`Sample · ${available} of ${sampled} available`];
      if (missing) parts.push(`${missing} missing`);
      if (unknown) parts.push(`${unknown} unknown`);
      result.textContent = parts.join(' · ');
    } catch {
      result.textContent = 'Check unavailable';
    } finally {
      button.disabled = false;
    }
  });

  // The row button of a job whose archive needs a password opens the same dialog.
  body.addEventListener('click', (event) => {
    const button = event.target.closest('button[data-retry-password]');
    if (button && retryJob) openRetry(button);
  });

  body.addEventListener('click', (event) => {
    const target = event.target;
    const more = target.closest('button[data-menu]');
    if (more) {
      const wasOpen = menuRow?.id === more.closest('li').id && !menu.hidden;
      closeMenu();
      if (!wasOpen) openMenu(more);
      return;
    }
    const opener = menu && target.closest('#row-menu button[data-open]');
    if (opener && menuRow) {
      const row = document.getElementById(menuRow.id) || menuRow;
      closeMenu();
      openEdit(row);
      return;
    }
    const item = menu && target.closest('#row-menu button[data-act]');
    if (item && menuRow) {
      const row = document.getElementById(menuRow.id) || menuRow;
      closeMenu();
      const values = 'send' in item.dataset ? { value: item.dataset.value } : undefined;
      act(`${base}/${menu.dataset.area}/${row.id.slice(4)}/${item.dataset.act}`, item.dataset.confirm, row, item, values);
      return;
    }
    const button = target.closest('button[data-post]');
    if (button) {
      act(button.dataset.post, button.dataset.confirm, button.closest('li'), button);
      return;
    }
    if (menu && !menu.hidden && !target.closest('#row-menu summary')) closeMenu();
  });

  // The menus of a page that open with a click (Pause for, Add by link) close when you press
  // anywhere else, and with Escape, which puts the focus back on what opened them. Escape closes
  // the edit form of a list's row the same way. A dialog that is open takes the Escape itself.
  document.addEventListener('keydown', (event) => {
    if (event.key !== 'Escape' || document.querySelector('dialog[open]')) return;
    if (menu && !menu.hidden) {
      closeMenu(true);
      return;
    }
    for (const details of document.querySelectorAll('details.menu[open], details.item-edit-box[open]')) {
      details.open = false;
      details.querySelector('summary')?.focus();
    }
  });
  document.addEventListener('click', (event) => {
    for (const details of document.querySelectorAll('details.menu[open]')) {
      if (!details.contains(event.target)) details.open = false;
    }
  });

  // A choice of a menu closes it at once. The stream may draw the menu again before the answer
  // does, and that keeps what is open. The form that adds a job stays, for what it is refused for.
  body.addEventListener('htmx:beforeRequest', ({ detail: { elt } }) => {
    const opened = elt.id === 'add-form' ? null : elt.closest('details.menu[open]');
    if (!opened) return;
    opened.open = false;
    opened.querySelector('summary').focus({ preventScroll: true });
  });

  // A settings form that was typed in and is left with the link of another page asks first.
  // A form that is sent is not left behind: it is posted. A file chosen is not typed: Import
  // reads it as soon as it is sent, and choosing it again costs nothing.
  let sending = false;
  const edited = (form) => [...form.elements].some(altered);
  // The attribute, as a field named action (the first-run page's buttons) hides the property.
  const guarded = () => [...document.querySelectorAll('main form[method="post"]')]
    .filter((form) => new URL(form.getAttribute('action') ?? '', location.href).pathname.startsWith(`${base}/settings/`));
  document.addEventListener('submit', () => { sending = true; });
  body.addEventListener('htmx:beforeRequest', (event) => {
    if (event.detail.elt.closest('form')) sending = true;
  });
  body.addEventListener('htmx:afterRequest', (event) => {
    if (!event.detail.xhr?.getResponseHeader('HX-Redirect')) sending = false;
  });
  window.addEventListener('pageshow', () => { sending = false; });
  window.addEventListener('beforeunload', (event) => {
    if (sending || !guarded().some(edited)) return;
    event.preventDefault();
    event.returnValue = '';
  });

  // The server does not answer: the live numbers say so instead of standing still as if they
  // were true, and a banner tells the visitor, until the server is heard again.
  const offline = document.getElementById('offline');
  const live = '#queue-readouts [data-f], #queue [data-f="pct"], #queue [data-f="done"], #queue [data-f="speed"], #queue [data-f="eta"]';
  let leaving = false;
  let probe = 0;
  let title = '';
  window.addEventListener('pagehide', () => { leaving = true; });
  window.addEventListener('pageshow', () => { leaving = false; });
  const heardAgain = () => {
    if (!offline || offline.hidden) return;
    offline.hidden = true;
    body.classList.remove('is-offline');
    document.title = title;
    clearInterval(probe);
    for (const readout of document.querySelectorAll('.stale')) {
      readout.textContent = readout.dataset.live;
      delete readout.dataset.live;
      readout.classList.remove('stale');
    }
    say('Back online.', 'ok');
    lookAgain();
  };
  const lostContact = () => {
    if (!offline || !offline.hidden || leaving) return;
    offline.hidden = false;
    body.classList.add('is-offline');
    title = document.title;
    document.title = 'Offline - fusenet';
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

  // The address of the Queue's stream says what the page was made from (`rev`), and the server sends
  // a page that shows the queue no list. That is true of the first stream, until the page changes:
  // a stream that is opened after the first says nothing, and neither does the one that is opened
  // in place of the first when the answer to a button came before it had said a thing.
  let stream = null;
  htmx.createEventSource = (address) => {
    stream = new EventSource(stream ? address.replace(/[?&]rev=\w+/, '') : address, { withCredentials: true });
    return stream;
  };
  const openAnew = () => {
    const live = document.getElementById('queue-live');
    stream.close();
    for (const node of [live, ...live.querySelectorAll('[sse-swap]')]) htmx.trigger(node, 'htmx:afterProcessNode');
  };
  // Each look of the server at the queue that differs from the one before is a frame with a number.
  // The stream's events carry the number of theirs, and so does the answer to a button (`X-Frame`).
  // `heard` is the last the stream told, and `null` until it has told one. An answer of that frame
  // or an older one has no news of the list, and changes nothing in it. While there is no stream,
  // every answer is news: the numbers begin again with the server, and the next stream tells it all.
  let heard = null;
  const frames = new WeakMap();
  const frameOf = (xhr) => Number(xhr.getResponseHeader('X-Frame'));
  body.addEventListener('htmx:sseBeforeMessage', ({ detail }) => { heard = Number(detail.lastEventId); });
  body.addEventListener('htmx:sseError', () => {
    if (heard === null) return;
    heard = 0;
    for (const [id, frame] of pinned) if (frame !== Infinity) pinned.set(id, 0);
  });
  body.addEventListener('htmx:beforeSwap', ({ detail }) => {
    if (!detail.target.closest('#queue, #queue-controls')) return;
    const frame = frameOf(detail.xhr);
    frames.set(detail.target, frame);
    if (heard !== null) detail.shouldSwap &&= frame === 0 || frame > heard;
    // htmx itself asks again after an answer that closed the stream.
    else if (stream.url.includes('rev=') && stream.readyState !== EventSource.CLOSED) openAnew();
  });
  body.addEventListener('htmx:afterRequest', (event) => {
    if (event.detail.xhr?.status > 0) heardAgain();
  });

  // A page of Series or Movies asks while something on it moves, and else not until a Search is
  // asked for. One that is looked at again, as on a phone that slept, asks what came meanwhile: a
  // show or a movie by its poller, and a list (`data-list`), of which anything may have come or gone,
  // by loading its content again. What a press did meanwhile may not be in that content, so it is
  // asked for once more then. A look of the page's poller changes nothing on the server, and the
  // content brings a poller of its own.
  let presses = 0;
  let before = 0;
  const lookAgain = () => {
    if (!document.querySelector('[data-list]')) {
      for (const asked of ['series-asked', 'movies-asked']) htmx.trigger(body, asked);
      return;
    }
    before = presses;
    htmx.ajax('GET', location.href, { target: '#content', select: '#content', swap: 'outerHTML' }).catch(() => {});
  };
  for (const at of ['htmx:beforeRequest', 'htmx:afterRequest']) {
    body.addEventListener(at, ({ detail }) => { if (detail.requestConfig.verb !== 'get') presses += 1; });
  }
  body.addEventListener('htmx:beforeSwap', ({ detail }) => {
    if (detail.target.id !== 'content' || before === presses) return;
    detail.shouldSwap = false;
    lookAgain();
  });

  // Add NZB: the files of the picker, and the files dropped anywhere on the page, go to the server
  // one request each, in order. The body of a request is the file, and the server answers one
  // sentence. A batch ends in one notice that says how many were added; the sentences of the files
  // that were refused wait behind "Show N problems", as text. The jobs' rows arrive by the stream,
  // and are lit for a moment so that they can be found at the end of a long list.
  // Every page takes a drop; only the Queue has the picker, the options and the list of problems.
  const upload = document.getElementById('upload');
  const hint = document.getElementById('drop-hint');
  if (hint) {
    const picker = document.getElementById('add-file');
    const problems = document.getElementById('upload-problems');
    const results = document.getElementById('upload-answers');
    const category = document.getElementById('add-cat');
    const pick = document.getElementById('add-pick');
    const endpoint = upload?.dataset.action ?? `${base}/queue/upload`;
    const token = upload?.dataset.csrf ?? JSON.parse(body.getAttribute('hx-headers') ?? '{}')['X-CSRF-Token'];
    let linkedFor = null;
    new MutationObserver(() => {
      if (linkedFor !== null && noticeText.textContent !== linkedFor) {
        document.getElementById('notice-link')?.remove();
        linkedFor = null;
      }
    }).observe(noticeText, { childList: true, characterData: true, subtree: true });
    // On a page that is not the Queue, the notice says where the jobs went.
    const linkToQueue = () => {
      if (upload) return;
      const link = document.createElement('a');
      link.id = 'notice-link';
      link.href = `${base}/queue`;
      link.textContent = 'View in queue';
      noticeText.after(link);
      linkedFor = noticeText.textContent;
    };
    const size = (bytes) => (bytes >= 1048576 ? `${Math.round(bytes / 1048576)} MiB` : `${Math.round(bytes / 1024)} KiB`);

    // The rows that arrive while a batch is added, and for a while after it, are the batch's.
    let watching = 0;
    const list = document.getElementById('queue');
    if (list) {
      new MutationObserver((records) => {
        if (Date.now() > watching) return;
        for (const record of records) {
          for (const node of record.addedNodes) {
            if (node.nodeType !== 1 || !node.matches('li.job')) continue;
            node.classList.add('job--new');
            setTimeout(() => node.classList.remove('job--new'), 2000);
          }
        }
      }).observe(list, { childList: true });
    }

    const send = async (file, options) => {
      const limit = Number(upload?.dataset.max ?? Infinity);
      if (file.size > limit) return { ok: false, status: 413, text: `${file.name} is larger than ${size(limit)}.` };
      try {
        const query = new URLSearchParams({ name: file.name, ...options });
        const answer = await fetch(`${endpoint}?${query}`, {
          method: 'POST',
          body: file,
          credentials: 'same-origin',
          redirect: 'manual',
          headers: { 'X-CSRF-Token': token, 'Content-Type': 'application/octet-stream' },
        });
        if (answer.type === 'opaqueredirect' || answer.status === 401) {
          location.assign(`${base}/login`);
          return { ok: true, status: 401, text: '' };
        }
        const text = (await answer.text()).trim().slice(0, 300);
        return { ok: answer.ok, status: answer.status, text: text || `The server answered ${answer.status}.` };
      } catch {
        return { ok: false, status: 0, text: 'The server did not answer. Check that fusenet is running.' };
      }
    };

    // What the options beside the buttons ask of every file of the batch. The name is for one file.
    const optionsFor = (count) => {
      const options = {};
      const value = (id) => document.getElementById(id)?.value.trim() ?? '';
      if (category?.value) options.cat = category.value;
      if (value('add-priority')) options.priority = value('add-priority');
      if (value('add-password')) options.password = value('add-password');
      if (count === 1 && value('add-name')) options.nzbname = value('add-name');
      return options;
    };

    const summary = (added, failures, options) => {
      if (added === 0 && failures.length === 1) return failures[0].text;
      const parts = [];
      if (added > 0) {
        const where = options.cat ? ` to ${options.cat}` : '';
        parts.push(failures.length ? `${added} added` : `${added} ${added === 1 ? 'NZB' : 'NZBs'} added${where}`);
      }
      if (failures.length) {
        const notNzb = failures.every((failure) => failure.status === 422);
        const one = failures.length === 1;
        parts.push(notNzb
          ? `${failures.length} ${one ? 'is not an NZB file' : 'are not NZB files'}`
          : `${failures.length} ${one ? 'was' : 'were'} not added`);
      }
      return parts.join(', ');
    };

    // Batches wait for each other, so that a second drop does not mix with one still at work.
    let batch = Promise.resolve();
    const addFiles = (files) => {
      const chosen = Array.from(files);
      if (!chosen.length) return;
      batch = batch.then(async () => {
        if (problems) problems.hidden = true;
        results?.replaceChildren();
        const options = optionsFor(chosen.length);
        const nameTyped = (document.getElementById('add-name')?.value.trim() ?? '') !== '';
        const label = pick?.textContent;
        if (pick) pick.disabled = true;
        watching = Infinity;
        let added = 0;
        const failures = [];
        for (const [at, file] of chosen.entries()) {
          if (pick && chosen.length > 1) pick.textContent = `Adding ${at + 1} of ${chosen.length}…`;
          const outcome = await send(file, options);
          if (outcome.ok) added += 1;
          else failures.push(outcome);
        }
        if (pick) {
          pick.textContent = label;
          pick.disabled = false;
        }
        watching = Date.now() + 20000;
        document.getElementById('add-form')?.reset();
        if (problems && (failures.length > 1 || (added > 0 && failures.length))) {
          for (const failure of failures) {
            const item = document.createElement('li');
            item.className = 'upload-answer';
            item.textContent = failure.text;
            results.append(item);
          }
          problems.querySelector('summary').textContent = `Show ${failures.length} problem${failures.length === 1 ? '' : 's'}`;
          problems.open = false;
          problems.hidden = false;
        }
        const unnamed = chosen.length > 1 && nameTyped ? ' Name is for one file; each kept its own.' : '';
        say(summary(added, failures, options) + unnamed, failures.length ? 'error' : 'ok');
        if (added > 0) linkToQueue();
      });
    };

    problems?.querySelector('.upload-problems-close').addEventListener('click', () => {
      problems.hidden = true;
      results.replaceChildren();
    });

    pick?.addEventListener('click', () => picker.click());
    picker?.addEventListener('change', () => {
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

  // A library edit posts only the checkboxes on this page. Navigation and
  // filtering use a separate form, so they cannot submit pending edits.
  const libraryEdit = document.getElementById('library-edit');
  if (libraryEdit) {
    const page = document.getElementById('pick-page');
    const count = document.getElementById('library-selection');
    const boxes = [...libraryEdit.querySelectorAll('input[name="pick"]')];
    const changes = document.getElementById('library-changes');
    const apply = changes.querySelector('button[type="submit"]');
    const fields = [...changes.querySelectorAll('select, input')];
    changes.addEventListener('toggle', () => {
      // Opening unpins the summary. Bring its fields back from above the list.
      if (changes.open && changes.getBoundingClientRect().top < 0) changes.scrollIntoView();
    });
    const update = () => {
      const selected = boxes.filter((box) => box.checked).length;
      page.checked = selected === boxes.length;
      page.indeterminate = selected > 0 && !page.checked;
      count.textContent = selected + ' selected';
      apply.disabled = !selected || !fields.some((field) => field.value.trim());
    };
    page.parentElement.hidden = false;
    page.addEventListener('change', () => {
      for (const box of boxes) box.checked = page.checked;
      update();
    });
    libraryEdit.addEventListener('input', (event) => { if (event.target !== page) update(); });
    libraryEdit.addEventListener('change', update);
    window.addEventListener('pageshow', update);
    update();
  }

  // Pin the instant the user previewed. If it has passed by the time
  // the form is submitted, the server rejects it instead of adding a day.
  function previewPause(input, deadline) {
    const form = input.form;
    const until = form.elements.until;
    const preview = form.querySelector('output');
    input.setCustomValidity('');
    until.value = '';
    preview.textContent = '';
    if (!input.value) return;
    const [hour, minute] = input.value.split(':').map(Number);
    const now = new Date();
    const at = deadline ? new Date(Number(deadline) * 1000) : new Date(now);
    if (!deadline) {
      if (hour * 60 + minute <= now.getHours() * 60 + now.getMinutes()) at.setDate(at.getDate() + 1);
      at.setHours(hour, minute, 0, 0);
    }
    if (at.getHours() !== hour || at.getMinutes() !== minute || at <= now) {
      input.setCustomValidity('Choose a valid future time.');
      preview.textContent = input.validationMessage;
      return;
    }
    until.value = String(at.getTime() / 1000);
    preview.textContent = at.toLocaleString(undefined, {
      weekday: 'short', hour: 'numeric', minute: '2-digit', timeZoneName: 'short',
    });
  }
  body.addEventListener('input', event => {
    if (event.target.id === 'pause-at') previewPause(event.target);
  });

  // The Queue's toolbar and selection. The count, the search box and the category filter work on
  // the rows the page has, and the rows that arrive by the stream are filtered the same way. The
  // filters live in the address, with History's names (search=, category=, status=). The selection is a
  // set of job ids, not the boxes: a row that is swapped for a new one is ticked again, and the
  // bar over the list acts on the set. It is what is shown: a row the filters hide leaves it.
  const queueList = document.getElementById('queue');
  const bar = document.getElementById('bulk');
  if (queueList && bar) {
    const picked = new Set();
    const search = document.getElementById('queue-search');
    const filter = document.getElementById('queue-cat');
    const count = document.getElementById('queue-count');
    const all = document.getElementById('pick-all');
    const idOf = (row) => row.id.slice(4);
    const asked = new URLSearchParams(location.search);
    const status = document.getElementById('queue-status');
    const choices = [...status.querySelectorAll('[data-state]')];
    const resetFilters = status.querySelector('[data-clear-filters]');
    let choice = choices.find(button => button.dataset.state === asked.get('status')) ?? choices[0];
    search.value = asked.get('search') ?? '';
    if ([...filter.options].some((option) => option.value === asked.get('category'))) filter.value = asked.get('category');
    const remember = () => {
      const address = new URL(location.href);
      for (const [key, value] of [['search', search.value.trim()], ['category', filter.value], ['status', choice.dataset.state]]) {
        if (value) address.searchParams.set(key, value);
        else address.searchParams.delete(key);
      }
      if (address.href !== location.href) history.replaceState(history.state, '', address);
    };
    const report = (shown) => {
      const total = queueList.childElementCount;
      const label = choice.dataset.state === 'post' ? 'in post' : choice.dataset.state;
      const text = label ? `${shown} ${label}` : shown === total
        ? `${total} ${total === 1 ? 'job' : 'jobs'}`
        : `${shown} of ${total} jobs`;
      if (count.textContent !== text) count.textContent = text;
    };
    let mixed = false;
    let words = [];
    const reconcile = row => {
      const id = idOf(row);
      const name = words.length ? row.querySelector('[data-f="name"]')?.textContent.toLowerCase() ?? '' : '';
      const show = (!choice.dataset.look || row.classList.contains('job--' + choice.dataset.look)) &&
        (!filter.value || row.dataset.cat === filter.value) && words.every(word => name.includes(word));
      row.toggleAttribute('hidden', !show);
      if (show) hiddenJobs.delete(id);
      else {
        hiddenJobs.add(id);
        picked.delete(id);
      }
      const box = row.querySelector('.pick');
      const checked = picked.has(id);
      if (box && box.checked !== checked) box.checked = checked;
    };
    const summary = () => {
      const shown = queueList.childElementCount - hiddenJobs.size;
      report(shown);
      bar.toggleAttribute('hidden', picked.size === 0);
      body.classList.toggle('is-picking', picked.size > 0);
      const selected = document.getElementById('bulk-count');
      const text = `${picked.size} selected`;
      if (selected.textContent !== text) selected.textContent = text;
      all.checked = shown > 0 && picked.size === shown;
      mixed = picked.size > 0 && picked.size < shown;
      all.indeterminate = mixed;
    };
    const refresh = () => {
      const query = search.value.trim().toLowerCase();
      words = query ? query.split(/\s+/) : [];
      resetFilters.hidden = !query && !filter.value;
      for (const button of choices) button.setAttribute('aria-pressed', button === choice);
      hiddenJobs.clear();
      for (const row of queueList.children) reconcile(row);
      summary();
    };
    const clear = () => {
      for (const id of picked) {
        const box = document.getElementById(`job-${id}`)?.querySelector('.pick');
        if (box) box.checked = false;
      }
      picked.clear();
      summary();
    };
    // A move has the same node on both sides. A streamed replacement has
    // a new node but the same id, so transfer the selection before recounting.
    const updateRows = changes => {
      if (!picked.size && !words.length && !filter.value && !choice.dataset.state) return report(queueList.childElementCount);
      const removed = new Set();
      const added = new Set();
      for (const change of changes) {
        for (const row of change.removedNodes) if (row.nodeType === 1) removed.add(row);
        for (const row of change.addedNodes) if (row.nodeType === 1 && !removed.has(row)) added.add(row);
      }
      for (const row of removed) {
        if (row.parentNode === queueList) continue;
        const id = idOf(row);
        hiddenJobs.delete(id);
        if (!document.getElementById(row.id)) picked.delete(id);
      }
      for (const row of added) {
        if (row.parentNode === queueList) reconcile(row);
      }
      summary();
    };
    const observer = new MutationObserver(updateRows);
    observer.observe(queueList, { childList: true });
    flushQueue = () => {
      const changes = observer.takeRecords();
      if (changes.length) updateRows(changes);
    };
    status.addEventListener('click', event => {
      const button = event.target.closest('[data-state], [data-clear-filters]');
      if (!button) return;
      if (button === resetFilters) {
        search.value = '';
        filter.value = '';
        choice = choices[0];
      } else choice = button;
      status.open = false;
      remember();
      refresh();
      status.querySelector('summary').focus();
    });
    search.addEventListener('input', () => { remember(); refresh(); });
    filter.addEventListener('change', () => { remember(); refresh(); });
    queueList.addEventListener('change', event => {
      if (!event.target.matches('.pick')) return;
      const id = idOf(event.target.closest('li'));
      if (event.target.checked) picked.add(id);
      else picked.delete(id);
      summary();
    });
    // Select all picks what is shown; with some picked, a click clears them.
    all.addEventListener('change', () => {
      if (mixed || !all.checked) return clear();
      for (const row of queueList.children) {
        if (row.hidden) continue;
        picked.add(idOf(row));
        row.querySelector('.pick').checked = true;
      }
      summary();
    });
    document.addEventListener('keydown', (event) => {
      if (event.key !== 'Escape' || picked.size === 0) return;
      if (document.querySelector('dialog[open], details.menu[open]') || (menu && !menu.hidden)) return;
      clear();
    });
    // A question names the jobs it is about: three at most, then how many more.
    const named = (ids) => {
      const shown = ids.slice(0, 3).map((id) =>
        document.getElementById(`job-${id}`)?.querySelector('[data-f="name"]')?.textContent ?? id);
      if (ids.length > 3) return `${shown.join(', ')} and ${ids.length - 3} more`;
      if (shown.length === 1) return shown[0];
      return `${shown.slice(0, -1).join(', ')} and ${shown[shown.length - 1]}`;
    };
    bar.addEventListener('click', async (event) => {
      const button = event.target.closest('[data-bulk]');
      if (!button) return;
      const what = button.dataset.bulk;
      if (what === 'clear') {
        clear();
        return;
      }
      const limit = Number(bar.dataset.limit);
      if (picked.size > limit) {
        say(`Select at most ${limit.toLocaleString('en-US')} jobs.`);
        return;
      }
      const ids = [...picked];
      if (what === 'delete') {
        const question = ids.length === 1
          ? `Delete ${named(ids)}? What it downloaded so far is deleted too.`
          : `Delete ${named(ids)}? What they downloaded so far is deleted too.`;
        if (!(await ask(question, button))) return;
      }
      button.closest('details')?.removeAttribute('open');
      if (what === 'pause') pin(ids);
      else if (what === 'priority') unpinAll();
      const values = { ids: ids.join(',') };
      if ('value' in button.dataset) values.value = button.dataset.value;
      htmx.ajax('POST', `${base}/queue/bulk/${what}`, { source: bar, target: queueList, swap: 'none', values })
        .finally(() => answered(ids, frames.get(queueList) ?? 0));
    });
    refresh();
  }

  // Keep the same details, including the result of a check in progress, on
  // either side of a fold. Multiple open desktop entries stay inline.
  if (document.getElementById('history')) {
    body.classList.add('can-browse');
    const split = matchMedia('(min-width: 680px) and (min-width: 34rem) and (max-width: 72rem)');
    const inspect = () => {
      const list = document.getElementById('history');
      if (!list) return;
      const open = list.querySelectorAll('.entry-panel[open]');
      list.classList.toggle('inspect', split.matches && open.length === 1 && CSS.supports('selector(::details-content)'));
      for (const panel of open) {
        const row = panel.closest('.entry');
        panel.querySelector('[data-browse=newer]').disabled = !row.previousElementSibling;
        panel.querySelector('[data-browse=older]').disabled = !row.nextElementSibling;
      }
    };
    const showEntry = panel => {
      const summary = panel.querySelector('summary');
      const box = summary.getBoundingClientRect();
      if (box.top < 0 || box.bottom > innerHeight * .65) {
        summary.scrollIntoView({ block: 'center', behavior: 'instant' });
      }
    };
    body.addEventListener('toggle', ({ target }) => {
      if (!target.matches('.entry-panel')) return;
      inspect();
      if (target.open && split.matches && target.contains(document.activeElement)) showEntry(target);
    }, true);
    body.addEventListener('click', event => {
      const summary = event.target.closest('.entry-panel > summary');
      if (summary && !summary.parentElement.open && split.matches) {
        for (const panel of document.querySelectorAll('.entry-panel[open]')) panel.open = false;
      }
      const button = event.target.closest('[data-browse]');
      if (!button) return;
      const row = button.closest('.entry');
      const direction = button.dataset.browse;
      const other = direction === 'older' ? row.nextElementSibling : row.previousElementSibling;
      const next = direction === 'close' ? row : other;
      if (!next) return;
      row.querySelector('.entry-panel').open = false;
      const panel = next.querySelector('.entry-panel');
      panel.open = next !== row;
      inspect();
      panel.querySelector('summary').focus({ preventScroll: true });
      showEntry(panel);
      if (panel.open) panel.querySelector('.entry-detail').scrollTop = 0;
    });
    let width = innerWidth;
    window.addEventListener('resize', () => {
      if (width === innerWidth) return;
      width = innerWidth;
      inspect();
      const panels = document.querySelectorAll('.entry-panel[open]');
      const panel = document.activeElement.closest('.entry-panel[open]') || (panels.length === 1 && panels[0]);
      if (panel) showEntry(panel);
    });
    body.addEventListener('htmx:load', inspect);
    inspect();
  }

  // History changed while its list was being fetched: the list says at which count of the changes
  // it was read, and is fetched again until that is the last one the stream told.
  let told = 0;
  body.addEventListener('htmx:sseBeforeMessage', ({ detail: { type, data } }) => { if (type === 'history') told = Number(data); });
  body.addEventListener('htmx:afterSettle', () => {
    const results = document.getElementById('history-results');
    if (results && Number(results.dataset.seen) < told) {
      htmx.trigger(results.querySelector('[hx-get]'), 'sse:history', { data: told });
    }
  });

  // The quick resolution picker normally saves on change. While editing
  // rules it belongs to the draft, including when the disclosure is closed.
  body.addEventListener('change', (event) => {
    const editor = document.getElementById('profile-editor');
    if (!editor || !event.target.closest('#resolution-form')) return;
    if (editor.open || [...editor.querySelectorAll('[form="resolution-form"]')].some(altered)) {
      event.stopPropagation();
      editor.open = true;
    }
  }, true);
  body.addEventListener('input', ({ target }) => {
    const editor = target.closest('.release-rules') ||
      (target.closest('#resolution-form') && document.getElementById('profile-editor'));
    if (!editor) return;
    const preview = editor.querySelector('[data-preview]');
    if (!preview) return;
    htmx.trigger(preview, 'htmx:abort');
    editor.querySelector('[role="status"]').replaceChildren();
  });

  // The filters of History put only what is set in the address.
  body.addEventListener('htmx:configRequest', (event) => {
    if (event.detail.elt?.id !== 'history-filter') return;
    if (!event.detail.parameters.failed) {
      document.getElementById('history-cause').value = '';
      delete event.detail.parameters.cause;
    }
    for (const key of Object.keys(event.detail.parameters)) {
      if (event.detail.parameters[key] === '') delete event.detail.parameters[key];
    }
  });

  // Visiting from another time zone must leave the shared schedule alone.
  const useZone = document.getElementById('device-zone');
  if (useZone) {
    const zone = document.getElementById('time_zone');
    const device = Intl.DateTimeFormat().resolvedOptions().timeZone;
    if (device) {
      useZone.hidden = false;
      const update = () => { useZone.disabled = zone.value === device; };
      zone.addEventListener('input', update);
      useZone.addEventListener('click', () => {
        zone.value = device;
        zone.dispatchEvent(new Event('input', { bubbles: true }));
      });
      update();
    }
  }

  // A time is written in UTC by the server, and in the visitor's own time here, for each <time>
  // the page has and each one that is swapped in. A time under a day old is said as how long ago
  // it was, and the full time is its title. An air date or a release day (data-day) says its day as a
  // person does, with the time beside it only today and tomorrow: Yesterday, Tonight 9:00 PM,
  // Thursday, and a date from a week on and for what is longer past. What just happened (data-week)
  // says how long ago first. One with no moment (no data-ts) is a day, the same day everywhere.
  const ago = (seconds) => {
    if (seconds < 60) return 'just now';
    if (seconds < 3600) return `${Math.floor(seconds / 60)} min ago`;
    return `${Math.floor(seconds / 3600)} h ago`;
  };
  // Making a formatter costs more than writing with it many times, so each form has one. They are made
  // again every half minute, for a visitor whose time zone changed.
  const FORMS = {
    clock: { timeStyle: 'short' },
    weekday: { weekday: 'long' },
    heading: { weekday: 'long', month: 'short', day: 'numeric' },
    day: { month: 'short', day: 'numeric' },
    dayAndYear: { month: 'short', day: 'numeric', year: 'numeric' },
    date: { dateStyle: 'medium' },
    moment: { dateStyle: 'medium', timeStyle: 'short' },
    second: { dateStyle: 'medium', timeStyle: 'medium' },
  };
  let formatters = {};
  const formatter = form => formatters[form] ??= new Intl.DateTimeFormat(undefined, FORMS[form]);
  const dated = (form, at) => formatter(form).format(at);
  const daysAhead = (at) => Math.round((new Date(at).setHours(12, 0, 0, 0) - new Date().setHours(12, 0, 0, 0)) / 864e5);
  const day = (at, timed) => {
    const ahead = daysAhead(at);
    if (ahead === -1) return 'Yesterday';
    if (ahead === 0 || ahead === 1) {
      const name = ahead ? 'Tomorrow' : at.getHours() < 18 ? 'Today' : 'Tonight';
      return timed ? `${name} ${dated('clock', at)}` : name;
    }
    if (ahead > 1 && ahead < 7) return dated('weekday', at);
    return dated(at.getFullYear() === new Date().getFullYear() ? 'day' : 'dayAndYear', at);
  };
  // Sort timed episodes by the viewer's day. A movie's release day has
  // no time zone, so treating its ISO date as a UTC instant would move it.
  const weekZones = new WeakMap();
  function groupWeek(week) {
    const heading = formatter('heading');
    const zone = heading.resolvedOptions().timeZone;
    if (zone && zone === weekZones.get(week)) return;
    const groups = new Map();
    for (const row of week.querySelectorAll('.home-row')) {
      const time = row.querySelector('time');
      const timed = time.hasAttribute('data-ts');
      const at = timed ? new Date(Number(time.dataset.ts) * 1000) : new Date(time.dateTime + 'T12:00');
      if (Number.isNaN(at.getTime())) return;
      const key = timed ? [at.getFullYear(), String(at.getMonth() + 1).padStart(2, '0'),
        String(at.getDate()).padStart(2, '0')].join('-') : time.dateTime;
      if (!groups.has(key)) groups.set(key, { at, allDay: [], scheduled: [] });
      const group = groups.get(key);
      if (timed) {
        time.dataset.clock = '';
        group.scheduled.push(row);
      } else {
        time.hidden = true;
        group.allDay.push(row);
      }
    }
    const days = [];
    for (const key of [...groups.keys()].sort()) {
      const group = groups.get(key);
      const section = document.createElement('section');
      const label = document.createElement('h2');
      const date = document.createElement('time');
      date.dateTime = key;
      date.textContent = heading.format(group.at);
      label.append(date);
      const list = document.createElement('ol');
      list.className = 'home-list';
      for (const row of group.allDay) list.append(row);
      for (const row of group.scheduled) list.append(row);
      section.append(label, list);
      days.push(section);
    }
    week.replaceChildren(...days);
    weekZones.set(week, zone);
  }
  const localize = (root) => {
    const week = root.id === 'coming-week' ? root : root.querySelector?.('#coming-week');
    if (week) groupWeek(week);
    const now = Date.now();
    for (const time of root.querySelectorAll?.('time[data-ts]') ?? []) {
      const at = new Date(Number(time.dataset.ts) * 1000);
      if (Number.isNaN(at.getTime())) continue;
      const age = (now - at.getTime()) / 1000;
      const text = 'clock' in time.dataset ? dated('clock', at)
        : 'day' in time.dataset ? day(at, true)
        : age >= 0 && age < 86400 ? ago(age)
          : 'week' in time.dataset ? day(at, true)
            : dated('moment', at);
      if (time.textContent !== text) time.textContent = text;
      time.title = dated('second', at);
    }
    for (const time of root.querySelectorAll?.('time:is([data-week], [data-day]):not([data-ts], [hidden])') ?? []) {
      const at = new Date(`${time.getAttribute('datetime')}T12:00`);
      if (Number.isNaN(at.getTime())) continue;
      const text = day(at, false);
      if (time.textContent !== text) time.textContent = text;
      time.title = dated('date', at);
    }
  };
  localize(document);
  // The first one htmx sends is of the body, whose times have just been written.
  body.addEventListener('htmx:load', (event) => {
    if (event.target !== body) localize(event.target);
  });
  const refreshTimes = () => {
    formatters = {};
    localize(document);
  };
  setInterval(refreshTimes, 30000);
  document.addEventListener('visibilitychange', () => {
    if (document.hidden) return;
    refreshTimes();
    lookAgain();
  });

  // A line of facts that a narrow page may cut has all of them in its title.
  const lines = '.release-facts, .release-lands, .result-job, .state-notes, .job .row-facts, .entry .row-facts';
  body.addEventListener('pointerover', (event) => {
    const line = event.target.closest(lines);
    if (!line) return;
    const facts = Array.from(line.children, (fact) => fact.textContent.trim()).filter(Boolean);
    line.title = facts.join(', ') || line.textContent;
  });

  // An indexer was added: the list is made again with the forms shut, and the focus goes back to
  // the button that opened them, where the notice says what was added.
  body.addEventListener('htmx:load', (event) => {
    if (event.target.id !== 'indexers-panel') return;
    document.querySelector('#indexer-new > summary')?.focus();
    document.querySelector('#indexers [data-fresh]')?.scrollIntoView({ block: 'nearest' });
  });

  // A link that names a row of Settings (#server-1, #indexer-2, #app-0) opens that row's form at
  // what is wrong (the row's data-mend), or at its own button when nothing is. An indexer nobody has
  // tested is drawn again with what its test found, and is gone to again then. The focus is never
  // taken from a person who is typing, and a row that a button of the page just changed (`told` in
  // the state of the address) stays shut.
  let named = null;
  const goToNamed = () => {
    const row = named && document.getElementById(named.id);
    const form = row?.querySelector('.item-edit-box');
    if (!form) return;
    const wrong = document.getElementById(row.dataset.mend);
    const to = wrong && !wrong.disabled ? wrong : form.querySelector('summary');
    if (!named.opened && (form.contains(wrong) || !wrong)) form.open = true;
    const at = document.activeElement;
    const typing = at.matches('input, select, textarea') && (at.id !== named.focused || altered(at));
    const shut = named.opened && !form.open;
    if (!typing && !shut) {
      if (!named.opened) row.scrollIntoView();
      to.focus();
      to.select?.();
      named.focused = to.id;
    }
    named.opened = true;
    if (!row.matches('[hx-trigger]')) named = null;
  };
  const nameRow = () => {
    const id = location.hash.slice(1);
    // Earlier releases linked to History with just a fragment. Recover the
    // page and archive tab once, even if that job has since been removed.
    if (document.getElementById('history') && /^job-SABnzbd_nzo_[a-z0-9_]{8}$/.test(id)
        && !location.search) {
      const panel = document.getElementById(id)?.querySelector('.entry-panel');
      if (panel) panel.open = true;
      else location.replace(`${base}/history?job=${id.slice(4)}#${id}`);
      return;
    }
    named = id && !history.state?.told ? { id } : null;
    goToNamed();
  };
  // Once the browser itself has gone to the row, which takes the focus from what has it.
  window.addEventListener('load', nameRow);
  window.addEventListener('hashchange', nameRow);
  body.addEventListener('htmx:load', goToNamed);

  // A form of the Indexers page that is refused answers with the form itself and a 422, with the
  // sentence on its field: that answer is swapped in, and is no error for the notice.
  body.addEventListener('htmx:beforeSwap', (event) => {
    const { xhr } = event.detail;
    if (xhr.status === 422 && xhr.getResponseHeader('X-Fragment') === '1') {
      event.detail.shouldSwap = true;
      event.detail.isError = false;
    }
  });

  // A Test that fails on a field answers with that field's note, which goes under it, as the page
  // without a script has it, until the next Test of the form. A person who types keeps the focus.
  body.addEventListener('htmx:afterSwap', (event) => {
    const result = event.target;
    const form = result.matches('.test-result') && result.closest('form');
    if (!form) return;
    const fieldOf = (note) => document.getElementById(note.id.slice(0, -'-note'.length));
    for (const old of form.querySelectorAll('.field-error[data-tested]')) {
      fieldOf(old).removeAttribute('aria-invalid');
      old.remove();
    }
    for (const note of result.querySelectorAll('.field-error')) {
      const field = fieldOf(note);
      note.dataset.tested = '';
      field.after(note);
      field.setAttribute('aria-invalid', 'true');
      field.setAttribute('aria-describedby', note.id);
      if (!document.activeElement.matches('input, select, textarea')) field.focus();
    }
    if (!result.firstElementChild) result.replaceChildren();
  });

  // The list of indexers asks for itself every 30 seconds, so that a hold counts down and ends,
  // unless a form is open or a request is at work.
  if (document.getElementById('indexers')) {
    setInterval(() => {
      const busy = document.querySelector('#indexers-panel .htmx-request, #indexer-new[open], #indexers .item-edit-box[open]');
      if (document.hidden || busy || !document.getElementById('indexers')) return;
      htmx.ajax('GET', location.pathname, { target: '#indexers', select: '#indexers', swap: 'outerHTML' });
    }, 30000);
  }

  // The Search form. On a phone the filters are behind a disclosure; on a desktop they are all
  // there. A Season and Episode that the category hides are not sent, and a search that waits for
  // its indexers says so.
  const phone = matchMedia('(max-width: 47.5rem)');
  const searchForm = document.getElementById('search-form');
  if (searchForm) {
    const indexer = document.getElementById('search-indexer');
    const status = document.getElementById('search-status');
    const filters = searchForm.querySelector('details.search-filters');
    const category = document.getElementById('search-cat');
    const tv = () => category.selectedOptions[0]?.hasAttribute('data-tv');
    const oneIndexer = () => indexer.value ? indexer.selectedOptions[0].dataset.name : '';
    // Opening the inner screen always shows all filters. Going back restores
    // the disclosure, unless closing it would hide an edit in progress.
    let expanded = false;
    filters.open = !phone.matches;
    phone.addEventListener('change', () => {
      if (!phone.matches) expanded = filters.open;
      filters.open = !phone.matches || expanded || filters.contains(document.activeElement);
    });
    filters.addEventListener('input', () => {
      expanded = true;
      const season = document.getElementById('search-season').value.trim();
      const episode = document.getElementById('search-ep').value.trim();
      const words = [
        category.value && category.selectedOptions[0].textContent,
        tv() && season && `S${season}${episode ? `E${episode}` : ''}`,
        oneIndexer(),
      ].filter(Boolean);
      filters.querySelector('summary').textContent = words.length ? `Filters: ${words.join(' · ')}` : 'Filters';
    });
    searchForm.addEventListener('submit', () => {
      // Closed TV filters still apply. Only a change of category makes them irrelevant.
      for (const field of searchForm.querySelectorAll('.tv-only input')) field.disabled = !tv();
      const one = oneIndexer();
      const count = Number(searchForm.dataset.indexers);
      status.textContent = `Searching ${one || `${count} ${count === 1 ? 'indexer' : 'indexers'}`}…`;
      status.hidden = false;
      document.getElementById('search-results')?.setAttribute('aria-busy', 'true');
    });
    window.addEventListener('pageshow', () => {
      for (const field of searchForm.querySelectorAll('.tv-only input')) field.disabled = false;
    });
  }

  // The indexers a search could not reach are one line on a phone, which opens to name them; on a
  // desktop they are listed. The results come after the page, so each that comes is fitted too.
  const fitNotes = () => {
    const notes = document.getElementById('search-notes');
    if (notes) notes.open = !phone.matches;
  };
  phone.addEventListener('change', fitNotes);
  body.addEventListener('htmx:load', fitNotes);
  fitNotes();

  // The results of a search come after its page, so the browser that comes back to it, or reads it
  // again, has nothing to scroll down to. The address keeps how far down the page was, and the page
  // goes there when the results are in, unless the person has moved it by then.
  const awaited = document.querySelector('#search-results[aria-busy]');
  if (searchForm) {
    // Switching between table rows and the compact list can lose the browser's
    // scroll anchor. Remember the release at the top, including how far into it
    // the reader is. A height-only resize (the keyboard) needs no correction.
    let width = innerWidth;
    let reading;
    window.addEventListener('scrollend', () => {
      const row = document.elementFromPoint(innerWidth / 2, 1)?.closest('tr.release');
      const box = row?.getBoundingClientRect();
      reading = box ? { row, fraction: box.top / box.height } : null;
    });
    window.addEventListener('resize', () => {
      if (width === innerWidth) return;
      width = innerWidth;
      if (document.getElementById('reader') || !reading?.row.isConnected) return;
      const box = reading.row.getBoundingClientRect();
      scrollBy({ top: box.top - reading.fraction * box.height, behavior: 'instant' });
    });

    const back = history.state?.top ?? 0;
    let landed = !awaited;
    let writing = 0;
    const note = () => {
      clearTimeout(writing);
      if (landed && (history.state?.top ?? 0) !== scrollY) history.replaceState({ ...history.state, top: scrollY }, '');
    };
    const move = () => { landed = true; };
    for (const type of ['wheel', 'touchmove', 'keydown']) window.addEventListener(type, move, { once: true, passive: true });
    window.addEventListener('scroll', () => {
      clearTimeout(writing);
      writing = setTimeout(note, 200);
    }, { passive: true });
    window.addEventListener('pagehide', note);
    body.addEventListener('htmx:load', (event) => {
      if (landed || event.target.id !== 'search-results') return;
      landed = true;
      scrollTo({ top: back, behavior: 'instant' });
    });
  }

  // Back and Forward reload filtered pages. Remember only opaque history
  // entry keys and scroll offsets, never the filter or the page contents.
  const positions = `fusenet.positions:${base}`;
  const returning = `fusenet.returning:${base}`;
  let entry;
  const entered = () => {
    entry = window.navigation?.currentEntry?.key;
    // htmx writes this path even with historyCacheSize=0. Without it htmx
    // uses the current URL, which is enough when the page always reloads.
    try { sessionStorage.removeItem('htmx-current-path-for-history'); } catch { /* optional */ }
  };
  entered();
  body.addEventListener('htmx:pushedIntoHistory', entered);
  body.addEventListener('htmx:replacedInHistory', entered);
  if (entry) {
    let places = new Map();
    try {
      const saved = JSON.parse(sessionStorage.getItem(positions));
      if (Array.isArray(saved)) places = new Map(saved.slice(-64));
      const back = sessionStorage.getItem(returning);
      sessionStorage.removeItem(returning);
      const top = places.get(entry);
      if (entry === back && Number.isFinite(top)) {
        history.scrollRestoration = 'manual';
        scrollTo({ top, behavior: 'instant' });
        window.addEventListener('pagehide', () => { history.scrollRestoration = 'auto'; });
      }
    } catch { /* Let the browser restore the page when storage is unavailable. */ }
    body.addEventListener('htmx:beforeHistorySave', () => {
      places.delete(entry);
      places.set(entry, seenAt);
      if (places.size > 64) places.delete(places.keys().next().value);
      try { sessionStorage.setItem(positions, JSON.stringify([...places])); } catch { /* optional */ }
    });
    window.addEventListener('popstate', (event) => {
      if (!event.state?.htmx) return;
      try { sessionStorage.setItem(returning, window.navigation.currentEntry.key); } catch { /* optional */ }
    });
  }

  // A font or language change can move the selected tab without resizing the strip.
  // Leave manual scrolling and the on-screen keyboard alone.
  for (const tab of document.querySelectorAll('.tabs a[aria-current]')) {
    const line = tab.parentElement;
    const observer = new ResizeObserver(() => {
      const current = line.querySelector('a:focus') ?? tab;
      line.scrollLeft = current.offsetLeft - line.offsetLeft - (line.clientWidth - current.offsetWidth) / 2;
    });
    observer.observe(line);
    for (const link of line.querySelectorAll('a')) observer.observe(link);
  }

  // The numbers of the live stream: a message a second at most, naming only what moved.
  const write = (root, field, text) => {
    const element = root.querySelector(`[data-f="${field}"]`);
    if (!element || element.textContent === text) return;
    // Keep the text node (and its layout object) across ticks. Empty fields
    // must have no children because the compact layout uses :empty.
    if (text && element.firstChild instanceof Text) element.firstChild.data = text;
    else element.textContent = text;
  };

  const readouts = document.getElementById('queue-readouts');

  // The tab says how the queue is doing: the speed and the time left while it downloads, and that
  // it is paused.
  const idleTitle = document.title;
  const retitle = () => {
    if (!readouts) return;
    const text = (field) => readouts.querySelector(`[data-f="${field}"]`)?.textContent ?? '';
    const left = text('left');
    let next = idleTitle;
    if (document.querySelector('#queue-controls .state--paused')) next = 'Paused - fusenet';
    else if (left && left !== '-' && left !== '–') next = `${text('speed')} - ${left} - fusenet`;
    if (document.title !== next) document.title = next;
  };
  body.addEventListener('htmx:oobAfterSwap', retitle);
  body.addEventListener('htmx:afterSwap', retitle);

  const apply = (numbers) => {
    if (readouts) {
      // A limit or an estimate with a day count may need an extra line.
      readouts.classList.toggle('fixed-lines', !numbers.limit && !numbers.left.includes(' '));
      for (const field of ['speed', 'left', 'size_left', 'free', 'limit']) write(readouts, field, numbers[field]);
      retitle();
    }
    for (const [id, permille, percent, done, speed, eta, missing = ''] of numbers.rows) {
      const row = document.getElementById(`job-${id}`);
      if (!row) continue;
      const bar = row.querySelector('[data-f="bar"]');
      if (bar && permille === null) bar.removeAttribute('value');
      else if (bar && (bar.position < 0 || bar.value !== permille)) bar.value = permille;
      write(row, 'pct', percent);
      write(row, 'done', done);
      write(row, 'speed', speed);
      write(row, 'eta', eta);
      write(row, 'missing', missing);
      row.querySelector('.job-meters')?.classList.toggle('fixed-lines', !eta.includes(' '));
    }
  };

  // Rows that changed place: each goes after the row the server names (first when there is none).
  // The row itself is moved, not made again, so a priority change in a queue of 300 costs one
  // move. A row the page does not have, because its own Delete took it away, is skipped; a row to
  // follow that it does not have means the page's order is not the server's, and the stream is
  // opened anew, which tells the whole list.
  // The rows in the server's order, while a paused row is held out of it.
  let order = null;
  const rowIds = (list) => Array.from(list.children, (row) => row.id.slice(4));
  // `order` with the jobs that left out of it, and those that joined at its end.
  const sync = (list) => {
    const here = rowIds(list);
    const known = new Set(order);
    order = [...order.filter((id) => document.getElementById(`job-${id}`)), ...here.filter((id) => !known.has(id))];
  };
  // Keep focus on the control during a live reorder, including for a
  // keyboard user whose button is still pressed.
  const moveRow = (list, row, before) => {
    if (row === before || row.nextElementSibling === before) return;
    if (list.moveBefore) list.moveBefore(row, before);
    else list.insertBefore(row, before);
  };
  // Puts the rows in `order`, but for the held ones, which stay where they are in the list. A row
  // that is in the way of the next goes to the end first, so that when the first goes last, no other
  // moves: a press on a button that is moved is lost.
  const arrange = (list) => {
    const here = rowIds(list);
    const wanted = order.filter((id) => !pinned.has(id));
    here.forEach((id, at) => { if (pinned.has(id)) wanted.splice(at, 0, id); });
    wanted.forEach((id, at) => {
      const row = document.getElementById(`job-${id}`);
      const there = list.children[at];
      if (there === row) return;
      if (there?.nextElementSibling === row) moveRow(list, there, null);
      else moveRow(list, row, there ?? null);
    });
    if (pinned.size === 0) order = null;
  };
  // Queue rows have delegated buttons and checkboxes. A streamed edit only needs
  // the changed rows, not htmx setup or a snapshot of every input in the list.
  const editRows = (sent) => {
    const settle = hold();
    const edited = [];
    let focus;
    for (const part of [...sent.children]) {
      if (part.matches('div[hx-swap-oob="beforeend:#queue"]')) {
        for (const row of [...part.children]) {
          if (!document.getElementById(row.id)) queueList.append(row);
        }
        continue;
      }
      const old = document.getElementById(part.id);
      if (!old || old.parentElement !== queueList) continue;
      if (old.contains(document.activeElement)) {
        focus = keyOf(document.activeElement);
        document.activeElement.blur();
      }
      part.removeAttribute('hx-swap-oob');
      // Above the viewport, a placeholder can have a different height
      // from the row. Measure the edited row at its real height once.
      if (seenAt > 0) {
        part.classList.add('job--promoted');
        edited.push(part);
      }
      old.replaceWith(part);
    }
    settle();
    for (const row of edited) row.classList.remove('job--promoted');
    findKey(focus)?.focus({ preventScroll: true });
  };
  // Makes the list the one the server sent whole, whatever the page missed. A row that is the same
  // stays the element it was, and a held one stays where it is.
  const merge = (sent) => {
    const list = document.getElementById('queue');
    const rows = [...sent.children];
    keep(list);
    order = rows.map((row) => row.id.slice(4));
    const queued = new Set(order);
    for (const id of rowIds(list)) if (!queued.has(id)) document.getElementById(`job-${id}`).remove();
    for (const row of rows) {
      const old = document.getElementById(row.id);
      if (!old) list.append(row);
      else if (old.dataset.rev !== row.dataset.rev) old.replaceWith(row);
    }
    arrange(list);
  };
  let promoted = null;
  const place = (steps) => {
    const list = document.getElementById('queue');
    if (!list) return;
    // Older browsers without moveBefore need focus restored after a move.
    const focused = document.activeElement;
    const settle = hold(new Set(steps.map(([id]) => `job-${id}`).filter((id) => !pinned.has(id.slice(4)))));
    if (order) {
      sync(list);
      for (const [id, after] of steps) {
        const from = order.indexOf(id);
        if (from < 0) continue;
        if (after !== null && !order.includes(after)) {
          openAnew();
          return;
        }
        order.splice(from, 1);
        order.splice(after === null ? 0 : order.indexOf(after) + 1, 0, id);
      }
      arrange(list);
    } else {
      for (const [id, after] of steps) {
        const row = document.getElementById(`job-${id}`);
        if (!row) continue;
        const anchor = after === null ? null : document.getElementById(`job-${after}`);
        if (after !== null && !anchor) {
          openAnew();
          return;
        }
        // A job brought to the front from far off screen otherwise gets laid out
        // twice, first as a placeholder. Keep at most one such row eager.
        if (!anchor || anchor === list.firstElementChild) {
          promoted?.classList.remove('job--promoted');
          row.classList.add('job--promoted');
          promoted = row;
        }
        moveRow(list, row, anchor ? anchor.nextElementSibling : list.firstElementChild);
      }
    }
    settle();
    if (focused !== document.activeElement && focused.isConnected) focused.focus({ preventScroll: true });
  };

  // A job that is paused here keeps its place while the page is open, so that its Resume is where
  // its Pause was, though the server's order puts the job that runs above it. It takes the place
  // the server gives it when it is resumed, and when any job is moved: a move is seen in the order
  // the server has, and can be none in another.
  const pin = (ids) => {
    const list = document.getElementById('queue');
    if (order === null) order = rowIds(list);
    for (const id of ids) pinned.set(id, Infinity);
  };
  const unpin = (ids) => {
    const held = ids.filter((id) => pinned.delete(id));
    const list = document.getElementById('queue');
    if (held.length === 0 || !list) return;
    const settle = hold(new Set(held.map((id) => `job-${id}`)));
    sync(list);
    arrange(list);
    settle();
  };
  const unpinAll = () => unpin([...pinned.keys()]);
  // A pin holds from the click, and ends when the job is not paused in the frame that has the pause
  // in it, or a later one: the pause was refused, or somebody ended it.
  const recheck = () => {
    unpin([...pinned.keys()].filter((id) => {
      const row = document.getElementById(`job-${id}`);
      return !row || (pinned.get(id) <= (heard ?? 0) && !row.querySelector('[data-post$="/resume"]'));
    }));
  };
  const answered = (ids, frame) => {
    for (const id of ids) if (pinned.has(id)) pinned.set(id, frame);
    recheck();
  };
  // The list, the numbers, the ids of the jobs that left and the rows that changed place are applied
  // here, before htmx sees the message, and htmx is told not to swap it: a message that is not
  // markup has nothing to swap, and the swap costs more than the write. A row that is already gone
  // is nothing to remove.
  body.addEventListener('htmx:sseBeforeMessage', (event) => {
    const { type, data } = event.detail;
    queueMicrotask(recheck);
    if (type === 'queue' && queueList) {
      event.preventDefault();
      const sent = new DOMParser().parseFromString(data, 'text/html');
      const list = sent.getElementById('queue');
      if (list) merge(list);
      else editRows(sent.body);
      return;
    }
    const same = type === 'controls' && /data-rev="(\w+)"/.exec(data)?.[1] === document.getElementById('queue-controls').dataset.rev;
    if (same) event.preventDefault();
    if (type !== 'numbers' && type !== 'gone' && type !== 'place' && type !== 'notice') return;
    event.preventDefault();
    try {
      const message = JSON.parse(data);
      if (type === 'numbers') apply(message);
      else if (type === 'place') place(message);
      else if (type === 'notice') say(message.text, message.kind);
      else {
        const settle = hold(new Set(message.map((id) => `job-${id}`)));
        for (const id of message) document.getElementById(`job-${id}`)?.remove();
        settle();
      }
    } catch (error) {
      console.error(`a ${type} message that does not parse`, error);
    }
  });

  // The stream closes for good on an answer that is not 200, and the browser does not say why.
  // htmx reconnects on its own, and when it cannot, one authenticated request tells a session
  // that ended from a server that is down: only the first sends you to the login, which comes
  // back to this page.
  let asking = false;
  body.addEventListener('htmx:sseError', async () => {
    if (asking) return;
    asking = true;
    try {
      const answer = await fetch(`${base}/native/v1/status`, { credentials: 'same-origin', cache: 'no-store' });
      if (answer.status === 401) location.assign(`${base}/login?next=${encodeURIComponent(location.pathname)}`);
      else heardAgain();
    } catch {
      lostContact();
    } finally {
      setTimeout(() => { asking = false; }, 5000);
    }
  });

  // How long fusenet has been running: the page says it when it is made, and this keeps it true.
  const since = document.querySelector('[data-since]');
  if (since) {
    const start = Number(since.dataset.since);
    const tick = () => {
      const left = Math.max(0, Math.floor(Date.now() / 1000 - start));
      const two = (n) => String(n).padStart(2, '0');
      const days = Math.floor(left / 86400);
      const hours = Math.floor(left / 3600) % 24;
      const clock = `${two(Math.floor(left / 60) % 60)}:${two(left % 60)}`;
      since.textContent = days > 0 ? `${days}d ${two(hours)}:${clock}` : `${hours}:${clock}`;
    };
    tick();
    setInterval(tick, 1000);
  }

  // After Restart now: wait for fusenet to go down and come back, then go to the page it named.
  // When nothing starts it again, say so, because a fusenet that was started by hand stays down.
  const restarting = document.getElementById('restarting');
  if (restarting) {
    const text = document.getElementById('restarting-text');
    const began = Date.now();
    let wentDown = false;
    const alive = async () => {
      try {
        const answer = await fetch(`${base}/ping`, { cache: 'no-store' });
        return answer.ok;
      } catch {
        return false;
      }
    };
    const look = async () => {
      if (await alive()) {
        // A restore starts a fresh process directly. It can be back before the first poll.
        if (wentDown || restarting.hasAttribute('data-restore')) {
          location.assign(restarting.dataset.next);
          return;
        }
      } else {
        wentDown = true;
      }
      if (Date.now() - began > 90000) {
        text.textContent = wentDown
          ? 'fusenet stopped and has not come back. If you started it by hand, start it again, then open this page.'
          : 'fusenet did not stop. Reload this page to see where it stands.';
        return;
      }
      setTimeout(look, 1000);
    };
    setTimeout(look, 500);
  }

  // The first-run page and Security: the two new passwords are checked against each other
  // before anything is posted, so a typo costs no round trip.
  for (const [first, again] of [['password', 'password-again'], ['pw-new', 'pw-confirm']]) {
    const firstPassword = document.getElementById(first);
    const confirmField = document.getElementById(again);
    if (!firstPassword || !confirmField) continue;
    const same = () => confirmField.setCustomValidity(
      confirmField.value === firstPassword.value ? '' : 'The two passwords are not the same.',
    );
    confirmField.addEventListener('input', same);
    firstPassword.addEventListener('input', same);
  }
})();

// Settings. A choice that has a number beside it turns the number off when its choice has none
// (data-enables names the number, data-off the choice without one), and a Copy button puts the
// text of the key, or of History's folder, beside it on the clipboard.
(() => {
  'use strict';

  document.addEventListener('change', (event) => {
    const choice = event.target;
    if (!choice.matches?.('select[data-enables]')) return;
    const number = document.getElementById(choice.dataset.enables);
    if (number) number.disabled = choice.value === choice.dataset.off;
  });

  // The clipboard API needs a secure page, and fusenet is often opened as http://192.168.x.x:
  // there the text is selected and copied the old way.
  const copy = async (source) => {
    const text = source.textContent.trim();
    try {
      await navigator.clipboard.writeText(text);
      return true;
    } catch {
      const range = document.createRange();
      range.selectNodeContents(source);
      const selection = getSelection();
      selection.removeAllRanges();
      selection.addRange(range);
      return document.execCommand('copy');
    }
  };
  const resting = new WeakMap();
  document.addEventListener('click', async (event) => {
    const button = event.target.closest?.('button[data-copy]');
    const source = button?.closest('dd')?.querySelector('code');
    if (!source) return;
    if (!resting.has(button)) resting.set(button, button.textContent);
    button.textContent = await copy(source) ? 'Copied' : 'Select it and press Ctrl+C';
    setTimeout(() => { button.textContent = resting.get(button); }, 2500);
  });

  // After a button of Settings: the note is on the page, so the address no longer needs to say
  // what was done (a reload would say it again), and a refused form that was posted to
  // `/settings/servers/0/save` goes back to the page's own address (a reload would post again).
  const here = document.querySelector('.tabs a[aria-current]')?.getAttribute('href');
  if (here) {
    const address = new URL(location.href);
    const own = new URL(here, location.href).pathname;
    if (address.pathname.startsWith(`${own}/`)) {
      history.replaceState(null, '', own);
    } else if (document.querySelector('[data-done]') || address.searchParams.has('ran')) {
      for (const key of ['saved', 'done', 'name', 'ran']) address.searchParams.delete(key);
      history.replaceState({ told: true }, '', `${address.pathname}${address.search}${address.hash}`);
    }
  }
})();

// System, Log: the page holds the newest lines, and the two controls hide the ones that do not
// match. The server sends every line with its level, and this only sets `hidden` on each <li>.
(() => {
  'use strict';

  const tools = document.getElementById('log-tools');
  if (!tools) return;
  const level = document.getElementById('log-level');
  const find = document.getElementById('log-find');

  const apply = () => {
    const count = document.getElementById('log-count');
    const text = find.value.trim().toLowerCase();
    const lines = document.querySelectorAll('#log-lines li');
    let shown = 0;
    for (const line of lines) {
      const at = line.dataset.level;
      const wanted = level.value === '' || at === 'error' || (level.value === 'warn' && at === 'warn');
      line.hidden = !(wanted && (text === '' || line.textContent.toLowerCase().includes(text)));
      if (!line.hidden) shown += 1;
    }
    if (!count) return;
    count.dataset.all ??= count.textContent;
    count.textContent = level.value === '' && text === ''
      ? count.dataset.all
      : `${shown} of ${lines.length} lines`;
  };

  // The filters live in the address, so a reload or a shared link keeps them.
  const remember = () => {
    const address = new URL(location.href);
    for (const [key, value] of [['level', level.value], ['find', find.value.trim()]]) {
      if (value) address.searchParams.set(key, value);
      else address.searchParams.delete(key);
    }
    history.replaceState(null, '', `${address.pathname}${address.search}${address.hash}`);
  };
  const asked = new URLSearchParams(location.search);
  if ([...level.options].some((option) => option.value === asked.get('level'))) level.value = asked.get('level');
  find.value = asked.get('find') ?? '';

  tools.hidden = false;
  level.addEventListener('change', () => { apply(); remember(); });
  find.addEventListener('input', () => { apply(); remember(); });
  apply();
  // Refresh swaps the lines in, and the filters are still the visitor's.
  document.body.addEventListener('htmx:load', (event) => {
    if (event.target.id === 'log-body') apply();
  });
})();

// Series. A season, and a show of Wanted, stays folded or open as the person left it: over the swap
// of the show's own toggle, and in this tab over a reload. A link that names an episode opens the
// season it is in.
(() => {
  'use strict';

  if (!document.querySelector('.seasons')) return;
  const all = () => document.querySelectorAll('.seasons > .season');
  const fold = (left) => {
    for (const season of all()) if (typeof left[season.id] === 'boolean') season.open = left[season.id];
  };

  const key = `folds ${location.pathname}`;
  let chosen = {};
  try {
    const saved = JSON.parse(sessionStorage.getItem(key));
    if (saved && typeof saved === 'object' && !Array.isArray(saved)) chosen = saved;
  } catch { /* no storage: a reload has the folds of the page */ }
  document.addEventListener('click', (event) => {
    const head = event.target.closest('.season-head');
    if (!head || event.target.closest('button')) return;
    // The click folds or unfolds it after this.
    setTimeout(() => {
      chosen[head.parentElement.id] = head.parentElement.open;
      try {
        sessionStorage.setItem(key, JSON.stringify(chosen));
      } catch { /* the same */ }
    });
  });

  let before = {};
  document.body.addEventListener('htmx:beforeSwap', (event) => {
    if (!['seasons', 'content'].includes(event.detail.target.id)) return;
    before = Object.fromEntries([...all()].map((season) => [season.id, season.open]));
  });
  document.body.addEventListener('htmx:afterSwap', (event) => {
    if (['seasons', 'content'].includes(event.detail.target.id)) fold(before);
  });

  // The rows of a season that the page was sent without come with the next look of the page's poller
  // once it is opened, whoever opens it, and a look that was on its way is given up. Then the page goes
  // to the episode a link named, or, loaded again or come back to, where it was left, unless the
  // person has moved on by then.
  const absent = '.season[open] tbody[data-episodes]';
  const listening = new Promise((heard) => { document.addEventListener('DOMContentLoaded', heard, { once: true }); });
  let look = 0;
  let sought = '';
  let left = null;
  const lookIn = (milliseconds) => {
    clearTimeout(look);
    look = setTimeout(() => {
      if (document.querySelector(absent)) htmx.trigger(document.body, 'series-asked');
    }, milliseconds);
  };
  document.addEventListener('toggle', async () => {
    for (const season of document.querySelectorAll('.season tbody[data-episodes] input')) {
      season.name = season.closest('.season').open ? 'open' : 'later';
    }
    await listening;
    lookIn(0);
  }, true);
  // While the server is away the poller asks again and again. One look that is under way is let end.
  const isLook = (event) => ['series-poll', 'series-tick'].includes(event.target.id);
  document.body.addEventListener('htmx:beforeRequest', (event) => { if (isLook(event)) clearTimeout(look); });
  document.body.addEventListener('htmx:afterRequest', (event) => { if (isLook(event)) lookIn(3000); });
  document.body.addEventListener('htmx:oobAfterSwap', () => {
    if (document.querySelector(absent)) return;
    if (sought) document.getElementById(sought)?.scrollIntoView({ block: 'center' });
    else if (left !== null) scrollTo({ top: left, behavior: 'instant' });
    sought = '';
    left = null;
  });
  for (const type of ['wheel', 'touchmove', 'keydown', 'pointerdown']) {
    window.addEventListener(type, () => { sought = ''; left = null; }, { passive: true });
  }
  const place = `place ${location.pathname}`;
  window.addEventListener('pagehide', () => {
    try {
      sessionStorage.setItem(place, scrollY);
    } catch { /* no storage: the browser alone puts the page back */ }
  });

  const goToNamed = () => {
    const id = location.hash.slice(1);
    const row = document.getElementById(id);
    const [, episode] = /^episode-(\d+)$/.exec(id) ?? [];
    const season = (row ?? document.querySelector(`tbody[data-episodes~="${episode}"]`))?.closest('.season');
    if (!season) return;
    sought = row ? '' : id;
    season.open = true;
    row?.scrollIntoView({ block: 'center' });
  };
  fold(chosen);
  if (performance.getEntriesByType('navigation')[0]?.type === 'navigate') goToNamed();
  else if (document.querySelector(absent)) {
    try {
      const top = JSON.parse(sessionStorage.getItem(place));
      if (Number.isFinite(top)) left = top;
    } catch { /* Leave the native scroll position alone. */ }
  }
  window.addEventListener('hashchange', goToNamed);
})();
