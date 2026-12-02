//! 오래 사는 자식을 띄우는 문 (t-136780): [`SealedCommand`].

/// 오래 사는 자식의 표준 입출력 하나 ([`SealedCommand`]). 정하지 않은 것은
/// `Command::spawn` 의 기본처럼 [`Io::Inherit`] 다.
#[derive(Debug)]
pub(crate) enum Io {
    Inherit,
    Null,
    Piped,
    /// 열어 둔 파일 — `Stdio::from(File)` 과 같다. 빌드 버튼과 land check 는
    /// 자식의 말을 파일에 받는다 (t-141880).
    File(std::fs::File),
}

#[cfg(not(target_os = "macos"))]
impl Io {
    /// 파일은 복제해 넘긴다: 같은 문으로 두 번 띄워도 같은 파일이다.
    fn std(&self) -> std::io::Result<std::process::Stdio> {
        Ok(match self {
            Self::Inherit => std::process::Stdio::inherit(),
            Self::Null => std::process::Stdio::null(),
            Self::Piped => std::process::Stdio::piped(),
            Self::File(file) => std::process::Stdio::from(file.try_clone()?),
        })
    }
}

/// 오래 사는 자식을 띄우는 문 (t-136780).
///
/// macOS 의 std 는 파이프를 `pipe()` 로 만든 뒤에야 close-on-exec 를 걸고
/// (`ioctl(FIOCLEX)`), 자식을 `POSIX_SPAWN_CLOEXEC_DEFAULT` 없이
/// `posix_spawnp` 로 띄운다. 그 사이에 다른 스레드가 띄운 자식은 그 파이프의
/// 끝을 쥐고, 그 파이프를 읽는 쪽은 자식이 사는 내내 끝을 받지 못한다. 몇 시간
/// 사는 자식(와이어 세션 · 폰 러너 · `caffeinate` …)이면 그 기다림도 몇 시간이다.
///
/// 그래서 macOS 에서 이 문은 PTY 판과 같은 길(`zerocode_pty::FileActions` ·
/// `Attributes`)로 띄운다. `POSIX_SPAWN_CLOEXEC_DEFAULT` 가 세 표준 입출력 말고
/// 모든 descriptor 를 닫으므로, 어느 크레이트가 언제 만든 fd 도 물려받지 않는다.
/// 프로그램 · 인자 · 환경 · 작업 폴더는 넘겨받은 `Command`([`super::quiet_command`] 가
/// 만든 것)에서 읽고, std 가 읽게 해 주지 않는 셋 — 표준 입출력, 프로세스
/// 묶음, `env_clear` — 은 이 문에 적는다. 그 `Command` 에 걸어 둔 표준 입출력 ·
/// `process_group` 은 읽히지 않고, `env_clear` 는 [`Self::env_cleared`] 로 따로
/// 말해야 한다. 신호는 std 와 같다: `SIGPIPE` 만 기본 동작으로 돌리고, 마스크는
/// 물려받는다.
///
/// Windows · Linux 에서는 같은 `Command` 에 이 문의 표준 입출력과 묶음을 얹어
/// std 로 띄운다 — 지금까지와 같은 띄우기이고, 자식도 std 의 `Child` 다. Linux
/// 의 std 는 파이프를 `pipe2(O_CLOEXEC)` 로 한 번에 만들고, Windows 의 std 는
/// 띄우기를 잠금(`CREATE_PROCESS_LOCK`) 안에서 한다.
pub(crate) struct SealedCommand {
    command: std::process::Command,
    streams: [Io; 3],
    own_tree: bool,
    // Read on macOS only: std reads the Command's own `env_clear` elsewhere.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    env_cleared: bool,
}

impl From<std::process::Command> for SealedCommand {
    fn from(command: std::process::Command) -> Self {
        Self {
            command,
            streams: [Io::Inherit, Io::Inherit, Io::Inherit],
            own_tree: false,
            env_cleared: false,
        }
    }
}

impl SealedCommand {
    pub(crate) fn stdin(&mut self, io: Io) -> &mut Self {
        self.streams[0] = io;
        self
    }

    pub(crate) fn stdout(&mut self, io: Io) -> &mut Self {
        self.streams[1] = io;
        self
    }

    pub(crate) fn stderr(&mut self, io: Io) -> &mut Self {
        self.streams[2] = io;
        self
    }

    /// 자식이 제 프로세스 묶음의 머리가 된다
    /// (`zerocode_core::process_tree::lead_own_tree` 와 같은 일).
    pub(crate) fn lead_own_tree(&mut self) -> &mut Self {
        self.own_tree = true;
        self
    }

    /// 넘겨받은 `Command` 가 `env_clear` 를 불렀다([`super::quiet_command_in_env`]):
    /// 자식의 환경은 그 `Command` 에 적힌 변수뿐이다. Windows · Linux 의 std 는
    /// 그것을 `Command` 에서 바로 읽는다.
    // Its one caller, the Codex sidecar, is unix only.
    #[cfg_attr(windows, allow(dead_code))]
    pub(crate) fn env_cleared(&mut self) -> &mut Self {
        self.env_cleared = true;
        self
    }

    #[cfg(not(target_os = "macos"))]
    pub(crate) fn spawn(&mut self) -> std::io::Result<SealedChild> {
        let [stdin, stdout, stderr] = &self.streams;
        self.command
            .stdin(stdin.std()?)
            .stdout(stdout.std()?)
            .stderr(stderr.std()?);
        if self.own_tree {
            zerocode_core::process_tree::lead_own_tree(&mut self.command);
        }
        self.command.spawn()
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn spawn(&mut self) -> std::io::Result<SealedChild> {
        mac::spawn(
            &self.command,
            &self.streams,
            self.own_tree,
            self.env_cleared,
        )
    }
}

/// [`SealedCommand`] 가 띄운 자식. Windows · Linux 에서는 std 의 `Child` 다.
#[cfg(not(target_os = "macos"))]
pub(crate) type SealedChild = std::process::Child;
#[cfg(target_os = "macos")]
pub(crate) use mac::SealedChild;

/// std 의 `Child` 와 [`SealedChild`] 를 함께 끝내는 손잡이 (t-141880). 짧은
/// 자식은 std 로, 오래 사는 자식은 문으로 띄우면서 끝내는 길 하나를 같이 쓰는
/// 두 곳 — 에뮬레이터의 시간 제한 실행과 CLI 로그인의 내리기 — 이 쓴다.
pub(crate) trait Ends {
    // Read by the CLI login's take-down on Windows only.
    #[cfg_attr(not(windows), allow(dead_code))]
    fn id(&self) -> u32;
    fn kill(&mut self) -> std::io::Result<()>;
    fn wait(&mut self) -> std::io::Result<std::process::ExitStatus>;
    fn try_wait(&mut self) -> std::io::Result<Option<std::process::ExitStatus>>;
}

impl Ends for std::process::Child {
    fn id(&self) -> u32 {
        std::process::Child::id(self)
    }

    fn kill(&mut self) -> std::io::Result<()> {
        std::process::Child::kill(self)
    }

    fn wait(&mut self) -> std::io::Result<std::process::ExitStatus> {
        std::process::Child::wait(self)
    }

    fn try_wait(&mut self) -> std::io::Result<Option<std::process::ExitStatus>> {
        std::process::Child::try_wait(self)
    }
}

#[cfg(target_os = "macos")]
impl Ends for SealedChild {
    fn id(&self) -> u32 {
        SealedChild::id(self)
    }

    fn kill(&mut self) -> std::io::Result<()> {
        SealedChild::kill(self)
    }

    fn wait(&mut self) -> std::io::Result<std::process::ExitStatus> {
        SealedChild::wait(self)
    }

    fn try_wait(&mut self) -> std::io::Result<Option<std::process::ExitStatus>> {
        SealedChild::try_wait(self)
    }
}

/// [`SealedChild`] 의 `stdin`.
#[cfg(not(target_os = "macos"))]
pub(crate) type SealedStdin = std::process::ChildStdin;
#[cfg(target_os = "macos")]
pub(crate) type SealedStdin = std::io::PipeWriter;

#[cfg(target_os = "macos")]
mod mac {
    use std::collections::BTreeMap;
    use std::ffi::{CString, OsStr, OsString, c_char};
    use std::io;
    use std::os::fd::{AsRawFd as _, OwnedFd};
    use std::os::unix::ffi::{OsStrExt as _, OsStringExt as _};
    use std::process::ExitStatus;

    use zerocode_pty::{Attributes, FileActions};

    use super::Io;

    /// std 의 `Child` 가 이 창에서 쓰이는 만큼: 세 파이프, pid, 끝내기, 기다리기.
    pub(crate) struct SealedChild {
        pub(crate) stdin: Option<io::PipeWriter>,
        pub(crate) stdout: Option<io::PipeReader>,
        pub(crate) stderr: Option<io::PipeReader>,
        pid: libc::pid_t,
        status: Option<ExitStatus>,
    }

    impl SealedChild {
        pub(crate) fn id(&self) -> u32 {
            self.pid.cast_unsigned()
        }

        /// `SIGKILL`. 이미 거둔 자식에게는 보내지 않는다 — 그 pid 는 이제 남의
        /// 것일 수 있다 — std 와 같다.
        pub(crate) fn kill(&mut self) -> io::Result<()> {
            if self.status.is_some() {
                return Ok(());
            }
            // SAFETY: `kill` reads a pid and a signal; the pid is this child's,
            // not yet collected.
            if unsafe { libc::kill(self.pid, libc::SIGKILL) } == 0 {
                Ok(())
            } else {
                Err(io::Error::last_os_error())
            }
        }

        /// std 처럼 stdin 을 먼저 닫고 끝날 때까지 기다린다.
        pub(crate) fn wait(&mut self) -> io::Result<ExitStatus> {
            drop(self.stdin.take());
            self.reap(0)?
                .ok_or_else(|| io::Error::other("waitpid answered without a status"))
        }

        pub(crate) fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
            self.reap(libc::WNOHANG)
        }

        fn reap(&mut self, options: libc::c_int) -> io::Result<Option<ExitStatus>> {
            if self.status.is_none() {
                self.status = zerocode_pty::wait_for(self.pid, options)?;
            }
            Ok(self.status)
        }
    }

    pub(super) fn spawn(
        command: &std::process::Command,
        streams: &[Io; 3],
        own_tree: bool,
        env_cleared: bool,
    ) -> io::Result<SealedChild> {
        let program = command.get_program();
        refuse_what_std_would_not_spawn_so(command, env_cleared)?;
        let mut actions = FileActions::new()?;
        // The child's ends close here once it has started; ours are kept.
        let mut theirs = Vec::new();
        let mut stream = |fd: libc::c_int, io: &Io| -> io::Result<Option<OwnedFd>> {
            match io {
                Io::Inherit => actions.inherit(fd).map(|()| None),
                Io::Null => {
                    let flags = if fd == 0 {
                        libc::O_RDONLY
                    } else {
                        libc::O_WRONLY
                    };
                    actions.open(fd, c"/dev/null", flags).map(|()| None)
                }
                Io::Piped => {
                    let (reader, writer) = io::pipe()?;
                    let (ours, child_end) = if fd == 0 {
                        (OwnedFd::from(writer), OwnedFd::from(reader))
                    } else {
                        (OwnedFd::from(reader), OwnedFd::from(writer))
                    };
                    actions.dup2(child_end.as_raw_fd(), fd)?;
                    theirs.push(child_end);
                    Ok(Some(ours))
                }
                Io::File(file) => actions.dup2(file.as_raw_fd(), fd).map(|()| None),
            }
        };
        let [stdin, stdout, stderr] = streams;
        let stdin = stream(0, stdin)?;
        let stdout = stream(1, stdout)?;
        let stderr = stream(2, stderr)?;
        if let Some(dir) = command.get_current_dir() {
            actions.chdir(&c_string(dir.as_os_str())?)?;
        }
        let mut attributes = Attributes::new()?;
        attributes.set_default_signals(&[libc::SIGPIPE])?;
        let mut flags = libc::POSIX_SPAWN_CLOEXEC_DEFAULT | libc::POSIX_SPAWN_SETSIGDEF;
        if own_tree {
            attributes.set_group(0)?;
            flags |= libc::POSIX_SPAWN_SETPGROUP;
        }
        attributes.set_flags(flags)?;

        let path = c_string(program)?;
        let argv = std::iter::once(program)
            .chain(command.get_args())
            .map(c_string)
            .collect::<io::Result<Vec<_>>>()?;
        let envp = environment(command, env_cleared)
            .into_iter()
            .map(|(name, value)| {
                let mut pair = name.into_vec();
                pair.push(b'=');
                pair.extend_from_slice(value.as_bytes());
                c_string(OsStr::from_bytes(&pair))
            })
            .collect::<io::Result<Vec<_>>>()?;
        let argv_ptrs = pointers(&argv);
        let envp_ptrs = pointers(&envp);
        let mut pid: libc::pid_t = 0;
        // SAFETY: the path, the argument and environment arrays and their
        // strings, the actions and the attributes all live until the call
        // returns; both arrays end with a null pointer.
        let started = unsafe {
            libc::posix_spawnp(
                &raw mut pid,
                path.as_ptr(),
                actions.as_ptr(),
                attributes.as_ptr(),
                argv_ptrs.as_ptr(),
                envp_ptrs.as_ptr(),
            )
        };
        drop(theirs);
        if started != 0 {
            return Err(io::Error::from_raw_os_error(started));
        }
        Ok(SealedChild {
            stdin: stdin.map(io::PipeWriter::from),
            stdout: stdout.map(io::PipeReader::from),
            stderr: stderr.map(io::PipeReader::from),
            pid,
            status: None,
        })
    }

    /// Two shapes std starts by `fork`, never by `posix_spawn`, and so neither
    /// does this door: a relative path (`../x`) with a working directory, which
    /// macOS starts and still answers `ENOENT` for, and a bare name given a
    /// `PATH` of its own (or none, after `env_clear`), which `execvp` looks up
    /// on that `PATH` and `posix_spawnp` on the window's.
    /// [`crate::proc::quiet_command_on_path`] already names such a program by its
    /// full path.
    fn refuse_what_std_would_not_spawn_so(
        command: &std::process::Command,
        env_cleared: bool,
    ) -> io::Result<()> {
        let program = command.get_program().as_bytes();
        let relative = program.contains(&b'/') && !program.starts_with(b"/");
        let named_on_its_path = !program.contains(&b'/')
            && (env_cleared
                || command
                    .get_envs()
                    .any(|(name, _)| name == OsStr::new("PATH")));
        if (relative && command.get_current_dir().is_some()) || named_on_its_path {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "a sealed child is named by an absolute path or by a name on the window's PATH",
            ));
        }
        Ok(())
    }

    /// The child's environment as std builds it for a command that changed
    /// some: the window's — or none, after `env_clear` — with the command's
    /// sets and removals over it.
    fn environment(command: &std::process::Command, cleared: bool) -> BTreeMap<OsString, OsString> {
        let mut env: BTreeMap<OsString, OsString> = if cleared {
            BTreeMap::new()
        } else {
            std::env::vars_os().collect()
        };
        for (name, value) in command.get_envs() {
            match value {
                Some(value) => env.insert(name.to_os_string(), value.to_os_string()),
                None => env.remove(name),
            };
        }
        env
    }

    fn c_string(text: &OsStr) -> io::Result<CString> {
        CString::new(text.as_bytes()).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "nul byte found in provided data",
            )
        })
    }

    fn pointers(strings: &[CString]) -> Vec<*mut c_char> {
        strings
            .iter()
            .map(|text| text.as_ptr().cast_mut())
            .chain(std::iter::once(std::ptr::null_mut()))
            .collect()
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::io::{Read as _, Write as _};
    use std::process::Stdio;

    use super::{Io, SealedCommand};

    /// What one start gave back: the child's stdout, its exit code, and
    /// whether it led a process group of its own.
    type Ran = (Vec<u8>, Option<i32>, bool);

    fn leads_its_own_group(pid: u32) -> bool {
        let pid = libc::pid_t::try_from(pid).expect("a pid");
        // SAFETY: `getpgid` reads a pid; the child is running and not yet
        // collected, so the pid is still its.
        unsafe { libc::getpgid(pid) == pid }
    }

    fn by_std(mut command: std::process::Command, input: &[u8], own_tree: bool) -> Ran {
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        if own_tree {
            zerocode_core::process_tree::lead_own_tree(&mut command);
        }
        let mut child = command.spawn().expect("std starts it");
        let leads = leads_its_own_group(child.id());
        child
            .stdin
            .take()
            .expect("a stdin")
            .write_all(input)
            .expect("the child reads its stdin");
        let mut said = Vec::new();
        child
            .stdout
            .take()
            .expect("a stdout")
            .read_to_end(&mut said)
            .expect("the child's stdout reads to its end");
        (said, child.wait().expect("std collects it").code(), leads)
    }

    fn by_door(command: std::process::Command, input: &[u8], own_tree: bool, cleared: bool) -> Ran {
        let mut door = SealedCommand::from(command);
        door.stdin(Io::Piped).stdout(Io::Piped).stderr(Io::Null);
        if own_tree {
            door.lead_own_tree();
        }
        if cleared {
            door.env_cleared();
        }
        let mut child = door.spawn().expect("the door starts it");
        let leads = leads_its_own_group(child.id());
        child
            .stdin
            .take()
            .expect("a stdin")
            .write_all(input)
            .expect("the child reads its stdin");
        let mut said = Vec::new();
        child
            .stdout
            .take()
            .expect("a stdout")
            .read_to_end(&mut said)
            .expect("the child's stdout reads to its end");
        (
            said,
            child.wait().expect("the door collects it").code(),
            leads,
        )
    }

    /// The door starts what std starts from the same `Command` (t-136780): the
    /// same arguments, a variable set and one removed, the same folder, the
    /// same stdin read to its end, the same exit code, and a group of its own
    /// exactly when asked for one.
    #[test]
    fn the_door_starts_what_std_starts() {
        let folder = tempfile::tempdir().expect("a folder for the child");
        let report = r#"printf '%s|%s|%s|%s|%s\n' "$0" "$1" "${SEALED_SET-unset}" "${HOME-unset}" "$(pwd -P)"; cat; exit 7"#;
        let command = || {
            let mut command = super::super::quiet_command("/bin/sh");
            command
                .args(["-c", report, "zero", "one"])
                .env("SEALED_SET", "set")
                .env_remove("HOME")
                .current_dir(folder.path());
            command
        };
        for own_tree in [false, true] {
            let std_ran = by_std(command(), b"from stdin\n", own_tree);
            let door_ran = by_door(command(), b"from stdin\n", own_tree, false);
            let said = String::from_utf8_lossy(&std_ran.0).into_owned();
            let saw = format!(
                "zero|one|set|unset|{}\nfrom stdin\n",
                folder.path().canonicalize().expect("the folder").display()
            );
            assert_eq!(
                said, saw,
                "the child std started did not see what it was given"
            );
            assert_eq!(std_ran.1, Some(7));
            assert_eq!(std_ran.2, own_tree);
            assert_eq!(
                door_ran,
                std_ran,
                "the door started something else than std (own tree: {own_tree}): {:?}",
                String::from_utf8_lossy(&door_ran.0)
            );
        }
    }

    /// A file on stdout and stderr both, as the build button and land check
    /// give it (t-141880): the child sees a plain file on 1 and 2 — not a
    /// pipe, so it buffers its words as it did under std — and what it says
    /// lands in the order it said it, through the door as through std.
    #[test]
    fn a_file_takes_what_std_would_have_written_to_it() {
        use std::io::{Seek as _, SeekFrom};

        let script = r#"echo out; echo err >&2; [ -f /dev/fd/1 ] && echo "1 is a file"; [ -f /dev/fd/2 ] && echo "2 is a file" >&2; exit 3"#;
        let ran = |through_door: bool| {
            let mut log = tempfile::tempfile().expect("a log");
            let end = || log.try_clone().expect("the log again");
            let mut command = super::super::quiet_command("/bin/sh");
            command.args(["-c", script]);
            let status = if through_door {
                let mut door = SealedCommand::from(command);
                door.stdin(Io::Null)
                    .stdout(Io::File(end()))
                    .stderr(Io::File(end()));
                door.spawn().expect("the door starts it").wait()
            } else {
                command.stdin(Stdio::null()).stdout(end()).stderr(end());
                command.spawn().expect("std starts it").wait()
            }
            .expect("the child is collected");
            let mut said = String::new();
            log.seek(SeekFrom::Start(0))
                .and_then(|_| log.read_to_string(&mut said))
                .expect("the log reads back");
            (said, status.code())
        };
        let std_ran = ran(false);
        assert_eq!(
            std_ran,
            ("out\nerr\n1 is a file\n2 is a file\n".to_owned(), Some(3)),
            "the child std started did not write what it was told"
        );
        assert_eq!(ran(true), std_ran, "the door's child wrote something else");
    }

    /// After `env_clear` the child's environment is the `Command`'s variables
    /// alone, through the door as through std.
    #[test]
    fn a_cleared_environment_stays_cleared_through_the_door() {
        let command = || {
            let mut command =
                super::super::quiet_command_in_env("/bin/sh", &[("SEALED_ONLY", "only")]);
            command.args(["-c", "/usr/bin/env"]);
            command
        };
        let lines = |ran: Ran| {
            let mut lines: Vec<String> = String::from_utf8_lossy(&ran.0)
                .lines()
                .map(str::to_string)
                .collect();
            lines.sort();
            lines
        };
        let std_env = lines(by_std(command(), b"", false));
        let door_env = lines(by_door(command(), b"", false, true));
        assert!(
            std_env.iter().any(|line| line == "SEALED_ONLY=only"),
            "std's child lost the one variable it was given: {std_env:?}"
        );
        assert_eq!(door_env, std_env);
    }
}
