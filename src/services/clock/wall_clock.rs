//! The pairing of a Unix time with a moment of the monotonic clock.

/// A clock that tells the Unix time once it is set. Times of the monotonic clock are
/// milliseconds since boot.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WallClock {
    synced: Option<Sync>,
}

/// What a client reported: its Unix time, and when it did on the monotonic clock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Sync {
    unix_seconds: u64,
    monotonic_ms: u64,
}

impl WallClock {
    pub const fn new() -> Self {
        Self { synced: None }
    }

    /// Sets the clock: at `monotonic_ms` it is `unix_seconds`. A later call replaces the earlier
    /// one, which corrects the drift of the monotonic clock.
    pub fn set(&mut self, unix_seconds: u64, monotonic_ms: u64) {
        self.synced = Some(Sync {
            unix_seconds,
            monotonic_ms,
        });
    }

    /// The Unix time at `monotonic_ms`, in whole seconds, if the clock is set. It is as accurate
    /// as the client's clock, which reports whole seconds, so it may be off by one second.
    /// `None` also if the time lies before the Unix epoch.
    pub fn unix_seconds_at(&self, monotonic_ms: u64) -> Option<u64> {
        let Sync {
            unix_seconds,
            monotonic_ms: set_at,
        } = self.synced?;
        if monotonic_ms >= set_at {
            unix_seconds.checked_add((monotonic_ms - set_at) / 1000)
        } else {
            unix_seconds.checked_sub((set_at - monotonic_ms).div_ceil(1000))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clock() -> WallClock {
        let mut clock = WallClock::new();
        clock.set(1_700_000_000, 10_000);
        clock
    }

    #[test]
    fn it_tells_nothing_before_it_is_set() {
        assert_eq!(WallClock::new().unix_seconds_at(5), None);
    }

    #[test]
    fn it_counts_on_from_the_moment_it_was_set() {
        let clock = clock();
        assert_eq!(clock.unix_seconds_at(10_000), Some(1_700_000_000));
        assert_eq!(clock.unix_seconds_at(10_999), Some(1_700_000_000));
        assert_eq!(clock.unix_seconds_at(11_000), Some(1_700_000_001));
        assert_eq!(clock.unix_seconds_at(70_500), Some(1_700_000_060));
    }

    #[test]
    fn it_dates_moments_before_it_was_set_too() {
        let clock = clock();
        assert_eq!(clock.unix_seconds_at(9_999), Some(1_699_999_999));
        assert_eq!(clock.unix_seconds_at(9_000), Some(1_699_999_999));
        assert_eq!(clock.unix_seconds_at(8_999), Some(1_699_999_998));
        assert_eq!(clock.unix_seconds_at(0), Some(1_699_999_990));
    }

    #[test]
    fn a_time_before_the_epoch_is_unknown() {
        let mut clock = WallClock::new();
        clock.set(3, 10_000);
        assert_eq!(clock.unix_seconds_at(0), None);
        assert_eq!(clock.unix_seconds_at(7_000), Some(0));
    }

    #[test]
    fn setting_it_again_replaces_the_earlier_reading() {
        let mut clock = clock();
        clock.set(1_700_000_100, 100_000);
        assert_eq!(clock.unix_seconds_at(100_000), Some(1_700_000_100));
        assert_eq!(clock.unix_seconds_at(10_000), Some(1_700_000_010));
    }
}
