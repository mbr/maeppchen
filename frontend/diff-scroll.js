// The diff shares vertical rows. Only the code strips move horizontally, so
// line numbers, comment anchors, and spacers stay aligned.
function widthProbe(scroll, keys) {
  const row = document.createElement('div');
  row.className = 'diff-row diff-width-probe';
  row.setAttribute('aria-hidden', 'true');
  const codes = keys.map(key => {
    const cell = document.createElement('div');
    cell.className = 'diff-cell';
    const code = document.createElement('code');
    code.style.gridColumn = '3';
    code.dataset.side = key;
    const specimen = document.createElement('span');
    specimen.className = 'code-text';
    code.append(specimen);
    cell.append(code);
    row.append(cell);
    return code;
  });
  scroll.append(row);
  return codes;
}

function widestLines(files, keys, code) {
  const context = document.createElement('canvas').getContext('2d');
  const style = getComputedStyle(code);
  const maximum = new Map(keys.map(key => [key, 0]));
  const regular = `${style.fontSize} ${style.fontFamily}`;
  const bold = `700 ${regular}`;
  context.font = regular;
  const regularSpace = context.measureText(' ').width;
  context.font = bold;
  const boldSpace = context.measureText(' ').width;
  let lastFont = bold;
  const unified = keys.length === 1;
  for (const file of files) {
    const markdown = file.path.toLowerCase().endsWith('.md');
    for (const hunk of file.hunks) {
      for (const { text, old, new: next } of hunk.lines) {
        const heading = markdown && /^\s*#{1,6}\s/.test(text);
        const font = heading ? bold : regular;
        if (lastFont !== font) {
          context.font = font;
          lastFont = font;
        }
        const space = heading ? boldSpace : regularSpace;
        let width = 0;
        const segments = text.split('\t');
        for (const [index, part] of segments.entries()) {
          if (index) width = (Math.floor(width / (4 * space) + 1e-6) + 1) * 4 * space;
          width += /^[ -~]*$/.test(part) ? part.length * space : context.measureText(part).width;
        }
        if (unified) maximum.set('UNIFIED', Math.max(maximum.get('UNIFIED'), width));
        else {
          if (old !== null) maximum.set('LEFT', Math.max(maximum.get('LEFT'), width));
          if (next !== null) maximum.set('RIGHT', Math.max(maximum.get('RIGHT'), width));
        }
      }
    }
  }
  const padding = parseFloat(getComputedStyle(code.firstElementChild).paddingRight);
  return keys.map(key => Math.round(maximum.get(key) + padding));
}

export function horizontalScroll(scroll, tracks, offsets, virtualFiles, expandedFiles) {
  const bars = new Map();
  const visible = new Set();
  const observed = new Set();
  let paintFrame = null;
  function paint(group) {
    for (const key of bars.keys()) {
      group.style.setProperty(`--offset-${key.toLowerCase()}`, `${-(offsets[key] || 0)}px`);
    }
  }
  function schedulePaint() {
    if (paintFrame !== null) return;
    paintFrame = requestAnimationFrame(() => {
      paintFrame = null;
      for (const group of visible) paint(group);
    });
  }
  const visibility = new IntersectionObserver(entries => {
    for (const entry of entries) {
      if (entry.isIntersecting) {
        visible.add(entry.target);
        paint(entry.target);
      } else visible.delete(entry.target);
    }
  }, { root: scroll, rootMargin: '240px 0px' });
  const keys = scroll.classList.contains('split') ? ['LEFT', 'RIGHT'] : ['UNIFIED'];
  const probe = virtualFiles && widthProbe(scroll, keys);
  let sourceWidths;
  for (const key of keys) {
    const bar = document.createElement('div');
    bar.className = 'diff-scrollbar';
    bar.tabIndex = 0;
    bar.setAttribute('aria-label', key === 'UNIFIED' ? 'Scroll diff horizontally'
      : `Scroll ${key === 'LEFT' ? 'before' : 'after'} code horizontally`);
    const spacer = document.createElement('div');
    bar.append(spacer);
    tracks.append(bar);
    const track = { bar, spacer, limit: 0 };
    const apply = () => {
      if (!bar.isConnected) return;
      offsets[key] = Math.max(0, Math.min(bar.scrollLeft, track.limit));
      schedulePaint();
    };
    track.apply = apply;
    bar.addEventListener('scroll', apply, { passive: true });
    bar.addEventListener('keydown', event => {
      if (!['ArrowLeft', 'ArrowRight', 'Home', 'End'].includes(event.key)) return;
      event.preventDefault();
      if (event.key === 'Home' || event.key === 'End') bar.scrollLeft = event.key === 'Home' ? 0 : track.limit;
      else bar.scrollLeft += event.key === 'ArrowLeft' ? -40 : 40;
      apply();
    });
    bars.set(key, track);
  }
  scroll.revealHorizontal = (code, range) => {
    const group = code.closest('.diff-row-group');
    if (!group) return;
    paint(group);
    const { bar, apply, limit } = bars.get(keys.length === 1 ? 'UNIFIED' : code.dataset.side);
    if (!limit) return;
    const pane = code.getBoundingClientRect();
    const match = range.getBoundingClientRect();
    const delta = match.left < pane.left || match.width > pane.width ? match.left - pane.left - 6
      : match.right > pane.right ? match.right - pane.right + 6 : 0;
    if (delta) {
      bar.scrollLeft = Math.max(0, Math.min(limit, bar.scrollLeft + delta));
      apply();
      paint(group);
    }
  };

  let frame = null;
  function measure() {
    if (frame !== null) return;
    frame = requestAnimationFrame(() => {
      frame = null;
      if (!scroll.isConnected) return;
      for (const group of observed) {
        if (scroll.contains(group)) continue;
        visibility.unobserve(group);
        observed.delete(group);
        visible.delete(group);
      }
      for (const group of scroll.querySelectorAll('.diff-row-group')) {
        if (observed.has(group)) continue;
        observed.add(group);
        visibility.observe(group);
      }
      const gutter = scroll.offsetWidth - scroll.clientWidth;
      scroll.parentElement.style.setProperty('--scrollbar-gutter-width', `${gutter}px`);
      const fraction = (parseFloat(scroll.parentElement.style.getPropertyValue('--split-width')) || 50) / 100;
      scroll.parentElement.style.setProperty('--divider-gutter-correction', `${gutter * fraction}px`);
      const widths = new Map(keys.map(key => [key, 0]));
      if (probe) {
        sourceWidths ??= widestLines(virtualFiles, keys, probe[0]);
        const extra = expandedFiles?.() || [];
        const contextWidths = extra.length ? widestLines(extra, keys, probe[0]) : [];
        keys.forEach((key, index) => {
          const width = Math.max(sourceWidths[index], contextWidths[index] || 0);
          widths.set(key, Math.max(0, width - probe[index].clientWidth));
        });
      } else {
        // Lay out collapsed files out of flow so their widest lines still count.
        scroll.classList.add('measuring-widths');
        for (const text of scroll.querySelectorAll('.code-text')) {
          const clip = text.parentElement;
          if (!clip.clientWidth) continue;
          const key = keys.length === 1 ? 'UNIFIED' : clip.dataset.side;
          widths.set(key, Math.max(widths.get(key) || 0, text.offsetWidth - clip.clientWidth));
        }
        scroll.classList.remove('measuring-widths');
      }
      tracks.hidden = ![...widths.values()].some(width => width > 0);
      for (const key of keys) {
        const track = bars.get(key);
        const { bar, spacer, apply } = track;
        track.limit = widths.get(key);
        spacer.style.width = `calc(100% + ${track.limit}px)`;
        bar.tabIndex = track.limit ? 0 : -1;
        bar.scrollLeft = Math.min(offsets[key] || 0, track.limit);
        apply();
      }
    });
  }
  const sized = new ResizeObserver(measure);
  sized.observe(scroll);
  // This observer's target is owned by the panel. Disconnect when it is replaced.
  const owner = new MutationObserver(() => {
    if (!scroll.isConnected) {
      owner.disconnect();
      sized.disconnect();
      visibility.disconnect();
    }
  });
  requestAnimationFrame(() => {
    if (scroll.isConnected) {
      owner.observe(document.getElementById('screen'), { childList: true, subtree: true });
      measure();
    } else sized.disconnect();
  });
  scroll.addEventListener('wheel', event => {
    const delta = event.shiftKey && !event.deltaX ? event.deltaY : event.deltaX;
    if (!delta || (!event.shiftKey && Math.abs(delta) < Math.abs(event.deltaY))) return;
    const cell = event.target.closest?.('.diff-cell');
    if (!cell) return;
    const key = keys.length === 1 ? 'UNIFIED' : cell.classList.contains('left-side') ? 'LEFT' : 'RIGHT';
    const { bar, apply, limit } = bars.get(key);
    if (!limit) return;
    if (event.cancelable) event.preventDefault();
    const scale = event.deltaMode === 1 ? 16 : event.deltaMode === 2 ? bar.clientWidth : 1;
    bar.scrollLeft = Math.max(0, Math.min(limit, bar.scrollLeft + delta * scale));
    apply();
  }, { passive: false });
  return measure;
}

export function splitDivider(panel, initialWidth, onResize) {
  const divider = document.createElement('div');
  divider.className = 'split-divider';
  divider.tabIndex = 0;
  divider.setAttribute('role', 'separator');
  divider.setAttribute('aria-label', 'Resize split diff panes');
  divider.setAttribute('aria-orientation', 'vertical');
  divider.setAttribute('aria-valuemin', '24');
  divider.setAttribute('aria-valuemax', '76');

  let width = 50;
  function resize(next) {
    width = Math.max(24, Math.min(76, Math.round(next)));
    panel.style.setProperty('--split-width', `${width}%`);
    const scroll = panel.querySelector('.diff-scroll');
    if (scroll) panel.style.setProperty('--divider-gutter-correction', `${(scroll.offsetWidth - scroll.clientWidth) * width / 100}px`);
    divider.setAttribute('aria-valuenow', String(width));
  }
  function save() {
    localStorage.setItem('split-width', String(width));
    panel.querySelector('.diff-scroll')?.measureHorizontal?.();
    onResize(width);
  }
  resize(initialWidth);
  let pointer = null;
  divider.addEventListener('pointerdown', event => {
    if (event.button !== 0 || !event.isPrimary) return;
    event.preventDefault();
    divider.focus({ preventScroll: true });
    pointer = event.pointerId;
    divider.setPointerCapture(pointer);
  });
  divider.addEventListener('pointermove', event => {
    if (event.pointerId !== pointer) return;
    const rect = panel.getBoundingClientRect();
    const width = panel.querySelector('.diff-scroll')?.clientWidth || rect.width;
    if (width) resize((event.clientX - rect.left) * 100 / width);
  });
  divider.addEventListener('lostpointercapture', () => {
    pointer = null;
    save();
  });
  divider.addEventListener('dblclick', () => { resize(50); save(); });
  divider.addEventListener('keydown', event => {
    const next = { ArrowLeft: width - 2, ArrowRight: width + 2, Home: 24, End: 76 }[event.key];
    if (next === undefined) return;
    event.preventDefault();
    resize(next);
    save();
  });
  return divider;
}
