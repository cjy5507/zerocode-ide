import { mkdir } from 'node:fs/promises';

export async function testExplorer(page, ok, primaryEvent, capture) {
  const present = await page.evaluate(() => !!document.getElementById('file-search-filters'));
  ok('explorer search exposes its filter row', present);
  if (!present) return;
  const result = await page.evaluate(async (primary) => {
    const root = activeWorktreePath;
    const original = { ...window.__ANSWER__ };
    const calls = [];
    window.__ANSWER__.search_text = (args) => { calls.push({ command: 'search_text', args }); return { hits: [], cut: false }; };
    window.__ANSWER__.fs_move = (args) => { calls.push({ command: 'fs_move', args }); return { kind: 'move', by: { kind: 'human' }, count: args.paths.length }; };
    window.__ANSWER__.fs_undo = (args) => { calls.push({ command: 'fs_undo', args }); return { kind: 'move', by: { kind: 'human' }, count: 2 }; };
    window.__ANSWER__.fs_redo = (args) => { calls.push({ command: 'fs_redo', args }); return { kind: 'move', by: { kind: 'human' }, count: 2 }; };
    window.__ANSWER__.list_dir = ({path}) => path === 'dest' ? [] : [
      { name: 'dest', is_dir: true }, { name: 'a.rs', is_dir: false }, { name: 'b.rs', is_dir: false },
    ];
    revealActivity("files", "text");
    setFileSearchMode('text');
    fileSearch.value = 'needle';
    el('file-filter-regex').click();
    await runFileSearch();
    const regex = calls.findLast((c) => c.command === 'search_text')?.args.options?.regex;
    el('file-filter-include').value = 'src/**';
    el('file-filter-include').dispatchEvent(new Event('input', { bubbles: true }));
    restoreExplorerWorktree('/tmp/another-explorer');
    const other = !el('file-filter-regex').classList.contains('is-active') && el('file-filter-include').value === '';
    restoreExplorerWorktree(root);
    const restored = el('file-filter-regex').getAttribute('aria-pressed') === 'true' && el('file-filter-include').value === 'src/**';
    fileSearch.value = '[';
    window.__ANSWER__.search_text = () => Promise.reject('file.searchInvalidRegex');
    await runFileSearch();
    const invalid = !el('file-search-error').hidden && el('file-search-error').textContent.length > 0;
    fileSearch.value = '';
    setFileSearchMode('name');
    await loadTree(fileTree, '');
    const rows = [...fileTree.querySelectorAll(':scope > .tree-row')];
    rows[1].dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true, ...primary }));
    rows[2].dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true, ...primary }));
    const dragBefore = { ...window.__COUNTS__ };
    const dt = new DataTransfer();
    rows[1].dispatchEvent(new DragEvent('dragstart', { bubbles: true, dataTransfer: dt }));
    rows[0].dispatchEvent(new DragEvent('dragover', { bubbles: true, cancelable: true, dataTransfer: dt }));
    await new Promise((done) => setTimeout(done, 30));
    const badge = el('tree-drag-badge').textContent;
    rows[0].dispatchEvent(new DragEvent('drop', { bubbles: true, cancelable: true, dataTransfer: dt }));
    await new Promise((done) => setTimeout(done, 30));
    const moves = calls.filter((c) => c.command === 'fs_move');
    const toast = !el('tree-undo-toast').hidden;
    const dragInvokes = Object.fromEntries(['list_dir', 'fs_move'].map((command) => [command, (window.__COUNTS__[command] ?? 0) - (dragBefore[command] ?? 0)]));
    const before = calls.filter((c) => c.command === 'fs_undo').length;
    keySink.focus();
    keySink.dispatchEvent(new KeyboardEvent('keydown', { bubbles: true, cancelable: true, key: 'z', code: 'KeyZ', ...primary }));
    await Promise.resolve();
    const terminalSafe = calls.filter((c) => c.command === 'fs_undo').length === before;
    fileTree.focus();
    fileTree.dispatchEvent(new KeyboardEvent('keydown', { bubbles: true, cancelable: true, key: 'z', code: 'KeyZ', ...primary }));
    await new Promise((done) => setTimeout(done, 30));
    const undo = calls.filter((c) => c.command === 'fs_undo').length === before + 1;
    const oldBindings = keybindingOverrides;
    keybindingOverrides = { ...oldBindings, 'tree.undo': ['mod+alt+u'] };
    rebuildBound();
    fileTree.focus();
    fileTree.dispatchEvent(new KeyboardEvent('keydown', { bubbles: true, cancelable: true, key: 'u', code: 'KeyU', altKey: true, ...primary }));
    await new Promise((done) => setTimeout(done, 30));
    const rebound = calls.filter((c) => c.command === 'fs_undo').length === before + 2;
    keybindingOverrides = oldBindings;
    rebuildBound();
    window.__EXPLORER_TEST_RESTORE__ = () => {
      window.__ANSWER__ = original;
      restoreExplorerWorktree(root);
      resetExplorerFilters();
      fileSearch.value = '';
      setFileSearchMode('name');
      finishTreeDrag();
      el('tree-undo-toast').hidden = true;
    };
    return { regex, other, restored, invalid, badge, moves, toast, terminalSafe, undo, rebound, dragInvokes, counters: calls.reduce((all, c) => ({ ...all, [c.command]: (all[c.command] ?? 0) + 1 }), {}) };
  }, primaryEvent);
  ok('regex is sent as an option and filters restore per worktree', result.regex && result.other && result.restored, JSON.stringify(result));
  ok('invalid search syntax is an inline sentence', result.invalid, JSON.stringify(result));
  ok('two selected files move in one invoke with a preview badge and undo toast', result.moves.length === 1 && result.moves[0].args.paths.length === 2 && result.badge.includes('2') && result.toast, JSON.stringify(result));
  ok('explorer undo honors focus and the configurable key table', result.terminalSafe && result.undo && result.rebound, JSON.stringify(result));
  const boundaries = await page.evaluate(async (primary) => {
    const seen = [];
    window.__ANSWER__.fs_move = (args) => { seen.push(['move', args]); return { kind: 'move', by: { kind: 'human' } }; };
    window.__ANSWER__.fs_undo = (args) => { seen.push(['undo', args]); return { kind: 'move', by: { kind: 'human' } }; };
    window.__ANSWER__.fs_redo = (args) => { seen.push(['redo', args]); return { kind: 'move', by: { kind: 'human' } }; };
    window.__ANSWER__.list_dir = ({ path }) => path === 'dest' ? [{ name: 'a.rs', is_dir: false }] : [
      { name: 'dest', is_dir: true }, { name: 'a.rs', is_dir: false }, { name: 'b.rs', is_dir: false },
    ];
    resetTreeSelection(); await loadTree(fileTree, '');
    const rows = [...fileTree.querySelectorAll(':scope > .tree-row')];
    rows[1].dispatchEvent(new MouseEvent('click', { bubbles: true, ...primary }));
    rows[2].dispatchEvent(new MouseEvent('click', { bubbles: true, shiftKey: true }));
    const range = selectedTreePaths.size;
    const dt = new DataTransfer();
    rows[1].dispatchEvent(new DragEvent('dragstart', { bubbles: true, dataTransfer: dt }));
    rows[0].dispatchEvent(new DragEvent('dragover', { bubbles: true, cancelable: true, dataTransfer: dt }));
    await new Promise((done) => setTimeout(done, 30));
    const conflict = el('tree-drag-badge').classList.contains('is-conflict');
    rows[0].dispatchEvent(new DragEvent('drop', { bubbles: true, cancelable: true, dataTransfer: dt }));
    await new Promise((done) => setTimeout(done, 30));
    const rejected = !seen.some(([kind]) => kind === 'move');
    fileSearch.focus();
    fileSearch.dispatchEvent(new KeyboardEvent('keydown', { bubbles: true, cancelable: true, key: 'z', code: 'KeyZ', ...primary }));
    const editable = !seen.some(([kind]) => kind === 'undo');
    fileTree.focus();
    fileTree.dispatchEvent(new KeyboardEvent('keydown', { bubbles: true, cancelable: true, key: 'z', code: 'KeyZ', shiftKey: true, ...primary }));
    await new Promise((done) => setTimeout(done, 30));
    const redo = seen.filter(([kind]) => kind === 'redo').length === 1;
    return { range, conflict, rejected, editable, redo };
  }, primaryEvent);
  ok('range selection, collision refusal, editable focus and redo work through the real rows', boundaries.range === 2 && boundaries.conflict && boundaries.rejected && boundaries.editable && boundaries.redo, JSON.stringify(boundaries));
  console.log('EXPLORER_INVOKES ' + JSON.stringify({ scripted: result.counters, drag: result.dragInvokes }));
  if (capture) {
    await mkdir(capture, { recursive: true });
    await page.evaluate(async () => {
      revealActivity('files', 'text');
      window.__ANSWER__.search_text = () => ({ hits: [{ path: 'src/search.rs', line: 12, text: 'let needle = query;' }], cut: false });
      fileSearch.value = 'needle';
      el('tree-undo-toast').hidden = true;
      await runFileSearch();
    });
    await page.locator('#activity-files').screenshot({ path: `${capture}/filter-row.png` });
    await page.evaluate(async () => {
      fileSearch.value = ''; setFileSearchMode('name'); el('tree-undo-toast').hidden = true; resetTreeSelection();
      window.__ANSWER__.list_dir = ({path}) => path === 'dest' ? [] : [{name:'dest',is_dir:true},{name:'a.rs',is_dir:false},{name:'b.rs',is_dir:false}];
      await loadTree(fileTree, '');
      const rows = [...fileTree.querySelectorAll(':scope > .tree-row')];
      rows[1].dispatchEvent(new MouseEvent('click', { bubbles: true, ...window.__TEST_PRIMARY_EVENT__ }));
      rows[2].dispatchEvent(new MouseEvent('click', { bubbles: true, ...window.__TEST_PRIMARY_EVENT__ }));
      const dataTransfer = new DataTransfer();
      rows[1].dispatchEvent(new DragEvent('dragstart', { bubbles: true, dataTransfer }));
      rows[0].dispatchEvent(new DragEvent('dragover', { bubbles: true, cancelable: true, dataTransfer }));
    });
    await page.waitForTimeout(50);
    await page.locator('#activity-files').screenshot({ path: `${capture}/drag-badge.png` });
    await page.evaluate(() => { finishTreeDrag(); showTreeUndo({ kind: 'move', by: { kind: 'agent', agent: 'codex', pane: 'term-8' }, count: 2 }); });
    await page.locator('#activity-files').screenshot({ path: `${capture}/undo-toast.png` });
  }
  const contrast = await page.evaluate(async () => {
    const prior = document.documentElement.dataset.theme;
    const entries = [];
    const rgb = (value) => value.match(/[\d.]+/g).slice(0, 3).map(Number);
    const luminance = (values) => values.map((v) => { v /= 255; return v <= .04045 ? v / 12.92 : ((v + .055) / 1.055) ** 2.4; }).reduce((sum, v, i) => sum + v * [.2126, .7152, .0722][i], 0);
    // A theme swap moves the input's background over a 140 ms transition while its placeholder
    // colour moves at once, so a reading taken on a fixed timer can land mid-transition when the
    // first frame after the swap comes late (a loaded runner painting a larger sidebar read 4.4
    // against the final 5.9). The reading is taken once the colours have held still for four frames.
    // A frame that does not come within SETTLE_FRAME_WAIT_MS counts as one, so a page whose frames
    // stopped (seen on a Windows runner) cannot hold the suite; the whole wait is bounded by
    // SETTLE_FRAME_CAP frames, and a reading that never settled says so instead of a number.
    const SETTLE_STILL_FRAMES = 4;
    const SETTLE_FRAME_CAP = 180;
    const SETTLE_FRAME_WAIT_MS = 100;
    const nextFrame = () => new Promise((done) => {
      const late = setTimeout(done, SETTLE_FRAME_WAIT_MS);
      requestAnimationFrame(() => { clearTimeout(late); done(); });
    });
    const settled = async (read) => {
      let last = read(), still = 0, frames = 0;
      while (frames < SETTLE_FRAME_CAP && still < SETTLE_STILL_FRAMES) {
        await nextFrame();
        frames += 1;
        const now = read();
        still = now === last ? still + 1 : 0;
        last = now;
      }
      return { settled: still >= SETTLE_STILL_FRAMES, frames };
    };
    for (const theme of ['dark', 'light']) {
      document.documentElement.dataset.theme = theme;
      setFileSearchMode('text');
      const input = el('file-filter-include');
      const rest = await settled(() => [getComputedStyle(input).color, getComputedStyle(input).backgroundColor, getComputedStyle(input, '::placeholder').color].join(' '));
      const style = getComputedStyle(input);
      const values = [luminance(rgb(style.color)), luminance(rgb(style.backgroundColor))].sort((a,b) => b-a);
      const placeholder = getComputedStyle(input, '::placeholder');
      const muted = [luminance(rgb(placeholder.color)), luminance(rgb(style.backgroundColor))].sort((a,b) => b-a);
      const box = el('file-search-filters').getBoundingClientRect();
      entries.push({ theme, settled: rest.settled, settleFrames: rest.frames, ratio: (values[0] + .05) / (values[1] + .05), placeholderRatio: (muted[0] + .05) / (muted[1] + .05), fits: box.width <= el('activity-files').getBoundingClientRect().width });
    }
    document.documentElement.dataset.theme = prior;
    return entries;
  });
  ok('explorer filter text has readable contrast in both themes and fits its panel', contrast.every((sample) => sample.settled && sample.ratio >= 4.5 && sample.placeholderRatio >= 4.5 && sample.fits), JSON.stringify(contrast));
  if (capture) {
    await page.evaluate(async () => {
      document.documentElement.dataset.theme = 'light'; setFileSearchMode('text'); fileSearch.value = 'needle';
      el('tree-undo-toast').hidden = true; await runFileSearch();
    });
    await page.waitForTimeout(250);
    await page.locator('#activity-files').screenshot({ path: `${capture}/filter-row-light.png` });
    await page.evaluate(() => { document.documentElement.dataset.theme = 'dark'; });
  }
  await page.evaluate(() => { window.__EXPLORER_TEST_RESTORE__(); delete window.__EXPLORER_TEST_RESTORE__; });
}

/* A content hit names a line, and a press on it goes there — in a file being
 * edited too, which is shown as it stands and not read again. */
export async function testSearchHitLine(page, ok) {
  const seen = await page.evaluate(async () => {
    const text = Array.from({ length: 60 }, (_, at) => `line ${at + 1}`).join('\n');
    const pages = {
      'docs/long.md': Array.from({ length: 60 }, (_, at) => `paragraph ${at + 1}`).join('\n\n'),
      'docs/fence.md': ['# Log', '', '```', ...Array.from({ length: 300 }, (_, at) => `entry ${at + 1}`), '```'].join('\n'),
    };
    window.__ANSWER__.read_text_file = ({ path }) => ({ text: pages[path] ?? text, version: '1' });
    const hits = [{ path: 'src/long.rs', line: 40, text: 'line 40' }, { path: 'src/long.rs', line: 12, text: 'line 12' },
      { path: 'docs/long.md', line: 99, text: 'paragraph 50' }, { path: 'docs/fence.md', line: 53, text: 'entry 50' }];
    revealActivity('files', 'text');
    fileSearch.value = 'line';
    const says = [];
    for (const cut of [true, false]) {
      window.__ANSWER__.search_text = () => ({ hits, cut });
      await runFileSearch();
      const list = el('file-text-hits');
      says.push({ words: list.querySelector('.hit-empty')?.textContent ?? '', rows: list.querySelectorAll('.text-hit').length });
    }
    const editor = () => editorViews.get(currentTab()?.pane)?.editor ?? null;
    const caret = () => (editor() ? editor().state.doc.lineAt(editor().state.selection.main.head).number : null);
    const press = async (at, line) => {
      document.querySelectorAll('#file-text-hits .text-hit')[at].click();
      for (let wait = 0; wait < 60 && caret() !== line; wait += 1) await new Promise((done) => setTimeout(done, 25));
      return caret();
    };
    const first = await press(0, 40);
    editor()?.dispatch({ changes: { from: 0, insert: '// edited ' } });
    const edited = isDirty(currentTab());
    const second = await press(1, 12);
    const kept = editor()?.state.doc.line(1).text ?? null;
    // A Markdown file is drawn as a page, with no editor to move; a long code block is one block of it.
    const inView = (path, words) => {
      if (currentTab()?.path !== path) return false;
      const body = docHost(currentTab().pane, 'file').querySelector('.file-body');
      const texts = document.createTreeWalker(body, NodeFilter.SHOW_TEXT);
      while (texts.nextNode()) {
        const at = texts.currentNode.data.indexOf(words);
        if (at < 0) continue;
        const range = document.createRange();
        range.setStart(texts.currentNode, at);
        range.setEnd(texts.currentNode, at + words.length);
        const [found, box] = [range.getBoundingClientRect(), body.getBoundingClientRect()];
        return body.scrollTop > 0 && found.top >= box.top && found.bottom <= box.bottom;
      }
      return false;
    };
    const opensAt = async (index, path, words) => {
      document.querySelectorAll('#file-text-hits .text-hit')[index].click();
      for (let wait = 0; wait < 60 && !inView(path, words); wait += 1) await new Promise((done) => setTimeout(done, 25));
      return inView(path, words);
    };
    const page = await opensAt(2, 'docs/long.md', 'paragraph 50');
    const fence = await opensAt(3, 'docs/fence.md', 'entry 50');
    return { says, first, edited, second, kept, page, fence };
  });
  ok('a search that stopped at its limit lists what it found and says that is not all; a whole one says nothing',
    seen.says[0].words !== '' && seen.says[1].words === '' && seen.says.every((one) => one.rows === 4), JSON.stringify(seen.says));
  ok('a content hit opens its file at the line it found, and moves to the line in a file with unsaved edits without losing them', seen.first === 40 && seen.edited && seen.second === 12 && seen.kept === '// edited line 1', JSON.stringify(seen));
  ok('a content hit in a Markdown file opens the page at the paragraph it found, and at the line of a long code block', seen.page && seen.fence, JSON.stringify(seen));
}
