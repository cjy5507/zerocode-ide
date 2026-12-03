# tools/release — the release lane, the version, the feed

The lane itself (queue → gate → push → build → swap) is
`docs/design/release-lane-off-the-window.md`; the versioned, signed, published
half is `docs/design/versioned-auto-update.md`. Every number, name and path is
a table constant at the top of `lane.sh` (`lane.sh --table` prints it) or of
`bump.sh`; nothing below repeats one.

Root verification, including browser harnesses, finishes before zo verification
starts. Any isolated browser retry judgments also finish before release builds.
This ordering is fixed; there is no parallel-gate override. App and zo release
builds may still overlap after verification, when no harness is running.

## A recipe as the lane runs it (`lane-env.sh`, 2026-11-10)

    just lane-env shell-test          # or: tools/release/lane-env.sh <command…>

runs the command with what the lane's launchd job has and nothing else: HOME
and `LAUNCHD_PATH` (no TERM, COLORTERM, LANG or TMPDIR), no controlling
terminal and stdin at its end, and launchd's open-file limit (`launchctl limit
maxfiles`, 256). What lane.sh exports to its gates goes along too — the
table's `CARGO_INCREMENTAL` (0) and `WINDOW_SHARDS`, and the repository's own
`node_modules` as `NODE_PATH` — unless the caller set its own; so does a caller's
`CARGO_TARGET_DIR`. `NODE_PATH` reaches only `require`: the harnesses' ES
`import`s need a `node_modules` beside the code. Before the Node checks,
`just pre-handin` links the main checkout's `node_modules` into a worktree
with no entry there. It reports the result and leaves any existing entry
in place, including a broken link. The lane links its own scratch checkout.
A test red in the lane and green in a pane is run this way first.
`tests/test_lane.py LaneEnv` pins the lane environment.

## The window harness, split (2026-11-12)

The lane's gates run the window harness (`ui/tests/window.mjs`) across
`WINDOW_SHARDS` browsers at once (`ui/tests/window-shards.mjs`), the value
lane.sh takes from `RELEASE_WINDOW_SHARDS` or its own default: on main
1ebcbba2c it took 1,723 s in one browser (v1.1.144's gate-root) and 444–454 s
split four ways, 6312/6312 three times. Only the lane asks — `just verify`
elsewhere is one browser, and a solo judgment names its suites and is never
split. A run started with `RELEASE_WINDOW_SHARDS=1` goes back to one browser
without a commit (`RELEASE_WINDOW_SHARDS=1 RELEASE_PUBLISH=1 tools/release/lane.sh
<sha>`; the launchd job takes it from `install-launchd.sh --env`). A share
prints its lines when it ends, so the gate's log is quiet for about the first
share's length: past `QUIET_FLOOR_SECS` the board says 「멈춘 듯」, and the
recipe is ended red only past its cap (`QUIET_CAP_FLOOR_SECS` at the least).
`tests/test_lane.py` pins the value reaching both gates and the override.

## The version (one hand: `bump.sh`)

    tools/release/bump.sh {patch|minor|major}

Moves the root `Cargo.toml` `[workspace.package] version`,
`crates/zerocode-shell/tauri.conf.json` `version` and `zo-ide/Cargo.toml`
`version` to the same semver (contract `the_three_versions_agree`), and opens
`## [x.y.z] — YYYY-MM-DD` at the top of `CHANGELOG.md` with the commit titles
since the last `vX.Y.Z` tag grouped by prefix, for a person to trim. It refuses
(rc 3) when the three already disagree, or when `v<next>` exists here or on
the release repo (`gh api`; the repo carries an older CLI's `v1.2.x`). It
neither commits nor tags; it prints the next step. The lane never raises the
version — bump first, commit, tag, then queue the sha.

## The updater key (once, on the lane machine)

The updater's private key never enters the tree: `.gitignore` refuses
`*.key` and the contract `no_private_key_in_the_tree` reads every tracked file
for a minisign secret-key box, plain or base64 (which is how `tauri signer`
writes it).

    mkdir -p ~/.local/share/zerocode/release/keys
    npx tauri signer generate -w ~/.local/share/zerocode/release/keys/updater.key

Answer the password prompt with an empty line (the lane runs unattended), or
write the password to `updater.key.password` beside the key — the lane passes
that file's contents to the build. The command writes two files:

- `updater.key` — the private key (`UPDATER_KEY` in the table). Stays here.
- `updater.key.pub` — the public key. U-B puts this file's contents verbatim
  in `tauri.conf.json` `plugins.updater.pubkey`.

The two must be one pair: the updater refuses a signature from any other key.
The lane reads the `.pub` beside the key and the scratch's
`plugins.updater.pubkey`, writes the key id (`updater_pubkey`) to
`status.json`, and is red on a mismatch before signing anything.

## The Google sign-in client (once, on the lane machine)

The window's Google login and zo's `/login google` use one installed-app OAuth
client. Its secret left the source (audit 40-26; v1.1.146 and v1.1.147 still shipped
with the value inside): the window and zo
read it at compile time from `ZEROCODE_GOOGLE_OAUTH_CLIENT_SECRET`, and only the
lane's own builds are given it — build-app (with the zo it stages), build-zo,
the legacy cross builds and the signed updater build. No gate is. Its one home
is the login keychain, as a generic password (after a build that carries the value,
the release build folders `$RELEASE_HOME/target/root-release` and `zo-release` still
hold it as text in their dep-info `.d` and fingerprint files, because rustc writes
the `option_env!` value on an `# env-dep:` line):

    security add-generic-password -U -a "$USER" -s dev.zerocode.release.google-oauth-client-secret -T /usr/bin/security -w

With `-w` last, `security` asks for the value, so it never sits on a command
line. `-T /usr/bin/security` lets the lane (a launchd job in the gui domain)
read it with no prompt while the login keychain is unlocked.

Every run checks that the item exists before any gate, install runs and publish
runs alike, and is red without it, naming this command. Each build reads the
value into its own environment only, never a log, `status.json` or an argument;
an empty item is red at the build. What a build made must carry the value's own
bytes (`grep -c -F` on the window's executable, the zo inside the app and the
installed zo), or that build is red and is not installed. A build from source
without the variable has no built-in Google client and says so.

## The private values that must not ship (`pii-scan.py`)

The source repository publishes a release snapshot, so a value that points at
the machine it was written on must not be in the tree. `just pii-check` reads
every tracked file and exits 1 while it holds one; it is the first recipe
`verify` names, so it refuses before anything compiles (3.9 s over 1,687 files,
median of 3 on an idle machine).

Everything it knows is the `RULES` table at the top of the script — one row per
category, each carrying what it finds (`find`), what it forgives (`allow`) and
which paths it does not read (`skip`). `pii-scan.py --table` prints it. The
four rows are a home directory (written out, or slugged into a session id), an
address on a real private network, a mailbox outside the reserved example
domains, and a token or key of a shape a provider actually issues.

A fifth category has no shape a regex can know: a name. `BANISHED` beside the
table carries the SHA-256 of each word this tree was cleared of once — a
customer, a product, an internal host — so the gate refuses the word without
the script ever spelling it, and a digest publishes nothing. It matches a
whole word, which is how a path, a host or a project name carries one; a name
welded into a longer identifier is past it and is caught by reading the diff.

A sixth cannot be written down even as a digest: the account this machine runs
as. A short name's digest is undone by hashing every word of its length (a
three-letter name is one of 17,576), so the script reads the uid's login name
and its home folder's name from the password database at each run (`USERNAME`
and `USERPROFILE` on Windows), holds them in memory, and refuses either as a
whole word in any case — the bare name audit 29-04 found in prose, which the
home-path row cannot see. Every output says `[this machine's account name]`
where one stands; the table, `--json` and the refusal never spell it. The CI
runners' accounts (`runner`, `runneradmin`) and the placeholder vocabulary the
home-path row forgives (`dev`, `user`, one or two letters) are not looked for:
this tree writes them on purpose. git's `user.name` and `user.email` are not
read, because here they are the public repository's owner, which the updater
feed, the installer and LICENSE name on purpose.

Nothing else in the script names a value, and nothing outside it does either:
a new exception is a new entry in that row's `allow`, or — for a single site
that cannot be rewritten, like the throwaway key a signing test needs — a
`pii-scan: allow <category> — <why>` comment on that line or the one above it,
which is visible in the diff that adds it.

The placeholder vocabulary a rewrite should reach for: `/Users/dev` for a home
directory, the RFC 5737 documentation addresses (192.0.2.x, 198.51.100.x) for a
network address, and an `example.com` / `.test` / `.invalid` domain for a
mailbox. `tests/test_pii_scan.py` pins every row from both sides.

## Which gates a sha owes (2026-09-16, narrowed 2026-10-12)

Each gate judges one tree — `gate-root` the window, its crates and the tools,
`gate-zo` zo-ide. Before a gate the lane diffs the sha against the sha the
matching half of `installed.json` was built from (the app's for root, zo's for
zo — the last green install of that half, never a folded ancestor). A diff
that changed nothing, or only version lines in the release stamp (`Cargo.toml`,
`Cargo.lock`, `tauri.conf.json`, `zo-ide/Cargo.toml`, `zo-ide/Cargo.lock`),
owes no gate: the same bytes passed it then. The phase line then reads
`gate-zo rc=0 0s … skipped: zo tree unchanged since <sha8> — N path(s)
changed, none its own`.

Any other changed path owes both gates. No path is known to lie outside
either: the root gate's `pii-check` reads every tracked file (docs, README and
zo-ide included), core tests read zo-ide sources and markdown fixtures, the
core build script turns `skills/` into code, and zo tests read the root
`fixtures/` and `skills/` at run time. Until 2026-10-12 the lane skipped
`docs/` and `*.md` and split the paths between the halves by folder; a change
to a skill, a core fixture or a file one half reads from the other skipped a
gate that read it.

Anything the lane cannot tell — no install yet, git not answering, a stamp
diff git cannot read, a path with a space or a control character in it (the
lane reads git's list NUL-separated) — runs the gate.

Measured before the rule (three green runs): gate-root 1105–1615 s, gate-zo
876–1296 s, on releases that each changed one tree. `tests/test_lane.py
GateOwed` pins the rule with stubs (`CHANGED_PATHS`, `STAMP_REAL_CHANGES`);
`GateOwedOnGit` runs `gate_owed` and `stamp_only` on a real repository.

## A gate the same sha already passed (2026-11-08)

A run can end red after one of its gates passed. On 2026-11-08 v1.1.131's
`gate-root` went green in 3,697 s, the disk then filled during `gate-zo`, and
the next run of the same sha had to run `gate-root` whole again — an hour for
a gate nothing had changed.

A gate that runs whole and passes now leaves `passed/<sha>-<root|zo>` beside
`installed.json`: its seconds, when it ended, and the sha-256 of the log it
left (`out/gate-<lane>-<sha8>.log`) and of `verify-every-recipe.sh`. The next
run of that very sha skips the gate aloud while both files are still those
bytes — `gate-root rc=0 0s … skipped: passed whole in an earlier run of
<sha8>, ended <time> in <secs>s — gate-root-<sha8>.log kept` — and keeps the
log, so the flake judgment reads what it would have read had the gate just
passed.

Anything else runs the gate: a red gate (never recorded), a gate a receipt
shaped (it ran only the recipes the receipt left owed), a log or a gate script
that changed since, another sha. The step that failed still ends its run red
(`Floor` pins that), so a sha that is really broken stays red on every run;
only what passed is kept. The records go when the sha ends green or
superseded, as its receipt does, and a red or refused sha keeps them for its
next turn. `tests/test_lane.py Resume` pins the rule.

## A build the same sha already made (2026-12-03, t-146719)

v1.1.185's first run went red in bundle-updater (hdiutil) after its builds
had passed, and the next run of that sha built the app, zo and the Windows
installer again: 50.9 min where bundle-updater and publish took 2.5.

A build that passes now leaves `passed/<sha>-build-<app|zo|win>`: its seconds,
when it ended, the sha-256 of what later phases take from it (the app's
folder, zo, the installer under `out/<sha8>/`: each file's name, mode and
bytes, and where each link points; a read that fails is no hash), the sha-256
of how it is built
(`ZO_PROFILE`, `BUILD_APP_CONFIG`, the legacy manifest's targets, the Windows
triple, `APPLE_SIGNING_IDENTITY`, each exported variable `BUILD_ENV` names with
its value — `PATH`, `HOME`, `CI`, `NODE_PATH`, `SOURCE_DATE_EPOCH`,
`ZO_BUILD_ID`, `ZO_STAGE_*`, `CEF_STAGE_*`, `RUST*`, `CARGO_*`, `CC`, `CXX`,
`AR`, `SDKROOT`, `DEVELOPER_DIR`, `MACOSX_DEPLOYMENT_TARGET`, `WIN_LLVM_BIN`,
`ZEROCODE_SIGNING_KEYCHAIN` — the bytes of `ZO_STAGE_BIN`'s file, of cargo's
own config under `CARGO_HOME` and of `node_modules/.package-lock.json`, and
lane.sh's own bytes: its build functions, their helpers, its table) and, for
the app, the identity its own signature names (the leaf certificate
sign-app-bundle.sh pins in it, or ad hoc). The next run compares it with the
identity a build would sign with now, which it only looks up and never makes
(ensure-local-identity.sh under `CI`).
The next run of that very sha keeps the build — `build-app rc=0 0s … skipped:
built in an earlier run of <sha8>, ended <time> in <secs>s — kept, its sha-256
checked` — while all three are still those and the app and zo still carry the
Google client's secret of now. App and zo are kept together or built together
(build-app stages zo into zo's own target); the installer is kept only beside
them, whose secret check then stands for it. Anything else builds again and
says why. The phases and their order stay: the swaps, bundle-updater and
publish run as ever. The records go with the gates' records.
`tests/test_lane.py BuildResume` pins the rule.

Not in the hash, on purpose: the tools themselves when they are updated in
place under the same paths — rustup's toolchains, node and npm, zig,
cargo-xwin, LLVM, makensis, Xcode and its SDKs, Swift — and the keychain's
certificates and trust settings. Reading them means running each tool on
every run (rustup can start installing the pinned toolchain, xcrun can ask to
install the command line tools), and a person updates them between days, not
between a red run and its retry. After such an update, remove the sha's
`passed/<sha>-build-*` before queueing it again; a record lives only until its
sha ends green or superseded, and another sha's build changes the bytes it
checks.

## A coordinator's gate receipt (2026-10-22, t-47516; on `zo line` since 2026-11-20, t-119757)

The coordinator gates each landing on the build line before it cuts a release
from it, so the lane's gates ran the same recipes on the same tree a second
time: v1.1.84 (`b0965106`) spent 3168 s in gate-root and 1719 s in gate-zo on
the tree the coordinator's l64 had gated green an hour before. A cut can carry
that gate's receipt. Since the build line became `zo line` (its old queue's
runner ran its last job on 2026-11-09) the lane read none — v1.1.168 spent
2,837 + 1,618 s re-running the coordinator's tree — until the receipt was read
off `zo line` jobs (t-119757). The coordinator gates the stacked tree with
`coord-gate.sh`, one job a gate, put in from the top of that checkout:

    cd <stack> && zo line add --owner coord-<label>-root --first --quiet --cap 2h --notify run:<run> -- \
      bash tools/release/coord-gate.sh --who coord-<label>-root --logs <folder> root
    cd <stack> && zo line add --owner coord-<label>-zo --first --quiet --cap 1h --notify run:<run> -- \
      bash tools/release/coord-gate.sh --who coord-<label>-zo --logs <folder> zo
    python3 tools/release/coord_receipt.py make <zo home>/line/jobs/<root job>.json <zo home>/line/jobs/<zo job>.json > <folder>/receipt.json \
      && RELEASE_COORD_RUN=<run> tools/release/enqueue.sh <release sha> --receipt <folder>/receipt.json --keep-only

`<label>` is letters and digits; `<folder>` is an absolute folder outside the
checkout; the third line runs after both jobs passed and the release commit is
cut on top of the gated head. The coordinator sees a job's end by watching its
record file or with `zo line wait <job>`: a notice told to its own `run:` does not
come back to it (I-t121651-1). The stack may be removed as soon as both jobs
ended, before `make` too: the jobs' own logs say they ran at its top, and nothing
reads it again. `<folder>` stays until the lane has read the receipt, which reads
every entry's log there again. `--in-lane-env` is the
script's own second step (past `lane-env.sh` and `run-current`): a job whose
command names it is refused. `--quiet` runs a job alone, so the two gates run
one after another, as the lane's do (a gate starts only once the load is at or
under `CALM_LOAD`; the gates hold tests that are sensitive to time). Two jobs
put in without `--quiet` may run beside each other in two slots, and the
receipt takes them alike, but that is for after their flakiness was measured:
one red job refuses the whole receipt. One job may run both gates (`--who
coord-<label> … root zo`).

For each gate it names, `coord-gate.sh` runs every recipe of that gate's own
list (`verify-every-recipe.sh --list`, the strict `win-check` included) as
exactly `just <recipe>` — the root's from the top, zo's as `bash -c 'cd zo-ide &&
just <recipe>'` under the key `zo-<recipe>` — in the environment the lane's gates
get (`lane-env.sh`), each entry's output in `<folder>/<key>.log`, after waiting
for the calm the lane waits for (at most the table's `CALM_WAIT_SECS`). It runs
only in the checkout the line ran it in, at its top and clean (a `node_modules`
link aside), and stops (rc 2) before its head and tree, so before any recipe, when
it cannot make a receipt: below the top, a checkout not clean, an owner that is no
coordinator's, a logs folder inside the checkout, no run. Its
log opens, under the line's own `zo line: …` lines, with `# who:`, `# run:` (its
pane's `zerocode-orc run-current`), `# cwd:` and `# logs:`, then `head <sha> tree
<tree>`; it says `entry <key> <command>` and `RC <key>=<rc> (<n>s)` for every
entry and ends with `verdict: bad=<n>` — red, and rc 1, when an entry was red and
not cleared, or the checkout's head or a tracked file changed while it ran (a file
a recipe leaves untracked is no change to the tree: the lane's scratch is left the
same file).

A red entry is judged as the lane's own flakes phase judges a red gate
(2026-11-20, t-121630: v1.1.169's stacked gate was one supervisor test short of a
receipt — red in the gate, green alone — and the lane ran both gates again). The
judgment is the lane's, never a copy: `coord-gate.sh` hands its entries to
`lane.sh --judge-flakes`, which reads each gate's entries as that gate's log and
plans with the flakes phase's own functions — `solo_plan` (what failed, by name,
and whether `flakes.txt` lists it), `flake_reals` (a recipe that failed without
naming a test, a red gate that named none, and more than `MAX_SOLO_JUDGED`
unlisted names over both gates are red for real, and nothing is judged),
`solo_units` and `solo_judge` (each unit alone `SOLO_RUNS` times through the same
`solo_road`, from the gated checkout, cargo building in the gate's own target,
until the first red run). Each run is said in the job's log as the lane says it,
`<time> solo <lane> <unit> <run>/<runs> rc=<rc>`, its output in
`<folder>/solo.<lane>.<at>.<run>.log`; a red entry the judgment cleared is no red
of the verdict (`verdict: bad=0 (… , 1 red entry cleared solo)`). Nothing of it
is written into the lane's own home (its log, `out/`, `unlisted.txt`).

`make` reads every job's record (`<zo home>/line/jobs/<id>.json`: passed, rc 0,
a start and an end, its command `bash tools/release/coord-gate.sh …`), its rc
file and its log (`<zo home>/line/logs/<id>.rc`, `.log`): the log's owner and
folder must be the record's own (`owner`, `checkout`), every entry closed with a
log of its own, the verdict `bad=0`; all the jobs name one run, tree, logs folder
and checkout, and no two ran one entry. An entry closed red stands only as the
lane's flakes phase would clear it, judged again from the sealed logs and never
from a word of the receipt: every recipe entry of all the jobs is handed to
`lane.sh --flake-plan` (the lane's plan, as above, over both gates at once — the
bound on unlisted names is over both), nothing in its plan may be real, and every
unit it names must have passed its `SOLO_RUNS` runs — said by the job that ran its
gate, in the plan's order, each run's log there — and a job with solo runs and no
red entry, or a red entry that ran no recipe, makes no receipt. It seals the bytes
it read (sha256), the solo runs' logs included. `enqueue.sh` reads the receipt once, as the lane does — a receipt that
does not stand queues and keeps nothing — and keeps it as `receipts/<sha>.json`
before the queue file appears; with `--keep-only` it keeps it and queues nothing,
for a lane the coordinator starts with the sha itself (`lane.sh <sha>`, which
reads `receipts/<sha>.json` all the same). At each gate the lane reads all of
it again and:

- refuses it — the gate runs whole, and the phase says why (`"receipt":"refused:
  …"` in status.json, `receipt=` from status.sh) — when a job did not pass (its
  record says failed, capped, stopped, lost, waiting or running, or an rc other
  than 0, or its rc file does), ran anything but the checkout's own
  `coord-gate.sh` — its inner `--in-lane-env` step included, or with a `--who`
  other than its owner or a `--logs` other than its log's folder — its log names
  another owner or folder than its record or stops before its head and tree, the
  jobs name two trees, owners, runs, logs folders or checkouts, two jobs ran one
  entry, a red entry is not cleared as above (red for real, a solo run short or
  red, a run of anything the plan does not name, no solo run at all), a sealed
  byte changed, the receipt is older than its last job, a job is
  not one the build line ran (its record outside `RELEASE_BUILD_LINE`'s `jobs/`),
  the jobs say another run than `RELEASE_COORD_RUN` or an owner other than a
  coordinator's `coord-<label>` (or its `-root` and `-zo` jobs), git finds a job's
  head not to hold the tree its jobs printed, or that tree to differ from the
  sha's apart from the stamp's version lines and the release notes edited in place
  (modified, a plain `100644` file on both sides — never linked, removed or given
  another mode), or a job ended before its head was committed;
- leaves it unused — the gate runs whole and says so — when the lane was given no
  `RELEASE_COORD_RUN`: it has no default (the old one, run-4275, outlived its run);
  the coordinator's launch names its own, the person's launchd agent none;
- counts a recipe as gated only where an entry ran exactly `just <recipe>` in the
  gate's folder from the top of the checkout — a bare `just <recipe>` for the
  root, `bash -c 'cd zo-ide && just <recipe>'` (or `zsh`, `sh`) for zo; the top is
  where every job ran by its own log (the gate script runs nowhere else — from
  zo-ide a bare `just test` would be zo's), so neither the checkout nor any word
  of the receipt on it is read — weighed against the gate's own list
  (`verify-every-recipe.sh --list`): the lane's strict `win-check` is never
  covered by `win-check-if-available`, which says SKIPPED on a cold target, and
  zo's tests run by package are no `just test`;
- counts a recipe whose entry was red and is cleared solo like any other, and says
  so (`… 18/19 root recipes green (red, cleared solo as the flakes phase clears a
  red gate: test) …`); the names it cleared count toward this run's own
  `MAX_SOLO_JUDGED` in the flakes phase (`RECEIPT_JUDGED`), as if the gate had run
  here, so a gate the lane runs itself beside a receipt is bounded over both;
- owes `NOTES_READERS` again when the release notes changed since the gated tree
  — bump.sh writes them into every release commit, and only pii-check reads them;
- runs only what is left owed (`verify-every-recipe.sh --only`), and skips the
  phase aloud when nothing is: `gate-zo rc=0 0s … skipped: receipt
  coord-<label>-root+coord-<label>-zo of <run> as its jobs say (the lane's
  coordinator run), tree <tree8>: 6/6 zo recipes green, the notes changed — logs
  <folder>`.

What a receipt of `coord-gate.sh`'s two jobs leaves the lane, by the v1.1.168
lane's own times (gate-root 2,837 s, gate-zo 1,618 s):

| gate | recipes the receipt covers | owed in the lane | lane time |
|---|---|---|---|
| root | 18 of 19: every recipe but pii-check | pii-check (the notes; 4 s in 168) | about 4 s, after the calm wait |
| zo | 6 of 6 | nothing — the phase is skipped aloud | 0 s |
| either, receipt refused or unused | none | the whole gate | 2,837 s / 1,618 s |

The checks a coordinator may run beside the gate — `cargo check --all-targets`
of each workspace, the timing of zo line's own tests — are no recipe of either
list: no receipt carries them, and the lane does not run them as such (its
`lint`, `shell-lint` and zo's `clippy` and `test` build what they build).

Nothing in a receipt is signed. The owner is what the job was put in under
(`zo line add --owner`), the run what the gate script printed (`# run:`, its
pane's `zerocode-orc run-current`), held only to the lane's own values; the
entries are what the gate script printed it ran — the command check ties them to
the checkout's own `coord-gate.sh`, which prints each command it runs and the
checkout's clean head at its start and end, so a tree whose script printed
otherwise is another tree; the seal says the bytes did not change after `make`,
not who made them; and every file read — the records, the logs, the entry logs —
is one any agent of the same user can write. The checks stop a job copied by
hand, one the line did not end green, one of another run or owner, one put in
from another checkout than the one it gated (v1.1.168's jobs ran from main and
gated a stack tree), a head and tree that disagree, and a gate of another tree
(ZO's review of t-47516); they do not stop one who writes all of those files on
purpose. A notice zo line could not send is written at the end of the job's log
after the job ended (`zo line: telling … did not go`): read before it, the
receipt then no longer stands, so `make` runs once the jobs' ends were told.

A receipt of the old build queue (version 1: `<build-queue>/done/*.job` and its
`runner.log`) is refused with that reason, and the gate runs whole: that queue
has run nothing since 2026-11-09. `RELEASE_BUILD_LINE` is zo's line folder
(`${ZO_HOME:-$HOME/.zo}/line`, as zo reads its home).

The receipt is kept beside the lane log as `out/receipt-<sha8>.json`; a sha that
ends red or refused keeps it for its next turn. `tests/test_coord_receipt.py`
pins the reading and the gate script (`GateScript` runs `coord-gate.sh` for
real, a red test it judges solo included), `FlakeJudgment` each rule a red entry
stands on; `tests/test_lane.py Receipt` pins the lane with stubs, `ReceiptOnGit` the
same on a real repository and `ReceiptOnThe168Pair` on v1.1.168's own gated head
and release commit, and `FlakePlan` that `lane.sh --flake-plan` and
`--judge-flakes` are the flakes phase's own plan, count, order and stop.

## The quick check before a batch (2026-10-25, t-73910)

10-25's batch gate went round four times on reds a read of the text finds, each
seen only when the gate reached it: a bundled skill's text with no release line
(l78d, about 7 min in), a tools seed behind the Rust kinds it copies (l78d, about
21 min), a launch road past the shell's literal count (l78g, about 13 min), a
call at load the settings test's fake backend has no case for (l78h, about 90
min). Before a batch head is gated — and a worker before it hands over —

    python3 tools/release/prebatch.py --base main --head <batch head>

reads the paths the two trees differ in and runs only the checks that read one
of them: `skill-release`, `backend-count` (a count assert over a crate's
`shipped_backend()`, with the test's own number), `settings-ipc`, and each
`tools-test` line of the justfile whose test names a changed file, run in a
checkout of the head made for it and removed after, four at once (over 30 s it
is said unchecked: the gate's to run). `test_lane.py` and the computer bench's
`test_bench.py` ran past that on every 10-25 head, so they run only with
`--slow` and are otherwise said unchecked; the default run stays under 10 s. A changed path a crate of the other Cargo workspace reads at compile time
(`include_str!` and the like) is printed `owed <crate dir> — …`, not red: on
2026-11-11 a zo landing reworded a line of zo's resume.rs that the window
crate's jev_scope test reads, and v1.1.140's lane went red on it. It prints `RC <check>=<rc> (<s>s)` with reasons,
`unchecked <path>` for a path no check reads, and `RC prebatch=<rc>`; it exits 1
on a red and 2 when a revision cannot be read. It runs no cargo and stands in for
no gate: a green says only that these checks found nothing, and every recipe the
gate owes still runs. `tests/test_prebatch.py` pins each rule.

## A job names its tasks: `# task:` (2026-10-25, t-73910)

A build-line job's head may carry one line naming the ledger tasks it gates or
checks, comma-separated:

    # task: t-73910, t-74181

The board's schedule (`crates/zerocode-shell/src/schedule_timeline.rs`) reads it
off the job's file in `in/`, `run/` or `done/` and sums, per task, the jobs that
named it and ran to an end, how many were red and their run time — each job's
whole, never shared out; a batch's job says how many tasks it shared. Only `t-`
and digits are read; any other piece is dropped. `# what:` stays the person's
words and is never read for a task, so a job with no `# task:` line ties to no
task, and that task's line time is unknown, not zero. The runner reads the line
as the comment it is. The coordinator's gate script and a worker's own job each
write it.

## Re-gating the same head from a receipt (`gate_receipt.py`, 2026-10-25, t-73910)

The core's gate reuse (`orchestration::gate_reuse`) answers hit only for the same
head, tree and declared inputs gated before under the same live coordinator: a
batch rebuilt with any other member is always a miss
(`a_different_head_with_the_same_tree_misses`). It pays where the same head goes
up again — a batch whose only red was a measurement job, or a job withdrawn and
put back. On 10-25 none of the last 300 build-line jobs used it, and the four
l78 heads (c, f, g, h) were all different, so it would have saved 0 minutes that
day.

A build-line job reaches it only through the window's pinned launcher: called
directly, `gate_receipt.py` answers `miss` ("use the independently pinned
external launcher"). The shape of a job entry (not yet run on the line — every
`<…>` is the coordinator's):

    zerocode gate-bootstrap \
      --launcher <pinned gate_launcher.py> --launcher-sha256 <sha256> \
      --python <python> --python-sha256 <sha256> --stdlib <stdlib> --stdlib-sha256 <sha256> \
      --gate-job '<JobIntent JSON, core gate_reuse::JobIntent>' \
      -- --policy <manifest> --policy-sha256 <sha256> --repo <gate checkout> \
      -- verify --repo <gate checkout> --gate gate-root --task <t-…> --attempt <dispatch|none> \
         --scope deterministic --metadata <the first run's metadata.json> --log <its gate.log> \
         -- just test

`run` in place of `verify` (with `--output <folder>` for the metadata and log)
executes and records the first time. A `measurement` or `nondeterministic` scope
never hits: window measurements and benches always run. A hit still leaves the
four mandatory checks (`native`, `windows`, `flake-judgment`, `publish`) owed.

The policy is not pinned (`gate-policy-pin`), by the coordinator's decision
(m-74459). Pinning would let a deterministic job on a head gated before skip as
a hit, with "reused — original record r" kept in the ledger. Against it: every
record misses after a coordinator generation change
(`a_completed_receipt_misses_after_a_coordinator_generation_change`) or a change
of the pinned policy bytes; without the pinned launcher and manifest every job
misses (fail closed — an unrun check is never called passed); and each job pays
the fingerprint (`timings.fingerprintMs` in the answer). The gain stays unknown
until heads are gated again.

## What status.json says of the lane itself (2026-10-29, t-83513)

The board showed this lane on every project's 빌드 줄 card — another project's
board said 「새 버전 발행」 for ZeroCode — and named its steps from a table of
this lane's step names kept in the window. status.json now says both itself:

- `git_common_dir` — the folder every checkout of the released repository
  shares (`git rev-parse --path-format=absolute --git-common-dir` of
  `RELEASE_REPO`; `RELEASE_GIT_COMMON_DIR` in the table). The window shows the
  lane only on a project whose checkout shares that very folder, told by its
  identity on disk (device and inode, `update_runtime::lane_releases`) — never
  by a path's spelling or the repository's name. Another project's board shows
  its own build line, or says in one sentence that it has none.
- `plan` — the steps the lane runs, in order, each with its name in the
  window's five languages: `[{"name":"gate-zo","words":{"ko":"zo 시험",…}},…]`.
  `PHASE_WORDS` in the table is the one place (`name|ko|en|ja|zh|es` a line;
  `PHASES` is its first column, `PHASE_LANGS` the languages), and
  `lane.sh --plan` prints the list. The board's build card and schedule draw
  it from the lane's build record (below), keeping no table of their own.

## The board's build card reads the build record (2026-11-05)

The task board's build card knows no lane: it draws a project's builds from
the records any build leaves under its repository's shared git folder
(`<git common dir>/zo/builds/<build>/`, `zerocode_core::builds`), in the order
of the project's `.zo/build.toml`. The lane leaves its runs there as any build
does, through `zo build report` as the build `release`:

- `begin` at the lane's start, with its name in each of `PHASE_LANGS`
  (`BUILD_WORDS` in the table, in that order), the sha, its log
  (`out/lane-<sha8>.log`, which the board's schedule opens) and the plan on stdin;
  each `phase_begin` and `phase_end` is a `step --start` and `step --end`
  (with `--skipped` when the phase was skipped aloud); the archive's version
  is the run's `--label`; a recipe gone quiet is `stalled`, and the gate's
  end clears it; the sweep's end is `end --outcome`, green `passed`, red
  `failed`, refused or superseded `cancelled`, with the lane's reason.
- `RELEASE_REPORT_ZO` is the zo it reports through: `RELEASE_ZO_BIN` for a
  real run, none for a dry run unless one is given. A zo that cannot take the
  report (none, or one older than the verb) turns reporting off for the run at
  `begin`; the lane never waits on the board, nor fails for it.
- status.json stays as it was, for `status.sh`; the window reads none of the
  lane's files — its build card and its schedule read the record alone.

## A recipe that writes nothing (2026-10-29, t-83513)

On 10-29 v1.1.104's gate-zo stood 55 minutes in a deadlocked test, and neither
its log nor the lane's got a line. While a gate runs the lane now looks at its
log every `QUIET_POLL_SECS`: the recipe is the log's last `==> verify recipe`
mark, its silence how long the log has not grown, and its usual time the
median of what it took in the newest `QUIET_SAMPLES` lanes that ended green
(their gate logs' `<== verify recipe <name> rc=0 <secs>s` lines).

- Silent `QUIET_FACTOR` times its usual time, and at least `QUIET_FLOOR_SECS`:
  the lane log says `stalled: <gate> <recipe> — <span> without output (usual
  <span>); ended red at <span>`, status.json carries `stalled`
  (`{"gate","recipe","quiet_since_ms","cap_secs"}`), the build record says it
  too (the board's 「멈춘 듯」), and `status.sh` ends its line with
  `stalled=<gate>/<recipe>`. Output that comes back takes the word back
  (`— output again`); the lines the gate writes for a recipe the lane ended
  are not output come back.
- Silent `QUIET_CAP_FACTOR` times its usual time, and at least
  `QUIET_CAP_FLOOR_SECS`: the lane sends the gate `SIGUSR1`. zo's `test`, usual
  955 s over the green lanes of 10-29, is said at 32 min and ended at 48 — the
  deadlock that day stood about 55 min. `verify-every-recipe.sh --stoppable`
  (the lane's gate always runs with it) then ends that recipe's own process
  tree — found by parent id, TERM and then KILL — writes just's own `recipe …
  was terminated` line for it, so the flake judgment reads it as a red recipe
  (`recipe:<name>`, red for real even beside the failures it named: the tests
  after the stop never ran, so no solo pass of those names clears it), and goes
  on to the next recipe. The lane signals only the gate process it started, by
  the pid it holds; no process is found by name.
- A recipe with no green past is said at the floor and never ended: nothing
  says what is long for it.

`tests/test_lane.py` `Quiet` pins the medians, the limits and both roads on the
real gate script (`RELEASE_STUB_GATE_<LANE>_JUSTDIR` drives it over a justfile
of the test's own); `Stoppable` pins the script alone.

## The warm targets

Each gate and build keeps its own cargo target under
`~/.local/share/zerocode/release/target/` (`TARGET_LANES`), so registry crates
are built once and stay warm. Before the gates, `trim_targets` drops two kinds
of dead weight from each: the incremental caches (`CARGO_INCREMENTAL=0` never
reads them), and every build unit of a crate this repository defines
(`workspace_units.py`, which takes the names from the scratch's `Cargo.toml`
files, minus any name `Cargo.lock` gives a registry or git source). The scratch
is a fresh clone, so each run rebuilds those units anyway, and the ones an
earlier version left are never read again: on 2026-10-13 they were 10.4 of
zo-gate's 12.4 GiB and 11.4 of root-gate's 19 GiB. Only a target still over
`TARGET_CAP_GB` after that is cleaned whole, which costs its next gate every
registry crate (245 for v1.1.62's zo gate, about 6 minutes).
`tests/test_workspace_units.py` proves the drop on a real cargo build.

A target copied in from elsewhere is read too (2026-11-10): cargo keys a
registry crate's units by nothing that holds the target's path, and of a copied
build-script run it rewrites only the OUT_DIR in the recorded output, never the
paths the script wrote into files. A worktree's target copied into root-gate
kept tauri's permission lists naming that worktree; the worktree was removed
and v1.1.140's root gate stopped on them. Before the gates,
`workspace_units.py foreign` drops each build-script run that ran in another
target (its `root-output` is not its own `out`), with its fingerprint, and that
build script runs again (`target <lane>: removed N build-script run(s) that ran
in another target` in the lane log). Copy a target out of the lane, never into
it.

## The three phases after the swaps

- `build-win` (t-113717) — only under `RELEASE_PUBLISH=1`, after both swaps and
  never beside build-app (the two share the scratch's staged zo and `ui/dist`).
  The sha's own `tools/release/win-installer.sh` cross-builds zo and the window
  for `x86_64-pc-windows-msvc` into the `win-release` target — cargo-xwin as
  tauri's runner, Homebrew's `makensis` (`brew install makensis`), `7z`
  (`p7zip`) to read the installer back; MSI needs WiX, which runs on Windows
  only — and checks that `ZeroCode_<version>_x64-setup.exe` carries the
  window, every `[[bin]]` helper of the shell crate that needs no feature
  (`zerocode-mirror.exe`, `zerocode-pick.exe`) and `bin/zo`. Both binaries
  must carry the Google sign-in client, as build-app's do. The installer is
  copied to `out/<sha8>/`, and on a disk under `RECLAIM_BELOW_GB` the target
  goes right after (the lane log names its folder and size first). A red build
  leaves the release macOS-only — the step stays red, the green run carries
  `build-win red — …` as its reason (status.json, the end line, the board), and
  installed Windows apps keep their version — unless `WIN_BLOCKS_PUBLISH=1`;
  less than `DISK_FLOOR_GB + WIN_ROOM_GB` free, a sha from before the script,
  or `RELEASE_WINDOWS=0` (a macOS-only publish with no Windows build in front
  of it) skips the phase aloud. None of its tools is in `TOOLS`: a Mac without
  them still publishes macOS. There is no Authenticode signature; the release
  notes and the README say what SmartScreen shows on a first install.
- `bundle-updater` — with a key and U-B's `plugins.updater` present, and only
  under `RELEASE_PUBLISH=1` (an install run skips the phase aloud), gathers
  `ZeroCode_<version>_<arch>.app.tar.gz`, its `.sig`, the `.dmg`, the CHANGELOG
  section (`notes.md`) and `latest.json` under
  `~/.local/share/zerocode/release/out/<sha8>/`. Without a distribution identity
  it ships build-app's app, the one the install phase put in place: one build
  serves both, and the phase is red when the sealed app's cdhash is not the
  installed app's. With an identity it builds `app,dmg` again with
  `createUpdaterArtifacts` on, because Tauri signs and notarizes only inside
  its own build. Without a key, or before U-B's
  section lands, the phase is skipped aloud (`status.json` `phases[].skipped`,
  `status.sh` `skipped=…`) and the lane stays green.
  The app the DMG and the archive carry is sealed before it is gathered: with
  no distribution identity in the env (`APPLE_SIGNING_IDENTITY`) it is
  build-app's app, signed inside-out at build time with
  `tools/signing/sign-app-bundle.sh` and installed as is; the lane packs the
  archive and the DMG from it and signs the archive with the updater key, and
  never signs the app again (a re-sign moves the outer cdhash, so the shipped
  app would not be the installed one); with an identity, Tauri's own seal (and its
  notarization when `APPLE_ID`·`APPLE_PASSWORD`·`APPLE_TEAM_ID` stand beside it)
  is kept. Either way `codesign --verify --deep --strict` must pass or the phase
  is red: Tauri without an identity ships the linker's adhoc signature over
  unsealed resources, which another Mac's Gatekeeper calls "damaged" under
  quarantine (v1.3.78, 2026-09-15).
  When build-win built the installer in this run, the phase signs it the same
  one way (`sign_updater_asset`: `tauri signer sign -f $UPDATER_KEY`, the key by
  its path) and writes its `windows-x86_64` row after `darwin-aarch64` in
  `latest.json` — the installer itself is the update (tauri v2's
  `createUpdaterArtifacts: true` shape, not v1's `.nsis.zip`); the app hands it
  to the updater plugin at the restart, which runs it `/P /UPDATE` and starts
  the new version.
- `publish` — only under `RELEASE_PUBLISH=1`. Creates `v<version>` on
  `RELEASE_GITHUB_REPO` with the assets and the feed (`gh release create`);
  refuses (rc 3, the queue file is not put back) when the tag already exists.
  `RELEASE_CHANNEL=beta` publishes a prerelease and moves the `beta` tag to a
  prerelease that carries the feed, so `…/releases/download/beta/latest.json`
  follows — unless the `beta` release on the repo is not ours (no `latest.json`
  + `ZeroCode_` asset), which is refused and left alone.
  `RELEASE_LEGACY_MANIFEST=1` sends the old zo CLI's `manifest.txt`,
  `SHA256SUMS`, `zo-v<version>-<triple>` for all three targets and
  `legacy/install.sh` (verbatim) along; a missing target refuses the publish
  whole, because the old installer requires all three rows.

`RELEASE_PUBLISH` is not something the launchd plist carries: the first and
every deliberate publish is a direct run in a terminal by the coordinator,
after the person's go —

    RELEASE_PUBLISH=1 tools/release/lane.sh <full sha>
    tools/release/status.sh

  Run it **detached from the terminal session that starts it**. A publish lane
  takes ~50 minutes, and a lane started as a plain background job dies with the
  session that started it (2026-09-10: two v1.3.21 lanes ended `SIGTERM` when
  the coordinator's session restarted; the tag stayed, nothing was published).
  A new process session survives that:

      python3 -c 'import os,subprocess; subprocess.Popen(
          ["tools/release/lane.sh", "<full sha>"],
          env=dict(os.environ, RELEASE_PUBLISH="1"),
          stdout=open(os.path.expanduser("~/.local/share/zerocode/release/logs/lane.log"), "ab"),
          stderr=subprocess.STDOUT, stdin=subprocess.DEVNULL, start_new_session=True)'
      tools/release/status.sh        # poll; the lane reports its phase here

  Never stop a gate by process name (`pkill -f "just verify"`): the lane's own
  gate is a `just verify` too, in its scratch clone, and dies with it.

## Out of scope, with a place kept

- Linux app assets and a Windows MSI or arm64 installer (`platforms` carries
  only what this machine builds: `darwin-aarch64`, and `windows-x86_64` since
  t-113717).
- Developer ID signing and notarisation (`notarize` would sit between
  `bundle-updater` and `publish`).
