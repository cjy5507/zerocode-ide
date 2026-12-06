/* What the window's markdown reader draws (2026-12-06, window artifact p-a51d4eba58110837).
 *
 * The scanner the window wrote for itself drew 219 of CommonMark's 652 examples as the specification draws them;
 * reading is markdown-it's now (`vendor/markdown.js`), and what a token becomes is still the window's own node.
 * These are the shapes an agent's answer carries every day, each with the structure a reader should see — the
 * specification's, but for two the window reads its own way on purpose: a bold run closes before a Korean particle
 * (`markdown-it-cjk-friendly`), and a row of dashes or equals under a sentence never makes that sentence a heading.
 * The words are synthetic. Classes and attributes are left out of the comparison: it is the structure that is held.
 *
 *   WINDOW_SUITES=markdown-reader node ui/tests/window.mjs */
import { openWindowTestPage } from "./window-boot.mjs";
import { openPaneConversation, standZo } from "./conversation-parity.mjs";

/* [what it is, the markdown, the structure it is drawn as] */
const SHAPES = [
  ["snake_case 식별자 (백틱 밖)", "설정 키는 chat_font_size 와 new_chat_engine 입니다.", "<p>설정 키는 chat_font_size 와 new_chat_engine 입니다.</p>"],
  ["목록 항목 안의 코드 블록", "1. 설치합니다.\n\n   ```sh\n   npm ci\n   ```\n\n2. 실행합니다.", "<ol><li>설치합니다.<pre>npm ci</pre></li><li>실행합니다.</li></ol>"],
  ["목록 항목 안의 둘째 문단", "- 첫 문단입니다.\n\n  같은 항목의 둘째 문단입니다.\n- 다음 항목", "<ul><li>첫 문단입니다. 같은 항목의 둘째 문단입니다.</li><li>다음 항목</li></ul>"],
  ["여러 문단 인용", "> 첫 문단.\n>\n> 둘째 문단.", "<blockquote>첫 문단. 둘째 문단.</blockquote>"],
  ["인용 안의 목록", "> 할 일:\n> - 하나\n> - 둘", "<blockquote>할 일:<ul><li>하나</li><li>둘</li></ul></blockquote>"],
  ["역슬래시 이스케이프", "별표 \\*그대로\\* 보이기, 2 \\* 3 = 6", "<p>별표 *그대로* 보이기, 2 * 3 = 6</p>"],
  ["맨 URL 자동 링크", "문서는 https://example.com/docs 에 있습니다.", "<p>문서는 <a>https://example.com/docs</a> 에 있습니다.</p>"],
  ["꺾쇠 자동 링크", "<https://example.com/a>", "<p><a>https://example.com/a</a></p>"],
  ["제목이 붙은 링크", "[문서](https://example.com \"제목\")", "<p><a>문서</a></p>"],
  ["괄호가 든 링크 주소", "[위키](https://en.wikipedia.org/wiki/Rust_(programming_language))", "<p><a>위키</a></p>"],
  ["참조 링크", "[문서][ref]\n\n[ref]: https://example.com", "<p><a>문서</a></p>"],
  ["줄 끝 두 칸 줄바꿈", "첫 줄  \n둘째 줄", "<p>첫 줄<br>둘째 줄</p>"],
  ["Setext 제목", "제목\n===\n\n본문", "<p>제목 ===</p><p>본문</p>"],
  ["들여쓴 코드 블록", "문단\n\n    let a = 1;\n\n문단", "<p>문단</p><pre>let a = 1;</pre><p>문단</p>"],
  ["네 개짜리 울타리 안의 세 개짜리", "````md\n```js\nx\n```\n````", "<pre>```js x ```</pre>"],
  ["표 안의 이스케이프한 막대", "| 식 | 뜻 |\n|---|---|\n| `a \\| b` | 또는 |", "<table><tr><th>식</th><th>뜻</th></tr><tr><td><code>a | b</code></td><td>또는</td></tr></table>"],
  ["앞 막대 없는 표", "항목 | 값\n--- | ---\na | 1", "<table><tr><th>항목</th><th>값</th></tr><tr><td>a</td><td>1</td></tr></table>"],
  ["3으로 시작하는 번호 목록", "3. 셋\n4. 넷", "<ol><li>셋</li><li>넷</li></ol>"],
  ["굵게 안의 기울임", "**굵고 *기운* 글**", "<p><strong>굵고 <em>기운</em> 글</strong></p>"],
  ["할 일 목록", "- [x] 끝남\n- [ ] 남음", "<ul><li>[x] 끝남</li><li>[ ] 남음</li></ul>"],
  ["중첩 목록 3단", "- a\n  - b\n    - c\n- d", "<ul><li>a<ul><li>b<ul><li>c</li></ul></li></ul></li><li>d</li></ul>"],
  ["취소선", "~~지움~~ 남김", "<p><del>지움</del> 남김</p>"],
  ["제목 안의 코드", "## `load_session` 고치기", "<h2><code>load_session</code> 고치기</h2>"],
  ["게으른 이어쓰기 문단", "- 긴 항목이\n다음 줄로 이어집니다\n- 둘째", "<ul><li>긴 항목이 다음 줄로 이어집니다</li><li>둘째</li></ul>"],
  ["HTML 엔티티", "A &amp; B &lt; C &copy;", "<p>A & B < C ©</p>"],
  ["코드 안의 별표", "`**굵게 아님**`", "<p><code>**굵게 아님**</code></p>"],
  ["인용 안의 코드 블록", "> ```js\n> const a = 1;\n> ```", "<blockquote><pre>const a = 1;</pre></blockquote>"],
  ["번호 목록 안의 글머리 목록", "1. 단계\n   - 세부 하나\n   - 세부 둘\n2. 다음", "<ol><li>단계<ul><li>세부 하나</li><li>세부 둘</li></ul></li><li>다음</li></ol>"],
  ["가로줄과 제목", "위\n\n---\n\n아래", "<p>위</p><hr><p>아래</p>"],
  ["따옴표로 끝난 굵은 글 + 조사", "**\"가독성\"**이며 좋습니다", "<p><strong>\"가독성\"</strong>이며 좋습니다</p>"],
  ["괄호로 끝난 굵은 글 + 조사", "**저장(Ctrl+S)**을 누릅니다", "<p><strong>저장(Ctrl+S)</strong>을 누릅니다</p>"],
  ["대괄호로 끝난 굵은 글 + 조사", "**[저장]**을 누릅니다", "<p><strong>[저장]</strong>을 누릅니다</p>"],
  ["퍼센트로 끝난 굵은 글 + 조사", "값은 **90%**로 줄었습니다", "<p>값은 <strong>90%</strong>로 줄었습니다</p>"],
  ["굵은 글 안의 코드 + 조사", "**`code`**가 됩니다", "<p><strong><code>code</code></strong>가 됩니다</p>"],
  ["괄호로 끝난 취소선 + 조사", "~~지움(괄호)~~입니다", "<p><del>지움(괄호)</del>입니다</p>"],
];

/* An answer as it arrives: sections, a numbered list that holds a code block and a nested list, a table whose cell
 * holds a bar, a quote that holds a list, two kinds of link. (A link whose address is defined further down —
 * `[words][ref]` — is drawn as its words until the turn settles and the whole answer is drawn once: a block that
 * closed is not read again.) */
const F = "\x60\x60\x60";
const STREAMED = [
  "큰 대화를 다시 열 때 멈추는 원인을 찾았습니다. 설정 키 chat_font_size 는 그대로입니다.", "",
  "## 원인", "", "\x60open_session\x60이 **화면 스레드에서** 파일을 통째로 읽습니다.", "",
  "### 다시 해 보는 순서", "", "1. 테스트용 대화를 만듭니다.", "", `   ${F}sh`, "   cargo run --bin make_session -- --turns 400", `   ${F}`, "",
  "2. 창을 다시 켭니다.", "3. 시간을 봅니다.", "   - 고치기 전: 176 ms", "   - 고친 뒤: 90 ms", "",
  "## 잰 값", "", "| 항목 | 지금 | 고친 뒤 |", "|---|---:|---:|", "| 대화 열기 | 176 ms | 90 ms |", "| 읽는 방식 \x60sync \\| async\x60 | sync | async |", "",
  "> 남은 일:", "> - 시간 제한 낮추기", "> - 다시 재기", "",
  "배경은 [Rust 문서](https://en.wikipedia.org/wiki/Rust_(programming_language))와 <https://example.com/notes>에 있습니다.", "",
  `${F}rust`, "let a = 1;", "", "let b = 2;", F, "", "끝입니다.",
].join("\n");

/* A page function: the structure under `host` — tags and words, a link read as a link whatever element draws it. */
function installShapeReader() {
  const RENAME = { b: "strong", i: "em", s: "del", strike: "del" };
  const UNWRAP = new Set(["span", "div", "thead", "tbody", "button", "label"]);
  const walk = (node, inPre) => {
    if (node.nodeType === 3) return inPre ? node.nodeValue : node.nodeValue.replace(/\s+/g, " ");
    if (node.nodeType !== 1) return "";
    let tag = node.localName;
    tag = RENAME[tag] ?? tag;
    if (tag === "svg") return "";
    const kids = [...node.childNodes].map((kid) => walk(kid, inPre || tag === "pre")).join("");
    if (tag === "a" || (tag === "span" && /link/.test(node.className))) return `<a>${kids.trim()}</a>`;
    if (tag === "span" && node.classList.contains("md-image-stub")) return "<img>";
    if (UNWRAP.has(tag)) return kids;
    if (tag === "p" && ["LI", "BLOCKQUOTE"].includes(node.parentElement?.tagName)) return `${kids.trim()} `;
    if (tag === "input") return node.checked ? "[x] " : "[ ] ";
    if (tag === "img") return "<img>";
    if (tag === "pre") return `<pre>${kids.replace(/\n+$/, "")}</pre>`;
    if (tag === "code" && inPre) return kids;
    if (tag === "br" || tag === "hr") return `<${tag}>`;
    return `<${tag}>${kids.trim()}</${tag}>`;
  };
  window.__SHAPE_OF__ = (host) => [...host.childNodes].map((kid) => walk(kid, false)).join("")
    .replace(/>\s+</g, "><").replace(/\s+(<(?:ul|ol|pre|table|blockquote|p|h[1-6])>)/g, "$1").replace(/<br>\s+/g, "<br>")
    .replace(/(<\/(?:h[1-6]|pre|ul|ol|blockquote|table)>)\s+/g, "$1").replace(/\s+/g, " ").trim();
}

export async function testMarkdownReader(browser, origin, ok) {
  const { page, faults } = await openWindowTestPage(browser, origin);
  try {
    await standZo(page);
    await openPaneConversation(page, [{ role: "user", text: "보여 줘.", message_index: 0, session_id: "reader" }, { role: "assistant", text: "짧은 답.", message_index: 1, session_id: "reader" }]);
    await page.evaluate(installShapeReader);
    const drawn = await page.evaluate((shapes) => {
      const run = document.querySelector(".pane-chat .helper-turns").__run;
      return shapes.map(([name, markdown, want]) => {
        const host = document.createElement("div");
        paintHelperProse(host, markdown, helperBase(run), { colour: false });
        host.querySelectorAll(".helper-code-bar, .helper-code-copy, .helper-code-head, button").forEach((node) => node.remove());
        const got = window.__SHAPE_OF__(host);
        return { name, same: got === want, got, want, marked: host.querySelector("[data-line], .md-review-target") !== null };
      });
    }, SHAPES);
    const wrong = drawn.filter((one) => !one.same);
    ok(`reader: the ${SHAPES.length} shapes an answer carries are drawn with the structure a reader should see — a name's underscores, a code block inside a numbered item, a cell's escaped bar, a quote's list, a bracket in an address, a bold run before a Korean particle`,
      wrong.length === 0, JSON.stringify(wrong.map(({ name, got, want }) => ({ name, got, want }))));
    ok("reader: an answer's blocks carry no source lines — nothing in a conversation reads them, and a document's page still has them",
      drawn.every((one) => !one.marked) && await page.evaluate(() => {
        const host = document.createElement("div");
        paintMarkdown(host, "# 제목\n\n문단\n\n- 항목");
        const [head, para, list] = host.children;
        return head.dataset.line === "1" && para.dataset.markdownStartLine === "3" && list.classList.contains("md-review-target") && list.firstElementChild.dataset.line === "5";
      }));
    const tags = await page.evaluate(() => {
      const host = document.createElement("div");
      paintMarkdown(host, "<details><summary>더 보기</summary>\n\n숨은 글\n\n</details>\n\n<script>window.__RAN__ = true</script>\n\n줄<br>바꿈과 <kbd>Esc</kbd>, <img src=x onerror=\"window.__RAN__ = true\">");
      return { built: host.querySelectorAll("details, summary, script, img").length, said: host.textContent.includes("<details>") && host.textContent.includes("<script>"),
        inert: host.querySelectorAll("br, kbd").length, ran: window.__RAN__ === true };
    });
    ok("reader: a tag a model wrote stands as the characters it is — none is built, nothing runs — but for a line break and the three that carry no behaviour",
      tags.built === 0 && tags.said && tags.inert === 2 && !tags.ran, JSON.stringify(tags));
    const richLink = await page.evaluate(() => {
      const run = document.querySelector(".pane-chat .helper-turns").__run;
      const host = document.createElement("div");
      paintHelperProse(host, "자세한 코드는 [`src/session.rs` **고침**](src/session.rs:42) 과 [](./target.md) 에 있습니다.", helperBase(run), { colour: false });
      const links = [...host.querySelectorAll(".md-link")];
      return {
        count: links.length,
        text: links[0]?.textContent ?? "",
        shape: window.__SHAPE_OF__(host),
        nestedLinks: links[0]?.querySelectorAll(".md-link, .helper-link").length ?? -1,
        emptyFallback: links[1]?.textContent ?? "",
      };
    });
    ok("reader: inline code and emphasis inside a link's label keep their marks without opening a link inside a link, and an empty label shows its target",
      richLink.count === 2 && richLink.text === "src/session.rs 고침" && richLink.nestedLinks === 0 && richLink.emptyFallback === "./target.md"
        && richLink.shape === "<p>자세한 코드는 <a><code>src/session.rs</code><strong>고침</strong></a> 과 <a>./target.md</a> 에 있습니다.</p>",
      JSON.stringify(richLink));
    const reviewFence = [`${F}js`, "const a = 1;", "", "const b = 2;", F, "끝"].join("\n");
    const stream = await page.evaluate(({ text, reviewFence }) => {
      const list = document.querySelector(".pane-chat .helper-turns");
      const run = list.__run;
      const shape = (host) => { const copy = host.cloneNode(true); copy.querySelectorAll(".helper-code-bar, .helper-code-copy, .helper-code-head, button").forEach((node) => node.remove()); return window.__SHAPE_OF__(copy); };
      const once = (words) => { const host = document.createElement("div"); paintHelperProse(host, words, helperBase(run), { clip: false }); return shape(host); };
      const row = streamingTurnNode("assistant");
      list.insertBefore(row, helperListTail(list));
      const apart = [];
      let settledGrew = 0;
      for (let end = 3; end < text.length + 3; end += 3) {
        const words = text.slice(0, Math.min(end, text.length));
        const before = row.__settledEnd ?? 0;
        paintLiveAnswerNow(row, words, run);
        if ((row.__settledEnd ?? 0) > before) settledGrew += 1;
        if (words.endsWith("\n\n") && shape(row.querySelector(".helper-said")) !== once(words)) apart.push(words.length);
      }
      const same = shape(row.querySelector(".helper-said")) === once(text);
      row.remove();
      const blankEnd = reviewFence.indexOf("\n\n") + 2;
      const splitRow = streamingTurnNode("assistant");
      list.insertBefore(splitRow, helperListTail(list));
      paintLiveAnswerNow(splitRow, reviewFence.slice(0, blankEnd), run);
      const splitMidSame = shape(splitRow.querySelector(".helper-said")) === once(reviewFence.slice(0, blankEnd));
      paintLiveAnswerNow(splitRow, reviewFence, run);
      const splitEndSame = shape(splitRow.querySelector(".helper-said")) === once(reviewFence);
      splitRow.remove();
      return { same, apart, settledGrew, splitMidSame, splitEndSame };
    }, { text: STREAMED, reviewFence });
    ok("reader: the same words arriving three characters a frame stand, at every blank line and at their end, as the page one drawing makes — a list goes on past its blank lines, a fenced code block goes on past its blank lines, and the blocks that closed are drawn once",
      stream.same && stream.apart.length === 0 && stream.settledGrew >= 6 && stream.splitMidSame && stream.splitEndSame, JSON.stringify(stream));
    const listSplits = [
      ["wide-indent-para", "1234.    x\n\n         y"],
      ["wide-indent-next", "1234.    x\n\n1. y"],
      ["empty-item-next", "1.\n\n1. y"],
    ];
    const listStream = await page.evaluate((cases) => {
      const list = document.querySelector(".pane-chat .helper-turns");
      const run = list.__run;
      const shape = (host) => { const copy = host.cloneNode(true); copy.querySelectorAll(".helper-code-bar, .helper-code-copy, .helper-code-head, button").forEach((node) => node.remove()); return window.__SHAPE_OF__(copy); };
      const once = (words) => { const host = document.createElement("div"); paintHelperProse(host, words, helperBase(run), { clip: false }); return shape(host); };
      return cases.map(([name, sample]) => {
        const blankEnd = sample.indexOf("\n\n") + 2;
        const splitRow = streamingTurnNode("assistant");
        list.insertBefore(splitRow, helperListTail(list));
        paintLiveAnswerNow(splitRow, sample.slice(0, blankEnd), run);
        const midGot = shape(splitRow.querySelector(".helper-said"));
        const midWant = once(sample.slice(0, blankEnd));
        paintLiveAnswerNow(splitRow, sample, run);
        const endGot = shape(splitRow.querySelector(".helper-said"));
        const endWant = once(sample);
        splitRow.remove();
        return { name, midSame: midGot === midWant, endSame: endGot === endWant, endGot, endWant };
      });
    }, listSplits);
    ok("reader: an ordered list stays open past a blank line whether the next frame indents nine spaces, starts a next item, or follows an empty item",
      listStream.every((one) => one.midSame && one.endSame),
      JSON.stringify(listStream));
    const localHref = await page.evaluate(() => {
      const host = document.createElement("div");
      paintMarkdown(host, "## 설치\n\n[열기](설계.md) · [](설계.md) · ![보기](그림.png) · ![](그림.png) · [절](#설치) · [웹](https://example.com/한글) · [프로토콜](//example.com/한글) · [깨짐](./%E0%A4%A.md)");
      const links = [...host.querySelectorAll(".md-link")];
      const byText = (said) => links.find((one) => one.textContent === said)?.dataset.tip ?? null;
      const images = [...host.querySelectorAll(".md-image-stub")];
      const heading = host.querySelector("h2.md-head");
      return {
        file: byText("열기"),
        emptyLinkText: links[1]?.textContent ?? null,
        emptyLinkTip: links[1]?.dataset.tip ?? null,
        image: images[0]?.dataset.tip ?? null,
        emptyImageText: images[1]?.textContent ?? null,
        emptyImageTip: images[1]?.dataset.tip ?? null,
        anchor: byText("절"),
        headingId: heading?.id ?? null,
        web: byText("웹"),
        protoRelative: byText("프로토콜"),
        broken: byText("깨짐"),
        directBroken: mdLink("직접", "%E0%A4%A", undefined, true).dataset.tip,
      };
    });
    ok("reader: local Korean file links, images, and heading fragments decode while schemed URLs stay encoded and broken percent-encoding never throws",
      localHref.file === "설계.md"
        && localHref.emptyLinkText === "설계.md" && localHref.emptyLinkTip === "설계.md"
        && localHref.image === "그림.png"
        && localHref.emptyImageText === "그림.png" && localHref.emptyImageTip === "그림.png"
        && localHref.anchor === "#설치" && localHref.headingId === "md-설치"
        && localHref.web === "https://example.com/%ED%95%9C%EA%B8%80"
        && localHref.protoRelative === "//example.com/%ED%95%9C%EA%B8%80"
        && localHref.broken === "./%E0%A4%25A.md"
        && localHref.directBroken === "%E0%A4%A",
      JSON.stringify(localHref));
    const literalPath = await page.evaluate(async () => {
      const base = "/w/repo";
      const host = document.createElement("div");
      document.body.appendChild(host);
      const prevKinds = window.__ANSWER__.path_kinds;
      const realOpenPath = openPath;
      const opened = [];
      window.__ANSWER__.path_kinds = ({ paths }) => paths.map((one) => (one === `${base}/draft%20v1.md` ? "file" : "missing"));
      openPath = (path, opts) => { opened.push({ path, line: opts?.line ?? null }); };
      try {
        paintHelperProse(host, "본문 ./draft%20v1.md:7 과 `./draft%20v1.md:7` 을 확인하세요.", base, { colour: true });
        await new Promise((done) => setTimeout(done, 40));
        const bare = host.querySelector(".helper-link:not(.is-chip)");
        const chip = host.querySelector(".helper-link.is-chip");
        bare?.click();
        chip?.click();
        return {
          bareTip: bare?.dataset.tip ?? null,
          chipTip: chip?.dataset.tip ?? null,
          opened,
        };
      } finally {
        openPath = realOpenPath;
        if (prevKinds === undefined) delete window.__ANSWER__.path_kinds;
        else window.__ANSWER__.path_kinds = prevKinds;
        host.remove();
      }
    });
    ok("reader: literal percent-encoded file paths in conversation prose and inline code keep their exact filename and line number when clicked",
      literalPath.bareTip === "./draft%20v1.md"
        && literalPath.chipTip === "./draft%20v1.md"
        && literalPath.opened.length === 2
        && literalPath.opened.every((one) => one.path === "/w/repo/draft%20v1.md" && one.line === 7),
      JSON.stringify(literalPath));
    ok("reader: no page errors", faults.length === 0, faults.join("\n"));
  } finally {
    await page.close();
  }
}
