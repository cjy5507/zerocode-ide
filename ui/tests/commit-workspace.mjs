import { openWindowTestPage } from "./window-boot.mjs";

/* What a commit began stays in the workspace it began in (2026-12-24).
 *
 * Every source-control command acts on the workspace in front, and writing a commit message or running a commit's
 * hooks takes seconds. A person who went to another workspace meanwhile had that one committed and pushed by 「PR
 * 만들기」, and found the drafted message in that one's box. A message they had begun themselves was written over.
 * Sync pulled and pushed that one, 「모두 폐기」 threw its changes away, the open form made its pull request, and the
 * card of a refused commit stood under its box.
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
    ok("a person who stays gets the commit and the push", stayed.join() === "commit Stayed,push", JSON.stringify(stayed));

    // The commands of several steps: the first step is held back until the person has gone.
    const heldBack = async (command, begin) => {
      await go(page, home);
      await page.evaluate(([command, begin]) => {
        window.__ACTED__.length = 0;
        for (const one of ["scm_pull", "discard_paths", "delete_untracked", "create_pull_request", "launch_plan_for_action"]) {
          window.__ANSWER__[one] = () => { window.__ACTED__.push(one); return null; };
        }
        window.__ANSWER__[command] = () => new Promise((done) => { window.__STEP__ = done; });
        new Function(begin)();
      }, [command, begin]);
      await page.waitForFunction(() => typeof window.__STEP__ === "function");
      await go(page, ELSEWHERE);
      const seen = await page.evaluate(async () => {
        window.__STEP__(null);
        delete window.__STEP__;
        await new Promise((done) => setTimeout(done, 250));
        const said = [...document.querySelectorAll(".toast")].some((one) =>
          one.textContent.includes(t("sourceControl.left", "다른 작업 공간으로 옮겨서 하던 작업을 도중에 멈췄습니다.")));
        for (const one of document.querySelectorAll(".toast")) one.remove();
        return { acted: window.__ACTED__.slice(), said };
      });
      await page.evaluate((command) => { window.__ANSWER__[command] = () => null; }, command);
      return seen;
    };
    const stopped = ({ acted, said }) => acted.length === 0 && said;
    const synced = await heldBack("scm_fetch", `void runScmRemote("sync");`);
    ok("a sync pulls and pushes nothing in a workspace the person went to meanwhile, and says it stopped", stopped(synced), JSON.stringify(synced));
    const discarded = await heldBack("unstage_paths",
      `openScmDiscard({ kind: "area", area: "staged", paths: ["src/a.rs"] }); el("scm-discard-go").click();`);
    ok("「모두 폐기」 throws nothing away in a workspace the person went to meanwhile, and says it stopped", stopped(discarded), JSON.stringify(discarded));
    const fixed = await heldBack("pr_check_details", `
      checksReport = { review: { number: 7, owner_repo: "acme/repo" }, checks: [{ name: "test", conclusion: "failure", check_run_id: 1 }] };
      void launchFixChecks();`);
    ok("「검사 고치기」 starts no agent in a workspace the person went to meanwhile, and says it stopped", stopped(fixed), JSON.stringify(fixed));

    await go(page, home);
    await page.evaluate(async () => {
      window.__ACTED__.length = 0;
      window.__ANSWER__.pull_request_seed = () => ({ base: "main", branch: "fix", title: "Fix the thing" });
      await openPullRequestForm();
    });
    const press = () => page.evaluate(async () => {
      el("pr-new-go").click();
      await new Promise((done) => setTimeout(done, 120));
      return { made: window.__ACTED__.includes("create_pull_request"), said: el("pr-new-error").textContent };
    });
    await go(page, ELSEWHERE);
    const there = await press();
    await go(page, home);
    const here = await press();
    ok("the pull request form makes none for a workspace it was not opened in, says why, and makes it once the person is back",
      !there.made && there.said === moved.said && here.made, JSON.stringify({ there, here }));

    await page.evaluate(async () => {
      window.__ANSWER__.commit_staged = () => { throw new Error("lint: 1 problem"); };
      window.__ANSWER__.commit_failure_card = () =>
        ({ summary: "Lint failed during commit.", kindLabel: "Lint", detailText: "lint: 1 problem", hasDetails: false, prompt: "p" });
      await commitStaged();
    });
    const card = () => page.evaluate(() => ({ up: !el("commit-blocked").hidden, note: el("commit-note").textContent }));
    const refused = await card();
    await go(page, ELSEWHERE);
    const away = await card();
    await go(page, home);
    const back = await card();
    ok("a refused commit's card stands in its own workspace and in no other",
      refused.up && refused.note.includes("lint") && !away.up && away.note === "" && back.up, JSON.stringify({ refused, away, back }));
    ok("no page error while the person came and went", faults.length === 0, faults.join("\n"));
  } finally {
    await page.close();
  }
}
