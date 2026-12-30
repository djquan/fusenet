// One selection per page. On the inner screen its details sit beside the
// list. The cover keeps the same controls and scroll position in a tray.
(() => {
  'use strict';
  const body = document.body;
  const side = matchMedia('(min-width: 680px)');
  const element = (tag, text, style) => {
    const node = document.createElement(tag);
    if (text) node.textContent = text;
    if (style) node.className = style;
    return node;
  };
  const button = (text, style = 'btn') => {
    const control = element('button', text, style);
    control.type = 'button';
    return control;
  };

  // Read text and links only. Buttons forward a click to the live form,
  // which owns validation, confirmations, category, CSRF and busy state.
  function describe(row, view) {
    const find = selector => row.querySelector(selector);
    const text = selector => find(selector)?.textContent.trim() || '';
    const field = key => text('[data-f="' + key + '"]');
    const state = () => [...row.querySelectorAll('.state, .state-quality, .state-next, .state-note')]
      .map(node => node.textContent.trim()).filter(Boolean).join(' · ');
    const facts = [];
    const actions = [];
    const fact = (key, value) => { if (value) facts.push([key, value]); };
    const link = (selector, label) => {
      const anchor = find(selector);
      if (anchor?.href) actions.push({ label: label || anchor.textContent.trim(), href: anchor.href, external: !!anchor.target });
    };
    const action = (key, selector) => {
      const control = find(selector);
      if (control) actions.push({ key, label: control.textContent.trim(), selector,
        disabled: control.disabled || control.getAttribute('aria-disabled') === 'true' });
    };
    let title = text('.row-name');
    switch (view) {
      case 'search': {
        const copies = [...row.querySelectorAll('[data-f=copy-indexer]')].map(node => node.textContent.trim());
        fact('Indexer', copies.length ? copies.join(' · ') : field('indexer'));
        fact('Age', field('age'));
        fact('Size', field('size'));
        fact('Grabs', field('grabs'));
        fact('Category', field('category'));
        fact('Goes in', field('lands'));
        fact('Comparison', field('comparison'));
        for (const reason of row.querySelectorAll('.release-comparison li')) fact('', reason.textContent);
        fact('Status', [field('mark'), field('pct'), field('via')].filter(Boolean).join(' · '));
        fact('', field('refused'));
        fact('', field('blocked'));
        for (const source of row.querySelectorAll('[data-source]')) fact('', source.textContent);
        action('grab', '[data-grab], [data-regrab]');
        link('.result-job a', 'Open download');
        link('.result-info', 'Indexer details ↗');
        break;
      }
      case 'queue':
        fact('Status', [field('status'), field('pct')].filter(Boolean).join(' · '));
        fact('Size', [field('done'), field('size')].filter(Boolean).join(' / '));
        fact('Speed', field('speed'));
        fact('Remaining', field('eta'));
        fact('Missing', field('missing'));
        fact('Category', field('category'));
        fact('Priority', field('priority'));
        fact('', field('note'));
        action('pause', '[data-post]');
        link('a[data-f=category]', 'Open title');
        action('more', '[data-menu]');
        break;
      case 'series':
        fact('Series', row.closest('.season').querySelector('h2').textContent);
        fact('Episode', text('.col-number'));
        fact('Air date', text('.col-aired'));
        fact('State', state());
        link('.col-number a', 'Open episode');
        link('.col-act > a', 'Search');
        action('search', '.col-act > button');
        break;
      case 'movies':
        title = text('.col-title a');
        fact('Cinemas', text('.col-cinemas'));
        fact('Home', text('.col-home'));
        fact('State', state());
        link('.col-title a', 'Open movie');
        action('search', '.col-act button');
        break;
      case 'cutoff':
        title = text('a');
        for (const cell of row.querySelectorAll('[data-label]')) fact(cell.dataset.label, cell.textContent);
        link('a', 'Open title');
        break;
      case 'attention':
        title = text('strong') || 'Needs attention';
        fact('', find('p br')?.nextSibling?.textContent.replace(/ · $/, '').trim() || text('p') || text('.notice-detail'));
        link('p a', 'History');
        link('p .failure-cause', 'Same cause');
        link('p br ~ a:not(.failure-cause)', 'Activity');
        link(':scope > a');
        link('.failure-actions a');
        action('retry', 'form[action$="/retry"] button');
        action('dismiss', 'form[action$="/dismiss"] button');
        action('resolve', ':scope > form button');
        break;
    }
    return { title, facts, actions };
  }

  let current;
  const markJob = id => {
    const url = new URL(location.href);
    url.hash = id;
    if (url.href !== location.href) history.replaceState(history.state, '', url);
  };
  function open(trigger, focus = true) {
    const layout = trigger.closest('.browse-list');
    if (!layout) return;
    const list = layout.firstElementChild;
    const pane = element('aside');
    pane.id = 'reader';
    pane.setAttribute('aria-labelledby', 'reader-title');
    const bar = element('div', '', 'reader-bar');
    const controls = {};
    for (const [key, label, mark] of [['previous', 'Previous', '‹'], ['next', 'Next', '›'], ['close', 'Close', '×']]) {
      const step = button(mark, 'btn btn--quiet');
      step.setAttribute('aria-label', label);
      step.title = label;
      step.dataset.step = key;
      bar.append(step);
      controls[key] = step;
    }
    const content = element('div', '', 'reader-content');
    const heading = element('h2');
    heading.id = 'reader-title';
    heading.setAttribute('aria-live', 'polite');
    const facts = element('dl');
    const buttons = element('div', '', 'reader-actions');
    content.append(heading, facts);
    pane.append(bar, content, buttons);
    layout.append(pane);

    let row, active, actions = [], frame = 0, settle = 0;
    let changed = false, moved = false;
    const visible = control => !control.closest('[hidden], details:not([open])');
    const neighbor = direction => {
      if (list.id === 'queue') {
        const step = direction === 1 ? 'nextElementSibling' : 'previousElementSibling';
        for (let item = row[step]; item; item = item[step]) {
          const candidate = item.querySelector('[data-peek]');
          if (candidate && visible(candidate)) return candidate;
        }
        return null;
      }
      const all = [...list.querySelectorAll('[data-peek]')].filter(visible);
      return all[all.indexOf(active) + direction];
    };
    const reveal = () => {
      const box = active.getBoundingClientRect();
      const panel = pane.getBoundingClientRect();
      const end = side.matches ? innerHeight - 88 : panel.top;
      let delta = 0;
      if (box.top < 8 || box.bottom > end - 8) delta = (box.top + box.bottom - end) / 2;
      if (side.matches && panel.bottom - delta > innerHeight) delta = panel.bottom - innerHeight + 12;
      if (delta) scrollBy({ top: delta, behavior: 'instant' });
    };
    const fit = () => {
      // A :has() rule on the list makes Chrome restyle every job on a
      // progress tick, even with the pane closed.
      const mode = side.matches ? 'side' : 'tray';
      if (layout.dataset.reader !== mode) layout.dataset.reader = mode;
      reveal();
      // Off-screen rows have estimated sizes until Chrome lays them out
      // at the new width. Correct once when those sizes have settled.
      cancelAnimationFrame(settle);
      settle = requestAnimationFrame(() => { settle = requestAnimationFrame(reveal); });
    };
    const reset = () => {
      active?.setAttribute('aria-expanded', 'false');
      active?.removeAttribute('aria-controls');
      row?.removeAttribute('data-reading');
    };
    const close = (focus = true) => {
      cancelAnimationFrame(frame);
      cancelAnimationFrame(settle);
      observer.disconnect();
      window.removeEventListener('resize', fit);
      reset();
      if (list.id === 'queue' && location.hash === '#' + row.id) markJob('');
      pane.remove();
      delete layout.dataset.reader;
      current = null;
      if (focus && active.isConnected) {
        active.focus({ preventScroll: true });
        active.scrollIntoView({ block: 'nearest', behavior: 'instant' });
      }
    };
    function update() {
      const data = describe(row, layout.dataset.view);
      if (heading.textContent !== data.title) heading.textContent = data.title;
      // Keep the visible description stable on progress ticks.
      let index = 0;
      for (const pair of data.facts) {
        for (const value of pair) {
          const cell = facts.children[index];
          if (!cell) facts.append(element(index % 2 ? 'dd' : 'dt', value));
          else if (cell.textContent !== value) cell.textContent = value;
          index++;
        }
      }
      while (facts.childElementCount > index) facts.lastElementChild.remove();
      if (JSON.stringify(actions) === JSON.stringify(data.actions)) return;
      actions = data.actions;
      const focused = buttons.contains(document.activeElement) && document.activeElement.dataset.act;
      buttons.replaceChildren(...actions.map(item => {
        if (item.href) {
          const anchor = element('a', item.label, 'btn');
          anchor.href = item.href;
          if (item.external) {
            anchor.target = '_blank';
            anchor.rel = 'noreferrer noopener';
          }
          return anchor;
        }
        const node = button(item.label);
        node.dataset.act = item.key;
        node.disabled = item.disabled;
        return node;
      }));
      if (focused) buttons.querySelector('[data-act="' + focused + '"]')?.focus({ preventScroll: true });
    }
    const navigation = () => {
      controls.previous.disabled = !neighbor(-1);
      controls.next.disabled = !neighbor(1);
    };
    function select(candidate, focus, sameJob = false) {
      reset();
      active = candidate;
      row = active.closest('li, tr');
      if (list.id === 'queue') markJob(row.id);
      row.setAttribute('data-reading', '');
      active.setAttribute('aria-expanded', 'true');
      active.setAttribute('aria-controls', 'reader');
      if (!sameJob) content.scrollTop = 0;
      navigation();
      update();
      fit();
      if (focus) controls.close.focus({ preventScroll: true });
    }

    // A queue frame can replace a row, reorder the list, update a number
    // in place or remove the job. Never fall through to its old neighbor.
    const observer = new MutationObserver(changes => {
      // A progress tick can change hundreds of text nodes. Recount the
      // visible rows only on a change to the list or its filters.
      moved ||= changes.some(change => change.attributeName === 'hidden' || change.attributeName === 'open' ||
        (change.type === 'childList' && (change.target === list || change.target.tagName === 'TBODY')));
      changed ||= changes.some(change => row.contains(change.target));
      if (frame || (active.isConnected && !moved && !changed)) return;
      frame = requestAnimationFrame(() => {
        frame = 0;
        if (!active.isConnected) {
          const next = row.id && document.getElementById(row.id)?.querySelector('[data-peek]');
          if (!layout.isConnected) {
            // Home swaps the entire section. Only the same job and
            // failure timestamp identify the original occurrence.
            close(false);
            if (next && visible(next)) open(next, false);
            return;
          }
          if (!next || !list.contains(next) || !visible(next)) return close(false);
          select(next, false, true);
        } else if (!visible(active)) close(false);
        else {
          if (changed) update();
          if (moved) navigation();
        }
        changed = moved = false;
      });
    });
    pane.addEventListener('click', event => {
      const step = event.target.dataset.step;
      if (step === 'close') return close();
      if (step) {
        const next = neighbor(step === 'next' ? 1 : -1);
        if (next) select(next, false);
        return;
      }
      const action = actions.find(item => item.key && item.key === event.target.dataset.act);
      if (!action || !row.isConnected) return;
      const original = row.querySelector(action.selector);
      if (!original || original.textContent.trim() !== action.label || original.disabled ||
          original.getAttribute('aria-disabled') === 'true') return;
      const password = original.form?.querySelector('input[type=password]');
      if (password && !password.value) {
        close();
        password.focus();
        return;
      }
      if (action.key === 'more') {
        close();
        original.focus();
      }
      original.click();
    });
    select(trigger, focus);
    const home = layout.closest('.home');
    if (home) observer.observe(home, { childList: true });
    observer.observe(list, { subtree: true, childList: true, characterData: true,
      attributes: true, attributeFilter: ['hidden', 'open', 'disabled', 'aria-disabled'] });
    window.addEventListener('resize', fit);
    current = { layout, close, select };
  }
  const queue = document.getElementById('queue');
  if (queue) {
    const follow = () => {
      const row = location.hash && document.getElementById(location.hash.slice(1));
      const trigger = row?.parentNode === queue && !row.hidden && row.querySelector('[data-peek]');
      if (!trigger) return current?.close(false);
      if (current) current.select(trigger, false);
      else open(trigger, false);
    };
    window.addEventListener('hashchange', follow);
    follow();
  }
  body.addEventListener('click', event => {
    const trigger = event.target.closest('[data-peek]');
    if (!trigger) return;
    if (trigger.getAttribute('aria-expanded') === 'true') return current?.close();
    if (current?.layout.contains(trigger)) current.select(trigger, true);
    else {
      current?.close(false);
      open(trigger);
    }
  });
  body.addEventListener('keydown', event => {
    if (event.key === 'Escape' && current && !event.defaultPrevented && !document.querySelector('dialog[open]')) current.close();
  });
})();
