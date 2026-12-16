/* Lightweight zero-dependency dynamic-height virtual list for 10,000+ chat messages.
 * Keeps mounted DOM nodes bounded strictly (<= 120, typically ~25) via offset tracking,
 * ResizeObserver measurement cache, binary search visible range, and keyed node patching. */
window.createBotsVirtualList = function createBotsVirtualList({
  viewport,
  spacer,
  itemsHost,
  renderRow,
  releaseRow,
  getRowKey = (msg) => String(msg.seq),
  onReachTop,
  onFollowChange,
  estimatedHeight = 84,
  overscan = 6,
}) {
  let items = [];
  let heights = new Map();
  let offsets = [0];
  const rowIndex = new WeakMap();
  let totalHeight = 0;
  let stickBottom = true;
  // A scroll event can arrive after the next reply has already grown. Compare
  // with the last position we wrote, not just the new distance to the bottom.
  let lastTop = viewport.scrollTop;
  let lastScrollHeight = viewport.scrollHeight;
  let lastClientHeight = viewport.clientHeight;
  let clampingDepth = 0;
  let endSlack = 0;
  let rafPending = false;
  let topLoading = false;
  let renderedNodes = new Map();
  let lastVisibleKey = "";

  function release(node) {
    ro?.unobserve(node);
    releaseRow?.(node);
    node.remove();
  }

  const ro =
    typeof ResizeObserver === "function"
      ? new ResizeObserver((entries) => {
          let changed = false;
          let aboveReader = 0;
          for (const entry of entries) {
            // Pending sends use string keys. A late measurement of a replaced
            // row must never resize the new occupant of its position.
            const at = rowIndex.get(entry.target);
            if (at === undefined || !items[at]) continue;
            const seq = items[at].seq;
            if (renderedNodes.get(seq) !== entry.target) continue;
            // The row's own height, its spacing included: a row carries no margin outside itself.
            const h = entry.borderBoxSize?.[0]?.blockSize ?? entry.target.offsetHeight;
            const known = heights.get(seq);
            if (h > 0 && known !== h) {
              if (offsets[at + 1] <= viewport.scrollTop) aboveReader += h - (known ?? estimatedHeight);
              heights.set(seq, h);
              changed = true;
            }
          }
          if (changed) {
            recomputeOffsets();
            // A row wholly above the reader grew or shrank: the reader's place moves with it, so the line being read stays put.
            if (stickBottom) scrollToEnd();
            else if (aboveReader) scrollTo(viewport.scrollTop + aboveReader);
            renderNow();
          }
        })
      : null;

  function itemHeight(msg) {
    return heights.get(msg.seq) ?? estimatedHeight;
  }

  function recomputeOffsets() {
    offsets = new Array(items.length + 1);
    let acc = 0;
    offsets[0] = 0;
    for (let i = 0; i < items.length; i += 1) {
      acc += itemHeight(items[i]);
      offsets[i + 1] = acc;
    }
    totalHeight = acc;
    spacer.style.height = `${totalHeight}px`;
  }

  function setFollowing(follow) {
    if (follow === stickBottom) return;
    stickBottom = follow;
    onFollowChange?.(follow);
  }

  function scrollTo(top) {
    viewport.scrollTop = top;
    lastTop = viewport.scrollTop;
    lastScrollHeight = viewport.scrollHeight;
    lastClientHeight = viewport.clientHeight;
  }

  /* The end of everything the viewport holds: the rows and, after them, the bubble of a turn still being written. */
  function scrollToEnd() {
    scrollTo(Math.max(0, viewport.scrollHeight - viewport.clientHeight));
  }

  function withLayoutClamp(fn) {
    clampingDepth += 1;
    try {
      return fn();
    } finally {
      clampingDepth -= 1;
      if (stickBottom) scrollToEnd();
      else {
        lastTop = viewport.scrollTop;
        lastScrollHeight = viewport.scrollHeight;
        lastClientHeight = viewport.clientHeight;
      }
    }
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
      for (const node of renderedNodes.values()) release(node);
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
      rowIndex.set(node, i);
      if (frag) frag.appendChild(node);
    }

    if (needsReorder) {
      lastVisibleKey = visibleKey;
      for (const [seq, node] of renderedNodes.entries()) {
        if (!activeSeqs.has(seq)) {
          release(node);
          renderedNodes.delete(seq);
        }
      }
      itemsHost.replaceChildren(frag);
      if (stickBottom) scrollToEnd();
    }
  }

  function scheduleRender() {
    if (rafPending) return;
    rafPending = true;
    requestAnimationFrame(renderNow);
  }

  function onScroll() {
    const top = viewport.scrollTop;
    const scrollH = viewport.scrollHeight;
    const clientH = viewport.clientHeight;
    const gap = scrollH - (top + clientH);
    const layoutShrank = scrollH < lastScrollHeight || clientH < lastClientHeight;
    lastScrollHeight = scrollH;
    lastClientHeight = clientH;
    if (gap <= endSlack) {
      setFollowing(true);
    } else if (top < lastTop && !layoutShrank && clampingDepth === 0) {
      setFollowing(false);
    } else if (stickBottom && layoutShrank) {
      scrollToEnd();
    }
    lastTop = viewport.scrollTop;
    scheduleRender();
    if (viewport.scrollTop < 120 && !topLoading && typeof onReachTop === "function") {
      topLoading = true;
      Promise.resolve(onReachTop()).finally(() => {
        topLoading = false;
      });
    }
  }
  viewport.addEventListener("scroll", onScroll);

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
    if (scrollToBottom) setFollowing(true);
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
    for (const node of renderedNodes.values()) release(node);
    renderedNodes.clear();
  }

  const viewportRo =
    typeof ResizeObserver === "function"
      ? new ResizeObserver(() => {
          // Within a line of the end the reader is still following the conversation.
          endSlack = parseFloat(getComputedStyle(viewport).lineHeight) || 0;
          if (viewport.scrollHeight <= viewport.clientHeight) setFollowing(true);
          if (stickBottom) scrollToEnd();
          scheduleRender();
        })
      : null;
  if (viewportRo) viewportRo.observe(viewport);

  function destroy() {
    viewport.removeEventListener("scroll", onScroll);
    if (ro) ro.disconnect();
    if (viewportRo) viewportRo.disconnect();
    clearCache();
  }

  return {
    setItems,
    appendItem,
    prependItems,
    refreshNow: renderNow,
    jumpToEnd() {
      setFollowing(true);
      scrollToEnd();
      renderNow();
    },
    focusItem(index) {
      const item = items[index];
      if (!item) return;
      scrollTo(offsets[index]);
      setFollowing(viewport.scrollHeight - viewport.scrollTop - viewport.clientHeight <= endSlack);
      renderNow();
      const row = renderedNodes.get(item.seq);
      if (row) {
        row.tabIndex = -1;
        row.focus({ preventScroll: true });
      }
    },
    /* Preserves measured height when an optimistic pending row receives its persisted seq. */
    migrateKey(oldKey, newKey) {
      if (oldKey === newKey) return;
      const h = heights.get(oldKey);
      if (h !== undefined) {
        heights.delete(oldKey);
        heights.set(newKey, h);
      }
    },
    withLayoutClamp,
    /* Follows the end while the reader is at it; a reader who scrolled up is left where they are. */
    followEnd() {
      if (stickBottom) scrollToEnd();
    },
    clearCache,
    destroy,
    getMountedCount: () => renderedNodes.size,
  };
};
