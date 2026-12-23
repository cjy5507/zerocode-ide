import { openWindowTestPage } from "./window-boot.mjs";

/* What a commit began stays in the workspace it began in (2026-12-24).
 *
 * Every source-control command acts on the workspace in front, and writing a commit message or running a commit's
 * hooks takes seconds. A person who went to another workspace meanwhile had that one committed and pushed by 「PR
 * 만들기」, and found the drafted message in that one's box. A message they had begun themselves was written over.
 *
 *   WINDOW_SUITES=commit-workspace node ui/tests/window.mjs */

const ELSEWHERE = "/tmp/commit-workspace/b";

/* Two workspaces, one changed file, and a message or a commit that is answered when the scene says so. */
const stand = async (ELSEWHERE) => {
  const base = JSON.parse(JSON.stringify(projects));
  base[0].worktrees.push({
    path: ELSEWHERE, branch: "wt/b", is_main: false, active: false, is_folder: false,
    ownership: "zerocode-managed", external_hidden: false,
  });
  window.__ANSWER__.project_catalog = () => base.map((project) => ({
    ...project, worktrees: project.worktrees.map((one) => ({ ...one, active: one.path === activeWorktreePath })),
  }));
  window.__ANSWER__.scm_status = () => ({
    changed: [{ path: "src/a.rs", code: "M ", staged: true, changed: false, origin: null }], ignored: [],
  });
  window.__ANSWER__.upstream_status = () => ({
    upstream: "origin/fix", ahead: 1, behind: 0, behind_commits_are_patch_equivalent: null,
  });
  window.__ANSWER__.hosted_review_eligibility = () => ({
    branch: "fix", base: "main", can_create: false, blocked_reason: "dirty", next_action: "commit",
  });
  const acted = [];
  window.__ANSWER__.commit_staged = ({ message }) => { acted.push(`commit ${message}`); return window.__COMMITTING__ ?? "abc1234"; };
  window.__ANSWER__.scm_push = () => { acted.push("push"); return null; };
  window.__ANSWER__.generate_commit_message = () => new Promise((done) => { window.__SAY__ = done; });
  window.__ACTED__ = acted;
  await refreshWorktrees();
  revealActivity("scm");
  await refreshScm();
  await refreshUpstream();
  window.__HOME__ = activeWorktreePath;
};
const settle = (page) => page.evaluate(() => new Promise((done) => setTimeout(done, 250)));
const go = async (page, path) => { await page.evaluate((path) => activateWorktree(path), path); await settle(page); };
const say = async (page) => { await page.evaluate(() => window.__SAY__("Drafted words")); await settle(page); };
const box = (page) => page.evaluate(() => el("commit-message").value);

export async function testCommitWorkspace(browser, origin, ok) {
  const { page, faults } = await openWindowTestPage(browser, origin);
  try {
    await page.evaluate(stand, ELSEWHERE);
    const home = await page.evaluate(() => window.__HOME__);

    await page.evaluate(() => { el("commit-draft").click(); });
    await go(page, ELSEWHERE);
    await say(page);
    const other = await box(page);
    await go(page, home);
    const own = await box(page);
    ok("a drafted commit message waits in the workspace it was written for", other === "" && own === "Drafted words",
      JSON.stringify({ other, own }));

    await page.fill("#commit-message", "");
    await page.evaluate(() => { el("commit-draft").click(); });
    await page.fill("#commit-message", "My own words");
    await say(page);
    const kept = await box(page);
    ok("a draft that comes late leaves the words the person began", kept === "My own words", kept);

    await page.fill("#commit-message", "");
    await page.evaluate(() => { void runScmPrIntent(); });
    await page.waitForFunction(() => el("scm-pr-note").textContent === t("pr.ladder.generating", "commit 메시지를 생성하는 중…"));
    await go(page, ELSEWHERE);
    await say(page);
    const moved = await page.evaluate(() => ({
      acted: window.__ACTED__.slice(), note: el("scm-pr-note").textContent,
      said: t("pr.ladder.left", "다른 작업 공간으로 옮겨서 {{pr}} 준비를 멈췄습니다.", { pr: "PR" }),
    }));
    ok("「PR 만들기」 commits and pushes nothing in a workspace the person went to meanwhile, and says it stopped",
      moved.acted.length === 0 && moved.note === moved.said, JSON.stringify(moved));

    await go(page, home);
    await page.fill("#commit-message", "Landed here");
    await page.evaluate(() => {
      window.__COMMITTING__ = new Promise((done) => { window.__LAND__ = done; });
      void runScmMenuAction("commit_push");
    });
    await go(page, ELSEWHERE);
    await page.fill("#commit-message", "Words of the other");
    await page.evaluate(() => window.__LAND__("abc1234"));
    await settle(page);
    const pushed = { acted: await page.evaluate(() => window.__ACTED__.slice()), other: await box(page) };
    ok("「커밋 후 푸시」 pushes nothing from a workspace the person went to meanwhile, and leaves the words in its box",
      JSON.stringify(pushed) === JSON.stringify({ acted: ["commit Landed here"], other: "Words of the other" }), JSON.stringify(pushed));

    await go(page, home);
    await page.evaluate(() => { window.__ACTED__.length = 0; window.__COMMITTING__ = null; });
    await page.fill("#commit-message", "Stayed");
    await page.evaluate(() => runScmMenuAction("commit_push"));
    await settle(page);
    const stayed = await page.evaluate(() => window.__ACTED__.slice());
    ok("a person who stays gets the commit and the push", stayed.join() === "commit Stayed,push" && faults.length === 0,
      JSON.stringify({ stayed, faults }));
  } finally {
    await page.close();
  }
}
