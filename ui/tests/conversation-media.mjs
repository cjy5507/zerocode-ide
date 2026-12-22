/* Browser regression tests for the actual answer painter. The local IPC
 * fixture supplies two PDF pages, never a person's local document. */
import { readFile } from "node:fs/promises";
import { openWindowTestPage } from "./window-boot.mjs";
import { openConversation } from "./conversation-parity.mjs";
import { FIXTURE_PNG } from "./conversation-perf.mjs";

const answer = (text) => [{ role: "user", text: "Show the results." }, { role: "assistant", text }];
const fence = (kind, data) => ["```" + kind, data, "```"].join("\n");
const data = { type: "line", labels: ["월", "화", "수"], title: "요일별 문의", series: [{ name: "이번 주", data: [1, 3, 2] }] };

export async function testConversationMedia(browser, origin, ok) {
  const { page, faults } = await openWindowTestPage(browser, origin);
  const remote = [];
  await page.route("https://media.example.test/**", async (route) => {
    remote.push(route.request().url());
    await route.abort();
  });
  try {
    await openConversation(page, answer("Plain answer.\n\n" + fence("js", "const value = 1;")));
    ok("plain answers and code never load optional visual libraries", await page.evaluate(() =>
      !document.querySelector('script[src$="shell-answer-media.js"]') && !window.ZCHART && !window.pdfjsLib && !window.katex));

    const pdf = await readFile(new URL("./fixtures/conversation-pages.pdf", import.meta.url));
    await page.evaluate(({ base64, picture }) => {
      window.__PDF_READS__ = [];
      window.__MEDIA_WRITES__ = [];
      window.__ANSWER__.read_answer_pdf = ({ path }) => {
        window.__PDF_READS__.push(path);
        if (path.endsWith("missing.pdf")) throw new Error("PRIVATE_CONTENT");
        return Uint8Array.from(atob(base64), (c) => c.charCodeAt(0)).buffer;
      };
      window.__ANSWER__.save_answer_media = (raw, options) => {
        window.__MEDIA_WRITES__.push({
          format: options.headers["x-answer-format"], bytes: raw.byteLength,
          text: new TextDecoder().decode(raw.slice(0, 400)),
        });
        return "/tmp/test-download";
      };
      window.__ANSWER__.read_image_file = () => ({ mime: "image/png", bytes: 68, data: picture });
    }, { base64: pdf.toString("base64"), picture: FIXTURE_PNG });

    const raw = JSON.stringify(data);
    const current = page.locator("#worker-view:not([hidden])");
    const last = current.locator(".helper-turn.is-assistant").last();
    // Replace the same body the way the shelf repaints it. Starting a
    // second wire with the same fixture id would restore the first history.
    const open = (text) => last.evaluate((row, words) => {
      const said = row.querySelector(":scope > .helper-said");
      said.replaceChildren();
      paintAnswerProse(said, { role: "assistant", text: words }, row.closest(".helper-turns").__run);
    }, text);
    await open(fence("chart", raw));
    const chart = last.locator(".answer-plot canvas");
    await chart.waitFor({ timeout: 6500 });
    ok("the exported chart keeps the surrounding conversation surface, including in dark mode",
      await chart.evaluate((canvas) => {
        const paper = document.createElement("canvas").getContext("2d");
        paper.fillStyle = getComputedStyle(canvas.closest(".answer-media")).backgroundColor;
        paper.fillRect(0, 0, 1, 1);
        const expected = paper.getImageData(0, 0, 1, 1).data;
        const actual = canvas.getContext("2d").getImageData(0, 0, 1, 1).data;
        return actual[3] === 255 && actual.every((part, i) => part === expected[i]);
      }));
    await chart.focus();
    await page.keyboard.press("ArrowRight");
    const points = last.locator(".answer-points");
    ok("a real chart is drawn and arrow keys read its data", (await points.innerText()).includes("화") && (await points.innerText()).includes("3")
      && await chart.evaluate((node) => window.ZCHART.Chart.getChart(node).data.datasets[0].data.join(",") === "1,3,2"));
    await last.getByRole("button", { name: "표", exact: true }).click();
    ok("table view preserves every value", await last.locator("tbody tr").count() === 3 && await last.locator("tbody tr").nth(1).innerText() === "화\t3");
    await last.getByRole("button", { name: "원문", exact: true }).click();
    ok("source view preserves the actual fence and its copy control", await last.locator("pre").textContent() === raw && await last.locator(".helper-code-copy").count() === 1);
    await last.getByRole("button", { name: "차트", exact: true }).click();
    await last.locator(".answer-media-name").click();
    ok("the title folds the figure", !(await chart.isVisible()));
    await last.locator(".answer-media-name").click();
    const expand = last.locator(".answer-media-expand");
    await expand.click();
    await page.locator("#answer-media-scrim .answer-plot canvas").waitFor();
    await page.keyboard.press("Escape");
    ok("closing a full-size chart restores its opener and keeps one live canvas",
      await expand.evaluate((node) => document.activeElement === node) && await chart.isVisible());
    await open("[report](./report.pdf#page=2)");
    const link = last.locator(".answer-pdf-link");
    await link.waitFor();
    ok("a file reference alone never reads the PDF", await page.evaluate(() => !window.__PDF_READS__.length && !window.pdfjsLib));
    await link.click();
    const modal = page.locator("#answer-media-scrim");
    const paper = modal.locator(".answer-pdf canvas");
    await paper.waitFor({ timeout: 10000 });
    const size = await paper.evaluate((node) => node.width);
    ok("local PDF opens on its referenced page", size > 160 && (await modal.innerText()).includes("2 / 2")
      && await page.evaluate(() => window.__PDF_READS__.length === 1 && window.__PDF_READS__[0].endsWith("/report.pdf")));
    await modal.getByRole("button", { name: "텍스트", exact: true }).click();
    await modal.locator(".answer-source").waitFor();
    ok("the PDF text comes from page two", (await modal.locator(".answer-source").textContent()).includes("Second page"));
    await modal.getByRole("button", { name: "이전 쪽" }).click();
    await modal.getByText("First page").waitFor();
    await modal.getByRole("button", { name: "미리보기", exact: true }).click();
    await paper.waitFor();
    await modal.getByRole("button", { name: "확대", exact: true }).click();
    await page.waitForFunction((initial) => document.querySelector(".answer-pdf canvas")?.width > initial, size);
    await modal.getByRole("button", { name: "PDF 내려받기" }).click();
    const saved = await page.evaluate(() => window.__MEDIA_WRITES__.at(-1));
    ok("PDF download sends the original bytes, without print or conversion", saved?.format === "pdf" && saved.bytes === pdf.length && saved.text.startsWith("%PDF-"));
    await page.keyboard.press("Escape");
    ok("escape returns to the PDF link", await link.evaluate((n) => n === document.activeElement));
    const inline = last.locator(".answer-document");
    await inline.getByRole("button", { name: "미리보기", exact: true }).click();
    await inline.locator(".answer-pdf canvas").waitFor();
    ok("inline reading remembers the last page of this file", (await inline.innerText()).includes("1 / 2"));
    await inline.getByRole("button", { name: "다음 쪽" }).click();
    await inline.locator('canvas[aria-label="PDF 2쪽"]').waitFor();
    const before = await page.evaluate(() => window.__PDF_READS__.length);
    await inline.locator(".answer-media-expand").click();
    await modal.locator(".answer-pdf canvas").waitFor();
    await page.keyboard.press("Escape");
    ok("enlarging inline pages reuses the PDF and returns to the same page",
      await page.evaluate(() => window.__PDF_READS__.length) === before && (await inline.innerText()).includes("2 / 2"));
    await inline.locator(".answer-pdf-fold").click();
    ok("folding a PDF drops its rendered page and restores the original file action",
      await inline.locator("canvas").count() === 0 && await link.isVisible());
    await open("[external](https://media.example.test/report.pdf)");
    ok("remote PDF links retain their normal browser action and never load a project file",
      await last.locator(".md-link--external").count() === 1 && await last.locator(".answer-pdf-link").count() === 0);
    await open("[Local](file:///tmp/zerocode-window-test/weekly%20summary.pdf#page=2) and file:///tmp/zerocode-window-test/a.pdf");
    const local = await last.evaluate((row) => [...row.querySelectorAll(".answer-pdf-link")].map((el) => el.__pdf));
    ok("local file URLs use the same project gate and decode only once",
      local.length === 2 && local[0].path.endsWith("/weekly summary.pdf") && local[0].page === 2 && local[1].page === 1, JSON.stringify(local));
    await open("file://other.test/reports/a.pdf and file:///tmp/a.pdf.txt");
    ok("nonlocal URLs and longer extensions do not acquire a PDF action",
      await last.locator(".answer-pdf-link").count() === 0 && await page.evaluate(() => window.__PDF_READS__.length) === before);
    await open("[missing](./missing.pdf)");
    await last.locator(".answer-pdf-link").click();
    await modal.locator(".answer-media-note").waitFor();
    await modal.getByRole("button", { name: "진단 요약 복사" }).click();
    ok("a PDF failure never includes paths or a backend reason in diagnostics",
      await page.evaluate(() => window.__CLIPBOARD_TEXT__.includes("PDF") && !/missing|PRIVATE_CONTENT|tmp/.test(window.__CLIPBOARD_TEXT__)));
    await page.keyboard.press("Escape");

    await open("| Item | Count |\n| --- | ---: |\n| =A1 | 20 |\n| B | 3 |\n| Total | 23 |");
    const header = last.locator("[aria-sort]").last();
    await header.focus();
    await page.keyboard.press("Enter");
    const rows = () => last.locator("table").evaluate((node) => [...node.rows].map((row) => row.cells[1].textContent).join(","));
    ok("numeric sorting uses the actual markdown row shape and keeps the total last", await rows() === "Count,3,20,23");
    await last.getByRole("button", { name: "CSV 내려받기" }).click();
    ok("CSV export follows the displayed order and protects spreadsheet formulas", await page.evaluate(() =>
      window.__MEDIA_WRITES__.at(-1).format === "csv" && window.__MEDIA_WRITES__.at(-1).text.includes("B,3\n'=A1,20\nTotal,23")));
    await header.click();
    await header.click();
    ok("the third press returns to source order", await rows() === "Count,20,3,23");
    const copySource = last.getByRole("button", { name: "코드 복사" });
    ok("the table has one copy menu and no competing source action", await copySource.count() === 0 && await last.locator(".helper-table-copy").count() === 1);
    const beside = await last.evaluate((row) => {
      const box = (css) => row.querySelector(css).getBoundingClientRect();
      return { table: box("table").right, tools: box(".answer-media-tools").right, copy: box(".helper-table-copy").right, column: row.querySelector(".helper-said").getBoundingClientRect().right };
    });
    ok("a narrow table keeps its tools over the table, not at the column's far edge",
      // Three columns this short are narrower than the head's own buttons: the head may pass the table, never cross the column.
      beside.tools - beside.copy < 40 && beside.tools < beside.column - 300, JSON.stringify(beside));
    await last.getByRole("button", { name: "원문", exact: true }).click();
    await copySource.click();
    ok("the source view copies the original markdown", await page.evaluate(() => window.__CLIPBOARD_TEXT__.startsWith("| Item | Count |")));

    await open(fence("mermaid", 'stateDiagram-v2\n  state "답변 완료" as Done\n  [*] --> Open\n  Open --> Done\n  Done --> [*]'));
    await last.locator("svg.answer-diagram").waitFor();
    ok("Mermaid state diagrams retain their labels and no active elements", await last.locator("svg.answer-diagram").evaluate((node) =>
      node.textContent.includes("답변 완료") && !node.querySelector("a, script, foreignObject, image, style")));
    await last.getByRole("button", { name: "SVG 내려받기" }).click();
    ok("the diagram downloads as a standalone SVG", await page.evaluate(() => {
      const item = window.__MEDIA_WRITES__.at(-1);
      return item.format === "svg" && item.text.startsWith("<svg ") && item.bytes > 250;
    }));
    await open(fence("mermaid", "classDiagram\n class Ticket {\n +String id\n }"));
    await last.locator(".answer-diagram").waitFor();
    ok("class diagrams retain their field text", (await last.locator(".answer-diagram").textContent()).includes("id"));
    await open(fence("mermaid", "erDiagram\n CUSTOMER ||--o{ TICKET : creates"));
    await last.locator(".answer-diagram").waitFor();
    ok("ER diagrams keep both entity names", (await last.locator(".answer-diagram").textContent()).includes("CUSTOMER"));
    await open(fence("mermaid", 'pie title 응답\n  "A" : 7\n  "B" : 5'));
    await chart.waitFor();
    ok("Mermaid pie shares the chart and table path", await chart.evaluate((node) => window.ZCHART.Chart.getChart(node)?.data.datasets[0].data.join(",") === "7,5"));
    await open(fence("mermaid", 'xychart-beta\n  x-axis ["a", "b"]\n  bar [5, 7]'));
    await chart.waitFor();
    ok("Mermaid XY is rendered from data", await chart.evaluate((node) => window.ZCHART.Chart.getChart(node)?.data.datasets[0].data.join(",") === "5,7"));
    await open("$$\n\\frac{2}{5} \\times 100 = 40\\%\n$$");
    await last.locator("math").waitFor();
    ok("TeX reaches MathML without losing escapes", await last.locator("math mfrac").count() === 1);
    await open("![local](./report.png)\n\n![remote](https://media.example.test/unrequested.png)");
    const img = last.locator("img.md-image");
    await last.locator(".answer-zoom").waitFor();
    ok("only the workspace image renders", await img.count() === 1 && (await img.getAttribute("src")).startsWith("data:image/png;"));
    const unsafe = '<details open><summary>FAQ</summary>answer</details><script>parent.__RAN__=true</script><img src="https://media.example.test/x" />';
    await open(fence("html", unsafe));
    const show = last.getByRole("button", { name: "HTML · 미리보기", exact: true });
    await show.waitFor();
    ok("active HTML stays in its original code bar until requested",
      await last.locator("pre").textContent() === unsafe && await last.locator(".answer-media").count() === 0);
    await show.click();
    const preview = last.locator("iframe.answer-example");
    ok("HTML preview keeps disclosure controls, strips active content and permits no outer navigation",
      await preview.evaluate((node) => node.getAttribute("sandbox") === "" && node.srcdoc.includes("<summary>FAQ") &&
        node.srcdoc.includes("default-src 'none'") && !/script>|<img|media\.example/.test(node.srcdoc)));
    await last.getByRole("button", { name: "원문", exact: true }).click();
    ok("HTML source is always available unchanged", await last.locator("pre").textContent() === unsafe);
    await open(fence("chart", '{"series":'));
    await last.locator(".answer-media-note").waitFor();
    ok("invalid data stays in place as raw text, with a recovery note", await last.locator("pre").textContent() === '{"series":');
    ok("user data made no external requests or script calls", remote.length === 0 && await page.evaluate(() => !window.__RAN__), JSON.stringify(remote));
    ok("visual answers raised no page errors", faults.length === 0, JSON.stringify(faults.slice(0, 3)));
  } finally {
    await page.close();
  }
}
