// Astrolab dashboard: draws the charts and refreshes live pages. No dependencies.
(() => {
  'use strict';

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
    const { type, x, when, series, links, height: HEIGHT = 240 } = JSON.parse(box.dataset.chart);
    const width = box.clientWidth;
    if (!width) return;
    const wasAt = box.at;
    box.replaceChildren();
    // A colour that means something is named, even when it is the only one.
    const keyed = series.length > 1 || !!series[0]?.slot;
    box.classList.toggle('keyed', keyed);

    if (keyed) {
      const legend = html('div', 'legend', undefined, box);
      series.forEach((one, i) => {
        const item = html('span', '', undefined, legend);
        key(one, i, item);
        item.append(one.name);
      });
    }

    const numbers = series.flatMap((one) => one.values).filter((value) => value !== null);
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
  addEventListener('resize', () => { cancelAnimationFrame(resizing); resizing = requestAnimationFrame(drawAll); });

  // A live page asks for itself again and takes over the new numbers.
  const main = document.querySelector('[data-live]');
  const part = main?.querySelector('[data-live-part]');
  const toggle = main?.querySelector('[data-live-toggle]');
  if (!main || !toggle) return;

  let paused = false;
  let busy = false;
  toggle.hidden = !part;
  toggle.addEventListener('click', () => {
    paused = !paused;
    toggle.textContent = paused ? 'Resume updates' : 'Pause updates';
    if (!paused) refresh();
  });
  const refresh = async () => {
    const here = part ?? main;
    // Not while nobody looks, and not under somebody's pointer, keyboard or open table.
    if (paused || busy || document.hidden || here.querySelector('.tip, details[open]') || here.contains(document.activeElement) || !getSelection().isCollapsed) return;
    busy = true;
    try {
      const answer = await fetch(location.href, { headers: { Accept: 'text/html' }, credentials: 'same-origin' });
      if (!answer.ok || answer.redirected) throw new Error('no answer');
      const page = new DOMParser().parseFromString(await answer.text(), 'text/html');
      const next = page.querySelector('[data-live-part]');
      if (part && next) {
        part.replaceChildren(...next.children);
        drawAll();
      } else if (!!part !== !!next) {
        location.reload();
      }
    } catch {
      paused = true;
      toggle.hidden = false;
      toggle.textContent = 'Updates stopped. Try again';
    } finally {
      busy = false;
    }
  };
  setInterval(refresh, Number(main.dataset.live) * 1000);
})();
