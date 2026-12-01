//! Wall-clock implementation of `av_core::Clock`.

use av_core::Clock;
use chrono::{DateTime, Utc};

#[derive(Clone, Copy, Debug, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> DateTime<Utc> {
        Utc::now()
    }
}
