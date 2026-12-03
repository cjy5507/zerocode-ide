//! When the window pulls: the page's rule (`termPull.flying`, ui/shell-term.js)
//! — one pull in flight at a time; a notice that comes while one flies is
//! kept, and answered by one more pull once the frames are in.

#[derive(Debug, Default)]
pub struct Session {
    flying: bool,
    owed: bool,
    /// The last frames could not be drawn on what the window holds: the next
    /// pull asks for everything again.
    resync: bool,
}

impl Session {
    /// The first pull, sent at once: everything the screen holds.
    pub fn start(&mut self) -> bool {
        self.flying = true;
        true
    }

    /// A `dirty` notice. `Some(resync)` is a pull to send now.
    pub fn dirty(&mut self) -> Option<bool> {
        if self.flying {
            self.owed = true;
            return None;
        }
        Some(self.send())
    }

    /// A `frames` line, after its frames were applied; `drawn` is false when
    /// one of them could not be. `Some(resync)` is a pull to send now.
    pub fn frames(&mut self, drawn: bool) -> Option<bool> {
        self.flying = false;
        if !drawn {
            self.resync = true;
        }
        if !self.owed {
            return None;
        }
        self.owed = false;
        Some(self.send())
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
    fn frames_that_could_not_be_drawn_make_the_next_pull_a_resync() {
        let mut session = Session::default();
        session.start();
        assert_eq!(session.frames(false), None);
        assert_eq!(session.dirty(), Some(true));
        assert_eq!(session.frames(true), None);
        assert_eq!(session.dirty(), Some(false));
    }
}
