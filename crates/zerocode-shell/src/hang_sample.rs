//! The main thread's stack at a hang, read from inside this process on the
//! existing watchdog lane.
//!
//! The thread is stopped for a few microseconds while its frame pointers are
//! followed, as Chromium's profiler and KSCrash do it. A tool outside the
//! process takes seconds to start and runs one more, so a hang of 2–4 s had
//! ended before it read anything.

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
pub(crate) use native::{note_main_thread, sample_main_thread};

/// The crumb kind the watchdog writes for every frame of the sample. The crash
/// task carries those frames as its `frames:` already, so it leaves them out of
/// its `crumbs:` (`crash::task_body`): the last crumbs are the story before and
/// during the hang, and 64 sample lines written after it must not push that
/// story out of them.
pub(crate) const SAMPLE_CRUMB: &str = "main_sample_after_detection";

#[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
pub(crate) fn note_main_thread() {}

#[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
pub(crate) fn sample_main_thread(
    _answered: impl Fn() -> bool,
) -> Result<Vec<String>, &'static str> {
    Err("sample_unsupported")
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
mod native {
    use std::collections::HashMap;
    use std::ffi::{CStr, c_char, c_int, c_void};
    use std::sync::OnceLock;
    use std::time::Duration;

    use crate::crash::Limits;

    // The three calls `libc` does not declare.
    unsafe extern "C" {
        fn thread_suspend(thread: libc::mach_port_t) -> c_int;
        fn thread_resume(thread: libc::mach_port_t) -> c_int;
        fn thread_get_state(
            thread: libc::mach_port_t,
            flavor: c_int,
            state: *mut u64,
            words: *mut u32,
        ) -> c_int;
    }

    /// The flavor of an arm64 thread's registers, and their length in 32-bit
    /// words: x0–x28, fp, lr, sp and pc, then two 32-bit ones.
    const ARM_THREAD_STATE64: c_int = 6;
    const STATE_WORDS: u32 = 68;
    /// The bits of an address. A system library signs the pointers it saves in
    /// the bits above them.
    const ADDRESS_BITS: u64 = 0x7fff_ffff_ffff;

    /// A thread as it is looked at: its Mach port and the top of its stack.
    #[derive(Clone, Copy)]
    struct Thread {
        port: libc::mach_port_t,
        top: usize,
    }

    impl Thread {
        fn current() -> Self {
            // SAFETY: all three only read the calling thread's own handle.
            unsafe {
                let own = libc::pthread_self();
                Self {
                    port: libc::pthread_mach_thread_np(own),
                    top: libc::pthread_get_stackaddr_np(own) as usize,
                }
            }
        }
    }

    static MAIN: OnceLock<Thread> = OnceLock::new();

    /// Said by the main thread about itself, once, at boot.
    pub(crate) fn note_main_thread() {
        let _ = MAIN.set(Thread::current());
    }

    /// Stops `thread`, writes where it stands into `pcs` — the instruction it
    /// is at, then the addresses it will return to, innermost first — and lets
    /// it go. The answer is how many were written: none when it could not be
    /// stopped or read.
    ///
    /// NOTHING between the stop and the release may take a lock: no
    /// allocation, no formatting, no record, no name lookup, nothing that can
    /// panic. The thread may be stopped holding the allocator's lock, and a
    /// watch that then asks for memory waits for a thread that waits to be
    /// resumed — a hang that would have passed becomes an app that never
    /// answers again.
    fn look(thread: Thread, pcs: &mut [usize; Limits::SAMPLE_DEPTH]) -> usize {
        let mut state = [0_u64; STATE_WORDS as usize / 2];
        let mut words = STATE_WORDS;
        let mut found = 0;
        // SAFETY: the port names a thread of this process.
        if unsafe { thread_suspend(thread.port) } != 0 {
            return 0;
        }
        // SAFETY: `state` holds the `words` the kernel is told it may write.
        let read = unsafe {
            thread_get_state(
                thread.port,
                ARM_THREAD_STATE64,
                state.as_mut_ptr(),
                &mut words,
            )
        };
        if read == 0 {
            let address = |word: u64| (word & ADDRESS_BITS) as usize;
            let [fp, lr, sp, pc] = [state[29], state[30], state[31], state[32]].map(address);
            let (mut next, mut above) = (fp, sp);
            // The frame pointers, innermost first. Each names two words, the
            // caller's frame pointer and the address to return to, and is read
            // only when both lie in the live stack, aligned, above the last.
            let mut returns = std::iter::from_fn(|| {
                let frame = next;
                if frame < above
                    || frame.saturating_add(16) > thread.top
                    || !frame.is_multiple_of(8)
                {
                    return None;
                }
                // SAFETY: both words lie between the stopped thread's stack
                // pointer and the top of its stack.
                let [caller, back] = unsafe { *(frame as *const [u64; 2]) };
                (next, above) = (address(caller), frame.saturating_add(1));
                Some(address(back))
            })
            .peekable();
            // `lr` names the caller of a function that made no frame of its
            // own. Where the first frame says the same, it is said once.
            let link = (returns.peek() != Some(&lr)).then_some(lr);
            let stack = [Some(pc), link].into_iter().flatten().chain(returns);
            for (slot, at) in pcs.iter_mut().zip(stack) {
                *slot = at;
                found += 1;
            }
        }
        // SAFETY: releases the stop made above, whatever was read.
        unsafe { thread_resume(thread.port) };
        found
    }

    /// [`Limits::SAMPLE_LOOKS`] looks, [`Limits::SAMPLE_INTERVAL_MS`] apart.
    /// The first one the thread had answered by ends them and is dropped: it
    /// may show what the thread did after the hang.
    fn looks_at(thread: Thread, answered: impl Fn() -> bool) -> Vec<Vec<usize>> {
        let mut pcs = [0; Limits::SAMPLE_DEPTH];
        let mut looks = Vec::new();
        for nth in 0..Limits::SAMPLE_LOOKS {
            if nth > 0 {
                std::thread::sleep(Duration::from_millis(Limits::SAMPLE_INTERVAL_MS));
            }
            let found = look(thread, &mut pcs);
            if answered() {
                break;
            }
            if found > 0 {
                looks.push(pcs[..found].to_vec());
            }
        }
        looks
    }

    /// `dladdr` answers with the nearest name below an address, however far. A
    /// stripped image keeps only its exports, so the nearest is another
    /// function megabytes away: of 2,000 places in the shipped Chromium, 29 had
    /// a name within 64 KiB and the rest were given wrong ones.
    const NAME_REACH: usize = 64 * 1024;

    /// The function `address` is in, as a frame may say it. `leaf` is where the
    /// thread stood; any other address is where it returns to, one instruction
    /// past the call, so the call is what is looked up.
    fn named(address: usize, leaf: bool) -> String {
        let at = if leaf {
            address
        } else {
            address.saturating_sub(4)
        };
        // SAFETY: an all-zero `Dl_info` is valid, and `dladdr` only writes it.
        let mut info: libc::Dl_info = unsafe { std::mem::zeroed() };
        // SAFETY: `dladdr` looks the address up and never reads through it.
        if unsafe { libc::dladdr(at as *const c_void, &mut info) } == 0 {
            return "unknown".to_string();
        }
        // SAFETY: when not null these are C strings the loader keeps.
        let text = |name: *const c_char| {
            (!name.is_null()).then(|| unsafe { CStr::from_ptr(name) }.to_string_lossy())
        };
        let path = text(info.dli_fname).unwrap_or_default();
        let symbol = text(info.dli_sname);
        label(
            symbol
                .as_deref()
                .map(|name| (name, at.saturating_sub(info.dli_saddr as usize))),
            path.rsplit('/').next().unwrap_or_default(),
            address.saturating_sub(info.dli_fbase as usize),
        )
    }

    /// The name when it is close, or else the image and the offset in it — in
    /// the letters `crash::symbol_frame` lets through, which drops the whole
    /// frame for any other.
    fn label(symbol: Option<(&str, usize)>, image: &str, offset: usize) -> String {
        let said = match symbol {
            Some((name, distance)) if distance < NAME_REACH => {
                demangled(name).unwrap_or_else(|| name.to_string())
            }
            _ => format!("{image}.{offset:#x}"),
        };
        said.chars()
            .take(Limits::TEXT_BYTES / 2)
            .map(|ch| {
                if ch.is_ascii_alphanumeric() || "_:<>{}.".contains(ch) {
                    ch
                } else {
                    '_'
                }
            })
            .collect()
    }

    /// A Rust symbol (`_ZN`, each part as its length and letters, `E`) as
    /// `a::b::c`; `None` for any other name.
    fn demangled(symbol: &str) -> Option<String> {
        let mut rest = symbol.strip_prefix("_ZN")?;
        let mut parts = Vec::new();
        while rest != "E" {
            let digits = rest.find(|ch: char| !ch.is_ascii_digit())?;
            let (part, after) = rest[digits..].split_at_checked(rest[..digits].parse().ok()?)?;
            parts.push(part);
            rest = after;
        }
        Some(parts.join("::"))
    }

    /// The looks, each leaf first, as the crash task's frames: first the
    /// functions the thread was found standing in most often
    /// (`native::self_N::name`), then the path most looks took, from its leaf
    /// up (`native::samples_N::name`).
    fn frames_of(looks: &[Vec<String>]) -> Vec<String> {
        let mut standing: HashMap<&str, u64> = HashMap::new();
        for leaf in looks.iter().filter_map(|look| look.first()) {
            *standing.entry(leaf).or_default() += 1;
        }
        let mut standing: Vec<(&str, u64)> = standing.into_iter().collect();
        standing.sort_by(|left, right| right.1.cmp(&left.1).then(left.0.cmp(right.0)));
        // A function found in one look is inside the sampler's own noise; it
        // is not a leader.
        let leaders: Vec<String> = standing
            .iter()
            .filter(|(_, count)| *count >= Limits::SAMPLE_LEADER_MIN_SAMPLES)
            .take(Limits::SAMPLE_LEADERS)
            .map(|(name, count)| format!("native::self_{count}::{name}"))
            .collect();
        // The hottest path: from the root, at each depth the function most of
        // the looks still on the path were in.
        let mut on_path: Vec<&Vec<String>> = looks.iter().collect();
        let mut hot: Vec<(usize, &str)> = Vec::new();
        loop {
            let mut next: HashMap<&str, Vec<&Vec<String>>> = HashMap::new();
            for &look in &on_path {
                if let Some(name) = look.iter().rev().nth(hot.len()) {
                    next.entry(name).or_default().push(look);
                }
            }
            let Some((name, through)) = next
                .into_iter()
                .max_by(|left, right| left.1.len().cmp(&right.1.len()).then(right.0.cmp(left.0)))
            else {
                break;
            };
            hot.push((through.len(), name));
            on_path = through;
        }
        let room = Limits::SAMPLE_FRAMES.saturating_sub(leaders.len());
        leaders
            .into_iter()
            .chain(
                hot.iter()
                    .rev()
                    .take(room)
                    .map(|(count, name)| format!("native::samples_{count}::{name}")),
            )
            .enumerate()
            .map(|(index, frame)| format!("{index}: {frame}"))
            .collect()
    }

    /// What `thread` does while it has not `answered`, as the crash task's
    /// frames: the looks, named and ranked.
    fn sample(thread: Thread, answered: impl Fn() -> bool) -> Result<Vec<String>, &'static str> {
        let looks = looks_at(thread, answered);
        if looks.is_empty() {
            return Err("answered_before_sample");
        }
        // Each address is looked up once. Where a thread stood and where it
        // returns to are read differently, so which one it was is in the key.
        let mut known: HashMap<(usize, bool), String> = HashMap::new();
        let looks: Vec<Vec<String>> = looks
            .iter()
            .map(|look| {
                let mut names: Vec<String> = look
                    .iter()
                    // The chain of frames ends at a return address of zero.
                    .filter(|&&address| address != 0)
                    .enumerate()
                    .map(|(depth, &address)| {
                        known
                            .entry((address, depth == 0))
                            .or_insert_with(|| named(address, depth == 0))
                            .clone()
                    })
                    .collect();
                // In a function that has a frame and has called anything, `lr`
                // points back into that function, so a second line with the
                // leaf's name says nothing new.
                if names.len() > 1 && names[0] == names[1] {
                    names.remove(1);
                }
                names
            })
            .collect();
        Ok(frames_of(&looks))
    }

    /// [`sample`] of the main thread.
    pub(crate) fn sample_main_thread(
        answered: impl Fn() -> bool,
    ) -> Result<Vec<String>, &'static str> {
        sample(*MAIN.get().ok_or("sample_no_main_thread")?, answered)
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::cell::Cell;
        use std::hint::black_box;
        use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
        use std::sync::{Arc, Mutex, mpsc};

        /// Runs `then` on a thread of the test's own and hands that thread over.
        fn started(then: impl FnOnce() + Send + 'static) -> Thread {
            let (said, heard) = mpsc::channel();
            std::thread::Builder::new()
                .spawn(move || {
                    said.send(Thread::current()).unwrap();
                    then();
                })
                .unwrap();
            heard.recv().unwrap()
        }

        #[inline(never)]
        fn stands_in_a_lock(lock: &Mutex<u8>) -> u8 {
            black_box(*lock.lock().unwrap())
        }

        #[test]
        fn a_thread_waiting_for_a_lock_is_named_by_the_function_that_asked_for_it() {
            let lock = Arc::new(Mutex::new(0));
            let held = lock.lock().unwrap();
            let waits = Arc::clone(&lock);
            let thread = started(move || {
                stands_in_a_lock(&waits);
            });
            let frames = sample(thread, || false).expect("a thread that never answers is read");
            drop(held);
            assert!(
                frames
                    .iter()
                    .any(|frame| frame.contains("stands_in_a_lock")),
                "{frames:?}"
            );
            // `crash::symbol_frame` drops a frame with any other letter in it.
            for frame in &frames {
                let (_, name) = frame.split_once(": ").expect("a numbered frame");
                assert!(
                    name.contains("::")
                        && name
                            .bytes()
                            .all(|byte| byte.is_ascii_alphanumeric() || b"_:<>{}.".contains(&byte)),
                    "{frame}"
                );
            }
        }

        #[inline(never)]
        fn called_once() -> u8 {
            black_box(0)
        }

        /// Calls another function and then runs on in its own code, as a busy
        /// loop that allocates does: `lr` still points back into it.
        #[inline(never)]
        fn calls_then_spins(go: &AtomicBool) {
            black_box(called_once());
            // SAFETY: reads `go`'s one byte until it is cleared, nothing else.
            unsafe {
                std::arch::asm!(
                    "2:",
                    "ldrb {byte:w}, [{go}]",
                    "cbnz {byte:w}, 2b",
                    go = in(reg) go.as_ptr(),
                    byte = out(reg) _,
                    options(nostack, readonly),
                );
            }
        }

        #[test]
        fn a_function_running_on_after_a_call_of_its_own_is_on_the_path_once() {
            let go = Arc::new(AtomicBool::new(true));
            let spins = Arc::clone(&go);
            let thread = started(move || calls_then_spins(&spins));
            let frames = sample(thread, || false).expect("a running thread is read");
            go.store(false, Relaxed);
            let on_the_path = frames
                .iter()
                .filter(|frame| frame.contains("::samples_") && frame.contains("calls_then_spins"))
                .count();
            assert_eq!(on_the_path, 1, "{frames:?}");
        }

        #[test]
        fn a_thread_that_allocates_without_rest_is_looked_at_20000_times() {
            let stop = Arc::new(AtomicBool::new(false));
            let stopped = Arc::clone(&stop);
            let thread = started(move || {
                while !stopped.load(Relaxed) {
                    black_box((0..200_u64).collect::<Vec<_>>());
                }
            });
            let (done, finished) = mpsc::channel();
            std::thread::Builder::new()
                .spawn(move || {
                    let mut pcs = [0; Limits::SAMPLE_DEPTH];
                    let read = (0..20_000).filter(|_| look(thread, &mut pcs) > 0).count();
                    done.send(read).unwrap();
                })
                .unwrap();
            // A look that waited on the thread it stopped would never send.
            let read = finished
                .recv_timeout(Duration::from_secs(60))
                .expect("a look waited on the thread it stopped");
            stop.store(true, Relaxed);
            assert_eq!(read, 20_000);
        }

        #[test]
        fn a_look_the_thread_had_answered_by_is_dropped_and_ends_the_looks() {
            let (noted, ready) = mpsc::channel();
            let (release, hold) = mpsc::channel::<()>();
            let thread = started(move || {
                note_main_thread();
                noted.send(()).unwrap();
                let _ = hold.recv();
            });
            ready.recv().unwrap();
            assert_eq!(sample_main_thread(|| true), Err("answered_before_sample"));
            assert!(sample_main_thread(|| false).is_ok());
            let asked = Cell::new(0);
            let looks = looks_at(thread, || {
                asked.set(asked.get() + 1);
                asked.get() == 3
            });
            assert_eq!(looks.len(), 2);
            drop(release);
        }

        /// So many looks that all found the same stack, leaf first.
        fn found(times: usize, stack: &[&str]) -> Vec<Vec<String>> {
            let look: Vec<String> = stack.iter().map(ToString::to_string).collect();
            vec![look; times]
        }

        /// A thread that is BUSY stands in many stacks, and the one-look
        /// scatter must not be what is reported.
        #[test]
        fn a_busy_main_thread_names_what_cost_the_most_not_the_scatter() {
            let mut looks = found(30, &["heavy_leaf", "heavy_pump", "main", "start"]);
            for at in 0..70 {
                looks.extend(found(1, &[&format!("one_look_{at}"), "main", "start"]));
            }
            assert_eq!(
                frames_of(&looks),
                [
                    "0: native::self_30::heavy_leaf",
                    "1: native::samples_30::heavy_leaf",
                    "2: native::samples_30::heavy_pump",
                    "3: native::samples_100::main",
                    "4: native::samples_100::start",
                ]
            );
        }

        #[test]
        fn a_function_under_several_callers_is_ranked_by_all_its_looks() {
            let looks = [
                found(35, &["memmove", "a", "start"]),
                found(25, &["memmove", "b", "start"]),
            ]
            .concat();
            assert_eq!(
                frames_of(&looks),
                [
                    "0: native::self_60::memmove",
                    "1: native::samples_35::memmove",
                    "2: native::samples_35::a",
                    "3: native::samples_60::start",
                ]
            );
        }

        #[test]
        fn an_idle_main_thread_says_so_first() {
            let looks = [
                found(22, &["mach_msg2_trap", "CFRunLoopRun", "start"]),
                found(3, &["handle_event", "CFRunLoopRun", "start"]),
            ]
            .concat();
            assert_eq!(
                frames_of(&looks)[..2],
                [
                    "0: native::self_22::mach_msg2_trap",
                    "1: native::self_3::handle_event",
                ]
            );
        }

        #[test]
        fn a_deep_stack_keeps_its_leaf_end_and_a_look_alone_leads_nothing() {
            let depth = Limits::SAMPLE_FRAMES * 2;
            let stack: Vec<String> = (0..depth).rev().map(|level| format!("f{level}")).collect();
            let frames = frames_of(&[stack]);
            assert_eq!(frames.len(), Limits::SAMPLE_FRAMES);
            assert_eq!(frames[0], format!("0: native::samples_1::f{}", depth - 1));
            assert_eq!(
                frames.last(),
                Some(&format!(
                    "{}: native::samples_1::f{}",
                    frames.len() - 1,
                    depth - frames.len()
                ))
            );
        }

        #[test]
        fn a_name_is_said_only_when_it_is_close_and_a_rust_name_is_read_back() {
            assert_eq!(
                label(
                    Some(("_ZN6window4pump4beat17h0123456789abcdefE", 40)),
                    "window",
                    0x1c
                ),
                "window::pump::beat::h0123456789abcdef"
            );
            assert_eq!(
                label(
                    Some(("-[NSApplication run]", NAME_REACH - 1)),
                    "AppKit",
                    0x1c
                ),
                "__NSApplication_run_"
            );
            assert_eq!(
                label(
                    Some(("ChromeMain", NAME_REACH)),
                    "Chromium Embedded Framework",
                    0x2a4f0
                ),
                "Chromium_Embedded_Framework.0x2a4f0"
            );
            assert_eq!(label(None, "window", 0x10), "window.0x10");
            for kept in ["mach_msg2_trap", "_ZN99short", "_ZN3abc", "_ZNK4base3NowEv"] {
                assert_eq!(demangled(kept), None, "{kept}");
            }
            let long = "a".repeat(Limits::TEXT_BYTES);
            assert_eq!(
                label(Some((&long, 0)), "x", 0).len(),
                Limits::TEXT_BYTES / 2
            );
        }
    }
}
