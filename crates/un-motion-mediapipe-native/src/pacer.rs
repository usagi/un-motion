/// Per-stream admission control. No frame is buffered or re-timestamped.
#[derive(Default, Debug)]
pub struct LiveInferencePacer {
	period_ns: u64,
	last_ns: Option<u64>,
	due_ns: u64,
}

impl LiveInferencePacer {
	pub fn new(limit_fps: Option<u32>) -> Self {
		Self {
			period_ns: limit_fps.and_then(|fps| 1_000_000_000u64.checked_div(u64::from(fps))).unwrap_or(0),
			..Default::default()
		}
	}

	/// Schedule from the capture clock, not the completion of the previous inference.
	pub fn admit(&mut self, now: u64) -> bool {
		let period = self.period_ns;
		if period == 0 {
			return true;
		}
		let previous = self.last_ns.replace(now);
		if previous.is_none_or(|last| now < last) || now.saturating_sub(self.due_ns) >= period {
			// First frame, clock reset or stall: discard missed slots.
			self.due_ns = now.saturating_add(period);
			return true;
		}
		// Allow small capture jitter at integer ratios; preserve fractional cadence.
		if now.saturating_add((period / 10).min(1_000_000)) < self.due_ns {
			return false;
		}
		self.due_ns = self.due_ns.saturating_add(period);
		true
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	#[test]
	fn camera_rates_and_inference_rates_are_independent() {
		for (camera, cap) in [(90u64, 45u32), (90, 60), (90, 30), (60, 45), (30, 60), (30, 30), (120, 24)] {
			let mut p = LiveInferencePacer::new(Some(cap));
			let accepted: Vec<_> = (0..camera * 10).filter(|i| p.admit(i * 1_000_000_000 / camera)).collect();
			assert_eq!(accepted.len() as u64, 10 * camera.min(u64::from(cap)));
			if camera == 90 && cap == 45 {
				assert!(accepted.iter().all(|i| i % 2 == 0));
			}
		}
	}
	#[test]
	fn jitter_stall_duplicate_and_clock_reset() {
		let mut p = LiveInferencePacer::new(Some(45));
		for ms in [0, 11, 22, 34, 44, 56, 67, 78, 89] {
			assert_eq!(p.admit(ms * 1_000_000), matches!(ms, 0 | 22 | 44 | 67 | 89));
		}
		assert!(p.admit(3_000_000_000));
		assert!(!p.admit(3_000_000_000));
		assert!(!p.admit(3_001_000_000));
		assert!(p.admit(10));
		assert!(!p.admit(20));
		let mut unlimited = LiveInferencePacer::new(None);
		assert!([0, 0, 10, 5].into_iter().all(|t| unlimited.admit(t)));
	}
}
