//! `zerocode-browser hand`: where helpers that each took one errand put their
//! answers down, and where the agent that sent them out picks them up.
//!
//! An agent CLI can start several helpers in one message, but its own turn
//! goes on without them, and a helper that ends sends it a message that puts
//! the command it waits with into the background. So the sender opens a round
//! (`hand start`), each helper hands in its line and stays (`hand 3
//! --value-stdin`), and `hand wait 6` answers with all the lines once they are
//! in; the helpers leave then, or 90 seconds after they handed in. Six errands
//! took 38.0 and 40.8 s this way where one agent alone took 215.6 and 94.5
//! (2026-12-25).
//!
//! The command answers this by itself, as it does `--help`: a folder of the
//! pane's own under the temporary folder holds one small file a line. Nothing
//! reaches the window, whose bridge ends a request long before a slow errand
//! is done. A line answers only the round it was handed in to: `start` empties
//! the folder, and a round already given out takes no more lines and says so
//! when it is asked again.

/// The word itself. The window never hears it, so it has no row in
/// [`crate::agent_browser::BROWSER_VERBS`].
pub const HAND_VERB: &str = "hand";

/// The part of the POSIX command that answers [`HAND_VERB`], placed where the
/// window's port is known and before anything is sent. The waits end by the
/// clock, under the two minutes an agent's shell tool gives a command: a turn
/// of the loop costs far more under Git Bash than it does here.
pub(crate) const HAND_POSIX: &str = r#"if [ "${1:-}" = hand ]; then
  pane="${ZEROCODE_PANE_KEY:-}"
  case "$pane" in
    '' | *[!A-Za-z0-9._-]*)
      echo "zerocode-browser: hand: this shell names no pane" >&2
      exit 1 ;;
  esac
  desk="${TMPDIR:-/tmp}/zerocode-hand-$port-$pane"
  if ! mkdir -m 700 "$desk" 2>/dev/null && { [ -L "$desk" ] || [ ! -O "$desk" ]; }; then
    echo "zerocode-browser: hand: $desk is not this pane's own" >&2
    exit 1
  fi
  end=$(($(date +%s) + 90))
  case "${2:-}" in
    start)
      rm -f "$desk"/[0-9]* "$desk/.given"
      : > "$desk/.open"
      echo "round open"
      exit 0 ;;
    wait)
      case "${3:-}" in
        [1-9] | [1-9][0-9]) ;;
        *) echo "zerocode-browser: hand wait <how many errands>" >&2; exit 1 ;;
      esac
      if [ ! -e "$desk/.open" ]; then
        echo "zerocode-browser: hand: no round is open - hand start comes before the helpers" >&2
        exit 1
      fi
      if [ -e "$desk/.given" ]; then
        echo "These lines were given before; a new list of errands begins with: zerocode-browser hand start"
      fi
      while in=$(($(ls "$desk" | wc -l))); [ "$in" -lt "$3" ] && [ "$(date +%s)" -lt "$end" ]; do
        sleep 0.2
      done
      ls "$desk" | sort -n | while IFS= read -r n; do
        printf '%s: %s\n' "$n" "$(cat "$desk/$n")"
      done
      if [ "$in" -lt "$3" ]; then
        echo "$in of $3 are in. For the rest, again: zerocode-browser hand wait $3"
      else
        : > "$desk/.given"
      fi
      exit 0 ;;
    [1-9] | [1-9][0-9])
      if [ ! -e "$desk/.open" ] || [ -e "$desk/.given" ]; then
        echo "zerocode-browser: hand: no round is open - give the line as your own last answer" >&2
        exit 1
      fi
      n=$2
      shift 2
      said="$*"
      if [ "$said" = --value-stdin ]; then said=$(cat); fi
      if [ -z "$said" ]; then
        echo "zerocode-browser: hand <errand> --value-stdin: no answer came" >&2
        exit 1
      fi
      printf '%s' "$said" > "$desk/.$n.$$"
      mv "$desk/.$n.$$" "$desk/$n"
      echo "handed in"
      while [ -e "$desk/$n" ] && [ ! -e "$desk/.given" ] && [ "$(date +%s)" -lt "$end" ]; do
        sleep 0.2
      done
      exit 0 ;;
    *)
      echo "zerocode-browser: hand start | hand <errand> --value-stdin | hand wait <how many errands>" >&2
      exit 1 ;;
  esac
fi
"#;

/// The same for a PowerShell host.
pub(crate) const HAND_POWERSHELL: &str = r#"if ($args.Count -gt 0 -and ([string]$args[0]) -ceq 'hand') {
  $pane = $env:ZEROCODE_PANE_KEY
  if (-not $pane -or $pane -cnotmatch '^[A-Za-z0-9._-]+\z') {
    [Console]::Error.WriteLine('zerocode-browser: hand: this shell names no pane')
    exit 1
  }
  $desk = [System.IO.Path]::Combine([System.IO.Path]::GetTempPath(), "zerocode-hand-$port-$pane")
  [void][System.IO.Directory]::CreateDirectory($desk)
  $open = [System.IO.Path]::Combine($desk, '.open')
  $given = [System.IO.Path]::Combine($desk, '.given')
  $lines = { @([System.IO.Directory]::GetFiles($desk) | ForEach-Object { [System.IO.Path]::GetFileName($_) } | Where-Object { $_ -cmatch '^[0-9]+\z' } | Sort-Object { [int]$_ }) }
  $utf8 = New-Object System.Text.UTF8Encoding $false
  $clock = [System.Diagnostics.Stopwatch]::StartNew()
  $what = [string]$args[1]
  $many = [string]$args[2]
  if ($what -ceq 'start') {
    foreach ($n in (& $lines)) { [System.IO.File]::Delete([System.IO.Path]::Combine($desk, $n)) }
    [System.IO.File]::Delete($given)
    [System.IO.File]::WriteAllText($open, '')
    [Console]::Out.WriteLine('round open')
    exit 0
  }
  if ($what -ceq 'wait') {
    if ($many -cnotmatch '^[1-9][0-9]?\z') {
      [Console]::Error.WriteLine('zerocode-browser: hand wait <how many errands>')
      exit 1
    }
    if (-not [System.IO.File]::Exists($open)) {
      [Console]::Error.WriteLine('zerocode-browser: hand: no round is open - hand start comes before the helpers')
      exit 1
    }
    if ([System.IO.File]::Exists($given)) {
      [Console]::Out.WriteLine('These lines were given before; a new list of errands begins with: zerocode-browser hand start')
    }
    while ($true) {
      $in = & $lines
      if (@($in).Count -ge [int]$many -or $clock.Elapsed.TotalSeconds -ge 90) { break }
      Start-Sleep -Milliseconds 200
    }
    foreach ($n in $in) { [Console]::Out.WriteLine($n + ': ' + [System.IO.File]::ReadAllText([System.IO.Path]::Combine($desk, $n), $utf8)) }
    if (@($in).Count -lt [int]$many) {
      [Console]::Out.WriteLine([string]@($in).Count + " of $many are in. For the rest, again: zerocode-browser hand wait $many")
    } else {
      [System.IO.File]::WriteAllText($given, '')
    }
    exit 0
  }
  if ($what -cmatch '^[1-9][0-9]?\z') {
    if (-not [System.IO.File]::Exists($open) -or [System.IO.File]::Exists($given)) {
      [Console]::Error.WriteLine('zerocode-browser: hand: no round is open - give the line as your own last answer')
      exit 1
    }
    $said = [string]::Join(' ', @($args | Select-Object -Skip 2 | ForEach-Object { [string]$_ }))
    if ($said -ceq '--value-stdin') { $said = [Console]::In.ReadToEnd().TrimEnd("`r`n".ToCharArray()) }
    if (-not $said) {
      [Console]::Error.WriteLine('zerocode-browser: hand <errand> --value-stdin: no answer came')
      exit 1
    }
    $line = [System.IO.Path]::Combine($desk, $what)
    $draft = [System.IO.Path]::Combine($desk, ".$what.$PID")
    [System.IO.File]::WriteAllText($draft, $said, $utf8)
    [System.IO.File]::Delete($line)
    [System.IO.File]::Move($draft, $line)
    [Console]::Out.WriteLine('handed in')
    while ([System.IO.File]::Exists($line) -and -not [System.IO.File]::Exists($given) -and $clock.Elapsed.TotalSeconds -lt 90) { Start-Sleep -Milliseconds 200 }
    exit 0
  }
  [Console]::Error.WriteLine('zerocode-browser: hand start | hand <errand> --value-stdin | hand wait <how many errands>')
  exit 1
}
"#;

#[cfg(test)]
mod tests {
    use std::io::Write as _;
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command, Stdio};
    use std::time::Duration;

    /// One host's command as the window writes it, with a temporary folder of
    /// its own.
    struct Host {
        runner: Vec<String>,
        script: PathBuf,
        dir: tempfile::TempDir,
    }

    impl Host {
        fn spawn(&self, pane: &str, words: &[&str], stdin: Option<&str>) -> Child {
            let mut child = Command::new(&self.runner[0])
                .args(&self.runner[1..])
                .arg(&self.script)
                .args(words)
                .env("TEST_PORT", "4711")
                .env("TEST_BROWSER", "fixture")
                .env("TEST_HOOK", "fixture")
                .env("TMPDIR", self.dir.path())
                .env("TEMP", self.dir.path())
                .env("TMP", self.dir.path())
                .env(crate::hook::PANE_KEY_ENV, pane)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            let mut pipe = child.stdin.take().unwrap();
            // A refusal may be out before the line is written.
            let _ = pipe.write_all(stdin.unwrap_or_default().as_bytes());
            child
        }

        fn says(&self, words: &[&str]) -> (bool, String, String) {
            said(self.spawn("term-7", words, None))
        }
    }

    fn said(child: Child) -> (bool, String, String) {
        let out = child.wait_with_output().unwrap();
        let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).replace("\r\n", "\n");
        (out.status.success(), text(&out.stdout), text(&out.stderr))
    }

    /// The shells of this machine that a pane's command runs in: `sh`, and a
    /// PowerShell where there is one.
    fn hosts() -> Vec<Host> {
        let host = |runner: &[&str], name: &str, script: String| {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join(name);
            std::fs::write(&path, script).unwrap();
            Host {
                runner: runner.iter().map(|word| (*word).to_string()).collect(),
                script: path,
                dir,
            }
        };
        let mut hosts = Vec::new();
        if cfg!(unix) {
            hosts.push(host(
                &["sh"],
                "zerocode-browser",
                crate::agent_browser::shim_script("TEST_PORT", "TEST_BROWSER", "TEST_HOOK"),
            ));
        }
        let names: &[&str] = if cfg!(windows) {
            &["powershell.exe", "pwsh.exe"]
        } else {
            &["pwsh"]
        };
        let quiet = ["-NoProfile", "-NonInteractive"];
        let found = names.iter().find(|name| {
            Command::new(name)
                .args(quiet)
                .args(["-Command", "exit 0"])
                .output()
                .is_ok_and(|out| out.status.success())
        });
        match found {
            // Windows PowerShell reads a script with no byte-order mark in
            // the ANSI code page, so the window writes one.
            Some(name) => hosts.push(host(
                &[
                    name,
                    quiet[0],
                    quiet[1],
                    "-ExecutionPolicy",
                    "Bypass",
                    "-File",
                ],
                "zerocode-browser.ps1",
                format!(
                    "\u{feff}{}",
                    crate::agent_browser::shim_script_powershell(
                        "TEST_PORT",
                        "TEST_BROWSER",
                        "TEST_HOOK"
                    )
                ),
            )),
            None => eprintln!("skipping: no PowerShell on this machine"),
        }
        hosts
    }

    fn until(what: &str, true_now: impl Fn() -> bool) {
        for _ in 0..300 {
            if true_now() {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("{what}");
    }

    fn desk(root: &Path) -> PathBuf {
        root.join("zerocode-hand-4711-term-7")
    }

    /// A round from its start to its lines: in the errands' order, whole
    /// (a price keeps its `$`), to two waits at once, and the helpers stay
    /// until then.
    #[test]
    fn a_round_gives_every_line_once_all_are_in_and_keeps_its_helpers_till_then() {
        for host in hosts() {
            let line = "$19.99 \u{2014} it's `3` \"\u{ac12}\"";
            let (ok, out, err) = host.says(&["hand", "start"]);
            assert!(ok, "{out}{err}");
            let mut tenth = host.spawn(
                "term-7",
                &["hand", "10", "--value-stdin"],
                Some(&format!("{line}\n")),
            );
            let mut first = host.spawn("term-7", &["hand", "1", "one", "word"], None);
            let there = desk(host.dir.path());
            until("two lines are in", || {
                there.join("10").exists() && there.join("1").exists()
            });
            let mut wait = host.spawn("term-7", &["hand", "wait", "3"], None);
            let beside = host.spawn("term-7", &["hand", "wait", "3"], None);
            std::thread::sleep(Duration::from_millis(900));
            for held in [&mut tenth, &mut first, &mut wait] {
                assert!(held.try_wait().unwrap().is_none(), "one line is missing");
            }
            let second = host.spawn("term-7", &["hand", "2", "--value-stdin"], Some("two"));
            let lines = format!("1: one word\n2: two\n10: {line}\n");
            assert_eq!(said(wait), (true, lines.clone(), String::new()));
            let (ok, out, _) = said(beside);
            assert!(ok && out.ends_with(&lines), "{out}");
            for helper in [first, second, tenth] {
                assert_eq!(said(helper), (true, "handed in\n".into(), String::new()));
            }
            // Asked again, the same lines, and that they are not new ones.
            let (ok, out, _) = host.says(&["hand", "wait", "3"]);
            assert!(ok && out.ends_with(&lines), "{out}");
            assert!(out.starts_with("These lines were given before"), "{out}");
        }
    }

    /// An answer of an earlier list never stands under a number of the next.
    #[test]
    fn a_line_answers_only_the_round_it_was_handed_in_to() {
        for host in hosts() {
            for words in [&["hand", "wait", "1"][..], &["hand", "1", "early"]] {
                let (ok, out, err) = host.says(words);
                assert!(!ok && out.is_empty(), "{out}");
                assert!(err.contains("no round is open"), "{err}");
            }
            host.says(&["hand", "start"]);
            let old = host.spawn("term-7", &["hand", "1", "old"], None);
            assert_eq!(host.says(&["hand", "wait", "1"]).1, "1: old\n");
            assert!(said(old).0);
            let (ok, _, err) = host.says(&["hand", "2", "late"]);
            assert!(!ok && err.contains("your own last answer"), "{err}");
            host.says(&["hand", "start"]);
            let mut wait = host.spawn("term-7", &["hand", "wait", "1"], None);
            std::thread::sleep(Duration::from_millis(900));
            assert!(
                wait.try_wait().unwrap().is_none(),
                "an old line answered a new round"
            );
            let new = host.spawn("term-7", &["hand", "1", "new"], None);
            assert_eq!(said(wait).1, "1: new\n");
            assert!(said(new).0);
        }
    }

    /// The folder is one pane's: a shell that names none, or names a path,
    /// opens no round, and a link standing in its place is left alone.
    #[test]
    fn a_round_belongs_to_one_pane_and_an_errand_is_a_small_number() {
        for host in hosts() {
            for pane in ["", "../elsewhere"] {
                let (ok, _, err) = said(host.spawn(pane, &["hand", "start"], None));
                assert!(!ok && err.contains("names no pane"), "{err}");
            }
            host.says(&["hand", "start"]);
            for words in [
                &["hand"][..],
                &["hand", "0", "x"],
                &["hand", "../3", "x"],
                &["hand", "3"],
                &["hand", "3", "--value-stdin"],
                &["hand", "wait"],
                &["hand", "wait", "all"],
            ] {
                let (ok, out, err) = host.says(words);
                assert!(!ok && out.is_empty(), "{words:?}: {out}");
                assert!(
                    err.starts_with("zerocode-browser: hand"),
                    "{words:?}: {err}"
                );
            }
            #[cfg(unix)]
            if host.runner[0] == "sh" {
                use std::os::unix::fs::PermissionsExt as _;
                let mode = std::fs::metadata(desk(host.dir.path()))
                    .unwrap()
                    .permissions();
                assert_eq!(mode.mode() & 0o777, 0o700);
                let link = host.dir.path().join("zerocode-hand-4711-term-8");
                std::os::unix::fs::symlink(host.dir.path(), link).unwrap();
                let (ok, _, err) = said(host.spawn("term-8", &["hand", "start"], None));
                assert!(!ok && err.contains("is not this pane's own"), "{err}");
            }
        }
    }
}
