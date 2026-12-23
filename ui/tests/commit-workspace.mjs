import { openWindowTestPage } from "./window-boot.mjs";

/* What a commit began stays in the workspace it began in (2026-12-24).
 *
 * Every source-control command acts on the workspace in front, and writing a commit message or running a commit's
 * hooks takes seconds. A person who went to another workspace meanwhile had that one committed and pushed by 「PR
 * 만들기」, and found the drafted message in that one's box. A message they had begun themselves was written over.
 * Sync pulled and pushed that one, 「모두 폐기」 threw its changes away, the open form made its pull request, and the
 * card of a refused commit stood under its box.
 *
 * A press can come late too: until the next workspace's list or checks are read, the panel shows those of the one
 * just left, and a stage, a commit, a push, a discard, an abort or an agent started from them landed in the next one.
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
  window.__ANSWER__.pr_checks = () => ({
    review: { number: 7, title: "Fix", url: "https://example.test/7", state: "open", owner_repo: "acme/repo" },
    checks: [{ name: "test", status: "completed", conclusion: "failure", check_run_id: 1 }], at_page_limit: false,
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
/* Whether the window said it stopped, and nothing left on screen of it. */
const toldAndCleared = (page, words) => page.evaluate((words) => {
  const toasts = [...document.querySelectorAll(".toast")];
  const said = toasts.some((one) =>
    one.textContent.includes(words ?? t("sourceControl.left", "다른 작업 공간으로 옮겨서 하던 작업을 도중에 멈췄습니다.")));
  for (const one of toasts) one.remove();
  return said;
}, words);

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
    ok("what 「PR 만들기」 said stays behind with its workspace", await page.evaluate(() => el("scm-pr-note").hidden));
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

    // The commands of several steps: one step is held back until the person has gone.
    const heldBack = async (command, begin, { answer = null, leave = () => go(page, ELSEWHERE) } = {}) => {
      await go(page, home);
      await page.evaluate(([command, begin]) => {
        window.__ACTED__.length = 0;
        window.__LAUNCHED__ = null;
        for (const one of ["scm_pull", "discard_paths", "delete_untracked", "create_pull_request", "launch_plan_for_action"]) {
          window.__ANSWER__[one] = () => { window.__ACTED__.push(one); return null; };
        }
        window.__ANSWER__[command] = () => new Promise((done) => { window.__STEP__ = done; });
        new Function(begin)();
      }, [command, begin]);
      await page.waitForFunction(() => typeof window.__STEP__ === "function");
      await leave();
      const acted = await page.evaluate(async ([command, answer]) => {
        window.__STEP__(answer);
        delete window.__STEP__;
        await new Promise((done) => setTimeout(done, 250));
        delete window.__ANSWER__[command];
        return [...window.__ACTED__, ...(window.__LAUNCHED__ ? ["launch_agent_tab"] : [])];
      }, [command, answer]);
      return { acted, said: await toldAndCleared(page) };
    };
    const stopped = ({ acted, said }) => acted.length === 0 && said;
    const synced = await heldBack("scm_fetch", `void runScmRemote("sync");`);
    ok("a sync pulls and pushes nothing in a workspace the person went to meanwhile, and says it stopped", stopped(synced), JSON.stringify(synced));
    // Rust stands in the other project from its answer on; the window only once the project list is read again.
    const switched = await heldBack("scm_fetch", `void runScmRemote("sync");`, { leave: async () => {
      await page.evaluate(() => {
        const catalog = window.__ANSWER__.project_catalog;
        const waiting = [];
        window.__ANSWER__.project_catalog = () => new Promise((done) => { waiting.push(done); });
        window.__ANSWER__.open_project = ({ path }) => { window.__OPENED__ = () => waiting.length > 0; return path; };
        window.__LIST__ = () => {
          window.__ANSWER__.project_catalog = catalog;
          for (const done of waiting) done(catalog());
        };
        void switchProject("/tmp/commit-workspace/project");
      });
      await page.waitForFunction(() => window.__OPENED__?.());
    } });
    await page.evaluate(() => window.__LIST__());
    await settle(page);
    ok("nor in a project that is still being opened", stopped(switched), JSON.stringify(switched));
    const discarded = await heldBack("unstage_paths",
      `openScmDiscard({ kind: "area", area: "staged", paths: ["src/a.rs"] }); el("scm-discard-go").click();`);
    ok("「모두 폐기」 throws nothing away in a workspace the person went to meanwhile, and says it stopped", stopped(discarded), JSON.stringify(discarded));
    const fixChecks = "void refreshChecks().then(launchFixChecks);";
    const fixed = await heldBack("pr_check_details", fixChecks,
      { answer: { name: "test", status: "completed", conclusion: "failure", annotations: [], jobs: [] } });
    ok("「검사 고치기」 starts no agent in a workspace the person went to meanwhile, and says it stopped", stopped(fixed), JSON.stringify(fixed));
    const planned = await heldBack("launch_plan_for_action", fixChecks, { answer: { agent: "claude", prompt: "p", args: [] } });
    ok("nor when the person went as the agent was being chosen", stopped(planned), JSON.stringify(planned));
    const seeded = await heldBack("pull_request_seed", "void openPullRequestForm();",
      { answer: { base: "main", branch: "wt/b", title: "Of the other" } });
    const form = await page.evaluate(() => ({ up: !el("pr-new-scrim").hidden, title: el("pr-new-title").value }));
    ok("the pull request form closes instead of filling itself from the workspace the person went to",
      stopped(seeded) && !form.up && form.title !== "Of the other", JSON.stringify({ seeded, form }));
    const titleIn = async (path, subject, typed = null) => {
      await go(page, path);
      return page.evaluate(async ([subject, typed]) => {
        window.__ANSWER__.pull_request_seed = () => ({ base: "main", branch: "wt/b", title: subject });
        await openPullRequestForm();
        const { value } = el("pr-new-title");
        if (typed !== null) el("pr-new-title").value = typed;
        closePullRequestForm();
        delete window.__ANSWER__.pull_request_seed;
        return value;
      }, [subject, typed]);
    };
    const titles = [await titleIn(home, "First"), await titleIn(ELSEWHERE, "Second", "My words"), await titleIn(ELSEWHERE, "Third")];
    ok("the pull request form asks its title again where nobody changed it, and keeps words that were typed",
      titles.join() === "First,Second,My words", JSON.stringify(titles));
    const wordsIn = async (path, generate = false) => {
      await go(page, path);
      return page.evaluate(async (generate) => {
        window.__ANSWER__.pull_request_seed = () => ({ base: "main", branch: "wt/b", title: "Newest commit" });
        window.__ANSWER__.generate_pull_request = () => ({ base: "main", title: "Written title", body: "Written body", draft: false });
        await openPullRequestForm();
        if (generate) await generatePullRequestFields();
        const words = [el("pr-new-title").value, el("pr-new-body").value].join();
        closePullRequestForm();
        for (const one of ["pull_request_seed", "generate_pull_request"]) delete window.__ANSWER__[one];
        return words;
      }, generate);
    };
    await page.evaluate(() => { el("pr-new-title").value = ""; });
    const written = [await wordsIn(home, true), await wordsIn(home), await wordsIn(ELSEWHERE)];
    ok("what 「내용 생성」 wrote for one workspace is still there when its form opens again, and not in another's",
      JSON.stringify(written) === JSON.stringify(["Written title,Written body", "Written title,Written body", "Newest commit,"]),
      JSON.stringify(written));
    await go(page, home);
    await page.evaluate(async () => {
      window.__ANSWER__.pull_request_seed = () => ({ base: "main", branch: "wt/b", title: "Newest commit" });
      window.__ANSWER__.generate_pull_request = () => new Promise((done) => { window.__WROTE__ = done; });
      await openPullRequestForm();
      void generatePullRequestFields();
      closePullRequestForm();
    });
    await go(page, ELSEWHERE);
    const overtaken = await page.evaluate(async () => {
      await openPullRequestForm();
      window.__WROTE__({ base: "main", title: "Late title", body: "Late body", draft: false });
      await new Promise((done) => setTimeout(done, 250));
      const words = [el("pr-new-title").value, el("pr-new-body").value].join();
      closePullRequestForm();
      for (const one of ["pull_request_seed", "generate_pull_request"]) delete window.__ANSWER__[one];
      return words;
    });
    ok("nor what was still being written when the person opened the form of another", overtaken === "Newest commit,", overtaken);

    // The panel shows the workspace just left until the next one's list is read.
    const beforeItsList = async (status, press) => {
      await go(page, home);
      await page.evaluate(async ([status, path]) => {
        const answer = window.__ANSWER__.scm_status;
        window.__ANSWER__.scm_status = () => status;
        window.__ANSWER__.conflict_card = () =>
          ({ operation: "rebase", label: "Rebase conflicts", count: 0, canAbort: true, prompt: "p" });
        for (const one of ["unstage_path", "unstage_paths", "abort_conflict_operation"]) {
          window.__ANSWER__[one] = () => { window.__ACTED__.push(one); return null; };
        }
        await refreshScm();
        window.__ACTED__.length = 0;
        const waiting = [];
        window.__ANSWER__.scm_status = () => new Promise((done) => { waiting.push(done); });
        window.__LIST__ = () => {
          window.__ANSWER__.scm_status = answer;
          for (const done of waiting) done(answer());
        };
        void activateWorktree(path);
      }, [status, ELSEWHERE]);
      await page.waitForFunction((path) => activeWorktreePath === path && !worktreeWrite, ELSEWHERE);
      await page.evaluate(press);
      await settle(page);
      const seen = { acted: await page.evaluate(() => window.__ACTED__.slice()), said: await toldAndCleared(page) };
      await page.evaluate(() => {
        window.__LIST__();
        for (const one of ["conflict_card", "unstage_path", "unstage_paths", "abort_conflict_operation"]) delete window.__ANSWER__[one];
      });
      await settle(page);
      return seen;
    };
    const staged = [{ path: "src/a.rs", code: "M ", staged: true, changed: false, origin: null }];
    const early = await beforeItsList({ changed: staged, ignored: [] },
      () => { el("scm-staged-discard-all").click(); el("scm-discard-go").click(); });
    ok("「모두 폐기」 pressed before the next workspace's list came throws none of its changes away, and says it stopped",
      stopped(early), JSON.stringify(early));
    const abort = await beforeItsList({ changed: staged, ignored: [], operation: "rebase" }, () => el("conflicts-abort").click());
    ok("nor does 「리베이스 중단」 abort the next workspace's", stopped(abort), JSON.stringify(abort));
    const unstage = await beforeItsList({ changed: staged, ignored: [] },
      () => { document.querySelector("#scm-staged .scm-row .scm-act").click(); el("scm-staged-unstage-all").click(); });
    ok("nor does a row or its section take the next one's files off the stage", stopped(unstage), JSON.stringify(unstage));
    const main = {
      commit: await beforeItsList({ changed: staged, ignored: [] },
        () => { el("commit-message").value = "Of the next"; el("scm-primary").click(); }),
      push: await beforeItsList({ changed: [], ignored: [] }, () => el("scm-primary").click()),
      review: await beforeItsList({ changed: staged, ignored: [] },
        () => { el("commit-message").value = "Of the next"; void runScmPrIntent(); }),
    };
    ok("nor does the main button, or 「PR 만들기」, commit or push it", Object.values(main).every((one) => stopped(one)), JSON.stringify(main));

    // A list the window read at its start, before it knew which workspace stood in front, is that workspace's.
    await go(page, home);
    const first = await page.evaluate(async () => {
      const home = activeWorktreePath;
      window.__ACTED__.length = 0;
      window.__ANSWER__.unstage_paths = () => { window.__ACTED__.push("unstage_paths"); return null; };
      activeWorktreePath = null;
      await refreshScm();
      activeWorktreePath = home;
      el("scm-staged-discard-all").click();
      el("scm-discard-go").click();
      await new Promise((done) => setTimeout(done, 250));
      delete window.__ANSWER__.unstage_paths;
      return window.__ACTED__.slice();
    });
    const toldOff = await toldAndCleared(page);
    ok("a discard right after the window's start is not taken for one in a workspace the person left",
      first.join() === "unstage_paths,discard_paths" && !toldOff, JSON.stringify({ first, toldOff }));

    // The same of the checks: the report on screen is the one just left until the next is read.
    await go(page, home);
    await page.evaluate(() => refreshChecks());
    await go(page, ELSEWHERE);
    const pressFix = async () => {
      await page.evaluate(() => { window.__LAUNCHED__ = null; delete window.__ANSWER__.launch_plan_for_action; return launchFixChecks(); });
      return { started: await page.evaluate(() => window.__LAUNCHED__ !== null), said: await toldAndCleared(page) };
    };
    const stale = await pressFix();
    await page.evaluate(() => refreshChecks());
    const read = await pressFix();
    ok("「검사 고치기」 starts no agent from the checks of the workspace just left, and starts one once this one's are read",
      !stale.started && stale.said && read.started && !read.said, JSON.stringify({ stale, read }));

    await go(page, home);
    const reopened = await page.evaluate(async (elsewhere) => {
      const home = activeWorktreePath;
      const open = window.__ANSWER__.pr_checks;
      const asked = [];
      window.__ANSWER__.pr_checks = () => ({ ...open(), review: { ...open().review, state: "closed" } });
      window.__ANSWER__.github_set_work_item_open = ({ project }) => { asked.push(project === home); return null; };
      for (const [readIn, pressedIn] of [[home, elsewhere], [null, home]]) {
        activeWorktreePath = readIn;
        await refreshChecks();
        activeWorktreePath = pressedIn;
        el("pr-hosted-acts").querySelector(".pr-hosted-reopen").click();
        await new Promise((done) => setTimeout(done, 250));
      }
      activeWorktreePath = home;
      window.__ANSWER__.pr_checks = open;
      delete window.__ANSWER__.github_set_work_item_open;
      return asked;
    }, ELSEWHERE);
    ok("「PR 다시 열기」 goes to the project whose pull request it shows, also one read at the window's start",
      reopened.join() === "true,true", JSON.stringify(reopened));

    await go(page, home);
    await page.evaluate(async () => {
      window.__ACTED__.length = 0;
      window.__LAUNCHED__ = null;
      window.__ANSWER__.save_launch_recipe = () => { window.__ACTED__.push("save"); return null; };
      await refreshChecks();
      el("pr-fix-pick").click();
    });
    await page.waitForFunction(() => !el("composer-scrim").hidden);
    const start = async () => {
      await page.evaluate(() => { el("composer-save").checked = true; el("composer-start").click(); });
      await settle(page);
      return page.evaluate(() =>
        ({ saved: window.__ACTED__.length, started: window.__LAUNCHED__ !== null, up: !el("composer-scrim").hidden }));
    };
    await go(page, ELSEWHERE);
    const gone = { ...await start(), said: await toldAndCleared(page) };
    await go(page, home);
    const returned = await start();
    ok("the launch dialog saves and starts nothing in a workspace it was not opened in, and starts once the person is back",
      gone.saved === 0 && !gone.started && gone.up && gone.said && returned.saved === 1 && returned.started && !returned.up,
      JSON.stringify({ gone, returned }));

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

    await page.evaluate(() => {
      const answer = window.__ANSWER__.commit_failure_card;
      window.__ANSWER__.commit_failure_card = () => new Promise((done) => {
        window.__STEP__ = () => { window.__ANSWER__.commit_failure_card = answer; done(answer()); };
      });
      void commitStaged();
    });
    await page.waitForFunction(() => typeof window.__STEP__ === "function");
    await go(page, ELSEWHERE);
    await page.evaluate(() => window.__STEP__());
    await settle(page);
    const late = await card();
    ok("nor when the card's words come after the person has gone", !late.up, JSON.stringify(late));

    await go(page, home);
    const walk = async (refuses) => {
      await page.evaluate(async (refuses) => {
        window.__ANSWER__.commit_staged = () => { if (refuses) throw new Error("lint: 1 problem"); return "abc1234"; };
        window.__ANSWER__.commit_failure_card = () => (refuses
          ? { summary: "Lint failed during commit.", kindLabel: "Lint", detailText: "lint", hasDetails: false, prompt: "p" } : null);
        el("commit-message").value = "On the way";
        await runScmPrIntent();
        closePullRequestForm();
      }, refuses);
      return (await card()).up;
    };
    const walked = { landed: await walk(false), refused: await walk(true) };
    ok("the commit 「PR 만들기」 makes takes the card away when it lands and shows its own when it is refused",
      !walked.landed && walked.refused, JSON.stringify(walked));

    await page.evaluate(() => {
      window.__ANSWER__.unstage_paths = () => new Promise((_, refuse) => { window.__REFUSE__ = refuse; });
      el("scm-staged-unstage-all").click();
    });
    await go(page, ELSEWHERE);
    await page.evaluate(() => window.__REFUSE__(new Error("index.lock exists")));
    await settle(page);
    const told = { note: (await card()).note, said: await toldAndCleared(page, "index.lock") };
    ok("a refused unstage is told to the person who has gone, and not written under the next workspace's box",
      told.note === "" && told.said, JSON.stringify(told));
    ok("no page error while the person came and went", faults.length === 0, faults.join("\n"));
  } finally {
    await page.close();
  }
}
