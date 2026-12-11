// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

use std::cmp::Ordering as CmpOrdering;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum Deadline {
    At(Instant),
    Unlimited,
}

impl Deadline {
    pub fn after_millis(ms: u64) -> Option<Deadline> {
        if ms == 0 {
            Some(Deadline::Unlimited)
        } else {
            Instant::now()
                .checked_add(Duration::from_millis(ms))
                .map(Deadline::At)
        }
    }

    pub fn after_secs(seconds: u64) -> Option<Deadline> {
        if seconds == 0 {
            Some(Deadline::Unlimited)
        } else {
            Instant::now()
                .checked_add(Duration::from_secs(seconds))
                .map(Deadline::At)
        }
    }

    pub fn min(self, other: impl Into<Deadline>) -> Deadline {
        let other = other.into();
        match (self, other) {
            (Deadline::Unlimited, o) => o,
            (s, Deadline::Unlimited) => s,
            (Deadline::At(a), Deadline::At(b)) => Deadline::At(std::cmp::min(a, b)),
        }
    }
}

impl From<Instant> for Deadline {
    fn from(instant: Instant) -> Self {
        Deadline::At(instant)
    }
}

impl PartialEq<Instant> for Deadline {
    fn eq(&self, other: &Instant) -> bool {
        match self {
            Deadline::At(inst) => inst == other,
            Deadline::Unlimited => false,
        }
    }
}

impl PartialEq<Deadline> for Instant {
    fn eq(&self, other: &Deadline) -> bool {
        other == self
    }
}

impl PartialOrd<Instant> for Deadline {
    fn partial_cmp(&self, other: &Instant) -> Option<CmpOrdering> {
        match self {
            Deadline::At(inst) => inst.partial_cmp(other),
            Deadline::Unlimited => Some(CmpOrdering::Greater),
        }
    }
}

impl PartialOrd<Deadline> for Instant {
    fn partial_cmp(&self, other: &Deadline) -> Option<CmpOrdering> {
        match other {
            Deadline::At(inst) => self.partial_cmp(inst),
            Deadline::Unlimited => Some(CmpOrdering::Less),
        }
    }
}
