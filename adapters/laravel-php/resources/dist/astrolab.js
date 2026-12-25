// Astrolab dashboard: draws the charts and refreshes live pages. No dependencies.

// First, before anything is drawn, so that the page never shows the other colours for a moment.
const theme = {
  key: 'astrolab-theme',
  get() { try { const it = localStorage.getItem(this.key); return it === 'light' || it === 'dark' ? it : ''; } catch { return ''; } },
  set(it) { try { it ? localStorage.setItem(this.key, it) : localStorage.removeItem(this.key); } catch { /* not kept, still used */ } this.use(it); },
  use(it) { if (it) document.documentElement.dataset.theme = it; else delete document.documentElement.dataset.theme; },
};
theme.use(theme.get());
document.documentElement.classList.add('js');

document.addEventListener('DOMContentLoaded', () => {
  'use strict';

  const themes = document.querySelector('[data-themes]');
  if (themes) {
    const button = themes.querySelector('[data-theme-open]');
    const menu = themes.querySelector('[role=menu]');
    const items = [...menu.querySelectorAll('button')];
    const night = matchMedia('(prefers-color-scheme: dark)');
    // The sun or the moon: what is on the screen, whoever chose it.
    const show = () => {
      const it = document.documentElement.dataset.theme ?? '';
      themes.dataset.shows = it || (night.matches ? 'dark' : 'light');
      items.forEach((item) => item.setAttribute('aria-checked', String(item.dataset.themeIs === it)));
    };
    const fold = (away) => { menu.hidden = away; button.setAttribute('aria-expanded', String(!away)); };
    button.onclick = () => { fold(!menu.hidden); if (!menu.hidden) (items.find((item) => item.getAttribute('aria-checked') === 'true') ?? items[0]).focus(); };
    items.forEach((item) => { item.onclick = () => { theme.set(item.dataset.themeIs); show(); fold(true); button.focus(); }; });
    themes.onkeydown = (event) => {
      if (menu.hidden) return;
      if (event.key === 'Escape') { fold(true); button.focus(); }
      const move = { ArrowDown: 1, ArrowUp: -1 }[event.key];
      if (!move) return;
      event.preventDefault();
      items[(items.indexOf(document.activeElement) + move + items.length) % items.length].focus();
    };
    themes.addEventListener('focusout', (event) => { if (event.relatedTarget && !themes.contains(event.relatedTarget)) fold(true); });
    document.addEventListener('pointerdown', (event) => { if (!themes.contains(event.target)) fold(true); });
    night.addEventListener('change', show);
    themes.hidden = false;
    show();
  }

  document.querySelectorAll('[data-copy]').forEach((button) => {
    const command = button.parentElement.querySelector('pre');
    const word = button.querySelector('span');
    button.hidden = false;
    button.onclick = async () => {
      let done = true;
      // Without https there is no clipboard to write to: then the command is selected, ready to copy.
      try { await navigator.clipboard.writeText(command.textContent); } catch {
        done = false;
        getSelection().selectAllChildren(command);
      }
      word.textContent = done ? 'Copied' : 'Press Ctrl+C';
      button.classList.toggle('copied', done);
      setTimeout(() => { word.textContent = 'Copy'; button.classList.remove('copied'); }, 2500);
    };
  });

  // On a phone the pages are behind a button.
  const side = document.querySelector('[data-side]');
  const burger = side?.querySelector('[data-menu]');
  if (burger) burger.onclick = () => burger.setAttribute('aria-expanded', String(side.classList.toggle('open')));

  const SVG = 'http://www.w3.org/2000/svg';
  const BOTTOM = 26;
  const TOP = 10;

  const svg = (name, attributes, parent) => {
    const node = document.createElementNS(SVG, name);
    for (const key in attributes) node.setAttribute(key, attributes[key]);
    if (parent) parent.append(node);
    return node;
  };
  // Names come from the application's data: always as text, never as HTML.
  const html = (name, className, text, parent) => {
    const node = document.createElement(name);
    if (className) node.className = className;
    if (text !== undefined) node.textContent = text;
    if (parent) parent.append(node);
    return node;
  };
  // A series that names its colour keeps it wherever it stands; the others take theirs in turn.
  const colour = (one, index) => (one.slot ? 'k-' + one.slot : 'c' + (index + 1));
  const key = (one, index, parent) => svg('line', { x1: 1, x2: 13, y1: 5, y2: 5, class: colour(one, index) }, svg('svg', { 'aria-hidden': 'true' }, parent));

  // 0, 20, 40, 60: round steps, about four of them.
  const ticks = (low, high, whole) => {
    const rough = (high - low) / 4 || 1;
    const power = 10 ** Math.floor(Math.log10(rough));
    let step = [1, 2, 5, 10].find((n) => n * power >= rough) * power;
    if (whole) step = Math.max(1, step);
    const list = [];
    for (let n = Math.floor(low / step); n * step < high || list.length < 2; n++) list.push(n * step);
    list.push(list.at(-1) + (list.at(-1) < high ? step : 0));
    return [...new Set(list)];
  };

  const draw = (box) => {
    const { type, x, when, series, links, legend: named = true, height: HEIGHT = 240 } = JSON.parse(box.dataset.chart);
    const width = box.clientWidth;
    if (!width) return;
    const wasAt = box.at;
    box.replaceChildren();
    // A colour that means something is named, even when it is the only one.
    const keyed = series.length > 1 || !!series[0]?.slot;
    box.classList.toggle('keyed', keyed);

    if (keyed && named) {
      const legend = html('div', 'legend', undefined, box);
      series.forEach((one, i) => {
        const item = html('span', '', undefined, legend);
        key(one, i, item);
        item.append(one.name);
      });
    }

    const stacked = type === 'stacked';
    const numbers = stacked
      ? x.map((_, i) => series.reduce((sum, one) => sum + (one.values[i] ?? 0), 0))
      : series.flatMap((one) => one.values).filter((value) => value !== null);
    const scale = ticks(Math.min(0, ...numbers), Math.max(0, ...numbers), numbers.every(Number.isInteger));
    const low = scale[0];
    const high = scale.at(-1);
    const root = svg('svg', { 'aria-hidden': 'true', height: HEIGHT }, box);
    const compact = high >= 10000;
    const label = (value) => value.toLocaleString('en', compact ? { notation: 'compact', maximumFractionDigits: 1 } : { maximumFractionDigits: 6 });
    const left = Math.max(...scale.map((value) => label(value).length)) * 7.5 + 10;
    const y = (value) => TOP + (HEIGHT - TOP - BOTTOM) * (1 - (value - low) / (high - low));
    const slot = (width - left) / x.length;
    const middle = (i) => left + slot * (i + 0.5);

    scale.forEach((value) => {
      svg('line', { class: 'grid', x1: left, x2: width, y1: y(value), y2: y(value) }, root);
      svg('text', { x: left - 8, y: y(value) + 4, 'text-anchor': 'end' }, root).textContent = label(value);
    });
    const every = Math.ceil(x.length / Math.max(1, Math.floor((width - left) / 72)));
    x.forEach((text, i) => {
      if (i % every === 0) svg('text', { x: middle(i), y: HEIGHT - 6, 'text-anchor': 'middle' }, root).textContent = text;
    });

    const columns = [];
    if (type === 'columns') {
      const wide = Math.max(1, Math.min(24, slot - 2));
      series[0].values.forEach((value, i) => {
        if (!value) return;
        const tall = Math.abs(y(value) - y(0));
        const round = Math.min(4, wide / 2, tall);
        const from = middle(i) - wide / 2;
        const up = value > 0 ? -1 : 1;
        // Rounded at the end of the value, square where it stands.
        columns[i] = svg('path', {
          class: series[0].slot ? 'column ' + colour(series[0], 0) : 'column',
          d: `M${from} ${y(0)}v${up * (tall - round)}q0 ${up * round} ${round} ${up * round}h${wide - 2 * round}q${round} 0 ${round} ${-up * round}v${-up * (tall - round)}z`,
        }, root);
      });
    } else if (stacked) {
      const wide = Math.max(1, Math.min(40, slot - 3));
      x.forEach((_, i) => {
        let under = 0;
        // Listed most severe first: that one stands at the bottom, where it is seen and compared.
        const parts = series.map((one, n) => [one, n]).filter(([one]) => one.values[i]);
        parts.forEach(([one, n], place) => {
          const from = y(under);
          under += one.values[i];
          // Two pixels between the parts, and no part so thin that it is lost.
          const tall = Math.max(1.5, from - y(under) - (place < parts.length - 1 ? 2 : 0));
          svg('rect', { class: 'column ' + colour(one, n), x: middle(i) - wide / 2, width: wide, y: from - tall, height: tall, rx: Math.min(2, wide / 4) }, root);
        });
      });
    } else {
      const lines = series.map((one, n) => [one, n]);
      // Named colours come most severe first, so draw them backwards: the worst ends up on top.
      if (series[0]?.slot) lines.reverse();
      lines.forEach(([one, n]) => {
        let path = '';
        let open = false;
        one.values.forEach((value, i) => {
          if (value === null) { open = false; return; }
          path += `${open ? 'L' : 'M'}${middle(i)} ${y(value)}`;
          open = true;
          // A point with no neighbour has no line to show it.
          if ((one.values[i - 1] ?? null) === null && (one.values[i + 1] ?? null) === null) {
            svg('circle', { class: colour(one, n), cx: middle(i), cy: y(value), r: 4 }, root);
          }
        });
        svg('path', { class: colour(one, n), d: path }, root);
      });
    }

    const pointer = svg('g', {}, root);
    let tip = null;
    const show = (i) => {
      hide();
      box.at = i;
      if (type === 'columns') columns[i]?.classList.add('on');
      else if (stacked) root.prepend(svg('rect', { class: 'band', x: left + slot * i, width: slot, y: TOP, height: y(low) - TOP }));
      else {
        svg('line', { class: 'cross', x1: middle(i), x2: middle(i), y1: TOP, y2: y(low) }, pointer);
        series.forEach((one, n) => {
          if (one.values[i] !== null) svg('circle', { class: colour(one, n), cx: middle(i), cy: y(one.values[i]), r: 5 }, pointer);
        });
      }
      tip = html('div', 'tip', undefined, box);
      tip.setAttribute('role', 'status');
      html('div', 'when', when[i], tip);
      series.forEach((one, n) => {
        const row = html('div', '', undefined, tip);
        if (keyed) key(one, n, row);
        html('b', '', one.texts[i], row);
        html('span', '', one.name, row);
      });
      const at = middle(i) + 14 + tip.offsetWidth > width ? middle(i) - 14 - tip.offsetWidth : middle(i) + 14;
      tip.style.transform = `translate(${Math.max(0, at)}px, ${root.offsetTop || 0}px)`;
    };
    const hide = () => {
      box.at = undefined;
      pointer.replaceChildren();
      root.querySelector('.band')?.remove();
      columns.forEach((column) => column.classList.remove('on'));
      tip?.remove();
      tip = null;
    };
    const near = (event) => Math.max(0, Math.min(x.length - 1, Math.floor((event.clientX - box.getBoundingClientRect().left - left) / slot)));

    box.onpointermove = (event) => { const i = near(event); if (i !== box.at) show(i); };
    box.onpointerdown = (event) => show(near(event));
    box.onpointerleave = hide;
    // Where a column leads, when it leads somewhere.
    const go = (i) => { if (links?.[i]) location.assign(links[i]); };
    box.classList.toggle('linked', !!links);
    box.onclick = (event) => { if (event.target.closest('svg')) go(near(event)); };
    box.onblur = hide;
    box.onkeydown = (event) => {
      const move = { ArrowLeft: -1, ArrowRight: 1 }[event.key];
      if (event.key === 'Escape') hide();
      if (event.key === 'Enter' && box.at !== undefined) go(box.at);
      if (!move) return;
      event.preventDefault();
      show(Math.max(0, Math.min(x.length - 1, (box.at ?? (move > 0 ? -1 : x.length)) + move)));
    };
    if (wasAt !== undefined && wasAt < x.length) show(wasAt);
  };

  const drawAll = () => document.querySelectorAll('[data-chart]').forEach(draw);
  drawAll();
  let resizing;
  // A chart in a closed fold has no width to draw in.
  document.addEventListener('toggle', (event) => { if (event.target.matches?.('[data-fold]')) drawAll(); }, true);
  // The window, but also a scrollbar that appears when a page grows.
  let wide = 0;
  const page = document.querySelector('main');
  if (page) new ResizeObserver(() => {
    if (page.clientWidth === wide) return;
    wide = page.clientWidth;
    cancelAnimationFrame(resizing);
    resizing = requestAnimationFrame(drawAll);
  }).observe(page);

  // The reports, each from its own page. Two at a time, and only those near the screen: the engine
  // answers a few questions at once, and others ask it too.
  // Health is not in the menu: the pages say when something needs fixing, and nothing otherwise.
  // The checks run the engine, so one answer serves every page of this tab for a minute.
  const health = document.querySelector('[data-health]');
  const kept = 'astrolab-health';
  const warn = (failing) => {
    if (!failing) return;
    const line = html('p', 'warning', failing === 1 ? '1 thing in Astrolab’s setup needs fixing. ' : `${failing} things in Astrolab’s setup need fixing. `);
    html('a', '', failing === 1 ? 'Show it' : 'Show them', line).href = health.dataset.health;
    health.replaceChildren(line);
  };
  const check = async () => {
    try {
      const last = JSON.parse(sessionStorage.getItem(kept));
      if (last?.from === health.dataset.health && Date.now() - last.at < 60000) return warn(last.failing);
    } catch { /* asked again */ }
    try {
      const answer = await fetch(health.dataset.health, { headers: { Accept: 'application/json', 'X-Requested-With': 'XMLHttpRequest' }, credentials: 'same-origin' });
      if (!answer.ok || answer.redirected) return;
      const { failing } = await answer.json();
      warn(failing);
      sessionStorage.setItem(kept, JSON.stringify({ from: health.dataset.health, at: Date.now(), failing }));
    } catch { /* no answer, or not kept */ }
  };
  if (health) check();
  // The Health page has just looked, so the next page asks again.
  else try { sessionStorage.removeItem(kept); } catch { /* none kept */ }

  const waiting = [];
  let asking = 0;
  const zones = document.querySelector('[data-reports-note]');
  const fill = async (box) => {
    const from = box.dataset.reportFrom;
    let report = null;
    try {
      const answer = await fetch(from, { headers: { Accept: 'text/html', 'X-Requested-With': 'XMLHttpRequest' }, credentials: 'same-origin' });
      if (!answer.redirected) report = new DOMParser().parseFromString(await answer.text(), 'text/html').querySelector('[data-report]');
    } catch { /* said below */ }
    box.classList.remove('waiting');
    if (!report) {
      const line = html('p', 'empty', 'This report could not be loaded. ');
      const again = html('button', 'live', 'Try again', line);
      again.type = 'button';
      again.onclick = () => ask(box);
      box.replaceChildren(line);
      return;
    }
    // The zone is the same for nearly all of them, so it is said once, below.
    const zone = report.querySelector('[data-report-note]');
    if (zone && zones && (!zones.textContent || zones.textContent === zone.textContent)) { zones.textContent = zone.textContent; zone.remove(); }
    box.replaceChildren(...[...report.children].flatMap((one) => (one.matches('.panel') ? [...one.childNodes] : [one])));
    box.querySelectorAll('[data-chart]').forEach(draw);
  };
  const next = async () => {
    if (asking >= 2 || !waiting.length) return;
    asking++;
    await fill(waiting.shift());
    asking--;
    next();
  };
  const near = new IntersectionObserver((seen) => seen.forEach((one) => {
    if (!one.isIntersecting) return;
    near.unobserve(one.target);
    waiting.push(one.target);
    next();
  }), { rootMargin: '400px' });
  const ask = (box) => {
    box.classList.add('waiting');
    box.replaceChildren(html('p', 'empty', 'Loading'));
    near.observe(box);
  };
  document.querySelectorAll('[data-report-from]').forEach(ask);

  // Each card is as tall as what it holds, and the next one goes where there is room first: the grid
  // has rows of one pixel, and a card takes as many as it needs.
  const cards = document.querySelector('[data-reports]');
  if (cards) {
    const fit = new ResizeObserver((sizes) => sizes.forEach(({ target }) => { target.style.gridRowEnd = `span ${Math.ceil(target.offsetHeight) + 18}`; }));
    cards.classList.add('packed');
    [...cards.children].forEach((card) => fit.observe(card));
  }

  // A choice above the list acts at once; the button is for the text fields.
  const filters = document.querySelector('[data-filters]');
  filters?.addEventListener('change', (event) => { if (event.target.closest('.choice')) filters.requestSubmit(); });

  // An entry opens beside the list where there is room; its own page is the source of it.
  const split = document.querySelector('[data-split]');
  const reader = split?.querySelector('[data-reader]');
  const icon = (d, parent) => svg('path', { d }, svg('svg', { class: 'icon', viewBox: '0 0 20 20', width: 16, height: 16, 'aria-hidden': 'true' }, parent));
  let opened = null;
  const mark = () => split?.querySelectorAll('.stream a.entry').forEach((row) => { if (row.getAttribute('href') === opened) row.setAttribute('aria-current', 'true'); else row.removeAttribute('aria-current'); });
  const shut = () => {
    const row = split.querySelector('.stream a.entry[aria-current]');
    opened = null;
    reader.hidden = true;
    reader.replaceChildren();
    split.classList.remove('reading');
    mark();
    drawAll();
    row?.focus({ preventScroll: true });
  };
  const open = async (row) => {
    const address = row.getAttribute('href');
    opened = address;
    mark();
    let entry = null;
    try {
      const answer = await fetch(address, { headers: { Accept: 'text/html' }, credentials: 'same-origin' });
      if (!answer.redirected) entry = new DOMParser().parseFromString(await answer.text(), 'text/html').querySelector('[data-entry]');
    } catch { /* the page itself says what is wrong */ }
    if (opened !== address) return; // another one was opened meanwhile
    if (!entry) { location.assign(address); return; }
    const bar = html('div', 'bar-top');
    const page = html('a', '', undefined, bar);
    page.href = address;
    icon('M8 4H4v12h12v-4M11 4h5v5M16 4l-7 7', page);
    page.append('Open as a page');
    const close = html('button', '', undefined, bar);
    close.type = 'button';
    icon('M5 5l10 10M15 5L5 15', close);
    close.append('Close');
    close.onclick = shut;
    const first = reader.hidden;
    reader.replaceChildren(bar, entry);
    reader.hidden = false;
    reader.scrollTop = 0;
    split.classList.add('reading');
    if (first) { drawAll(); row.scrollIntoView({ block: 'nearest' }); }
  };
  const roomy = matchMedia('(min-width: 1200px)');
  split?.addEventListener('click', (event) => {
    const row = event.target.closest('.stream a.entry, .reader .timeline a, .reader a.entry');
    if (!row || !roomy.matches || event.button || event.ctrlKey || event.metaKey || event.shiftKey || event.altKey) return;
    event.preventDefault();
    if (row.getAttribute('href') === opened) shut();
    else open(row);
  });
  split?.addEventListener('keydown', (event) => {
    if (opened === null || event.target.matches('input')) return;
    if (event.key === 'Escape') { shut(); return; }
    const row = document.activeElement?.closest('.stream a.entry');
    const step = { ArrowDown: 1, ArrowUp: -1 }[event.key];
    // Not what is folded away.
    const rows = [...split.querySelectorAll('.stream a.entry')].filter((one) => !one.closest('details:not([open])'));
    const other = step && row && rows[rows.indexOf(row) + step];
    if (!other) return;
    event.preventDefault();
    other.focus();
    open(other);
  });

  // The top of the log stays while the entries move. In a low window, or with the chart open, its
  // upper part gives way, so that some entries can always be seen.
  const stay = document.querySelector('[data-stay]');
  if (stay) {
    const place = () => {
      const top = Math.min(0, innerHeight - stay.offsetHeight - 260);
      document.documentElement.style.setProperty('--stay-top', `${top}px`);
      document.documentElement.style.setProperty('--stay-height', `${stay.offsetHeight + top}px`);
    };
    new ResizeObserver(place).observe(stay);
    addEventListener('resize', place);
  }

  // The parts that change are taken from the page as it is now. False: it is another page by now.
  const parts = [...document.querySelectorAll('main [data-live-part]')];
  const renew = async () => {
    const answer = await fetch(location.href, { headers: { Accept: 'text/html' }, credentials: 'same-origin' });
    if (!answer.ok || answer.redirected) throw new Error('no answer');
    const page = new DOMParser().parseFromString(await answer.text(), 'text/html');
    const next = page.querySelectorAll('[data-live-part]');
    if (parts.length !== next.length) return false;
    parts.forEach((part, i) => part.replaceChildren(...next[i].children));
    page.querySelectorAll('[data-count]').forEach((count) => {
      const mine = document.querySelector(`[data-count="${CSS.escape(count.dataset.count)}"]`);
      if (mine) mine.textContent = count.textContent;
    });
    mark();
    drawAll();
    return true;
  };

  // Marked as done: the page stays where it is, and says how to take the mark away.
  const marks = document.querySelector('#astrolab-done');
  if (marks) {
    const said = html('div', 'said', undefined, document.body);
    said.setAttribute('role', 'status');
    said.hidden = true;
    let hiding;
    const say = (text, undo) => {
      said.replaceChildren(html('span', '', text));
      if (undo) {
        const button = html('button', '', 'Undo', said);
        button.type = 'button';
        button.onclick = () => send('undo', undo);
      }
      said.hidden = false;
      clearTimeout(hiding);
      hiding = setTimeout(() => { said.hidden = true; }, 9000);
    };
    const send = async (name, value) => {
      const body = new FormData(marks);
      body.append(name, value);
      try {
        const answer = await fetch(marks.action, { method: 'POST', body, headers: { Accept: 'application/json' }, credentials: 'same-origin' });
        const { message } = await answer.json();
        if (!answer.ok) { say(answer.status === 409 ? message : 'Not saved. Reload the page and try again.'); return; }
        if (name === 'done') say('Marked as done. It shows again if it happens again.', value);
        else said.hidden = true;
        if (!parts.length) { location.reload(); return; }
        if (reader && !reader.hidden) shut();
        if (!await renew()) location.reload();
      } catch { say('Not saved. Reload the page and try again.'); }
    };
    marks.addEventListener('submit', (event) => {
      if (!event.submitter?.name) return;
      event.preventDefault();
      send(event.submitter.name, event.submitter.value);
    });
  }

  // A live page asks for itself again and takes over the new numbers.
  const main = document.querySelector('[data-live]');
  const toggle = main?.querySelector('[data-live-toggle]');
  if (!main || !toggle) return;

  let paused = false;
  let busy = false;
  toggle.hidden = !parts.length;
  toggle.addEventListener('click', () => {
    paused = !paused;
    toggle.textContent = paused ? 'Resume updates' : 'Pause updates';
    if (!paused) refresh();
  });
  const refresh = async () => {
    const here = parts.length ? parts : [main];
    // Not while nobody looks, and not under somebody's pointer, keyboard or open table.
    if (paused || busy || document.hidden || here.some((one) => one.querySelector('.tip, details[open]') || one.contains(document.activeElement)) || !getSelection().isCollapsed) return;
    busy = true;
    try {
      if (!await renew()) location.reload();
    } catch {
      paused = true;
      toggle.hidden = false;
      toggle.textContent = 'Updates stopped. Try again';
    } finally {
      busy = false;
    }
  };
  setInterval(refresh, Number(main.dataset.live) * 1000);
});
