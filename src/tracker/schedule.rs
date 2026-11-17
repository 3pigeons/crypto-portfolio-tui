//! Cursor cadence, including reset handling when an observed head regresses.
#[derive(Debug)]
pub struct RefreshSchedule {
    every: u64,
    next: Option<u64>,
    last: Option<u64>,
}

impl RefreshSchedule {
    pub fn new(every: u64) -> Self {
        assert!(every > 0);
        Self {
            every,
            next: None,
            last: None,
        }
    }
    pub fn due(&mut self, cursor: u64) -> bool {
        let regressed = self.last.is_some_and(|last| cursor < last);
        self.last = Some(cursor);
        regressed || self.next.is_none_or(|next| cursor >= next)
    }
    pub(super) fn next_cursor(&self) -> Option<u64> {
        self.next
    }
    pub fn attempted(&mut self, cursor: u64) {
        self.next = Some(cursor.saturating_add(self.every));
    }
}
