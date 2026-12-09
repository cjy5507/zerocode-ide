/* Lightweight zero-dependency dynamic-height virtual list for 10,000+ chat messages.
 * Keeps mounted DOM nodes bounded strictly (<= 120, typically ~25) via offset tracking,
 * ResizeObserver measurement cache, binary search visible range, and keyed node patching. */
window.createBotsVirtualList = function createBotsVirtualList({
  viewport,
  spacer,
  itemsHost,
  renderRow,
  getRowKey = (msg) => String(msg.seq),
  onReachTop,
  estimatedHeight = 84,
  overscan = 6,
}) {
  let items = [];
  let heights = new Map();
  let offsets = [0];
  let indexOfSeq = new Map();
  let totalHeight = 0;
  let stickBottom = true;
  /* Where the list last scrolled itself to: the scroll event that follows says nothing of what the reader wants. */
  let echoTop = -1;
  let rafPending = false;
  let topLoading = false;
  let renderedNodes = new Map();
  let lastVisibleKey = "";

  const ro =
    typeof ResizeObserver === "function"
      ? new ResizeObserver((entries) => {
          let changed = false;
          let aboveReader = 0;
          for (const entry of entries) {
            const seq = Number(entry.target.dataset.seq);
            if (!Number.isFinite(seq)) continue;
            // The row's own height, its spacing included: a row carries no margin outside itself.
            const h = Math.ceil(entry.borderBoxSize?.[0]?.blockSize ?? entry.target.offsetHeight);
            const known = heights.get(seq);
            if (h > 16 && known !== h) {
              const at = indexOfSeq.get(seq);
              if (at !== undefined && offsets[at + 1] <= viewport.scrollTop) aboveReader += h - (known ?? estimatedHeight);
              heights.set(seq, h);
              changed = true;
            }
          }
          if (changed) {
            recomputeOffsets();
            // A row wholly above the reader grew or shrank: the reader's place moves with it, so the line being read stays put.
            if (stickBottom) scrollToEnd();
            else if (aboveReader) scrollTo(viewport.scrollTop + aboveReader);
            scheduleRender();
          }
        })
      : null;

  function itemHeight(msg) {
    return heights.get(msg.seq) ?? estimatedHeight;
  }

  function recomputeOffsets() {
    offsets = new Array(items.length + 1);
    indexOfSeq = new Map();
    let acc = 0;
    offsets[0] = 0;
    for (let i = 0; i < items.length; i += 1) {
      indexOfSeq.set(items[i].seq, i);
      acc += itemHeight(items[i]);
      offsets[i + 1] = acc;
    }
    totalHeight = acc;
    spacer.style.height = `${totalHeight}px`;
  }

  function scrollTo(top) {
    const before = viewport.scrollTop;
    viewport.scrollTop = top;
    echoTop = Math.abs(viewport.scrollTop - before) >= 1 ? viewport.scrollTop : -1;
  }

  /* The end of everything the viewport holds: the rows and, after them, the bubble of a turn still being written. */
  function scrollToEnd() {
    scrollTo(Math.max(0, viewport.scrollHeight - viewport.clientHeight));
  }

  function lowerBound(y) {
    let lo = 0;
    let hi = items.length;
    while (lo < hi) {
      const mid = (lo + hi) >> 1;
      if (offsets[mid + 1] <= y) lo = mid + 1;
      else hi = mid;
    }
    return lo;
  }

  function renderNow() {
    rafPending = false;
    const viewH = viewport.clientHeight || 600;
    const scrollTop = viewport.scrollTop;

    if (items.length === 0) {
      lastVisibleKey = "";
      itemsHost.style.transform = "translateY(0px)";
      for (const node of renderedNodes.values()) {
        if (ro) ro.unobserve(node);
        node.remove();
      }
      renderedNodes.clear();
      return;
    }

    const first = Math.max(0, lowerBound(scrollTop) - overscan);
    const maxY = scrollTop + viewH;
    let last = first;
    while (last < items.length && offsets[last] < maxY) {
      last += 1;
    }
    last = Math.min(items.length, last + overscan);

    itemsHost.style.transform = `translateY(${offsets[first]}px)`;

    const visibleKey = `${first}:${last}:${items[first]?.seq ?? ""}:${items[last - 1]?.seq ?? ""}`;
    const activeSeqs = new Set();
    const needsReorder = visibleKey !== lastVisibleKey;
    const frag = needsReorder ? document.createDocumentFragment() : null;

    for (let i = first; i < last; i += 1) {
      const msg = items[i];
      const rowKey = String(getRowKey(msg));
      activeSeqs.add(msg.seq);
      let node = renderedNodes.get(msg.seq);
      if (!node) {
        node = document.createElement("article");
        node.dataset.seq = String(msg.seq);
        node.dataset.renderKey = rowKey;
        renderRow(node, msg);
        renderedNodes.set(msg.seq, node);
        if (ro) ro.observe(node);
      } else if (node.dataset.renderKey !== rowKey) {
        node.dataset.renderKey = rowKey;
        renderRow(node, msg);
      }
      if (frag) frag.appendChild(node);
    }

    if (needsReorder) {
      lastVisibleKey = visibleKey;
      for (const [seq, node] of renderedNodes.entries()) {
        if (!activeSeqs.has(seq)) {
          if (ro) ro.unobserve(node);
          node.remove();
          renderedNodes.delete(seq);
        }
      }
      itemsHost.replaceChildren(frag);
    }
  }

  function scheduleRender() {
    if (rafPending) return;
    rafPending = true;
    requestAnimationFrame(renderNow);
  }

  viewport.addEventListener("scroll", () => {
    if (Math.abs(viewport.scrollTop - echoTop) < 1) {
      echoTop = -1;
    } else {
      const gap = viewport.scrollHeight - (viewport.scrollTop + viewport.clientHeight);
      stickBottom = gap <= 32;
    }
    scheduleRender();
    if (viewport.scrollTop < 120 && !topLoading && typeof onReachTop === "function") {
      topLoading = true;
      Promise.resolve(onReachTop()).finally(() => {
        topLoading = false;
      });
    }
  });

  function setItems(nextItems, { scrollToBottom = false } = {}) {
    items = Array.isArray(nextItems) ? nextItems.slice() : [];
    lastVisibleKey = "";
    if (heights.size > items.length) {
      const retained = new Map();
      for (const msg of items) {
        const h = heights.get(msg.seq);
        if (h !== undefined) retained.set(msg.seq, h);
      }
      heights = retained;
    }
    recomputeOffsets();
    if (scrollToBottom) stickBottom = true;
    if (stickBottom) scrollToEnd();
    renderNow();
  }

  function appendItem(msg) {
    items.push(msg);
    recomputeOffsets();
    if (stickBottom) scrollToEnd();
    scheduleRender();
  }

  function prependItems(older) {
    if (!older.length) return;
    const prevHeight = totalHeight;
    items = older.concat(items);
    recomputeOffsets();
    const delta = Math.max(0, totalHeight - prevHeight);
    scrollTo(viewport.scrollTop + delta);
    renderNow();
  }

  function clearCache() {
    heights.clear();
    lastVisibleKey = "";
    for (const node of renderedNodes.values()) {
      if (ro) ro.unobserve(node);
      node.remove();
    }
    renderedNodes.clear();
  }

  const viewportRo =
    typeof ResizeObserver === "function"
      ? new ResizeObserver(() => {
          if (stickBottom) scrollToEnd();
        })
      : null;
  if (viewportRo) viewportRo.observe(viewport);

  function destroy() {
    if (ro) ro.disconnect();
    if (viewportRo) viewportRo.disconnect();
    clearCache();
  }

  return {
    setItems,
    appendItem,
    prependItems,
    refreshNow: renderNow,
    /* Follows the end while the reader is at it; a reader who scrolled up is left where they are. */
    followEnd() {
      if (stickBottom) scrollToEnd();
    },
    clearCache,
    destroy,
    getMountedCount: () => renderedNodes.size,
  };
};
