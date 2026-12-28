use std::sync::Mutex;
use std::time::{Duration, Instant};

/// 読み手が来なくなってから、集めるのをやめるまで。
const LEASE: Duration = Duration::from_secs(2);

type Sample = (Instant, Vec<f32>);

/// 表情の値の受け渡し口。読み手がいる間だけ集める。
#[derive(Debug, Default)]
pub struct FaceTap(Mutex<(Option<Instant>, Vec<Sample>)>);

impl FaceTap {
	/// 前に読んでから集まった値。読むたびに期限を延ばす。
	pub fn read(&self) -> Vec<Sample> {
		let mut state = self.0.lock().unwrap();
		let now = Instant::now();
		if state.0.is_none_or(|until| now >= until) {
			state.1.clear();
		}
		state.0 = Some(now + LEASE);
		std::mem::take(&mut state.1)
	}

	/// 書き手側。読み手がいなければ `make` を呼ばない。
	pub fn offer(&self, make: impl FnOnce() -> Option<Vec<f32>>) {
		let mut state = self.0.lock().unwrap();
		let now = Instant::now();
		if state.0.is_some_and(|until| now < until) {
			state.1.extend(make().map(|scores| (now, scores)));
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn scores_are_only_taken_while_someone_reads() {
		let tap = FaceTap::default();
		tap.offer(|| panic!("nobody reads"));
		assert!(tap.read().is_empty());
		tap.offer(|| None);
		tap.offer(|| Some(vec![0.5]));
		assert_eq!(tap.read().into_iter().map(|s| s.1).collect::<Vec<_>>(), [[0.5]]);
		assert!(tap.read().is_empty());
	}
}
