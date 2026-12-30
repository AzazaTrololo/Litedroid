//! A line for work that would bring the computer to its knees if everybody did
//! it at once. Who came first goes first.

use std::collections::VecDeque;
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};

pub(crate) const WAITING: &str = "waiting for its turn";

#[derive(Default)]
pub(crate) struct Line {
    /// The numbers of those at work, and behind them of those who wait.
    present: Mutex<(u64, VecDeque<u64>)>,
    moved: Condvar,
}

/// A place in the line; dropping it lets the next one in.
pub(crate) struct Spot<'a> {
    line: &'a Line,
    number: u64,
}

impl Line {
    /// Wait until fewer than `at_once` others are ahead. `wait` is called if
    /// that is not so at once.
    pub fn enter(&self, at_once: usize, wait: impl FnOnce()) -> Spot<'_> {
        let mut present = self.present();
        let number = present.0;
        present.0 += 1;
        present.1.push_back(number);
        let place = Spot { line: self, number };
        let must_wait =
            |line: &(u64, VecDeque<u64>)| line.1.iter().take(at_once).all(|ahead| *ahead != number);
        if must_wait(&present) {
            wait();
        }
        while must_wait(&present) {
            present = self.moved.wait(present).unwrap_or_else(PoisonError::into_inner);
        }
        place
    }

    fn present(&self) -> MutexGuard<'_, (u64, VecDeque<u64>)> {
        self.present.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Drop for Spot<'_> {
    fn drop(&mut self) {
        self.line.present().1.retain(|number| *number != self.number);
        self.line.moved.notify_all();
    }
}
