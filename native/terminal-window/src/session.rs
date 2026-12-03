//! When the window pulls: the page's rule (`termPull.flying`, ui/shell-term.js)
//! — one pull in flight at a time; a notice that comes while one flies is
//! kept, and answered by one more pull once the frames are in.

/// Cap consecutive immediate resync retries so a persistently broken peer
/// cannot spin pulls in a tight loop. After this, `resync` stays armed for
/// the next `dirty` notice.
const MAX_IMMEDIATE_RESYNCS: u8 = 3;

#[derive(Debug, Default)]
pub struct Session {
    flying: bool,
    owed: bool,
    /// The last frames could not be drawn on what the window holds: the next
    /// pull asks for everything again.
    resync: bool,
    resync_streak: u8,
}

impl Session {
    /// Whether a pull is currently awaiting its `frames` answer.
    pub fn is_flying(&self) -> bool {
        self.flying
    }

    /// The first pull, sent at once: everything the screen holds.
    pub fn start(&mut self) -> bool {
        self.flying = true;
        self.resync_streak = 0;
        true
    }

    /// A `dirty` notice. `Some(resync)` is a pull to send now.
    pub fn dirty(&mut self) -> Option<bool> {
        if self.flying {
            self.owed = true;
            return None;
        }
        self.resync_streak = 0;
        Some(self.send())
    }

    /// A `frames` line, after its frames were applied; `drawn` is false when
    /// one of them could not be. `Some(resync)` is a pull to send now.
    pub fn frames(&mut self, drawn: bool) -> Option<bool> {
        self.flying = false;
        if drawn {
            self.resync_streak = 0;
            if !self.owed {
                return None;
            }
            self.owed = false;
            return Some(self.send());
        }
        self.request_resync()
    }

    /// A line failed to parse. If a pull was in flight, that line may have
    /// been its answer, so release flight and immediately resync.
    pub fn parse_error(&mut self) -> Option<bool> {
        if !self.flying {
            return None;
        }
        self.flying = false;
        self.request_resync()
    }

    fn request_resync(&mut self) -> Option<bool> {
        self.resync = true;
        self.owed = false;
        if self.resync_streak < MAX_IMMEDIATE_RESYNCS {
            self.resync_streak += 1;
            return Some(self.send());
        }
        None
    }

    fn send(&mut self) -> bool {
        self.flying = true;
        std::mem::take(&mut self.resync)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_pull_flies_at_a_time_and_a_notice_meanwhile_is_kept() {
        let mut session = Session::default();
        assert!(session.start());
        assert_eq!(session.dirty(), None);
        assert_eq!(session.dirty(), None);
        // The two notices are one more pull, once the first answer is in.
        assert_eq!(session.frames(true), Some(false));
        assert_eq!(session.frames(true), None);
        assert_eq!(session.dirty(), Some(false));
    }

    #[test]
    fn frames_that_could_not_be_drawn_immediately_resync_up_to_cap() {
        let mut session = Session::default();
        session.start();
        for _ in 0..MAX_IMMEDIATE_RESYNCS {
            assert_eq!(session.frames(false), Some(true));
        }
        // Past the immediate retry cap, wait for the next dirty notice, which still resyncs.
        assert_eq!(session.frames(false), None);
        assert_eq!(session.dirty(), Some(true));
        assert_eq!(session.frames(true), None);
        assert_eq!(session.dirty(), Some(false));
    }

    #[test]
    fn parse_error_while_flying_resyncs_but_idle_parse_error_does_not() {
        let mut session = Session::default();
        assert_eq!(session.parse_error(), None);
        session.start();
        assert_eq!(session.parse_error(), Some(true));
        assert_eq!(session.frames(true), None);
        assert_eq!(session.parse_error(), None);
    }
}
