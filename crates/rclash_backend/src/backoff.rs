//! Bounded crash-recovery backoff state machine (pure, unit-tested).

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackoffDecision {
    Retry { delay_ms: u64, attempt: usize, max_attempts: usize },
    GiveUp,
}

#[derive(Debug, Clone, Default)]
pub struct CrashBackoff {
    attempts: Vec<u64>,
    window_ms: u64,
    max_attempts: usize,
}

impl CrashBackoff {
    pub fn new(window_ms: u64, max_attempts: usize) -> Self {
        Self {
            attempts: Vec::new(),
            window_ms,
            max_attempts: max_attempts.max(1),
        }
    }

    pub fn on_crash(&mut self, now_ms: u64) -> BackoffDecision {
        self.attempts
            .retain(|t| now_ms.saturating_sub(*t) < self.window_ms);
        if self.attempts.len() >= self.max_attempts {
            return BackoffDecision::GiveUp;
        }
        let schedule: [u64; 3] = [1_000, 5_000, 15_000];
        let idx = self.attempts.len();
        let delay_ms = schedule.get(idx).copied().unwrap_or(15_000);
        self.attempts.push(now_ms);
        BackoffDecision::Retry {
            delay_ms,
            attempt: idx + 1,
            max_attempts: self.max_attempts,
        }
    }

    pub fn on_manual_control(&mut self) {
        self.attempts.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_sequence_and_window_expiry() {
        let mut b = CrashBackoff::new(300_000, 3);
        assert_eq!(
            b.on_crash(1_000),
            BackoffDecision::Retry { delay_ms: 1_000, attempt: 1, max_attempts: 3 }
        );
        assert_eq!(
            b.on_crash(10_000),
            BackoffDecision::Retry { delay_ms: 5_000, attempt: 2, max_attempts: 3 }
        );
        assert_eq!(
            b.on_crash(20_000),
            BackoffDecision::Retry { delay_ms: 15_000, attempt: 3, max_attempts: 3 }
        );
        assert_eq!(b.on_crash(30_000), BackoffDecision::GiveUp);
        assert_eq!(b.on_crash(100_000), BackoffDecision::GiveUp);
        // After 5-minute window rolls past oldest failures, restart is allowed again.
        assert!(matches!(b.on_crash(320_000), BackoffDecision::Retry { .. }));

        b.on_manual_control();
        assert_eq!(
            b.on_crash(325_000),
            BackoffDecision::Retry { delay_ms: 1_000, attempt: 1, max_attempts: 3 }
        );
    }
}
