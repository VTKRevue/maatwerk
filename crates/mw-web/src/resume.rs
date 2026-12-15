//! The audio start's bookkeeping (`web::audio::resume`): which gesture asks the `AudioContext` to start, which
//! one only asks again, and when the attempt in progress is over. Pure, so the host tests it; the page calls it
//! from its gesture handlers, the output check and the attempt's own timeout and follow-up chain.

/// Who asks for the audio to start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ask {
    /// A mouse press, a key, the output check, the self-test: one attempt at a time; while one is pending,
    /// nothing (0.7.0: a double click or a held key must not pile up resumes).
    Once,
    /// A touch's or pen's release (`pointerup`, `touchend`): while an attempt is pending the context is asked again
    /// in this gesture (the touch's press is no user activation, its release is).
    Touch,
}

/// What [`Resume::ask`] says to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// Nothing: an attempt (or its follow-up) is under way.
    Nothing,
    /// The context runs and nothing is under way: start the silent media element (media keys).
    Silence,
    /// Ask the context again (`resume()` is idempotent; the pending attempt's promise settles with it).
    Again,
    /// Start attempt number `n`: `resume()`, its timeout and its follow-up.
    Start(u32),
}

/// The attempt in progress: `pending` from its start until its follow-up is done (or it was given up).
#[derive(Debug, Default)]
pub struct Resume {
    pending: bool,
    attempts: u32,
}

impl Resume {
    /// An attempt or its follow-up is under way (the output latency is not read meanwhile).
    pub fn pending(&self) -> bool {
        self.pending
    }

    /// A gesture (or the output check) asks for the audio; `running`: the context runs.
    pub fn ask(&mut self, running: bool, from: Ask) -> Step {
        match (running, self.pending, from) {
            (true, true, _) | (false, true, Ask::Once) => Step::Nothing,
            (true, false, _) => Step::Silence,
            (false, true, Ask::Touch) => Step::Again,
            (false, false, _) => {
                self.pending = true;
                self.attempts += 1;
                Step::Start(self.attempts)
            }
        }
    }

    /// Attempt `n` did not settle in time: given up when it is still the newest and pending (`true`: say so).
    pub fn timed_out(&mut self, n: u32) -> bool {
        let give_up = self.attempts == n && self.pending;
        if give_up {
            self.pending = false;
        }
        give_up
    }

    /// Attempt `n`'s promise settled (`ok`): `true` when its follow-up runs (only the newest attempt's, never two
    /// at once). The follow-up holds `pending` while it runs, also when the attempt was given up before it settled
    /// (review after 0.7.0: else a gesture meanwhile starts the media element during the latency read).
    pub fn settled(&mut self, n: u32, ok: bool) -> bool {
        let runs = ok && self.attempts == n;
        if runs {
            self.pending = true;
        }
        runs
    }

    /// Attempt `n` is over (its follow-up done, it failed, or the context could not be asked).
    pub fn done(&mut self, n: u32) {
        if self.attempts == n {
            self.pending = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_touch_asks_again_while_a_resume_is_pending() {
        let mut r = Resume::default();
        assert_eq!(r.ask(false, Ask::Once), Step::Start(1));
        // A second mouse press, a held key, the output check: nothing (0.7.0).
        assert_eq!(r.ask(false, Ask::Once), Step::Nothing);
        // A touch's release: the context is asked again in it.
        assert_eq!(r.ask(false, Ask::Touch), Step::Again);
        assert!(r.pending());
        assert!(r.settled(1, true));
        r.done(1);
        assert_eq!(r.ask(true, Ask::Once), Step::Silence);
        assert_eq!(r.ask(true, Ask::Touch), Step::Silence);
    }

    #[test]
    fn a_late_success_after_the_timeout_holds_the_attempt_while_its_follow_up_runs() {
        let mut r = Resume::default();
        assert_eq!(r.ask(false, Ask::Once), Step::Start(1));
        assert!(r.timed_out(1));
        assert!(!r.pending());
        // It settles after all: its follow-up runs and holds the attempt; a gesture meanwhile does nothing.
        assert!(r.settled(1, true));
        assert!(r.pending());
        assert_eq!(r.ask(true, Ask::Once), Step::Nothing);
        assert_eq!(r.ask(true, Ask::Touch), Step::Nothing);
        r.done(1);
        assert_eq!(r.ask(true, Ask::Once), Step::Silence);
    }

    #[test]
    fn an_attempt_given_up_leaves_the_follow_up_to_the_newer_one() {
        let mut r = Resume::default();
        assert_eq!(r.ask(false, Ask::Once), Step::Start(1));
        assert!(r.timed_out(1));
        assert_eq!(r.ask(false, Ask::Once), Step::Start(2));
        // The first settles late: no follow-up, the newer attempt stays pending.
        assert!(!r.settled(1, true));
        r.done(1);
        assert!(r.pending());
        assert!(!r.timed_out(1));
        assert!(r.settled(2, true));
        r.done(2);
        assert!(!r.pending());
    }

    #[test]
    fn a_refused_resume_ends_the_attempt() {
        let mut r = Resume::default();
        assert_eq!(r.ask(false, Ask::Touch), Step::Start(1));
        assert!(!r.settled(1, false));
        r.done(1);
        assert_eq!(r.ask(false, Ask::Touch), Step::Start(2));
    }
}
