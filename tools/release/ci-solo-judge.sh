#!/bin/bash
# tools/release/ci-solo-judge.sh --time KEEP LOGS | --judge|--plan <root|zo> LOG LOGS | --record LOGS [JUDGE] | --guard VERIFY JUDGE
#
# A red verify step of a CI test job, judged as the release lane's flakes phase judges a red gate:
# by the lane's own judgment, `lane.sh --judge-flakes` (t-137236) — each red test alone SOLO_RUNS
# times, green only when every run of every red name passed; a recipe that named no test, a red
# with no names, or too many unlisted names at once stay red, as the lane has them. Nothing here
# decides anything of a test. This script cuts the verify log into the entries the lane reads,
# tells the judge step how long it may run, and writes down what the lane said.
#
#   --time KEEP LOGS     `minutes=<n>` on stdout, the judge step's timeout-minutes: the job's own
#                        timeout-minutes (read by $GITHUB_JOB from the workflow $GITHUB_WORKFLOW_REF
#                        names — `<owner>/<repo>/<path>@<ref>` — verify.yml when none) less the time since
#                        $JOB_STARTED less KEEP minutes for the steps after the judgment. Under one
#                        minute nothing is judged: it says why and fails.
#   --judge LANE LOG LOGS  each recipe of LOG (verify-every-recipe.sh's output, between its
#                        `==> verify recipe <r>` and `<== verify recipe <r> rc=<rc> <n>s` lines) into
#                        LOGS/entry.<n>.<r>.log, then `lane.sh --judge-flakes` over them in this
#                        checkout, cargo building where the recipes built, no wait for a calm machine
#                        (the runner is the job's alone), the window harness in one browser as the
#                        recipe ran it. Its rc is the lane's: 0 when every red name passed — with
#                        guards beside the lane, stricter than it (the lane is left as it is; its own
#                        fix is a task after the 1.1.181 release). Before it: only a red window harness
#                        (`<harness>-browser-test`) or a red recipe whose body in the lane's justfile
#                        runs `cargo test` goes to the lane — any other red recipe (the Python tool
#                        tests, a lint) is red unjudged, whatever names its output carries; and a red
#                        recipe whose cargo says more test targets failed than there are targets whose
#                        own `failures:` list named tests the lane can run alone — a doctest, a test
#                        binary that died — is red unjudged, as is a target whose list named none; an
#                        unnamed failure never hides behind a named one. After it: a cargo name passes
#                        only when each of its solo runs ran the test of exactly that name (`test
#                        <path> ... ok`), since a name that matches nothing runs nothing and is green
#                        to cargo, and one that is part of other names runs those. A green judgment
#                        with $GITHUB_OUTPUT set writes `unlisted-$SOLO_LEG=<n>`, its unlisted names
#                        (none without SOLO_LEG: red), so package-verification holds the run's sum to
#                        the lane's bound.
#   --plan LANE LOG LOGS the same entries, and the lane's plan of them (lane.sh --flake-plan): what
#                        --judge would run, run nothing.
#   --record LOGS [JUDGE]  one line per failure name in the job's log, and a table of them in
#                        $GITHUB_STEP_SUMMARY, from what LOGS/judge.out holds — also when the judge
#                        step was ended at its limit, cancelled (JUDGE, its outcome) or never ran:
#                          ci-solo-judge <verdict> <passed>/<runs> <secs>s <root|zo> <listed|unlisted|recipe> <name>
#                          ci-solo-judge end <green|red> — <why>
#                        verdict: passed (every solo run green), failed (a solo run red), no-test (a
#                        solo run green that ran no test of that name), real (judged red without a
#                        solo run), unrun (not reached: an earlier red ended the judgment, or a real
#                        red stopped it), timeout (the step's limit came first), cancelled (the run
#                        was cancelled first).
#   --guard VERIFY JUDGE the job's last step, with the verify and judge steps' outcomes: 0 when verify
#                        passed, or failed and its judgment ran and passed; 1 for anything else — a
#                        judge step skipped, cancelled, ended at its limit or misnamed (an empty
#                        outcome) never lets a red verify step through.
#
# LOGS/judge.out holds every word of the judgment (the lane's own lines included) and LOGS/judge.rc
# its end; the judge step's output is the same words.
set -u
SELF_DIR=$(cd "$(dirname "$0")" && pwd)
TOP=$(cd "$SELF_DIR/../.." && pwd)
WORKFLOW=${GITHUB_WORKFLOW_REF:-x/x/.github/workflows/verify.yml}; WORKFLOW=${WORKFLOW#*/*/}; WORKFLOW=$TOP/${WORKFLOW%%@*}
usage() { echo "usage: ci-solo-judge.sh --time KEEP LOGS | --judge|--plan <root|zo> LOG LOGS | --record LOGS [JUDGE] | --guard VERIFY JUDGE" >&2; exit 2; }
say() { printf '%s ci-solo-judge: %s\n' "$(date +%T)" "$*" | tee -a "$OUT" >&2; }
folder() { mkdir -p "$1" && (cd "$1" && pwd); }   # a runner's Windows path (D:\a\_temp) as this shell's own

case ${1-} in
  --time)
    [ $# = 3 ] || usage
    keep=$2; LOGS=$(folder "$3") || exit 2; OUT=$LOGS/judge.out
    limit=$(awk -v job="${GITHUB_JOB-}" '
      { sub(/\r$/, "") }
      /^jobs:/ { jobs = 1; next }
      jobs && /^  [A-Za-z0-9_-]+:[[:space:]]*$/ { at = $1; sub(/:$/, "", at); next }
      jobs && at == job && $1 == "timeout-minutes:" && /^    timeout-minutes:[[:space:]]*[0-9]+/ { print $2 + 0; exit }
    ' "$WORKFLOW")
    case $keep:$limit:${JOB_STARTED-} in
      *[!0-9:]*|:*|*::*|*:) say "no time to judge — cannot read the job's time (keep '${keep}', job ${GITHUB_JOB-?} timeout-minutes '${limit}', JOB_STARTED '${JOB_STARTED-}')"; exit 1 ;;
    esac
    used=$(( $(date +%s) - JOB_STARTED )); left=$(( limit * 60 - used - keep * 60 ))
    if [ "$left" -lt 60 ]; then
      say "no time to judge — ${used}s of the job's ${limit} min used, ${keep} min kept for the steps after"
      exit 1
    fi
    say "the judgment may take $(( left / 60 )) min — ${used}s of the job's ${limit} min used, ${keep} min kept for the steps after"
    echo "minutes=$(( left / 60 ))" ;;

  --judge|--plan)
    [ $# = 4 ] || usage
    mode=$1 lane=$2 log=$3; LOGS=$(folder "$4") || exit 2; OUT=$LOGS/judge.out
    case $lane in root|zo) ;; *) usage ;; esac
    say "start"
    end() { echo "$1" > "$LOGS/judge.rc"; exit "$1"; }
    # The lane reads one entry a recipe, each wrapped in that recipe's own marks again (flake_entries).
    # The lines between recipes (`::error …`, `verify: red recipes: …`) are no recipe's, and the lane's
    # own gate log carries them unread too. A line's `\r` goes: a cargo `failures:` name is read to its end.
    entries=$(awk -v dir="$LOGS" -v lane="$lane" '
      { sub(/\r$/, "") }
      /^==> verify recipe / { if (at != "") { print "recipe " at " has no closing line" > "/dev/stderr"; bad = 1; exit }
                              at = $4; n++; file = dir "/entry." n "." at ".log"; printf "" > file; next }
      /^<== verify recipe / { if ($4 != at || $5 !~ /^rc=[0-9]+$/) { print "a closing line that closes no recipe: " $0 > "/dev/stderr"; bad = 1; exit }
                              close(file); print lane, at, substr($5, 4), file; at = ""; next }
      at != "" { print > file }
      END { if (!bad && at != "") { print "recipe " at " has no closing line" > "/dev/stderr"; bad = 1 } exit bad }
    ' "$log" 2>> "$OUT") || { say "refused — the verify log is not whole (above)"; end 1; }
    # The lane calls a judgment with nothing red green: a red step with no red recipe stays red here.
    printf '%s\n' "$entries" | awk 'NF && $3 != 0 { red = 1 } END { exit !red }' \
      || { say "refused — the verify step failed, but no recipe of its log did"; end 1; }
    # Only a red recipe the lane judges by its tests' names goes to it: a window harness (`<harness>-browser-test`,
    # as failed_tests reads one) or one whose body in this lane's justfile runs `cargo test`. The lane reads a
    # cargo-shaped `failures:` list in any recipe's output, and the Python tool tests print such lists naming
    # tests that are real: judged solo, those pass and would clear the broken tool test (t-137362). Only a
    # `cargo test` where a command stands counts — a line's start, or after `&&`, `||` or `;`, past just's `@`
    # and any `NAME=value` — once quoted words and a comment are gone: a hint's words name it too.
    justfile=$TOP/justfile; [ "$lane" = root ] || justfile=$TOP/zo-ide/justfile
    cargo=$(awk -v q="'" '
      { sub(/\r$/, "") }
      /^[A-Za-z0-9_-]/ && !/:=/ && /:/ { recipe = $1; sub(/:.*/, "", recipe); next }
      /^[^ \t]/ { recipe = ""; next }
      recipe != "" {
        line = $0; gsub(/"[^"]*"/, "", line); gsub(q "[^" q "]*" q, "", line); sub(/(^|[ \t])#.*/, "", line)
        if (line ~ /(^|&&|\|\||;)[ \t]*@?([A-Za-z_][A-Za-z0-9_]*=[^ \t]*[ \t]+)*cargo[ \t]+test([ \t]|$)/) printf " %s", recipe
      }
    ' "$justfile") || { say "refused — cannot read the recipes of $justfile"; end 1; }
    untested=$(printf '%s\n' "$entries" | awk -v cargo="$cargo " '
      NF && $3 != 0 && $2 !~ /^[a-z]+-browser-test$/ && !index(cargo, " " $2 " ") { printf " %s", $2 }')
    [ -z "$untested" ] || { say "refused — a red recipe that is neither a window harness nor a cargo test run, red unjudged:$untested"; end 1; }
    set --
    while read -r e_lane e_recipe e_rc e_file; do set -- "$@" "$e_lane" "$e_recipe" "$e_rc" "$e_file"; done <<< "$entries"
    # Before the lane: a red recipe's cargo failures, each test target that failed, against the targets whose
    # `failures:` list named a test in the lane's own form (failed_tests: `^    <path>$`). cargo ends a run
    # --no-fail-fast with `error: <n> target(s) failed:` (CI's in colour: CARGO_TERM_COLOR=always), else
    # says `error: test failed, to rerun pass …` of each. A target's output follows cargo's own line for it, its
    # word right-aligned to twelve columns — `     Running <target> (<binary>)`, `   Doc-tests <crate>` — and
    # of it only the last `failures:` list and the last `test result:` are libtest's summary: libtest prints
    # them after each failed test's captured output, which may hold text of that very shape — a failures
    # list, a FAILED result, `running <n> tests`, an indented `Running {` (t-137362).
    hidden=
    while [ $# -gt 0 ]; do
      [ "$3" = 0 ] || hidden=$hidden$(awk -v recipe="$2" '
        BEGIN { colour = sprintf("%c", 27) "\\[[0-9;]*m" }
        function settle() { if (red) { if (names) named++; else nameless++ } red = 0; names = 0; open = 0 }
        { gsub(colour, "") }
        /^     Running [^ ].* \([^()]+\)$/ || /^   Doc-tests [A-Za-z0-9_-]+$/ { settle(); next }
        /^failures:$/ { open = 1; names = 0; next }
        open && /^    [A-Za-z0-9_:]+$/ { names++; next }
        open && NF { open = 0 }
        /^test result: / { red = /^test result: FAILED/ }
        /^error: [0-9]+ targets? failed:$/ { many = $2 }
        /^error: (test|doctest) failed, to rerun pass / { one++ }
        END { settle(); failed = many != "" ? many : one + 0
              if (nameless || failed > named + 0)
                printf " %s: %d test targets failed, %d named a test that runs alone, %d named none;", recipe, failed, named, nameless }
      ' "$4")
      shift 4
    done
    while read -r e_lane e_recipe e_rc e_file; do set -- "$@" "$e_lane" "$e_recipe" "$e_rc" "$e_file"; done <<< "$entries"
    [ -z "$hidden" ] || { say "refused — an unnamed failure beside a named one, red unjudged:$hidden"; end 1; }
    [ "$mode" = --judge ] || exec "$BASH" "$SELF_DIR/lane.sh" --flake-plan "$@"
    RELEASE_WINDOW_SHARDS=1 "$BASH" "$SELF_DIR/lane.sh" --judge-flakes "$TOP" "" "$LOGS" 0 "$@" 2>&1 | tee -a "$OUT"
    rc=${PIPESTATUS[0]}
    [ "$rc" = 0 ] || end "$rc"
    # After the lane: each cargo unit (`unit <lane> <unit>`, AT its place among its gate's units, as the
    # lane names its runs' logs) green only where every solo run ran the test of exactly its name: cargo's
    # filter is a substring, so a name inside other names runs those and none of its own (t-137362). A
    # `#[should_panic]` test passes as `test <name> - should panic ... ok`.
    empty=$(awk '/^runs [0-9]+$/ { runs = $2 }
                 /^unit (root|zo) / { l = $2; u = substr($0, length(l) + 7); at[l]++; if (u !~ /^(ui|harness):/) print l, at[l], runs, u }' "$OUT" |
      while read -r u_lane u_at u_runs u_name; do
        run=1
        while [ "$run" -le "$u_runs" ]; do
          awk -v name="$u_name" '{ sub(/\r$/, "") } $0 == "test " name " ... ok" || $0 == "test " name " - should panic ... ok" { ran = 1 } END { exit !ran }' \
            "$LOGS/solo.$u_lane.$u_at.$run.log" 2>/dev/null || { echo "$u_lane $u_name in solo run $run"; break; }
          run=$(( run + 1 ))
        done
      done)
    if [ -n "$empty" ]; then
      while read -r line; do say "no test ran — $line"; done <<< "$empty"
      say "refused — a solo run green by running no test of its name"
      end 1
    fi
    if [ -n "${GITHUB_OUTPUT-}" ]; then
      [ -n "${SOLO_LEG-}" ] || { say "refused — no SOLO_LEG to name this leg's count of unlisted names by"; end 1; }
      printf 'unlisted-%s=%s\n' "$SOLO_LEG" "$(grep -c "^plan $lane$(printf '\t')unlisted$(printf '\t')" "$OUT")" >> "$GITHUB_OUTPUT"
    fi
    end 0 ;;

  --record)
    [ $# = 2 ] || [ $# = 3 ] || usage
    LOGS=$2; OUT=$LOGS/judge.out
    [ -f "$OUT" ] || { echo "ci-solo-judge end red — the judgment left no record"; exit 0; }
    rc=$(cat "$LOGS/judge.rc" 2>/dev/null) || rc=none
    # The summary's path comes through ENVIRON: `awk -v` would read a runner's D:\a\_temp as escapes.
    awk -v rc="${rc:-none}" -v outcome="${3-}" '
      function secs(t) { return substr(t, 1, 2) * 3600 + substr(t, 4, 2) * 60 + substr(t, 7, 2) }
      function cell(s) { gsub(/\|/, "\\|", s); return s }
      function after(re,  s) { s = $0; sub(re, "", s); return s }   # no substr past the dash: awks count its bytes differently
      BEGIN { summary = ENVIRON["GITHUB_STEP_SUMMARY"]; if (summary == "") summary = "/dev/null" }
      /^[0-9][0-9]:[0-9][0-9]:[0-9][0-9] ci-solo-judge: start$/ { prev = secs($1); next }
      /^[0-9][0-9]:[0-9][0-9]:[0-9][0-9] ci-solo-judge: no time to judge/ { why = after("^[^ ]+ ci-solo-judge: "); next }
      /^[0-9][0-9]:[0-9][0-9]:[0-9][0-9] ci-solo-judge: the judgment may take / { limit = $7; next }
      /^[0-9][0-9]:[0-9][0-9]:[0-9][0-9] ci-solo-judge: refused — / { why = after("^[^ ]+ ci-solo-judge: "); next }
      /^[0-9][0-9]:[0-9][0-9]:[0-9][0-9] ci-solo-judge: no test ran — (root|zo) / {
        nt = after("^[^ ]+ ci-solo-judge: no test ran — "); sub(/ in solo run [0-9]+$/, "", nt); l = nt; sub(/ .*/, "", l)
        notest[l SUBSEP substr(nt, length(l) + 2)] = 1; next }
      /^runs [0-9]+$/ { runs = $2; next }
      /^real / { real = after("^real"); why = "real:" real; next }
      /^plan / { split(after("^plan "), p, "\t"); n++; lane[n] = p[1]; kind[n] = p[2]; unit[n] = p[3]; name[n] = p[4]; next }
      /^flakes: red — / { why = after("^flakes: red — "); next }
      /^[0-9][0-9]:[0-9][0-9]:[0-9][0-9] solo (root|zo) .* [0-9]+\/[0-9]+ rc=[0-9]+$/ {
        rest = substr($0, 15); l = substr($0, 15, index(rest, " ") - 1); rest = substr(rest, length(l) + 2)
        match(rest, / [0-9]+\/[0-9]+ rc=[0-9]+$/); u = l SUBSEP substr(rest, 1, RSTART - 1)
        took = secs($1) - prev; if (took < 0) took += 86400; prev = secs($1)
        spent[u] += took; ran[u]++
        if (rest ~ / rc=0$/) passed[u]++; else failed[u] = 1
      }
      END {
        if (runs == "") runs = 3
        if (rc == 0) end = "green — every red name passed " runs " solo runs"
        else if (rc != "none") end = "red — " (why != "" ? why : "lane.sh --judge-flakes rc=" rc)
        else if (outcome == "cancelled") end = "red — cancelled: the run was cancelled before the judgment ended"
        else if (why != "") end = "red — " why
        else if (outcome == "skipped") end = "red — the judge step did not run"
        else end = "red — out of time: the judge step reached its limit" (limit != "" ? " of " limit " min" : "")
        print "### Red tests judged solo, as the release lane judges them (`lane.sh --judge-flakes`)\n" >> summary
        print "**" end "**\n" >> summary
        if (n) print "| verdict | solo runs passed | time | gate | kind | test |\n|---|---|---|---|---|---|" >> summary
        for (i = 1; i <= n; i++) {
          u = lane[i] SUBSEP unit[i]
          if (kind[i] == "recipe" || (real != "" && index(real, " " lane[i] ":" name[i]))) verdict = "real"
          else if (real != "" || (!ran[u] && rc != "none")) verdict = "unrun"
          else if (failed[u]) verdict = "failed"
          else if (notest[u]) { verdict = "no-test"; passed[u] = 0 }
          else if (passed[u] == runs) verdict = "passed"
          else if (rc == "none" && outcome == "cancelled") verdict = "cancelled"
          else verdict = "timeout"
          printf "ci-solo-judge %s %d/%d %ds %s %s %s\n", verdict, passed[u], runs, spent[u], lane[i], kind[i], name[i]
          printf "| %s | %d/%d | %d s | %s | %s | `%s` |\n", verdict, passed[u], runs, spent[u], lane[i], kind[i], cell(name[i]) >> summary
        }
        print "ci-solo-judge end " end
      }
    ' "$OUT" ;;

  --guard)
    [ $# = 3 ] || usage
    case $2:$3 in
      success:*|failure:success) exit 0 ;;
    esac
    echo "::error title=verify::the verify step ended '$2' and its solo judgment '$3' — only a judgment that ran and passed clears a red verify step"
    exit 1 ;;

  *) usage ;;
esac
