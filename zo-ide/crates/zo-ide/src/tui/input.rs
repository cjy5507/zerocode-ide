//! 터미널 입력 — Unix 판은 전용 리더가 읽고, `EventStream` 은 자기 깨움에만 묻는다.
//!
//! `EventStream::poll_next` 는 부를 때마다 crossterm 의 전역 입력 잠금을
//! `try_lock_for(0)` 으로 잡아 본다. 그런데 키를 기다리는 동안 그 잠금은
//! `EventStream` 자신의 배경 스레드가 쥐고 있다(`poll_internal(None)` 안에서
//! 블록). 그래서 키가 없는 매 폴링이 `parking_lot` 의 `lock_slow` 로 떨어지고,
//! 거기서 `sched_yield` 를 일곱 번 부른 뒤에야 `Pending` 을 돌려준다.
//!
//! 턴 루프의 `select!` 는 틱·블록·감시자 — 무엇이 깨우든 이 팔을 다시
//! 폴링하므로, 모델을 기다리는 동안 메인 스레드 표본의 43.5% 가 `swtch_pri`
//! 에 있었다(2026-09-28, `sample`, 스트리밍 중 25.5%). 붐비는 기계에서
//! `sched_yield` 한 번은 수 밀리초를 기다리고, 그동안 키도 프레임도 못 돈다.
//!
//! 새 입력은 배경 스레드가 우리 waker 를 깨울 때에만 생긴다. 그러니 깨움을
//! 받기 전의 폴링은 잠금을 건드리지 않고 `Pending` 을 돌려주면 된다.

use std::collections::VecDeque;
use std::io;
#[cfg(unix)]
use std::os::fd::{AsFd as _, OwnedFd};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Wake, Waker};

use crossterm::event::{Event, EventStream};
use futures_util::task::AtomicWaker;
use futures_util::Stream;
use tokio::sync::mpsc;
#[cfg(unix)]
use tokio::io::{unix::AsyncFd, Interest};

/// 안쪽 스트림에 건네는 waker 의 몫 — 깨움이 왔다는 표시와, 그 깨움을
/// 넘겨줄 지금의 태스크.
#[derive(Default)]
struct Wakeup {
    woken: AtomicBool,
    task: AtomicWaker,
}

impl Wake for Wakeup {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        self.woken.store(true, Ordering::Release);
        self.task.wake();
    }
}

/// 판이 닫혔는지 지켜보는 것. 판 pty 는 누구의 제어 터미널도 아니라 닫혀도
/// SIGHUP 이 오지 않고, crossterm 의 읽기 스레드는 닫힌 pty 의 EOF 에 다시
/// poll 하며 영원히 돌아 안쪽 흐름은 스스로 끝나지 않는다(t-76434). 그래서
/// 터미널 fd 의 사본을 런타임의 반응기(kqueue·epoll)에 걸어 둔다: 판이 닫히면
/// 그 fd 가 끝(EOF·HUP)으로 깨어 흐름을 깨운다. 키가 올 때도 깨지만 살아 있는
/// 조용한 판에서는 아무것도 깨우지 않는다 — 유휴 깨움 목표(`IDLE_TEND`, 0.5/s 이하)에
/// 타이머 하나 보태지 않는다.
#[cfg(unix)]
enum Watch {
    /// 지켜볼 터미널이 없거나 반응기가 그 fd 를 받지 않았다 — 판이 닫혀도 이
    /// 흐름은 모른다.
    Off,
    /// 아직 걸지 않았다 — 반응기는 런타임 안에서만 쓸 수 있어 런타임 안의 첫
    /// 폴링에 건다.
    Unarmed(Arc<OwnedFd>),
    Armed(AsyncFd<Arc<OwnedFd>>),
}

#[cfg(unix)]
impl Watch {
    /// 판이 닫혔는가. 아니면 다음 변화(키·닫힘)에 `cx` 의 태스크를 깨우게 둔다.
    fn hung_up(&mut self, cx: &mut Context<'_>) -> bool {
        if matches!(self, Self::Unarmed(_)) {
            let Self::Unarmed(terminal) = std::mem::replace(self, Self::Off) else {
                return false;
            };
            // 걸기 전에 이미 닫힌 판은 반응기의 첫 소식을 기다리지 않고 여기서 끝난다 —
            // 기다리는 동안 닫힌 터미널을 읽게 된다.
            if super::tty::hung_up_on(terminal.as_fd()) {
                return true;
            }
            // `AsyncFd` 는 런타임 밖에서 걸면 오류가 아니라 패닉이다. 런타임 밖의
            // 폴링은 걸지 않고 두며, 닫힘은 다음 폴링이 다시 본다.
            if tokio::runtime::Handle::try_current().is_err() {
                *self = Self::Unarmed(terminal);
                return false;
            }
            if let Ok(armed) = AsyncFd::with_interest(terminal, Interest::READABLE) {
                *self = Self::Armed(armed);
            }
        }
        let Self::Armed(watch) = self else {
            return false;
        };
        loop {
            match watch.poll_read_ready(cx) {
                Poll::Pending => return false,
                Poll::Ready(Ok(mut ready)) => {
                    // 키로도 깨어난다 — 끊김은 반응기가 본 끝, 또는 poll 의 HUP 뿐이다.
                    if ready.ready().is_read_closed() || super::tty::hung_up_on(watch.get_ref().as_fd()) {
                        return true;
                    }
                    ready.clear_ready();
                }
                Poll::Ready(Err(_)) => {
                    *self = Self::Off;
                    return false;
                }
            }
        }
    }
}

/// 턴 루프와 유휴 루프가 기다리는 키·붙여넣기·리사이즈의 흐름.
pub struct TerminalEvents<S = EventStream> {
    inner: S,
    wakeup: Arc<Wakeup>,
    /// 안쪽이 마지막에 `Pending` 이었다 — 다음 새 입력은 깨움으로 온다.
    armed: bool,
    /// 판이 닫혔는지 지켜본다. 닫힌 판에서는 이 흐름이 끝나고, 루프들의 입력
    /// 끝 팔이 턴 취소·기록·종료를 한다.
    #[cfg(unix)]
    watch: Watch,
    /// 끊김을 보고 끝났다 — 다음 폴링도 끝을 말한다.
    ended: bool,
}

impl TerminalEvents {
    #[must_use]
    pub fn new() -> Self {
        #[cfg(unix)]
        if let Ok(terminal) = std::io::stdin().as_fd().try_clone_to_owned() {
            return Self::over(EventStream::new()).watching(terminal);
        }
        Self::over(EventStream::new())
    }
}

impl Default for TerminalEvents {
    fn default() -> Self {
        Self::new()
    }
}

impl<S> TerminalEvents<S> {
    fn over(inner: S) -> Self {
        Self {
            inner,
            wakeup: Arc::new(Wakeup::default()),
            armed: false,
            #[cfg(unix)]
            watch: Watch::Off,
            ended: false,
        }
    }

    /// `terminal` 이 닫히면 흐름이 끝난다 — zo 에서는 판의 pty.
    #[cfg(unix)]
    fn watching(mut self, terminal: OwnedFd) -> Self {
        self.watch = Watch::Unarmed(Arc::new(terminal));
        self
    }
}

impl<S> Stream for TerminalEvents<S>
where
    S: Stream<Item = io::Result<Event>> + Unpin,
{
    type Item = io::Result<Event>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        if this.ended {
            return Poll::Ready(None);
        }
        #[cfg(unix)]
        if this.watch.hung_up(cx) {
            this.ended = true;
            return Poll::Ready(None);
        }
        // 등록이 표시 확인보다 먼저다: 확인과 등록 사이에 온 깨움이 옛
        // 태스크로 새지 않는다.
        this.wakeup.task.register(cx.waker());
        let woken = this.wakeup.woken.swap(false, Ordering::AcqRel);
        if this.armed && !woken {
            return Poll::Pending;
        }
        // 안쪽에는 언제나 우리 waker 를 건넨다 — 배경 스레드의 깨움이 표시를
        // 세운 뒤에 태스크로 간다.
        let waker = Waker::from(Arc::clone(&this.wakeup));
        let polled = Pin::new(&mut this.inner).poll_next(&mut Context::from_waker(&waker));
        this.armed = polled.is_pending();
        polled
    }
}

type DecodedEvents = Box<dyn Stream<Item = io::Result<Event>> + Send + Unpin>;

const INBOX_CAPACITY: usize = 256;
// Even a single byte can complete an event, including a split key or paste.
const DECODE_BATCH: usize = 1024;

#[cfg(unix)]
fn pending_bytes(fd: impl std::os::fd::AsFd) -> io::Result<usize> {
    usize::try_from(rustix::io::ioctl_fionread(fd)?)
        .map_err(|_| io::Error::other("terminal input count out of range"))
}

// The quota belongs to the caller's snapshot. Never extend it with a second
// FIONREAD: a key typed during Stop must not answer the cancelled prompt.
#[cfg(unix)]
fn read_snapshot(
    fd: &OwnedFd,
    mut remaining: usize,
    mut decode: impl FnMut(&[u8], bool) -> io::Result<()>,
) -> io::Result<()> {
    let mut bytes = [0; DECODE_BATCH];
    while remaining != 0 {
        let limit = remaining.min(bytes.len());
        let mut read = || rustix::io::read(fd, &mut bytes[..limit]);
        // A child can leave us in the background before the next UI tick.
        // Retry the same slice once, never a hangup or a new snapshot.
        let n = match rustix::io::retry_on_intr(&mut read) {
            Err(rustix::io::Errno::IO) if !super::tty::hung_up_on(fd.as_fd())
                && matches!(super::tty::reclaim_foreground(), super::tty::Foreground::Reclaimed | super::tty::Foreground::Ours) => {
                rustix::io::retry_on_intr(read)?
            }
            result => result?,
        };
        if n == 0 {
            return Err(io::Error::other("incomplete terminal input snapshot"));
        }
        remaining -= n;
        decode(&bytes[..n], remaining != 0)?;
    }
    Ok(())
}

#[cfg(unix)]
mod unix;

/// A terminal event paired with whether it came from aborting or recovering an
/// unfinished colour reply. Ambiguous keys may never widen access or confirm a
/// preselected default on a trust or permission prompt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InputEvent {
    pub(crate) event: Event,
    pub(crate) ambiguous: bool,
}

impl InputEvent {
    pub(crate) const fn fresh(event: Event) -> Self {
        Self { event, ambiguous: false }
    }

    #[cfg(unix)]
    pub(crate) const fn ambiguous(event: Event) -> Self {
        Self { event, ambiguous: true }
    }
}

#[cfg(all(test, unix))]
#[derive(Default)]
pub(crate) struct TestTerminal(unix::Decoder);

#[cfg(all(test, unix))]
impl TestTerminal {
    pub(crate) fn read(&mut self, bytes: &[u8]) -> Vec<InputEvent> {
        let mut events = Vec::new();
        self.0.feed(bytes, false, &mut |event| {
            events.push(event);
            Ok(())
        }).expect("decode terminal read");
        events
    }

    pub(super) fn stop(&mut self) {
        self.0.stop();
    }

    pub(super) fn at_deadline(&mut self, offset: i32) -> Option<InputEvent> {
        let at = self.0.deadline()?;
        let delta = std::time::Duration::from_nanos(u64::from(offset.unsigned_abs()));
        self.0.expire(if offset < 0 { at.checked_sub(delta).unwrap() } else { at + delta })
    }
}

#[cfg(all(test, unix))]
pub(super) fn decode_with_gaps(reads: &[&[u8]]) -> Vec<InputEvent> {
    let mut decoder = TestTerminal::default();
    let mut events = Vec::new();
    for bytes in reads {
        events.extend(decoder.read(bytes));
        events.extend(decoder.at_deadline(0));
    }
    events
}

// A shortcut or a key held across two prompts is not a new decision.
pub(crate) fn is_plain_press(key: crossterm::event::KeyEvent) -> bool {
    key.kind == crossterm::event::KeyEventKind::Press && key.modifiers.is_empty()
}

#[cfg(unix)]
fn readable_until(fd: std::os::fd::BorrowedFd<'_>, deadline: std::time::Instant) -> io::Result<bool> {
    use nix::errno::Errno;
    use nix::poll::{poll, PollFd, PollFlags, PollTimeout};

    let mut fds = [PollFd::new(fd, PollFlags::POLLIN)];
    loop {
        let wait = deadline.saturating_duration_since(std::time::Instant::now());
        // poll works in whole milliseconds. Round up to avoid spinning on the last fraction.
        let millis = wait.as_nanos().div_ceil(1_000_000);
        let timeout = PollTimeout::try_from(millis).unwrap_or(PollTimeout::MAX);
        match poll(&mut fds, timeout) {
            Ok(n) => return Ok(n != 0),
            Err(Errno::EINTR) => {}
            Err(error) => return Err(error.into()),
        }
    }
}

// The trust prompt precedes the inbox. A buffered read could strand the
// first command in a reader that is never polled again after the answer.
#[cfg(unix)]
#[derive(Default)]
pub(crate) struct TrustInput(unix::Decoder);

#[cfg(unix)]
impl TrustInput {
    pub(crate) fn read_trust_event(&mut self, fd: std::os::fd::BorrowedFd<'_>) -> io::Result<InputEvent> {
        use rustix::io::{read, retry_on_intr};

        let decoder = &mut self.0;
        // One byte can disambiguate several keys. Finish that batch before
        // taking another byte from the terminal, even across prompt redraws.
        if let Some(event) = decoder.deferred.pop_front() {
            return Ok(event);
        }
        let mut byte = [0];
        loop {
            if let Some(at) = decoder.deadline() {
                if !readable_until(fd, at)? {
                    if let Some(event) = decoder.expire(std::time::Instant::now()) {
                        return Ok(event);
                    }
                    continue;
                }
            }
            if retry_on_intr(|| read(fd, &mut byte[..]))? == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            let more = pending_bytes(fd)? > 0;
            let mut event = None;
            let mut slots = 1;
            decoder.feed_reserved(&byte, more, &mut slots, &mut |decoded| {
                event = Some(decoded);
                Ok(())
            })?;
            if let Some(event) = event {
                return Ok(event);
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn read_event(&mut self, fd: std::os::fd::BorrowedFd<'_>) -> io::Result<Event> {
        self.read_trust_event(fd).map(|item| item.event)
    }
}

// Only the startup probes read here. Transfer this decoder and this channel
// to the background reader, including any unfinished character or paste.
#[cfg(unix)]
pub(super) struct Startup<'a> {
    terminal: &'a OwnedFd,
    sender: &'a mpsc::Sender<io::Result<InputEvent>>,
    decoder: unix::Decoder,
}

#[cfg(unix)]
impl Startup<'_> {
    fn collect_until(
        &mut self,
        timeout: std::time::Duration,
        mut complete: impl FnMut(&unix::Decoder) -> bool,
    ) -> io::Result<()> {
        use std::time::Instant;

        let deadline = Instant::now() + timeout;
        while !complete(&self.decoder) && self.sender.capacity() != 0 {
            if Instant::now() >= deadline {
                break;
            }
            let until = self.decoder.deadline().map_or(deadline, |at| at.min(deadline));
            let mut publish = |key| {
                self.sender.try_send(Ok(key)).map_err(|_| io::Error::other("startup input overflow"))
            };
            if !readable_until(self.terminal.as_fd(), until)? {
                if let Some(event) = self.decoder.expire(Instant::now()) {
                    publish(event)?;
                }
                continue;
            }
            let available = pending_bytes(self.terminal)?;
            if available == 0 {
                break;
            }
            let limit = available.min(self.sender.capacity()).min(DECODE_BATCH);
            let mut slots = self.sender.capacity();
            read_snapshot(self.terminal, limit, |bytes, more| {
                self.decoder.feed_reserved(bytes, more || available > limit, &mut slots, &mut publish)
            })?;
        }
        Ok(())
    }

    // Do not request a terminal reply in the middle of user text or a paste.
    pub(super) fn can_query_palette(&self) -> bool {
        self.sender.capacity() != 0 && self.decoder.at_boundary()
    }

    pub(super) fn palette_replies(
        &mut self,
        timeout: std::time::Duration,
        complete: impl Fn(&[u8]) -> bool,
    ) -> io::Result<Vec<u8>> {
        self.decoder.palette = Some(Vec::with_capacity(512));
        self.collect_until(timeout, |decoder| decoder.palette.as_deref().is_some_and(&complete))?;
        Ok(self.decoder.palette.take().unwrap_or_default())
    }

    fn cursor_row(&mut self, out: &mut impl io::Write) -> io::Result<u16> {
        if out.write_all(b"\x1b[6n").and_then(|()| out.flush()).is_err() {
            return Ok(0);
        }
        self.collect_until(std::time::Duration::from_secs(2), |decoder| decoder.cursor_row.is_some())?;
        Ok(self.decoder.cursor_row.unwrap_or(0))
    }
}

enum Source {
    Stream(TerminalEvents<DecodedEvents>),
    #[cfg(unix)]
    Terminal(unix::Decoder),
}

// Reserve outside the publication lock. Stop can still snapshot the tty
// while the ordinary reader is waiting for space or for the next byte.
#[cfg(unix)]
async fn read_terminal(
    terminal: Arc<OwnedFd>,
    sender: &mpsc::Sender<io::Result<InputEvent>>,
    publication: &Mutex<Source>,
) -> io::Result<()> {
    use tokio::signal::unix::{signal, SignalKind};

    let input = AsyncFd::with_interest(terminal, Interest::READABLE)?;
    let mut resize = signal(SignalKind::window_change())?;
    let mut probe = true;
    let mut deadline = None;
    let mut resize_pending = false;
    loop {
        let resized = tokio::select! {
            biased;
            () = sender.closed() => return Ok(()),
            Some(()) = resize.recv() => true,
            () = std::future::ready(()), if probe => false,
            ready = input.readable() => {
                let mut ready = ready?;
                if ready.ready().is_read_closed() {
                    return Ok(());
                }
                ready.clear_ready();
                false
            }
            () = async {
                if let Some(at) = deadline {
                    tokio::time::sleep_until(tokio::time::Instant::from_std(at)).await;
                }
            }, if deadline.is_some() => false,
        };
        let slots = sender.capacity().clamp(1, DECODE_BATCH);
        let Ok(mut permits) = sender.reserve_many(slots).await else { return Ok(()) };
        let mut guard = publication.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let fd = input.get_ref();
        if sender.is_closed() || super::tty::hung_up_on(fd.as_fd()) {
            return Ok(());
        }
        let Source::Terminal(decoder) = &mut *guard else { return Ok(()) };
        let mut publish = |event| {
            let slot = permits.next().ok_or_else(|| io::Error::other("terminal batch overflow"))?;
            slot.send(Ok(event));
            Ok(())
        };
        resize_pending |= resized;
        let mut free = slots;
        while free != 0 {
            let Some(event) = decoder.deferred.pop_front() else { break };
            publish(event)?;
            free -= 1;
        }
        if resize_pending && free != 0 {
            let size = rustix::termios::tcgetwinsize(fd.as_fd())?;
            publish(InputEvent::fresh(Event::Resize(size.ws_col, size.ws_row)))?;
            free -= 1;
            resize_pending = false;
        }
        if free == 0 {
            probe = true;
            continue;
        }
        // A resize and a readable edge can coincide. Probe after either,
        // and after every nonempty read, until the descriptor is empty.
        let available = pending_bytes(fd)?;
        if available == 0 {
            if let Some(event) = decoder.expire(std::time::Instant::now()) {
                publish(event)?;
            }
        }
        let limit = available.min(free);
        read_snapshot(fd, limit, |bytes, more| {
            decoder.feed_reserved(bytes, more || available > limit, &mut free, &mut publish)
        })?;
        probe = available != 0;
        deadline = decoder.deadline();
    }
}

#[cfg(unix)]
fn snapshot_terminal(
    fd: &OwnedFd,
    decoder: &mut unix::Decoder,
    events: &mut mpsc::Receiver<io::Result<InputEvent>>,
    prefix: &mut VecDeque<io::Result<InputEvent>>,
) -> io::Result<()> {
    let count = pending_bytes(fd)?;
    if count == 0 && decoder.deferred.is_empty() {
        decoder.stop();
        return Ok(());
    }
    let capacity = events.max_capacity();
    let overflow = || io::Error::other("terminal input overflow at Stop");
    if prefix.len() + events.len() + decoder.deferred.len() > capacity {
        return Err(overflow());
    }
    while let Ok(item) = events.try_recv() {
        prefix.push_back(item);
    }
    prefix.extend(decoder.deferred.drain(..).map(Ok));
    read_snapshot(fd, count, |bytes, more| {
        decoder.feed(bytes, more, &mut |event| {
            if prefix.len() >= capacity {
                return Err(overflow());
            }
            prefix.push_back(Ok(event));
            Ok(())
        })
    })?;
    decoder.stop();
    Ok(())
}

impl TerminalEvents<DecodedEvents> {
    // At Stop the decoder can already have a result while the task wake is
    // still in flight. Probe the stream without replacing the reader's waker
    // or the independent hangup watch with the stopping task's waker.
    fn try_decoded(&mut self) -> Option<io::Result<Event>> {
        let waker = Waker::from(Arc::clone(&self.wakeup));
        match Pin::new(&mut self.inner).poll_next(&mut Context::from_waker(&waker)) {
            Poll::Ready(Some(Ok(event))) => Some(Ok(event)),
            Poll::Ready(item) => {
                self.ended = true;
                item
            }
            Poll::Pending => None,
        }
    }
}

/// The UI needs an exact boundary between events received before a stop
/// and events arriving as it works through a backlog.
pub(super) struct TerminalInbox {
    events: mpsc::Receiver<io::Result<InputEvent>>,
    reader: tokio::task::JoinHandle<()>,
    source: Arc<Mutex<Source>>,
    prefix: VecDeque<io::Result<InputEvent>>,
    #[cfg(unix)]
    terminal: Option<Arc<OwnedFd>>,
    #[cfg(all(test, unix))]
    pub(super) before_publication_check: Option<Box<dyn Fn() + Send + Sync>>,
}

/// Event stream preserving [`InputEvent::ambiguous`] provenance for the TUI
/// loops without changing the `Event`-only `Stream` impl used by existing tests.
pub(super) struct InboxEvents(TerminalInbox);

impl InboxEvents {
    pub(super) fn stop_prefix(&mut self) -> usize {
        self.0.stop_prefix()
    }

    pub(super) fn disconnected(&self) -> bool {
        self.0.disconnected()
    }
}

impl Stream for InboxEvents {
    type Item = io::Result<InputEvent>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.0.poll_next_input(cx)
    }
}

impl TerminalInbox {
    #[cfg(not(unix))]
    pub(super) fn open(_color: bool) -> (Self, u16) {
        let (_, row) = crossterm::cursor::position().unwrap_or_default();
        (Self::from_terminal(TerminalEvents::new()), row)
    }

    #[cfg(unix)]
    pub(super) fn open(color: bool) -> (Self, u16) {
        Self::start(|startup| {
            let row = startup.cursor_row(&mut io::stdout())?;
            if color {
                super::palette::initialize_if_raw_tty(startup)?;
            }
            Ok(row)
        })
    }

    #[cfg(all(test, unix))]
    pub(super) fn new() -> Self {
        Self::start(|_| Ok(0)).0
    }

    #[cfg(unix)]
    fn start(probe: impl FnOnce(&mut Startup<'_>) -> io::Result<u16>) -> (Self, u16) {
        Self::unix_terminal(probe).unwrap_or_else(|error| {
            let failed = TerminalEvents::over(futures_util::stream::iter([Err(error)]));
            (Self::from_terminal(failed), 0)
        })
    }

    #[cfg(unix)]
    fn unix_terminal(probe: impl FnOnce(&mut Startup<'_>) -> io::Result<u16>) -> io::Result<(Self, u16)> {
        use nix::sys::termios::{tcgetattr, tcsetattr, SetArg, SpecialCharacterIndices};

        let terminal = Arc::new(io::stdin().as_fd().try_clone_to_owned()?);
        // O_NONBLOCK would affect stdout when it shares this file description.
        // Raw mode restoration also restores VMIN and VTIME.
        let mut mode = tcgetattr(terminal.as_fd())?;
        mode.control_chars[SpecialCharacterIndices::VMIN as usize] = 0;
        mode.control_chars[SpecialCharacterIndices::VTIME as usize] = 0;
        tcsetattr(terminal.as_fd(), SetArg::TCSANOW, &mode)?;

        let (sender, events) = mpsc::channel(INBOX_CAPACITY + 2 * DECODE_BATCH);
        let mut startup = Startup { terminal: &terminal, sender: &sender, decoder: unix::Decoder::default() };
        let row = probe(&mut startup)?;
        let source = Arc::new(Mutex::new(Source::Terminal(startup.decoder)));
        let publication = Arc::clone(&source);
        let fd = Arc::clone(&terminal);
        let runtime = tokio::runtime::Handle::current();
        let reader = tokio::task::spawn_blocking(move || {
            if let Err(error) = runtime.block_on(read_terminal(fd, &sender, &publication)) {
                let _ = sender.try_send(Err(error));
            }
        });
        let inbox = Self {
            events,
            reader,
            source,
            prefix: VecDeque::new(),
            terminal: Some(terminal),
            #[cfg(test)]
            before_publication_check: None,
        };
        Ok((inbox, row))
    }

    #[cfg(test)]
    pub(super) fn from_stream(
        source: impl Stream<Item = io::Result<Event>> + Unpin + Send + 'static,
    ) -> Self {
        Self::from_terminal(TerminalEvents::over(source))
    }

    fn from_terminal<S>(source: TerminalEvents<S>) -> Self
    where
        S: Stream<Item = io::Result<Event>> + Unpin + Send + 'static,
    {
        #[cfg(unix)]
        let terminal = match &source.watch {
            Watch::Unarmed(fd) => Some(Arc::clone(fd)),
            _ => None,
        };
        let inner: DecodedEvents = Box::new(source.inner);
        let source = Arc::new(Mutex::new(Source::Stream(TerminalEvents {
            inner,
            wakeup: source.wakeup,
            armed: source.armed,
            #[cfg(unix)]
            watch: source.watch,
            ended: source.ended,
        })));
        let (sender, events) = mpsc::channel(INBOX_CAPACITY);
        let publication = Arc::clone(&source);
        let reader = tokio::spawn(async move {
            // Reserve before reading so no event waits outside the inbox
            // for space, and a closed UI cannot start another read.
            while let Ok(slot) = sender.reserve().await {
                // Stop takes the same lock to count unread keys. Hold it for
                // one nonblocking poll and publication, never across a wait.
                let mut slot = Some(slot);
                let done = std::future::poll_fn(|cx| {
                    let mut locked = publication.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                    #[cfg(not(unix))]
                    let Source::Stream(input) = &mut *locked;
                    #[cfg(unix)]
                    let input = match &mut *locked {
                        Source::Stream(input) => input,
                        Source::Terminal(_) => return Poll::Ready(true),
                    };
                    let item = std::task::ready!(Pin::new(&mut *input).poll_next(cx));
                    input.ended = !matches!(item, Some(Ok(_)));
                    if let (Some(event), Some(permit)) = (item, slot.take()) {
                        permit.send(event.map(InputEvent::fresh));
                    }
                    Poll::Ready(input.ended)
                }).await;
                if done {
                    break;
                }
            }
        });
        Self {
            events,
            reader,
            source,
            prefix: VecDeque::new(),
            #[cfg(unix)]
            terminal,
            #[cfg(all(test, unix))]
            before_publication_check: None,
        }
    }

    #[cfg(all(test, unix))]
    pub(super) fn on_test_pty(
        source: impl Stream<Item = io::Result<Event>> + Unpin + Send + 'static,
        terminal: OwnedFd,
    ) -> Self {
        Self::from_terminal(TerminalEvents::over(source).watching(terminal))
    }

    #[cfg(test)]
    pub(super) fn queued(&self) -> usize {
        let _publication = self.source.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        self.prefix.len() + self.events.len()
    }

    pub(super) fn stop_prefix(&mut self) -> usize {
        // No publication can fall between counting the queue and capturing
        // the unread bytes that follow it.
        let mut locked = self.source.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        #[cfg(not(unix))]
        let Source::Stream(source) = &mut *locked;
        #[cfg(unix)]
        let source = match &mut *locked {
            Source::Stream(source) => source,
            Source::Terminal(decoder) => {
                if self.events.is_closed() {
                    return 0;
                }
                let result = self.terminal.as_deref().ok_or_else(|| io::Error::other("missing tty"))
                    .and_then(|fd| snapshot_terminal(fd, decoder, &mut self.events, &mut self.prefix));
                if let Err(error) = result {
                    // Closing a channel alone still delivers queued answers.
                    self.events.close();
                    while self.events.try_recv().is_ok() {}
                    self.prefix.clear();
                    self.prefix.push_back(Err(error));
                    return 0;
                }
                return self.prefix.len() + self.events.len();
            }
        };
        let limit = self.events.max_capacity() + DECODE_BATCH;
        while self.prefix.len() < limit {
            if let Ok(item) = self.events.try_recv() {
                self.prefix.push_back(item);
                continue;
            }
            if source.ended {
                break;
            }
            #[cfg(unix)]
            if self.hung_up() {
                break;
            }
            let Some(item) = source.try_decoded() else { break };
            self.prefix.push_back(item.map(InputEvent::fresh));
        }
        // A probe that stopped before Pending may have used the decoder's
        // only wake. Let the reader drain any remaining items on its own task.
        if self.prefix.len() == limit || source.ended {
            source.wakeup.wake_by_ref();
        }
        self.prefix.len() + self.events.len()
    }

    #[cfg(unix)]
    fn hung_up(&self) -> bool {
        self.terminal.as_ref().is_some_and(|fd| super::tty::hung_up_on(fd.as_fd()))
    }

    pub(super) fn disconnected(&self) -> bool {
        #[cfg(all(test, unix))]
        if let Some(before_lock) = &self.before_publication_check {
            before_lock();
        }
        // HUP may arrive during the last publication, which can fill the
        // channel and leave the reader waiting for space rather than input.
        let source = self.source.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        #[cfg(unix)]
        if self.hung_up() {
            return true;
        }
        matches!(&*source, Source::Stream(input) if input.ended) || self.events.is_closed()
    }
    pub(super) fn into_events(self) -> InboxEvents {
        InboxEvents(self)
    }

    fn poll_next_input(&mut self, cx: &mut Context<'_>) -> Poll<Option<io::Result<InputEvent>>> {
        if let Some(item) = self.prefix.pop_front() {
            return Poll::Ready(Some(item));
        }
        self.events.poll_recv(cx)
    }
}

impl Drop for TerminalInbox {
    fn drop(&mut self) {
        self.events.close();
        self.reader.abort();
        // A blocking reader already in poll cannot be aborted. Finish that
        // publication before the caller restores the terminal's raw mode.
        #[cfg(unix)]
        drop(self.source.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
    }
}

impl Stream for TerminalInbox {
    type Item = io::Result<Event>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.poll_next_input(cx).map(|opt| opt.map(|res| res.map(|input| input.event)))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    #[cfg(unix)]
    use std::io::Write as _;
    #[cfg(unix)]
    use std::sync::atomic::AtomicUsize;
    use std::sync::Mutex;
    #[cfg(unix)]
    use std::time::Duration;

    use crossterm::event::{KeyCode, KeyEvent};

    use super::*;

    /// crossterm 의 스트림처럼 구는 가짜: 폴링 수를 세고, 받은 waker 를
    /// 쥐었다가 키가 오면 깨운다.
    #[derive(Default)]
    struct Terminal {
        polls: usize,
        keys: VecDeque<Event>,
        waker: Option<Waker>,
    }

    #[derive(Clone, Default)]
    struct Fake(Arc<Mutex<Terminal>>);

    impl Fake {
        fn polls(&self) -> usize {
            self.0.lock().unwrap().polls
        }

        fn press(&self, code: KeyCode) {
            let waker = {
                let mut terminal = self.0.lock().unwrap();
                terminal.keys.push_back(Event::Key(KeyEvent::from(code)));
                terminal.waker.take()
            };
            if let Some(waker) = waker {
                waker.wake();
            }
        }
    }

    impl Stream for Fake {
        type Item = io::Result<Event>;

        fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
            let mut terminal = self.0.lock().unwrap();
            terminal.polls += 1;
            if let Some(event) = terminal.keys.pop_front() {
                Poll::Ready(Some(Ok(event)))
            } else {
                terminal.waker = Some(cx.waker().clone());
                Poll::Pending
            }
        }
    }

    #[cfg(unix)]
    fn wait_for_bytes(fd: &OwnedFd, count: usize) {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while pending_bytes(fd).unwrap() < count {
            assert!(std::time::Instant::now() < deadline, "pty input not visible");
            std::thread::yield_now();
        }
    }

    #[cfg(unix)]
    #[test]
    fn stop_owns_an_unfinished_key_but_not_the_next_one() {
        for (sequence, key) in [(b"\x1b[49u", KeyCode::Char('1')), (b"\x1b[13u", KeyCode::Enter)] {
            for split in (2..sequence.len()).rev() {
                for already_read in [false, true] {
                    let pty = open_pty();
                    let mut decoder = unix::Decoder::default();
                    let (_sender, mut events) = mpsc::channel(16);
                    let mut prefix = VecDeque::new();
                    let mut master = std::fs::File::from(pty.master);
                    if already_read {
                        decoder.feed(&sequence[..split], false, &mut |_| panic!("early key")).unwrap();
                    } else {
                        master.write_all(&sequence[..split]).unwrap();
                        wait_for_bytes(&pty.slave, split);
                    }
                    for _ in 0..2 {
                        snapshot_terminal(&pty.slave, &mut decoder, &mut events, &mut prefix).unwrap();
                        assert!(prefix.is_empty());
                    }
                    let mut keys = Vec::new();
                    for bytes in [&sequence[split..], sequence.as_slice()] {
                        decoder.feed(bytes, false, &mut |event| { keys.push(event.event); Ok(()) }).unwrap();
                    }
                    assert_eq!(keys, [Event::Key(key.into())], "{split} {already_read}");
                }
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn stop_limits_events_not_the_byte_length_of_one_paste() {
        let pty = open_pty();
        let mut decoder = unix::Decoder::default();
        let (_sender, mut events) = mpsc::channel(8);
        let mut prefix = VecDeque::new();
        let mut master = std::fs::File::from(pty.master);
        let bytes = "\x1b[200~한\r\x1b[201~";
        master.write_all(bytes.as_bytes()).unwrap();
        wait_for_bytes(&pty.slave, bytes.len());
        snapshot_terminal(&pty.slave, &mut decoder, &mut events, &mut prefix).unwrap();
        assert_eq!(prefix.pop_front().unwrap().unwrap().event, Event::Paste("한\r".into()));
        assert!(prefix.is_empty());
        master.write_all(b"\r").unwrap();
        wait_for_bytes(&pty.slave, 1);
        snapshot_terminal(&pty.slave, &mut decoder, &mut events, &mut prefix).unwrap();
        assert_eq!(prefix.pop_front().unwrap().unwrap().event, Event::Key(KeyCode::Enter.into()));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn one_slot_reader_keeps_recovered_keys_before_later_input() {
        let pty = open_pty();
        let mut master = std::fs::File::from(pty.master);
        let mut decoder = unix::Decoder::default();
        decoder.feed(b"\x1b]11;rgb:11", false, &mut |_| panic!("early key")).unwrap();
        assert_eq!(decoder.expire(decoder.deadline().unwrap()), None);
        decoder.feed(b"2", false, &mut |_| panic!("ambiguous digit")).unwrap();
        let publication = Mutex::new(Source::Terminal(decoder));
        let (sender, mut events) = mpsc::channel::<io::Result<InputEvent>>(1);
        master.write_all("한3".as_bytes()).unwrap();
        wait_for_bytes(&pty.slave, 4);
        let receive = async {
            for key in [KeyCode::Char('2'), KeyCode::Char('한'), KeyCode::Char('3')] {
                assert_eq!(events.recv().await.unwrap().unwrap().event, Event::Key(key.into()));
            }
            events.close();
        };
        let read = read_terminal(Arc::new(pty.slave), &sender, &publication);
        tokio::time::timeout(Duration::from_secs(5), async {
            tokio::select! {
                result = read => panic!("reader ended early: {result:?}"),
                () = receive => {}
            }
        }).await.unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn trust_prompt_never_widens_access_on_interrupted_colour_digits() {
        for (prefix, tail, expire, expected) in [
            ("\x1b]11;rgb:0", "3\r", false, KeyCode::Enter),
            ("\x1b]11;rgb:11", "3\r", true, KeyCode::Char('3')),
            ("\x1b]11;rgb:abc", "31", false, KeyCode::Char('1')),
            ("\x1b]11;rgb:abc", "32", false, KeyCode::Char('2')),
            ("\x1b]11;rgb:abc", "3\r", false, KeyCode::Enter),
            ("\x1b]11;rgb:abc", "3\r", true, KeyCode::Char('3')),
            ("\x1b]11;rgb:0000/0000/abc", "13\x07", true, KeyCode::Char('1')),
            ("\x1b]11;", "3\r", false, KeyCode::Enter),
            ("\x1b]11;", "3\r", true, KeyCode::Enter),
        ] {
            let pty = open_pty();
            let mut input = TrustInput::default();
            let mut master = std::fs::File::from(pty.master);
            if expire {
                input.0.feed(prefix.as_bytes(), false, &mut |_| panic!("early key")).unwrap();
                assert_eq!(input.0.expire(input.0.deadline().unwrap()), None);
                master.write_all(tail.as_bytes()).unwrap();
            } else {
                // Feed prefix and tail in one buffered PTY read so the test
                // never races the real 150 ms REPLY_GAP clock under load.
                let combined = format!("{prefix}{tail}");
                master.write_all(combined.as_bytes()).unwrap();
                wait_for_bytes(&pty.slave, combined.len());
            }
            master.write_all(b"\x03").unwrap();
            let answer = input.read_trust_event(pty.slave.as_fd()).unwrap();
            assert_eq!(answer, InputEvent::ambiguous(Event::Key(expected.into())), "{prefix:?} {tail:?} {expire}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn trust_prompt_lone_escape_exits_immediately_on_pty() {
        let pty = open_pty();
        let mut input = TrustInput::default();
        let mut master = std::fs::File::from(pty.master);
        // Lone ESC on a real PTY returns Esc immediately without waiting for a follow-up key.
        master.write_all(b"\x1b").unwrap();
        wait_for_bytes(&pty.slave, 1);
        let first = input.read_trust_event(pty.slave.as_fd()).unwrap();
        assert_eq!(first, InputEvent::fresh(Event::Key(KeyCode::Esc.into())));

        // A multi-byte arrow written together still joins via `more = pending_bytes(fd)? > 0`.
        master.write_all(b"\x1b[B").unwrap();
        wait_for_bytes(&pty.slave, 3);
        let second = input.read_trust_event(pty.slave.as_fd()).unwrap();
        assert_eq!(second, InputEvent::fresh(Event::Key(KeyCode::Down.into())));
    }

    #[cfg(unix)]
    #[test]
    fn read_snapshot_errors_on_hung_up_pty_without_looping() {
        let pty = open_pty();
        let slave = pty.slave;
        drop(pty.master);
        let err = read_snapshot(&slave, 1, |_, _| Ok(())).unwrap_err();
        assert!(matches!(err.kind(), io::ErrorKind::Other) || err.raw_os_error().is_some());
    }

    #[cfg(unix)]
    #[test]
    fn trust_prompt_discards_interrupted_csi_and_remainder_without_widening() {
        let pty = open_pty();
        let mut input = TrustInput::default();
        let mut master = std::fs::File::from(pty.master);
        let payload = b"\x1b[13\r\r;1R\x03";
        master.write_all(payload).unwrap();
        wait_for_bytes(&pty.slave, payload.len());
        let answer = input.read_trust_event(pty.slave.as_fd()).unwrap();
        assert_eq!(
            answer,
            InputEvent::fresh(Event::Key(KeyEvent::new(
                KeyCode::Char('c'),
                crossterm::event::KeyModifiers::CONTROL,
            ))),
        );
    }

    #[cfg(unix)]
    #[test]
    fn trust_prompt_reads_recovered_keys_in_order_before_the_next_command() {
        for pair in ["31", "32", "a3"] {
            let pty = open_pty();
            let mut input = TrustInput::default();
            input.0.feed(b"\x1b]11;rgb:abc", false, &mut |_| panic!("early key")).unwrap();
            assert_eq!(input.0.expire(input.0.deadline().unwrap()), None);
            let mut master = std::fs::File::from(pty.master);
            let tail = "한\r";
            master.write_all(format!("{pair}{tail}").as_bytes()).unwrap();
            wait_for_bytes(&pty.slave, pair.len() + tail.len());
            for ch in pair.chars() {
                assert_eq!(input.read_event(pty.slave.as_fd()).unwrap(), Event::Key(KeyCode::Char(ch).into()), "{pair}");
                assert_eq!(pending_bytes(&pty.slave).unwrap(), tail.len());
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn trust_prompt_leaves_the_first_command_on_the_pty() {
        let pty = open_pty();
        let mut master = std::fs::File::from(pty.master);
        let fd = pty.slave.as_fd();
        for tail in ["한\r", "abc\r", "\x1b[200~한\r\x1b[201~"] {
            let mut input = TrustInput::default();
            let batch = format!("\x1b[B\x1b[200~1\r\x1b[201~3{tail}");
            master.write_all(batch.as_bytes()).unwrap();
            wait_for_bytes(&pty.slave, batch.len());
            assert_eq!(input.read_event(fd).unwrap(), Event::Key(KeyCode::Down.into()));
            assert_eq!(input.read_event(fd).unwrap(), Event::Paste("1\r".into()));
            assert_eq!(input.read_event(fd).unwrap(), Event::Key(KeyCode::Char('3').into()));
            assert_eq!(pending_bytes(&pty.slave).unwrap(), tail.len());
            let mut remaining = Vec::new();
            read_snapshot(&pty.slave, tail.len(), |bytes, _| {
                remaining.extend_from_slice(bytes);
                Ok(())
            }).unwrap();
            assert_eq!(remaining, tail.as_bytes());
        }
    }

    #[cfg(unix)]
    #[test]
    fn stop_snapshot_leaves_later_input_on_the_pty() {
        let pty = open_pty();
        let mut master = std::fs::File::from(pty.master);
        master.write_all(b"\x1b[D\r").unwrap();
        wait_for_bytes(&pty.slave, 4);
        let available = pending_bytes(&pty.slave).unwrap();
        assert_eq!(available, 4);
        master.write_all(b"\r").unwrap();
        let mut stopped = Vec::new();
        read_snapshot(&pty.slave, available, |bytes, more| {
            stopped.extend_from_slice(bytes);
            assert_eq!(more, stopped.len() < available);
            Ok(())
        }).unwrap();
        assert_eq!(stopped, b"\x1b[D\r");
        wait_for_bytes(&pty.slave, 1);
        assert_eq!(pending_bytes(&pty.slave).unwrap(), 1);
        let mut next = [0_u8; 1];
        assert_eq!(rustix::io::read(&pty.slave, &mut next[..]).unwrap(), 1);
        assert_eq!(next, *b"\r");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stop_at_capacity_requires_a_known_decoder_boundary() {
        use futures_util::StreamExt as _;

        let enter = Event::Key(KeyEvent::from(KeyCode::Enter));
        for has_tail in [false, true] {
            let pty = open_pty();
            if has_tail {
                assert_eq!(nix::unistd::write(&pty.master, b"\r").unwrap(), 1);
                wait_for_bytes(&pty.slave, 1);
            }
            let (sender, events) = mpsc::channel(1);
            sender.try_send(Ok(InputEvent::fresh(enter.clone()))).unwrap();
            let mut inbox = TerminalInbox {
                events,
                reader: tokio::spawn(std::future::pending()),
                source: Arc::new(Mutex::new(Source::Terminal(unix::Decoder::default()))),
                prefix: VecDeque::new(),
                terminal: Some(Arc::new(pty.slave)),
                before_publication_check: None,
            };
            for _ in 0..2 {
                assert_eq!(inbox.stop_prefix(), usize::from(!has_tail));
                assert_eq!(inbox.disconnected(), has_tail);
            }
            if has_tail {
                assert!(sender.is_closed());
                assert!(inbox.next().await.unwrap().is_err());
                assert!(inbox.next().await.is_none(), "an old Enter followed the error");
            } else {
                assert_eq!(inbox.next().await.unwrap().unwrap(), enter);
                sender.try_send(Ok(InputEvent::fresh(enter.clone()))).unwrap();
                assert_eq!(inbox.next().await.unwrap().unwrap(), enter);
            }
        }
    }

    #[tokio::test]
    async fn repeated_stops_keep_a_bounded_prefix_and_preserve_fifo() {
        use futures_util::StreamExt as _;

        let batch = 256;
        let total = 16 * batch;
        let source = futures_util::stream::iter((0..total).map(|n| Ok(Event::Resize(n, 1))))
            .chain(futures_util::stream::pending());
        let mut inbox = TerminalInbox::from_stream(source);
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            for _ in 0..8 {
                while inbox.events.len() != usize::from(batch) {
                    tokio::task::yield_now().await;
                }
                let stopped = inbox.stop_prefix();
                assert_eq!(stopped, inbox.queued());
                assert!(inbox.prefix.len() <= usize::from(batch) + 1024);
            }
            for n in 0..total {
                assert_eq!(inbox.next().await.unwrap().unwrap(), Event::Resize(n, 1));
            }
        }).await.unwrap();
    }

    fn poll(events: &mut TerminalEvents<Fake>) -> Poll<Option<io::Result<Event>>> {
        let mut cx = Context::from_waker(Waker::noop());
        Pin::new(events).poll_next(&mut cx)
    }

    /// 늦은 닫힘을 기다리는 상한 — 통과는 닫힘이 보이는 즉시이고, 이 상한은 실패에만
    /// 쓴다. 닫힘이 늦었던 것은 주 끝이 열린 동안 병렬 시험이 띄운 자식이 그 사본을
    /// 물려받아 제가 끝날 때까지 쥐었을 때다(l81d). 시험 pty 의 두 끝은 이제 exec 에서
    /// 닫히지만(t-78154) 상한은 그대로 둔다.
    #[cfg(unix)]
    const HANG_UP_BOUND: Duration = Duration::from_secs(60);

    /// 창이 판을 닫으면 키가 하나도 오지 않아도 흐름이 끝나고, 끝난 흐름은
    /// 끝난 채다. 닫힌 터미널에는 읽을 것이 없으니 끝을 본 폴링은 안쪽을 묻지 않는다.
    /// 닫힘은 한 번의 폴링이 아니라 반응기의 소식으로 기다린다(`HANG_UP_BOUND`).
    #[cfg(unix)]
    #[tokio::test]
    async fn a_terminal_that_hung_up_ends_the_stream() {
        let pty = open_pty();
        drop(pty.master);
        let terminal = Fake::default();
        let mut events = TerminalEvents::over(terminal.clone()).watching(pty.slave);
        let ended = tokio::time::timeout(
            HANG_UP_BOUND,
            std::future::poll_fn(|cx| {
                let asked = terminal.polls();
                Pin::new(&mut events).poll_next(cx).map(|item| (item.is_none(), terminal.polls() - asked))
            }),
        )
        .await;
        assert!(matches!(ended, Ok((true, 0))), "the hung-up terminal did not end the stream unread: {ended:?}");
        assert!(matches!(poll(&mut events), Poll::Ready(None)), "an ended stream came back");
    }

    /// 런타임 밖의 폴링도 패닉하지 않는다 — 반응기는 런타임 안에서만 걸 수 있으니
    /// 살아 있는 판은 걸지 않은 채 기다리고, 닫힘은 다음 폴링이 본다. 안쪽은 처음 한
    /// 번만 묻는다(l81d: 닫힘이 첫 폴링에 아직 안 보이자 런타임 밖에서 반응기에 걸려다
    /// 패닉했다).
    #[cfg(unix)]
    #[test]
    fn a_terminal_polled_outside_a_runtime_neither_panics_nor_misses_its_hang_up() {
        let pty = open_pty();
        let terminal = Fake::default();
        let mut events = TerminalEvents::over(terminal.clone()).watching(pty.slave);
        assert!(poll(&mut events).is_pending(), "a live terminal ended the stream");

        drop(pty.master);
        let until = std::time::Instant::now() + HANG_UP_BOUND;
        let ended = loop {
            match poll(&mut events) {
                Poll::Pending => {
                    assert!(std::time::Instant::now() < until, "no later poll saw the hang-up");
                    std::thread::sleep(Duration::from_millis(5));
                }
                ready @ Poll::Ready(_) => break ready,
            }
        };
        assert!(matches!(ended, Poll::Ready(None)), "the hang-up did not end the stream: {ended:?}");
        assert!(matches!(poll(&mut events), Poll::Ready(None)), "an ended stream came back");
        assert_eq!(terminal.polls(), 1, "a later poll asked the terminal again");
    }

    /// 흐름을 폴링하는 태스크가 깨워진 횟수.
    #[cfg(unix)]
    #[derive(Default)]
    struct Wakes(AtomicUsize);

    #[cfg(unix)]
    impl Wakes {
        fn count(&self) -> usize {
            self.0.load(Ordering::Acquire)
        }
    }

    #[cfg(unix)]
    impl Wake for Wakes {
        fn wake(self: Arc<Self>) {
            self.wake_by_ref();
        }

        fn wake_by_ref(self: &Arc<Self>) {
            self.0.fetch_add(1, Ordering::AcqRel);
        }
    }

    /// 원시 모드의 pty 한 쌍 — 주 끝을 닫는 것이 창이 판을 닫는 것이다.
    #[cfg(unix)]
    fn open_pty() -> nix::pty::OpenptyResult {
        use nix::sys::termios::{cfmakeraw, tcgetattr, tcsetattr, SetArg};

        let pty = crate::tui::test_pty::open_pty(None).expect("open a pty");
        let mut raw = tcgetattr(&pty.slave).expect("the pty's modes");
        cfmakeraw(&mut raw);
        tcsetattr(&pty.slave, SetArg::TCSANOW, &raw).expect("raw mode");
        pty
    }

    /// 창이 판을 닫으면 그 닫힘이 루프를 깨우고 흐름을 그 자리에서 끝낸다 — 가짜
    /// 시계는 한 틱도 가지 않는다. 간격마다 묻는 흐름이었다면 그 간격이 오기 전에는
    /// 깨우지도 끝나지도 않는다.
    #[cfg(unix)]
    #[tokio::test(start_paused = true)]
    async fn a_pane_that_closes_ends_its_stream_on_the_spot() {
        let pty = open_pty();
        let terminal = Fake::default();
        let mut events = TerminalEvents::over(terminal.clone()).watching(pty.slave);
        let woke = Arc::new(Wakes::default());
        let waker = Waker::from(Arc::clone(&woke));
        let mut cx = Context::from_waker(&waker);
        assert!(Pin::new(&mut events).poll_next(&mut cx).is_pending());

        let closed = tokio::time::Instant::now();
        drop(pty.master);
        // 기다리지 않고 양보한다: 멈춘 시계는 같은 스레드의 깨움이 와도 다음 타이머까지
        // 스스로 가지만(tokio current_thread), 양보는 반응기만 한 번 돌린다. 닫힘이 늦으면
        // (`HANG_UP_BOUND`) 진짜 시계로 잠깐씩 쉬며 다시 양보한다 — 멈춘 시계는 그동안에도
        // 가지 않는다.
        let until = std::time::Instant::now() + HANG_UP_BOUND;
        loop {
            tokio::task::yield_now().await;
            if woke.count() > 0 {
                break;
            }
            assert!(std::time::Instant::now() < until, "the closed pane did not wake the loop");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            matches!(Pin::new(&mut events).poll_next(&mut cx), Poll::Ready(None)),
            "the closed pane did not end the stream"
        );
        assert_eq!(closed.elapsed(), Duration::ZERO, "the clock moved, so a timer may have ended the stream");
        assert_eq!(terminal.polls(), 1, "a closed pane was read");
    }

    /// 살아 있는 판이 조용하면 이 흐름은 루프를 한 번도 깨우지 않는다 — 유휴
    /// 깨움 목표(`IDLE_TEND`, 0.5/s 이하)에 타이머 하나 보태지 않는다.
    #[cfg(unix)]
    #[tokio::test(start_paused = true)]
    async fn a_live_quiet_pane_never_wakes_its_loop() {
        let pty = open_pty();
        let mut events = TerminalEvents::over(Fake::default()).watching(pty.slave);
        let woke = Arc::new(Wakes::default());
        let waker = Waker::from(Arc::clone(&woke));
        assert!(Pin::new(&mut events).poll_next(&mut Context::from_waker(&waker)).is_pending());

        tokio::time::sleep(Duration::from_secs(60)).await;
        assert_eq!(woke.count(), 0, "a live, quiet pane woke the loop");
        drop(pty.master);
    }

    /// 키가 오면 감시도 깨지만 판이 닫힌 것은 아니다 — 흐름은 열린 채이고, 그
    /// 깨움으로 터미널을 다시 묻지도 않는다. 키는 crossterm 의 깨움으로 온다.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_key_on_a_live_pane_neither_ends_the_stream_nor_asks_again() {
        let pty = open_pty();
        let terminal = Fake::default();
        let mut events = TerminalEvents::over(terminal.clone()).watching(pty.slave);
        let woke = Arc::new(Wakes::default());
        let waker = Waker::from(Arc::clone(&woke));
        let mut cx = Context::from_waker(&waker);
        assert!(Pin::new(&mut events).poll_next(&mut cx).is_pending());

        let mut master = std::fs::File::from(pty.master);
        master.write_all(b"a").expect("type a key");
        let until = std::time::Instant::now() + Duration::from_secs(5);
        while woke.count() == 0 {
            assert!(std::time::Instant::now() < until, "the key never reached the watch");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(Pin::new(&mut events).poll_next(&mut cx).is_pending(), "a key ended the stream");
        assert_eq!(terminal.polls(), 1, "the watch's wake asked the terminal again");
    }

    /// 틱이 서른 번, 블록이 백 번 깨워도 조용한 터미널은 한 번만 묻는다.
    #[tokio::test]
    async fn a_quiet_terminal_is_asked_once_however_often_the_loop_wakes() {
        let terminal = Fake::default();
        let mut events = TerminalEvents::over(terminal.clone());
        for _ in 0..100 {
            assert!(poll(&mut events).is_pending());
        }
        assert_eq!(terminal.polls(), 1, "every wake of the loop asked the terminal again");
    }

    /// 키가 깨우면 그 폴링이 키를 읽고, 다음 폴링이 다시 기다림을 건다.
    #[tokio::test]
    async fn a_key_is_read_on_the_wake_that_brings_it() {
        let terminal = Fake::default();
        let mut events = TerminalEvents::over(terminal.clone());
        assert!(poll(&mut events).is_pending());
        terminal.press(KeyCode::Char('a'));
        match poll(&mut events) {
            Poll::Ready(Some(Ok(Event::Key(key)))) => assert_eq!(key.code, KeyCode::Char('a')),
            other => panic!("the key did not arrive: {other:?}"),
        }
        assert!(poll(&mut events).is_pending());
        assert!(poll(&mut events).is_pending());
        assert_eq!(terminal.polls(), 3, "one ask per wake and one to re-arm");
    }

    /// 루프들은 터미널을 이 모듈로만 읽는다 — `select!` 에서 폴링하는 맨
    /// `EventStream` 이 곧 이 모듈이 없앤 스핀이다.
    #[test]
    fn no_loop_polls_crosstermss_stream_directly() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut stack = vec![root];
        let mut offenders = Vec::new();
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).expect("src is readable").flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                } else if path.extension().is_some_and(|ext| ext == "rs")
                    && !path.ends_with("tui/input.rs")
                    && std::fs::read_to_string(&path).is_ok_and(|text| {
                        text.lines()
                            .any(|line| !line.trim_start().starts_with("//") && line.contains("EventStream"))
                    })
                {
                    offenders.push(path);
                }
            }
        }
        assert!(offenders.is_empty(), "these read crossterm's stream around TerminalEvents: {offenders:?}");
    }

    /// 한 깨움에 여러 키가 쌓였으면 비울 때까지 묻는다 — 붙여넣기 뒤의 Enter 가
    /// 다음 틱까지 밀리면 안 된다.
    #[tokio::test]
    async fn keys_queued_behind_one_wake_are_all_read() {
        let terminal = Fake::default();
        let mut events = TerminalEvents::over(terminal.clone());
        assert!(poll(&mut events).is_pending());
        terminal.press(KeyCode::Char('x'));
        terminal.press(KeyCode::Enter);
        assert!(matches!(poll(&mut events), Poll::Ready(Some(Ok(_)))));
        assert!(matches!(poll(&mut events), Poll::Ready(Some(Ok(_)))));
        assert!(poll(&mut events).is_pending());
    }
}
