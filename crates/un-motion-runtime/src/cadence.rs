use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
pub struct OutputCadence {
	fps: u32,
	interval: Duration,
	next_tick: Instant,
}

impl OutputCadence {
	pub fn for_fps(fps: u32, now: Instant) -> Self {
		let fps = fps.max(1);
		Self {
			fps,
			interval: Duration::from_secs_f64(1.0 / f64::from(fps)),
			next_tick: now,
		}
	}

	pub fn fps(&self) -> u32 {
		self.fps
	}

	pub fn interval(&self) -> Duration {
		self.interval
	}

	pub fn reset(&mut self, now: Instant) {
		self.next_tick = now;
	}

	/// 新しい動きがあれば、いま送ってよいか。
	///
	/// カメラとこの時計は別々に進むので、少し早く来た動きは待たせずに送る。
	pub fn is_due(&self, now: Instant) -> bool {
		now + self.early() >= self.next_tick
	}

	/// 送った時に呼ぶ。早く来た時は次の時刻を少しずつ前へ寄せ、入力の間合いに合わせる。
	pub fn mark_sent(&mut self, now: Instant) {
		self.next_tick = match self.next_tick.checked_duration_since(now) {
			Some(early) => self.next_tick - early / 8,
			None if now - self.next_tick > self.interval => now,
			None => self.next_tick,
		} + self.interval;
	}

	pub fn sleep_duration(&self, now: Instant, max_sleep: Duration) -> Duration {
		self.next_tick
			.checked_duration_since(now + self.early())
			.unwrap_or_default()
			.clamp(Duration::from_millis(1), max_sleep)
	}

	fn early(&self) -> Duration {
		self.interval * 2 / 5
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn assert_duration_near(actual: Duration, expected_ns: u128) {
		let actual_ns = actual.as_nanos();
		let delta = actual_ns.abs_diff(expected_ns);
		assert!(delta <= 1, "actual={actual_ns}ns expected={expected_ns}ns");
	}

	#[test]
	fn computes_60_and_90_fps_intervals() {
		let now = Instant::now();

		assert_duration_near(OutputCadence::for_fps(60, now).interval(), 16_666_667);
		assert_duration_near(OutputCadence::for_fps(90, now).interval(), 11_111_111);
	}

	/// `input_fps` で届く動きを 1ms ごとに見に行き、(送った枚数, 後半の待ちの最大) を返す。
	fn send(fps: u32, input_fps: f64, first_late_ms: f64) -> (usize, f64) {
		let start = Instant::now();
		let at = |ms: f64| start + Duration::from_secs_f64(ms / 1000.0);
		let mut cadence = OutputCadence::for_fps(fps, start);
		// 本物のカメラのように、届く間隔は少し揺れる。
		let arrives = |n: usize| n as f64 * 1000.0 / input_fps + if n == 0 { first_late_ms } else { 7.0 + [0.0, 3.0, 1.0, 4.0][n % 4] };
		let (mut next, mut waiting, mut sent, mut worst) = (0, None, 0, 0.0_f64);
		for ms in 0..10_000 {
			let ms = f64::from(ms);
			while arrives(next) <= ms {
				waiting = Some(arrives(next));
				next += 1;
			}
			if cadence.is_due(at(ms))
				&& let Some(arrived) = waiting.take()
			{
				cadence.mark_sent(at(ms));
				sent += 1;
				if ms > 2_000.0 {
					worst = worst.max(ms - arrived);
				}
			}
		}
		(sent, worst)
	}

	#[test]
	fn motion_at_the_chosen_rate_is_sent_as_it_arrives() {
		for first_late_ms in [0.0, 10.0, 20.0, 30.0] {
			let (sent, wait) = send(30, 30.0, first_late_ms);
			assert!((298..=300).contains(&sent), "{first_late_ms}: {sent}");
			assert!(wait <= 1.0, "{first_late_ms}: waited {wait} ms");
		}
	}

	#[test]
	fn faster_motion_is_thinned_to_the_chosen_rate() {
		for input_fps in [36.0, 45.0, 60.0, 90.0, 120.0] {
			let (sent, _) = send(30, input_fps, 0.0);
			assert!((285..=316).contains(&sent), "{input_fps}: {sent}");
		}
	}

	#[test]
	fn skips_backlog_when_late() {
		let now = Instant::now();
		let mut cadence = OutputCadence::for_fps(90, now);
		let late = now + cadence.interval() * 10;

		assert!(cadence.is_due(late));
		cadence.mark_sent(late);
		assert!(!cadence.is_due(late + Duration::from_millis(5)));
		assert!(cadence.is_due(late + cadence.interval()));
	}
}
