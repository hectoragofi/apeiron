//! Apeiron patch: lets the vsync thread sleep while no window wants a frame.
//!
//! Upstream invalidates every window on every refresh, forever. With nothing
//! to draw that still costs a `WM_PAINT` per window per refresh, which on a
//! 144 Hz panel is a few percent of a core around the clock.

use std::{
    sync::{Condvar, Mutex, PoisonError},
    time::{Duration, Instant},
};

/// How long frames keep coming after a view was dirtied or asked for the next
/// one. Generous, so a paint that had to be skipped is soon tried again.
pub(crate) const AFTER_CHANGE: Duration = Duration::from_millis(250);
/// `Window` keeps presenting for a second after input; frames must come then.
pub(crate) const AFTER_INPUT: Duration = Duration::from_millis(1100);
/// With no demand a frame still comes this often: it notices a lost GPU
/// device, and bounds the harm should a demand ever go unreported.
const HEARTBEAT: Duration = Duration::from_secs(1);

struct Demand {
    until: Mutex<Option<Instant>>,
    wake: Condvar,
}

static DEMAND: Demand = Demand::new();

/// Frames are wanted for `period` from now.
pub(crate) fn request(period: Duration) {
    DEMAND.request(period);
}

/// Returns at once while frames are wanted; otherwise waits until they are,
/// or for the heartbeat.
pub(crate) fn wait() {
    DEMAND.wait(HEARTBEAT);
}

impl Demand {
    const fn new() -> Self {
        Demand {
            until: Mutex::new(None),
            wake: Condvar::new(),
        }
    }

    fn request(&self, period: Duration) {
        let until = Instant::now() + period;
        let mut current = self.until.lock().unwrap_or_else(PoisonError::into_inner);
        if current.is_none_or(|c| c < until) {
            *current = Some(until);
        }
        drop(current);
        self.wake.notify_one();
    }

    fn wait(&self, heartbeat: Duration) {
        let current = self.until.lock().unwrap_or_else(PoisonError::into_inner);
        let _ = self
            .wake
            .wait_timeout_while(current, heartbeat, |until| {
                until.is_none_or(|u| u <= Instant::now())
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn idle_waits_for_the_heartbeat_and_demand_does_not_wait() {
        let demand = Demand::new();
        let start = Instant::now();
        demand.wait(Duration::from_millis(60));
        assert!(start.elapsed() >= Duration::from_millis(50));

        demand.request(Duration::from_secs(10));
        // A shorter request never cuts a longer one short.
        demand.request(Duration::from_millis(1));
        std::thread::sleep(Duration::from_millis(5));
        let start = Instant::now();
        demand.wait(Duration::from_secs(5));
        assert!(start.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn a_request_wakes_the_waiter() {
        let demand = Arc::new(Demand::new());
        let waiter = {
            let demand = demand.clone();
            std::thread::spawn(move || {
                let start = Instant::now();
                demand.wait(Duration::from_secs(30));
                start.elapsed()
            })
        };
        std::thread::sleep(Duration::from_millis(50));
        demand.request(Duration::from_secs(5));
        assert!(waiter.join().unwrap() < Duration::from_secs(10));
    }
}
