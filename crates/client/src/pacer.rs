//! Decides which decoded picture each display refresh shows.
#[derive(Default)]
pub struct Pacer {
    surplus_since: Option<u64>,
}

impl Pacer {
    /// Given how many pictures wait, how many of the oldest to skip first.
    ///
    /// Showing pictures one per refresh absorbs bursts: a late frame leaves one
    /// waiting, which then cushions the next delay. If that cushion never gets
    /// used it is only added delay (or the clocks drift), so it is let go.
    pub fn skip(&mut self, waiting: usize, smooth: bool, now: u64) -> usize {
        if waiting <= 1 {
            self.surplus_since = None;
            return 0;
        }
        if !smooth {
            return waiting - 1;
        }
        if waiting > 3 {
            self.surplus_since = None;
            return waiting - 2;
        }
        let since = *self.surplus_since.get_or_insert(now);
        if now - since > 400_000 {
            self.surplus_since = None;
            return 1;
        }
        0
    }
}

#[cfg(test)]
mod tests {
    use super::Pacer;

    /// Runs frames with the given arrival times through a 120 Hz display.
    /// Returns (refreshes without a new frame, frames skipped).
    fn play(arrivals: &[u64], smooth: bool) -> (u32, u32) {
        let (mut p, mut waiting, mut i, mut t) = (Pacer::default(), 0usize, 0, 0u64);
        let (mut repeats, mut skipped) = (0, 0);
        while i < arrivals.len() || waiting > 0 {
            while i < arrivals.len() && arrivals[i] <= t {
                waiting += 1;
                i += 1;
            }
            let n = p.skip(waiting, smooth, t);
            waiting -= n;
            skipped += n as u32;
            if waiting > 0 {
                waiting -= 1;
            } else {
                repeats += 1;
            }
            t += 8_333;
        }
        (repeats, skipped)
    }

    #[test]
    fn steady_stream_is_untouched() {
        let a: Vec<u64> = (0..600).map(|i| i * 8_333 + 4_000).collect();
        let (repeats, skipped) = play(&a, true);
        assert!(repeats <= 1 && skipped == 0, "{repeats} {skipped}");
    }

    #[test]
    fn smooth_mode_absorbs_jitter_that_fast_mode_shows() {
        // Every tenth frame arrives 7 ms late.
        let a: Vec<u64> = (0..600).map(|i| i * 8_333 + 4_000 + if i % 10 == 9 { 7_000 } else { 0 }).collect();
        let (smooth, fast) = (play(&a, true), play(&a, false));
        assert!(smooth.0 + smooth.1 < 35, "smooth {smooth:?}");
        assert!(fast.0 + fast.1 > 100, "fast {fast:?}");
    }

    #[test]
    fn stall_does_not_leave_lasting_delay() {
        let mut p = Pacer::default();
        assert_eq!(p.skip(10, true, 0), 8);
        assert_eq!(p.skip(2, true, 10_000), 0);
        assert_eq!(p.skip(2, true, 500_000), 1);
    }
}
