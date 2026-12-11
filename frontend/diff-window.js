const OVERSCAN = 900;

export function windowDiff(scroll) {
  const entries = new WeakMap();
  const observer = new IntersectionObserver(changes => {
    for (const { target, isIntersecting } of changes) {
      if (!target.isConnected) continue;
      if (isIntersecting) mount(target);
      else unmount(target);
    }
  }, { root: scroll, rootMargin: `${OVERSCAN}px 0px` });

  function mount(group) {
    if (group && !group.hasChildNodes()) entries.get(group)?.render();
  }

  function unmount(group) {
    if (!group.hasChildNodes() || group.contains(document.activeElement) || group.dataset.dragOrigin || group.dataset.threadOpen) return;
    const selection = document.getSelection();
    if (!selection?.isCollapsed && selection?.containsNode(group, true)) return;
    group.replaceChildren();
  }

  return {
    add(group, render, bounds) {
      entries.set(group, { render, bounds });
      observer.observe(group);
    },
    remove(container) {
      for (const group of container.querySelectorAll('.diff-row-group')) observer.unobserve(group);
    },
    mountLine(file, side, line) {
      if (!file) return;
      for (const group of file.querySelectorAll('.diff-row-group')) {
        const range = entries.get(group)?.bounds[side];
        if (range && range[0] <= line && line <= range[1]) {
          mount(group);
          return;
        }
      }
    },
    mountFirst(file) {
      mount(file?.querySelector('.diff-row-group'));
    },
    release(group) {
      const rect = group.getBoundingClientRect();
      const viewport = scroll.getBoundingClientRect();
      if (rect.bottom < viewport.top - OVERSCAN || rect.top > viewport.bottom + OVERSCAN) unmount(group);
    },
    disconnect() {
      observer.disconnect();
    },
  };
}
